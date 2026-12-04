//! 通用词库（设计 `universal-dicts.md` §10）：词库窗「通用词库」域的状态——列表、开关、生效范围、
//! 派生状态、删除与词条浏览。界面见 `universal_view`。
//!
//! 列表在进入该域与每次写操作后重取（`universal.list`）；切换选中、翻页、搜索只取词条
//! （`universal.entries`）。派生在 core 后台进行：选中项还有方案没出状态时，窗口定时器每
//! 2 秒重取一次列表，最多 [`POLL_MAX`] 次。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};
use windui::prelude::*;

use super::state::{DictManagerState, DomainKind};
use crate::rpc;
use crate::state::SchemaInfo;

/// 一个通用词库的来源（`origin`）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UOrigin {
    pub kind: String,
    pub market_id: String,
    pub version: String,
    pub sha256: String,
    /// 安装时的下载地址（检查更新据此找市场主机）。
    pub url: String,
}

impl UOrigin {
    pub fn is_market(&self) -> bool {
        self.kind == "market"
    }
}

/// 一个数据方案下的派生状态。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UStatus {
    pub data_schema: String,
    /// `ready` / `failed` / `unsupported`。
    pub state: String,
    pub rows: u64,
    pub failed: u64,
    pub error: Option<String>,
}

/// `universal.list` 的一项。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UDictInfo {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub off_schemas: Vec<String>,
    pub entries: u64,
    pub bad_lines: u64,
    pub file: String,
    /// 中栏分组名（文件头 `group:`），空 = 未分组。
    pub group: String,
    pub origin: Option<UOrigin>,
    /// 市场装的、正文已被本地改过。
    pub modified: bool,
    pub status: Vec<UStatus>,
}

impl UDictInfo {
    pub fn market(&self) -> Option<&UOrigin> {
        self.origin.as_ref().filter(|o| o.is_market())
    }
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn u64_of(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// `universal.list` 的返回 → 列表（缺 `id` 的项丢弃）。
pub(crate) fn parse_list(v: &Value) -> Vec<UDictInfo> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|it| {
            let id = it.get("id")?.as_str()?.to_string();
            let label = Some(str_of(it, "label"))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| id.clone());
            let origin = it.get("origin").filter(|o| o.is_object()).map(|o| UOrigin {
                kind: str_of(o, "kind"),
                market_id: str_of(o, "marketId"),
                version: str_of(o, "version"),
                sha256: str_of(o, "sha256"),
                url: str_of(o, "url"),
            });
            let status = it
                .get("status")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|s| UStatus {
                            data_schema: str_of(s, "dataSchema"),
                            state: str_of(s, "state"),
                            rows: u64_of(s, "rows"),
                            failed: u64_of(s, "failed"),
                            error: s
                                .get("error")
                                .and_then(Value::as_str)
                                .filter(|e| !e.is_empty())
                                .map(str::to_string),
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(UDictInfo {
                label,
                enabled: it.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                off_schemas: it
                    .get("offSchemas")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                entries: u64_of(it, "entries"),
                bad_lines: u64_of(it, "badLines"),
                file: str_of(it, "file"),
                group: str_of(it, "group").trim().to_string(),
                origin,
                modified: it.get("modified").and_then(Value::as_bool).unwrap_or(false),
                status,
                id,
            })
        })
        .collect()
}

/// 来源短文案：「本地」或「市场 v版本」，本地改过加「已修改」。
pub(crate) fn source_label(d: &UDictInfo) -> String {
    let mut s = match d.market() {
        Some(o) if !o.version.is_empty() => format!("市场 v{}", o.version),
        Some(_) => "市场".to_string(),
        None => "本地".to_string(),
    };
    if d.modified {
        s.push_str(" · 已修改");
    }
    s
}

/// 中栏副文字：来源 + 条数。
pub(crate) fn nav_subtitle(d: &UDictInfo) -> String {
    format!("{} · {} 条", source_label(d), d.entries)
}

/// 信息卡里的来源一行。
pub(crate) fn origin_text(d: &UDictInfo) -> String {
    match d.market() {
        Some(o) => {
            let mut s = format!("市场 · {}", o.market_id);
            if !o.version.is_empty() {
                s.push_str(&format!(" · v{}", o.version));
            }
            if d.modified {
                s.push_str("（本地已修改）");
            }
            s
        }
        None => "本地导入".to_string(),
    }
}

/// 拼音族共用的数据方案名（同 core `PINYIN_DATA_SCHEMA`）。
const PINYIN_DATA_SCHEMA: &str = "pinyin";

/// 能出码、可勾选生效范围的方案：码表与拼音族（特殊方案不列）。
pub(crate) fn scope_schemas(schemas: &[SchemaInfo]) -> Vec<&SchemaInfo> {
    schemas
        .iter()
        .filter(|s| !s.hidden && matches!(s.kind.as_str(), "codetable" | "pinyin"))
        .collect()
}

fn schema_name(s: &SchemaInfo) -> String {
    if s.name.is_empty() {
        s.id.clone()
    } else {
        s.name.clone()
    }
}

/// 生效方案勾选框：(方案 id, 名字, 勾着)。不在 `offSchemas` 里的就勾着。
pub(crate) fn scope_checks(schemas: &[SchemaInfo], off: &[String]) -> Vec<(String, String, bool)> {
    scope_schemas(schemas)
        .into_iter()
        .map(|s| (s.id.clone(), schema_name(s), !off.contains(&s.id)))
        .collect()
}

/// 勾选 / 取消一个方案后的 `offSchemas`：取消勾选写进去，勾上则移出。
pub(crate) fn off_after_toggle(off: &[String], id: &str, on: bool) -> Vec<String> {
    let mut v: Vec<String> = off.iter().filter(|s| *s != id).cloned().collect();
    if !on {
        v.push(id.to_string());
    }
    v
}

fn data_schema_of(s: &SchemaInfo) -> String {
    if s.kind == "pinyin" {
        PINYIN_DATA_SCHEMA.to_string()
    } else {
        s.id.clone()
    }
}

/// 该库启用时应当出状态的数据方案（生效方案按数据方案去重，保持方案列表顺序）。
pub(crate) fn expected_data_schemas(d: &UDictInfo, schemas: &[SchemaInfo]) -> Vec<String> {
    if !d.enabled {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for s in scope_schemas(schemas) {
        if d.off_schemas.contains(&s.id) {
            continue;
        }
        let ds = data_schema_of(s);
        if !out.contains(&ds) {
            out.push(ds);
        }
    }
    out
}

/// 还有生效的数据方案没出状态（后台还在派生）。
pub(crate) fn needs_poll(d: &UDictInfo, schemas: &[SchemaInfo]) -> bool {
    expected_data_schemas(d, schemas)
        .iter()
        .any(|ds| !d.status.iter().any(|s| &s.data_schema == ds))
}

/// 一个数据方案的派生状态文案；`None` = 还没有状态。
pub(crate) fn status_text(s: Option<&UStatus>) -> String {
    let Some(s) = s else {
        return "等待生成".to_string();
    };
    match s.state.as_str() {
        "ready" if s.failed > 0 => format!("已就绪 · {} 条（{} 条出不了码）", s.rows, s.failed),
        "ready" => format!("已就绪 · {} 条", s.rows),
        "unsupported" => format!(
            "不支持：{}",
            s.error.as_deref().unwrap_or("方案没有单字编码，出不了码")
        ),
        "failed" => format!("生成失败：{}", s.error.as_deref().unwrap_or("未知原因")),
        other => other.to_string(),
    }
}

/// 数据方案的显示名：拼音族叫「拼音」，码表取方案名。
fn data_schema_label(ds: &str, schemas: &[SchemaInfo]) -> String {
    if ds == PINYIN_DATA_SCHEMA {
        return "拼音".to_string();
    }
    schemas
        .iter()
        .find(|s| s.id == ds)
        .map(schema_name)
        .unwrap_or_else(|| ds.to_string())
}

/// 派生状态一行：(数据方案名, 文案, 是否异常)。生效的方案在前（没状态的显示「等待生成」），
/// 其后是已不生效但仍有状态的。
pub(crate) fn status_lines(d: &UDictInfo, schemas: &[SchemaInfo]) -> Vec<(String, String, bool)> {
    let mut seen: Vec<String> = expected_data_schemas(d, schemas);
    for s in &d.status {
        if !seen.contains(&s.data_schema) {
            seen.push(s.data_schema.clone());
        }
    }
    seen.iter()
        .map(|ds| {
            let st = d.status.iter().find(|s| &s.data_schema == ds);
            let warn = st.is_some_and(|s| s.state != "ready" || s.failed > 0);
            (data_schema_label(ds, schemas), status_text(st), warn)
        })
        .collect()
}

/// 一条词条（`universal.entries` 的一项）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UEntry {
    pub text: String,
    pub pinyin: Option<String>,
    pub weight: Option<i64>,
}

impl UEntry {
    fn from_json(v: &Value) -> Self {
        Self {
            text: str_of(v, "text"),
            pinyin: v
                .get("pinyin")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
                .map(str::to_string),
            weight: v.get("weight").and_then(Value::as_i64),
        }
    }

    /// 表格一行：文字、拼音、权重（缺省为空）。
    pub(super) fn cells(&self) -> Vec<String> {
        vec![
            self.text.clone(),
            self.pinyin.clone().unwrap_or_default(),
            self.weight.map(|w| w.to_string()).unwrap_or_default(),
        ]
    }
}

/// `universal.entries` 的返回 → (本页词条, 总数)。
pub(crate) fn parse_entries(v: &Value) -> (Vec<UEntry>, usize) {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(UEntry::from_json).collect())
        .unwrap_or_default();
    (items, u64_of(v, "total") as usize)
}

/// 词条表每页条数。
pub const UNI_PAGE: usize = 100;

/// 派生状态轮询的最多次数（每 2 秒一次）。
pub const POLL_MAX: u32 = 30;

/// 通用词库域的状态（Signal 为 Copy，整体可 Clone 进闭包）。
#[derive(Clone)]
pub struct UniversalState {
    pub list: Signal<Vec<UDictInfo>>,
    /// 选中的库 id；列表非空时总有一个。
    pub current: Signal<Option<String>>,
    /// 信息卡整体重建（列表、选中、方案集变化时递增）。
    pub card_epoch: Signal<Vec<u64>>,
    pub rows: Signal<Vec<Vec<String>>>,
    pub(super) items: Rc<RefCell<Vec<UEntry>>>,
    pub total: Signal<usize>,
    pub(super) offset: Rc<Cell<usize>>,
    pub search: Signal<String>,
    pub page_text: Signal<String>,
    /// 列表取失败（旧版 core 不认 `universal.*` 等）时的说明；空 = 正常。
    pub error: Signal<String>,
    /// 剩余的轮询次数；0 = 不轮询。
    pub(super) poll_left: Rc<Cell<u32>>,
    /// 词条编辑对话框（见 `universal_edit`）。
    pub edit: super::universal_edit::EntryDialog,
    /// 导入确认对话框（见 `universal_import`）。
    pub import: super::universal_import::ImportDialog,
    /// 市场安装与检查更新（见 `universal_market`）。
    pub market: super::universal_market::MarketState,
}

impl UniversalState {
    pub fn new() -> Self {
        Self {
            list: signal(Vec::new()),
            current: signal(None),
            card_epoch: signal(vec![0]),
            rows: signal(Vec::new()),
            items: Rc::new(RefCell::new(Vec::new())),
            total: signal(0),
            offset: Rc::new(Cell::new(0)),
            search: signal(String::new()),
            page_text: signal(String::new()),
            error: signal(String::new()),
            poll_left: Rc::new(Cell::new(0)),
            edit: super::universal_edit::EntryDialog::new(),
            import: super::universal_import::ImportDialog::new(),
            market: Default::default(),
        }
    }
}

impl Default for UniversalState {
    fn default() -> Self {
        Self::new()
    }
}

impl DictManagerState {
    /// 当前停在「通用词库」域。
    pub fn in_universal(&self) -> bool {
        self.domain_kind() == DomainKind::Universal
    }

    /// 选中的通用词库。
    pub fn selected_universal(&self) -> Option<UDictInfo> {
        let id = self.uni.current.get()?;
        self.uni.list.get().into_iter().find(|d| d.id == id)
    }

    pub(super) fn bump_uni_card(&self) {
        let e = self.uni.card_epoch.get().first().copied().unwrap_or(0);
        self.uni.card_epoch.set(vec![e + 1]);
    }

    /// 进入该域与写操作之后（[`Self::reload`] 调用）：重取列表与当前页词条，按需开始轮询。
    pub(crate) fn reload_universal(&self) {
        let _ = self.refresh_universal_list();
        self.load_universal_entries();
        self.uni.poll_left.set(if self.universal_needs_poll() {
            POLL_MAX
        } else {
            0
        });
    }

    /// 重取列表；选中项没了就选第一个。列表或选中有变化时重建中栏与信息卡。
    /// 取列表失败时保留旧列表与选中不动（只记错误）。返回选中项是否变了。
    fn refresh_universal_list(&self) -> bool {
        let list = match rpc::call_core("universal.list", &json!({})) {
            Ok(v) => {
                self.uni.error.set(String::new());
                parse_list(&v)
            }
            Err(e) => {
                tracing::debug!("取通用词库列表失败：{e}");
                self.uni.error.set(format!("取通用词库列表失败：{e}"));
                return false;
            }
        };
        let cur = self.uni.current.get();
        let next = match cur.as_ref() {
            Some(id) if list.iter().any(|d| &d.id == id) => cur.clone(),
            _ => list.first().map(|d| d.id.clone()),
        };
        let moved = next != cur;
        let changed = list != self.uni.list.get() || moved;
        self.uni.list.set(list);
        if moved {
            self.uni.current.set(next);
            self.uni.offset.set(0);
        }
        if changed {
            self.bump_nav_epoch();
            self.bump_uni_card();
        }
        moved
    }

    fn universal_needs_poll(&self) -> bool {
        self.selected_universal()
            .is_some_and(|d| needs_poll(&d, &self.schemas.borrow()))
    }

    /// 窗口定时器（每 2 秒）：还在派生就重取列表，各方案都有状态、次数用完或离开该域时停。
    pub fn universal_poll_tick(&self) {
        let left = self.uni.poll_left.get();
        if left == 0 {
            return;
        }
        if !self.in_universal() || !self.universal_needs_poll() {
            self.uni.poll_left.set(0);
            return;
        }
        self.uni.poll_left.set(left - 1);
        // 选中项被换掉（原库没了）时词条要跟着重取。
        if self.refresh_universal_list() {
            self.load_universal_entries();
        }
    }

    /// 取当前页词条（切换选中、翻页、搜索时只调这个）。
    pub(crate) fn load_universal_entries(&self) {
        let Some(id) = self.uni.current.get() else {
            self.uni.items.borrow_mut().clear();
            self.uni.rows.set(Vec::new());
            self.uni.total.set(0);
            self.uni.page_text.set(String::new());
            return;
        };
        let mut params = json!({ "id": id, "offset": self.uni.offset.get(), "limit": UNI_PAGE });
        let q = self.uni.search.get().trim().to_string();
        if !q.is_empty() {
            params["query"] = json!(q);
        }
        let (items, total) = match rpc::call_core("universal.entries", &params) {
            Ok(v) => parse_entries(&v),
            Err(e) => {
                self.notify_err(&format!("加载词条失败：{e}"));
                (Vec::new(), 0)
            }
        };
        // 末页删空后越界：回到末页再取一次。
        let off = self.uni.offset.get();
        if off > 0 && total <= off {
            self.uni
                .offset
                .set(total.saturating_sub(1) / UNI_PAGE * UNI_PAGE);
            if total > 0 {
                self.load_universal_entries();
                return;
            }
        }
        self.uni.rows.set(items.iter().map(UEntry::cells).collect());
        *self.uni.items.borrow_mut() = items;
        self.uni.total.set(total);
        self.uni
            .page_text
            .set(page_text(self.uni.offset.get(), total));
    }

    /// 选中一个库：只取词条，不重取列表。
    pub fn select_universal(&self, id: &str) {
        if self.uni.current.get().as_deref() == Some(id) {
            return;
        }
        self.uni.current.set(Some(id.to_string()));
        self.uni.offset.set(0);
        self.load_universal_entries();
        self.bump_uni_card();
        self.uni.poll_left.set(if self.universal_needs_poll() {
            POLL_MAX
        } else {
            0
        });
    }

    pub fn universal_has_prev(&self) -> bool {
        self.uni.offset.get() > 0
    }

    pub fn universal_has_next(&self) -> bool {
        self.uni.offset.get() + UNI_PAGE < self.uni.total.get()
    }

    pub fn universal_prev_page(&self) {
        if self.universal_has_prev() {
            self.uni
                .offset
                .set(self.uni.offset.get().saturating_sub(UNI_PAGE));
            self.load_universal_entries();
        }
    }

    pub fn universal_next_page(&self) {
        if self.universal_has_next() {
            self.uni.offset.set(self.uni.offset.get() + UNI_PAGE);
            self.load_universal_entries();
        }
    }

    /// 搜索框变化（effect 调用）：回第一页再取。
    pub fn on_universal_search_changed(&self) {
        if !self.in_universal() {
            return;
        }
        self.uni.offset.set(0);
        self.load_universal_entries();
    }

    /// 总开关。返回是否成功（中栏勾选框据此回滚）。
    pub fn set_universal_enabled(&self, id: &str, enabled: bool) -> bool {
        let label = self.universal_label(id);
        let ok = self.universal_write(
            "universal.setEnabled",
            json!({ "id": id, "enabled": enabled }),
            &format!("{}「{label}」", if enabled { "已启用" } else { "已停用" }),
        );
        self.reload();
        ok
    }

    /// 勾选 / 取消一个生效方案（整体写回 `offSchemas`）。
    pub fn set_universal_scope(&self, id: &str, schema_id: &str, on: bool) -> bool {
        let Some(d) = self.uni.list.get().into_iter().find(|d| d.id == id) else {
            return false;
        };
        let off = off_after_toggle(&d.off_schemas, schema_id, on);
        let ok = self.universal_write(
            "universal.setScope",
            json!({ "id": id, "offSchemas": off }),
            "",
        );
        self.reload();
        ok
    }

    /// 删除前确认。
    pub fn request_delete_universal(&self, id: &str) {
        let label = self.universal_label(id);
        *self.pending.borrow_mut() =
            Some(super::state::PendingAction::DeleteUniversal(id.to_string()));
        self.confirm_msg.set(format!(
            "确定删除通用词库「{label}」？会删除文件，不能恢复。"
        ));
        self.confirm_visible.set(true);
    }

    pub(crate) fn do_delete_universal(&self, id: &str) {
        let label = self.universal_label(id);
        self.universal_write(
            "universal.delete",
            json!({ "id": id }),
            &format!("已删除通用词库「{label}」"),
        );
        self.reload();
    }

    /// 「打开目录」：数据目录下的 `universal`（还没有就打开数据目录）。
    pub fn open_universal_dir(&self) {
        let path = match rpc::call_core("data.locate", &json!({ "path": "universal" })) {
            Ok(v) if v.get("exists").and_then(Value::as_bool) == Some(false) => {
                match rpc::call_core("data.locate", &json!({})) {
                    Ok(v) => str_of(&v, "path"),
                    Err(e) => {
                        self.notify_err(&format!("找不到数据目录：{e}"));
                        return;
                    }
                }
            }
            Ok(v) => str_of(&v, "path"),
            Err(e) => {
                self.notify_err(&format!("找不到数据目录：{e}"));
                return;
            }
        };
        if let Err(e) = super::file_edit::open_path(&path) {
            self.notify_err(&format!("没能打开文件夹（{e}），目录在 {path}"));
        }
    }

    pub(crate) fn universal_label(&self, id: &str) -> String {
        self.uni
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .map_or_else(|| id.to_string(), |d| d.label)
    }

    /// 一次写操作：成功提示 `ok_msg`（空则不提示），失败提示 core 的原话。
    pub(crate) fn universal_write(&self, method: &str, params: Value, ok_msg: &str) -> bool {
        match rpc::call_core(method, &params) {
            Ok(_) => {
                if !ok_msg.is_empty() {
                    self.notify_ok(ok_msg);
                }
                true
            }
            Err(e) => {
                self.notify_err(&format!("操作失败：{e}"));
                false
            }
        }
    }
}

/// 中栏的一行：分组标题，或一个库（分组下的缩进）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UNavRow {
    Group { name: String, count: usize },
    Lib { d: UDictInfo, indent: bool },
}

/// 分组的折叠键（进 `nav_collapsed`）。
pub(crate) fn group_fold_key(name: &str) -> String {
    format!("ugroup:{name}")
}

/// 排出中栏：有组名的库归到各自分组下（分组按名字排序、组内保持原序），
/// 未分组的在所有分组之后、不缩进。收起的分组只留标题。
pub(crate) fn nav_rows(
    list: &[UDictInfo],
    collapsed: &std::collections::HashSet<String>,
) -> Vec<UNavRow> {
    let mut names: Vec<&str> = list
        .iter()
        .map(|d| d.group.as_str())
        .filter(|g| !g.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut out = Vec::new();
    for name in names {
        let members: Vec<&UDictInfo> = list.iter().filter(|d| d.group == name).collect();
        out.push(UNavRow::Group {
            name: name.to_string(),
            count: members.len(),
        });
        if !collapsed.contains(group_fold_key(name).as_str()) {
            out.extend(members.into_iter().map(|d| UNavRow::Lib {
                d: d.clone(),
                indent: true,
            }));
        }
    }
    out.extend(
        list.iter()
            .filter(|d| d.group.is_empty())
            .map(|d| UNavRow::Lib {
                d: d.clone(),
                indent: false,
            }),
    );
    out
}

impl DictManagerState {
    /// 选中的库在这个分组里（收起时标题代它着色）。
    pub(crate) fn universal_group_holds_selection(&self, name: &str) -> bool {
        let Some(cur) = self.uni.current.get() else {
            return false;
        };
        self.uni
            .list
            .get()
            .iter()
            .any(|d| d.id == cur && d.group == name)
    }

    /// 分组里全部库启停：逐个写，失败即停（`universal_write` 已提示），最后重取列表。
    /// 已是目标状态的库跳过。返回是否全部成功。
    pub fn set_universal_group_enabled(&self, name: &str, enabled: bool) -> bool {
        let targets: Vec<UDictInfo> = self
            .uni
            .list
            .get()
            .into_iter()
            .filter(|d| d.group == name && d.enabled != enabled)
            .collect();
        let mut ok = true;
        for d in &targets {
            ok = self.universal_write(
                "universal.setEnabled",
                json!({ "id": d.id, "enabled": enabled }),
                "",
            );
            if !ok {
                break;
            }
        }
        if ok && !targets.is_empty() {
            self.notify_ok(&format!(
                "已{}「{name}」下 {} 个通用词库",
                if enabled { "启用" } else { "停用" },
                targets.len()
            ));
        }
        self.reload();
        ok
    }
}

/// 分页说明：「第 1–100 条，共 1234 条」。
fn page_text(offset: usize, total: usize) -> String {
    if total == 0 {
        return String::new();
    }
    let end = (offset + UNI_PAGE).min(total);
    format!("第 {}–{end} 条，共 {total} 条", offset + 1)
}

#[cfg(test)]
#[path = "universal_tests.rs"]
mod tests;
