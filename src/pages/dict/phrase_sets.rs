//! 短语集（命令短语域中栏的「短语集」分组）：列表、开关、删除、检查更新，以及协议 / 本地文件
//! 导入前的确认（含运行指令的提示）。界面见 `phrase_sets_view`。
//!
//! 条目由 core 合并进短语层，这里只管整个短语集，不做条目编辑。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use super::state::{DOMAIN_PHRASE, DictManagerState, DomainKind, PendingAction};
use super::universal::UOrigin;
use super::universal_market::{MarketPkg, UpdateView, origin_json};
use crate::dict_url_import::{
    download_dict, download_url, fetch_latest_version, has_update, meta_url,
};
use crate::net_task::NetTasks;
use crate::rpc;

/// 示例里单条文字最多显示的字符数。
const EXAMPLE_TEXT_MAX: usize = 30;

/// `phraseSets.list` 的一项。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PSetInfo {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub entries: u64,
    /// 含运行指令的条目数。
    pub effects: u64,
    pub file: String,
    pub origin: Option<UOrigin>,
    pub modified: bool,
}

impl PSetInfo {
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

/// `phraseSets.list` 的返回 → 列表（缺 `id` 的项丢弃）。
pub(crate) fn parse_list(v: &Value) -> Vec<PSetInfo> {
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
            Some(PSetInfo {
                label,
                enabled: it.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                entries: u64_of(it, "entries"),
                effects: u64_of(it, "effects"),
                file: str_of(it, "file"),
                origin,
                modified: it.get("modified").and_then(Value::as_bool).unwrap_or(false),
                id,
            })
        })
        .collect()
}

/// 来源短文案：「本地」或「市场 v版本」。
fn source_short(d: &PSetInfo) -> String {
    match d.market() {
        Some(o) if !o.version.is_empty() => format!("市场 v{}", o.version),
        Some(_) => "市场".to_string(),
        None => "本地".to_string(),
    }
}

/// 中栏副文字：来源 · 已修改 · N 条 · 含运行指令 M 条。
pub(crate) fn nav_subtitle(d: &PSetInfo) -> String {
    let mut s = source_short(d);
    if d.modified {
        s.push_str(" · 已修改");
    }
    s.push_str(&format!(" · {} 条", d.entries));
    if d.effects > 0 {
        s.push_str(&format!(" · 含运行指令 {} 条", d.effects));
    }
    s
}

/// 右栏信息卡里的来源一行。
pub(crate) fn origin_text(d: &PSetInfo) -> String {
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

/// 一个含运行指令的示例条目。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Example {
    pub code: String,
    pub text: String,
    pub functions: Vec<String>,
}

/// `phraseSets.preview` 的结果。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Preview {
    pub label: String,
    pub entries: u64,
    pub effects: u64,
    pub examples: Vec<Example>,
}

/// 预览返回 → [`Preview`]；0 条按失败处理。
pub(crate) fn parse_preview(v: &Value) -> Result<Preview, String> {
    let examples = v
        .get("examples")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|e| Example {
                    code: str_of(e, "code"),
                    text: str_of(e, "text"),
                    functions: e
                        .get("functions")
                        .and_then(Value::as_array)
                        .map(|f| {
                            f.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    let p = Preview {
        label: str_of(v, "label"),
        entries: u64_of(v, "entries"),
        effects: u64_of(v, "effects"),
        examples,
    };
    if p.entries == 0 {
        return Err("短语集里没有条目".to_string());
    }
    Ok(p)
}

fn clip(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if flat.chars().count() > EXAMPLE_TEXT_MAX {
        let head: String = flat.chars().take(EXAMPLE_TEXT_MAX).collect();
        format!("{head}…")
    } else {
        flat
    }
}

/// 确认框里的条数与运行指令说明（含示例）。
pub(crate) fn effects_text(p: &Preview) -> String {
    let mut s = format!("条数：{} 条\n含运行指令：{} 条", p.entries, p.effects);
    if p.effects > 0 {
        s.push_str("\n示例：");
        for e in &p.examples {
            s.push_str(&format!(
                "\n  {} → {}（{}）",
                e.code,
                clip(&e.text),
                e.functions.join("、")
            ));
        }
    }
    s
}

/// 含运行指令时的醒目提示；没有则空。
pub(crate) fn effects_warning(p: &Preview) -> String {
    if p.effects == 0 {
        String::new()
    } else {
        format!(
            "有 {} 条短语含运行指令：选中上屏时会执行操作（如打开程序、运行命令），请确认来源可信。",
            p.effects
        )
    }
}

/// `phraseSets.import` 的参数。`pkg` 为市场来源（带 id 与 origin），否则本地文件。
pub(crate) fn import_params(
    pkg: Option<&MarketPkg>,
    name: &str,
    content: &str,
    enable: bool,
) -> Value {
    let mut p = json!({ "name": name, "content": content, "enable": enable });
    if let Some(pkg) = pkg {
        p["id"] = json!(pkg.id);
        p["origin"] = origin_json(pkg);
    }
    p
}

/// `phraseSets.update` 的参数。
pub(crate) fn update_params(id: &str, pkg: &MarketPkg, content: &str) -> Value {
    json!({ "id": id, "content": content, "origin": origin_json(pkg) })
}

/// 已装的短语集里由这个市场条目装来的那个（只认市场来源）。
pub(crate) fn installed_of<'a>(list: &'a [PSetInfo], market_id: &str) -> Option<&'a PSetInfo> {
    list.iter()
        .find(|d| d.market().is_some_and(|o| o.market_id == market_id))
}

/// id 撞上的非市场来源短语集（本地导入的），装进来会覆盖它。
pub(crate) fn local_conflict<'a>(list: &'a [PSetInfo], id: &str) -> Option<&'a PSetInfo> {
    list.iter().find(|d| d.id == id && d.market().is_none())
}

/// 这次确认是哪一种。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PSetMode {
    File,
    Install(MarketPkg),
    /// 更新已装的短语集（id）。
    Update(String, MarketPkg),
}

#[derive(Clone, Debug)]
pub(crate) struct PendingPSet {
    pub content: String,
    pub mode: PSetMode,
}

/// 导入 / 安装 / 更新确认对话框的状态。
#[derive(Clone)]
pub struct PSetDialog {
    pub visible: Signal<bool>,
    pub title: Signal<String>,
    pub ok_label: Signal<String>,
    pub info: Signal<String>,
    pub warn: Signal<String>,
    /// 显示名：正文没有 `name` 时才可改（core 以正文为准）。
    pub name: Signal<String>,
    pub name_editable: Signal<bool>,
    pub enable: Signal<bool>,
    pub enable_label: Signal<String>,
    /// 更新已装的：不显示显示名与启用勾选。
    pub updating: Signal<bool>,
    pending: Rc<RefCell<Option<PendingPSet>>>,
}

impl PSetDialog {
    fn new() -> Self {
        Self {
            visible: signal(false),
            title: signal(String::new()),
            ok_label: signal(String::new()),
            info: signal(String::new()),
            warn: signal(String::new()),
            name: signal(String::new()),
            name_editable: signal(false),
            enable: signal(true),
            enable_label: signal(String::new()),
            updating: signal(false),
            pending: Rc::new(RefCell::new(None)),
        }
    }
}

/// 短语集的状态。
#[derive(Clone)]
pub struct PhraseSetState {
    pub list: Signal<Vec<PSetInfo>>,
    /// 选中的短语集；`Some` 时右栏显示它的信息卡而不是短语表。
    pub current: Signal<Option<String>>,
    pub card_epoch: Signal<Vec<u64>>,
    pub dialog: PSetDialog,
    pub(super) updates: Rc<RefCell<HashMap<String, UpdateView>>>,
    pub(super) net: Rc<RefCell<Option<Rc<NetTasks>>>>,
}

impl PhraseSetState {
    pub fn new() -> Self {
        Self {
            list: signal(Vec::new()),
            current: signal(None),
            card_epoch: signal(vec![0]),
            dialog: PSetDialog::new(),
            updates: Default::default(),
            net: Default::default(),
        }
    }
}

impl Default for PhraseSetState {
    fn default() -> Self {
        Self::new()
    }
}

fn version_text(v: &str) -> String {
    if v.is_empty() {
        "未知".to_string()
    } else {
        format!("v{v}")
    }
}

impl DictManagerState {
    pub(crate) fn set_pset_net(&self, net: Rc<NetTasks>) {
        *self.psets.net.borrow_mut() = Some(net);
    }

    /// 当前停在「命令短语」域。
    pub fn in_phrase_domain(&self) -> bool {
        self.domain_kind() == DomainKind::Phrase
    }

    /// 右栏正显示某个短语集。
    pub fn pset_open(&self) -> bool {
        self.in_phrase_domain() && self.psets.current.get().is_some()
    }

    pub fn selected_pset(&self) -> Option<PSetInfo> {
        let id = self.psets.current.get()?;
        self.psets.list.get().into_iter().find(|d| d.id == id)
    }

    pub(super) fn bump_pset_card(&self) {
        let e = self.psets.card_epoch.get().first().copied().unwrap_or(0);
        self.psets.card_epoch.set(vec![e + 1]);
    }

    pub(crate) fn pset_label(&self, id: &str) -> String {
        self.psets
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .map_or_else(|| id.to_string(), |d| d.label)
    }

    /// 重取列表（命令短语域的 [`Self::reload`] 调用）；有变化时重建中栏与信息卡。
    pub(crate) fn refresh_phrase_sets(&self) {
        let list = match rpc::call_core("phraseSets.list", &json!({})) {
            Ok(v) => parse_list(&v),
            Err(e) => {
                tracing::debug!("取短语集列表失败：{e}");
                Vec::new()
            }
        };
        let cur = self.psets.current.get();
        let next = cur.clone().filter(|id| list.iter().any(|d| &d.id == id));
        let changed = list != self.psets.list.get() || next != cur;
        self.psets.list.set(list);
        if next != cur {
            self.psets.current.set(next);
        }
        if changed {
            self.bump_nav_epoch();
            self.bump_pset_card();
        }
    }

    pub fn select_pset(&self, id: &str) {
        if self.psets.current.get().as_deref() == Some(id) {
            return;
        }
        self.cats.close();
        self.psets.current.set(Some(id.to_string()));
        self.bump_pset_card();
    }

    /// 选了别的节点或切了域：右栏回到短语表。
    pub(crate) fn clear_pset_selection(&self) {
        if self.psets.current.get().is_some() {
            self.psets.current.set(None);
            self.bump_pset_card();
        }
    }

    fn set_pset_update_view(&self, id: &str, v: Option<UpdateView>) {
        {
            let mut m = self.psets.updates.borrow_mut();
            match v {
                Some(v) => m.insert(id.to_string(), v),
                None => m.remove(id),
            };
        }
        self.bump_pset_card();
        self.bump_nav_epoch();
    }

    pub(crate) fn pset_update_view(&self, id: &str) -> Option<UpdateView> {
        self.psets.updates.borrow().get(id).cloned()
    }

    /// 开关。返回是否成功（中栏勾选框据此回滚）。
    pub fn set_pset_enabled(&self, id: &str, enabled: bool) -> bool {
        let label = self.pset_label(id);
        let ok = match rpc::call_core(
            "phraseSets.setEnabled",
            &json!({ "id": id, "enabled": enabled }),
        ) {
            Ok(_) => {
                self.notify_ok(&format!(
                    "{}「{label}」",
                    if enabled { "已启用" } else { "已停用" }
                ));
                true
            }
            Err(e) => {
                self.notify_err(&format!("操作失败：{e}"));
                false
            }
        };
        self.reload();
        ok
    }

    pub fn request_delete_pset(&self, id: &str) {
        let label = self.pset_label(id);
        *self.pending.borrow_mut() = Some(PendingAction::DeletePhraseSet(id.to_string()));
        self.confirm_msg
            .set(format!("确定删除短语集「{label}」？会删除文件，不能恢复。"));
        self.confirm_visible.set(true);
    }

    pub(crate) fn do_delete_pset(&self, id: &str) {
        let label = self.pset_label(id);
        match rpc::call_core("phraseSets.delete", &json!({ "id": id })) {
            Ok(_) => self.notify_ok(&format!("已删除短语集「{label}」")),
            Err(e) => self.notify_err(&format!("操作失败：{e}")),
        }
        self.reload();
    }

    fn preview_pset(&self, content: &str) -> Result<Preview, String> {
        rpc::call_core("phraseSets.preview", &json!({ "content": content }))
            .map_err(|e| e.to_string())
            .and_then(|v| parse_preview(&v))
    }

    /// 填确认框并弹出。`source` 是来源行；`label` 为空时显示名可改。
    fn open_pset_confirm(&self, mode: PSetMode, content: String, p: &Preview, source: &str) {
        let d = &self.psets.dialog;
        let mut warn: Vec<String> = Vec::new();
        match &mode {
            PSetMode::Update(id, pkg) => {
                let old = self.psets.list.get().into_iter().find(|x| &x.id == id);
                let from = old
                    .as_ref()
                    .and_then(|o| o.market().map(|m| m.version.clone()))
                    .unwrap_or_default();
                d.title.set("更新短语集".into());
                d.ok_label.set("更新".into());
                d.updating.set(true);
                d.name_editable.set(false);
                d.info.set(format!(
                    "{}：来源 {source}\n版本：{} → {}\n{}",
                    old.as_ref().map_or(id.as_str(), |o| o.label.as_str()),
                    version_text(&from),
                    version_text(&pkg.version),
                    effects_text(p)
                ));
                if old.is_some_and(|o| o.modified) {
                    warn.push("本地改过这个短语集，更新会覆盖你的修改。".into());
                }
            }
            PSetMode::Install(_) | PSetMode::File => {
                let (title, ok, en) = if matches!(mode, PSetMode::File) {
                    ("导入短语集", "导入", "导入后启用")
                } else {
                    ("安装短语集", "安装", "安装后启用")
                };
                d.title.set(title.into());
                d.ok_label.set(ok.into());
                d.enable_label.set(en.into());
                d.updating.set(false);
                d.enable.set(true);
                d.name_editable.set(p.label.is_empty());
                let name = if p.label.is_empty() {
                    match &mode {
                        PSetMode::Install(pkg) => Some(pkg.name.clone())
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| pkg.id.clone()),
                        _ => String::new(),
                    }
                } else {
                    p.label.clone()
                };
                d.name.set(name);
                let name_line = if p.label.is_empty() {
                    String::new()
                } else {
                    format!("名称：{}\n", p.label)
                };
                d.info
                    .set(format!("来源：{source}\n{name_line}{}", effects_text(p)));
            }
        }
        let w = effects_warning(p);
        if !w.is_empty() {
            warn.push(w);
        }
        d.warn.set(warn.join("\n"));
        *d.pending.borrow_mut() = Some(PendingPSet { content, mode });
        d.visible.set(true);
    }

    /// 协议下载完成：校验预览，切到命令短语域弹确认框（同 id 已装则是更新）。
    pub(crate) fn open_pset_install(&self, pkg: MarketPkg, content: String) {
        if pkg.id.trim().is_empty() {
            self.notify_err("链接缺少短语集 id，没有安装");
            return;
        }
        let p = match self.preview_pset(&content) {
            Ok(p) => p,
            Err(e) => {
                self.notify_err(&format!("短语集无法安装：{e}"));
                return;
            }
        };
        self.navigate_to(DOMAIN_PHRASE, None);
        self.reload();
        if let Some(l) = local_conflict(&self.psets.list.get(), &pkg.id) {
            self.notify_err(&format!(
                "已有同名的本地短语集「{}」，请先改名或删除",
                l.label
            ));
            return;
        }
        let (mode, source) = match installed_of(&self.psets.list.get(), &pkg.id) {
            Some(old) => (
                PSetMode::Update(old.id.clone(), pkg.clone()),
                format!("市场 · {}", pkg.id),
            ),
            None => (
                PSetMode::Install(pkg.clone()),
                format!("市场 · {} · {}", pkg.id, version_text(&pkg.version)),
            ),
        };
        self.open_pset_confirm(mode, content, &p, &source);
    }

    /// 「从文件导入短语集…」。
    pub fn pick_pset_file(&self, ctx: &mut EventCtx) {
        let state = self.clone();
        ctx.request_pick_file(
            PickDialog::new()
                .title("选择短语集文件")
                .filter("短语集（TOML）", &["toml"]),
            move |path| match path {
                Some(path) => state.open_pset_file(&path),
                None => crate::file_pick::report_failure(|m| state.notify_err(m)),
            },
        );
    }

    pub(crate) fn open_pset_file(&self, path: &Path) {
        let content =
            match crate::text_file::read_utf8_limited(path, crate::text_file::IMPORT_MAX_BYTES) {
                Ok(c) => c,
                Err(e) => {
                    self.notify_err(&e);
                    return;
                }
            };
        let p = match self.preview_pset(&content) {
            Ok(p) => p,
            Err(e) => {
                self.notify_err(&format!("短语集无法导入：{e}"));
                return;
            }
        };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.open_pset_confirm(
            PSetMode::File,
            content,
            &p,
            &format!("本地文件 · {file_name}"),
        );
        if p.label.is_empty() {
            self.psets
                .dialog
                .name
                .set(super::user_libs::name_from_file(path));
        }
    }

    pub fn pset_import_ready(&self) -> bool {
        let d = &self.psets.dialog;
        d.updating.get() || !d.name.get().trim().is_empty()
    }

    pub fn cancel_pset_import(&self) {
        *self.psets.dialog.pending.borrow_mut() = None;
        self.psets.dialog.visible.set(false);
    }

    /// 「安装 / 导入 / 更新」：成功关对话框并选中它；失败留着对话框。
    pub fn submit_pset_import(&self) {
        if !self.pset_import_ready() {
            return;
        }
        let Some(p) = self.psets.dialog.pending.borrow().clone() else {
            return;
        };
        let name = self.psets.dialog.name.get().trim().to_string();
        let enable = self.psets.dialog.enable.get();
        match &p.mode {
            PSetMode::Update(id, pkg) => {
                if self.run_pset_update(id, pkg, &p.content) {
                    self.cancel_pset_import();
                }
            }
            PSetMode::File | PSetMode::Install(_) => {
                let pkg = match &p.mode {
                    PSetMode::Install(pkg) => Some(pkg),
                    _ => None,
                };
                let params = import_params(pkg, &name, &p.content, enable);
                match rpc::call_core("phraseSets.import", &params) {
                    Ok(v) => {
                        let id = v.get("id").and_then(Value::as_str).unwrap_or(&name);
                        let n = u64_of(&v, "entries");
                        self.cancel_pset_import();
                        self.psets.current.set(Some(id.to_string()));
                        self.reload();
                        let label = self.pset_label(id);
                        self.notify_ok(&format!("已导入「{label}」{n} 条"));
                    }
                    Err(e) => self.notify_err(&format!("导入失败：{e}")),
                }
            }
        }
    }

    /// 写入更新。返回是否成功。
    fn run_pset_update(&self, id: &str, pkg: &MarketPkg, content: &str) -> bool {
        let label = self.pset_label(id);
        match rpc::call_core("phraseSets.update", &update_params(id, pkg, content)) {
            Ok(v) => {
                let n = u64_of(&v, "entries");
                self.set_pset_update_view(id, None);
                self.psets.current.set(Some(id.to_string()));
                self.reload();
                self.notify_ok(&format!("已更新「{label}」到 v{}，{n} 条", pkg.version));
                true
            }
            Err(e) => {
                self.notify_err(&format!("更新失败：{e}"));
                false
            }
        }
    }

    // ── 检查更新（仅市场来源）──

    pub fn check_pset_update(&self, id: &str) {
        let Some(o) = self
            .psets
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .and_then(|d| d.market().cloned())
        else {
            return;
        };
        let meta = match meta_url(&o.url, &o.market_id) {
            Ok(u) => u,
            Err(e) => {
                self.notify_err(&format!("检查更新失败：{e}"));
                return;
            }
        };
        let Some(net) = self.psets.net.borrow().clone() else {
            self.notify_err("检查更新失败：网络任务不可用");
            return;
        };
        self.set_pset_update_view(id, Some(UpdateView::Checking));
        let (m, id2) = (self.clone(), id.to_string());
        net.spawn(
            move |cancel| fetch_latest_version(&meta, cancel),
            move |r| {
                m.on_pset_update_checked(&id2, r.unwrap_or_else(|| Err("检查线程异常中断".into())))
            },
        );
    }

    pub(crate) fn on_pset_update_checked(&self, id: &str, res: Result<String, String>) {
        let Some(d) = self.psets.list.get().into_iter().find(|d| d.id == id) else {
            self.set_pset_update_view(id, None);
            return;
        };
        let installed = d.market().map(|o| o.version.clone()).unwrap_or_default();
        match res {
            Ok(v) if has_update(&installed, &v) => {
                self.notify_info(&format!("「{}」有新版本 v{v}", d.label));
                self.set_pset_update_view(id, Some(UpdateView::Available(v)));
            }
            Ok(_) => {
                self.notify_ok(&format!("「{}」已是最新版本", d.label));
                self.set_pset_update_view(id, Some(UpdateView::Latest));
            }
            Err(e) => {
                self.notify_err(&format!("检查更新失败：{e}"));
                self.set_pset_update_view(id, None);
            }
        }
    }

    /// 「更新」：后台下载新版本，回来后走带运行指令提示的更新确认框。
    pub fn download_pset_update(&self, id: &str) {
        let Some(UpdateView::Available(version)) = self.pset_update_view(id) else {
            return;
        };
        let Some(o) = self
            .psets
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .and_then(|d| d.market().cloned())
        else {
            return;
        };
        let url = match download_url(&o.url, &o.market_id) {
            Ok(u) => u,
            Err(e) => {
                self.notify_err(&format!("下载更新失败：{e}"));
                return;
            }
        };
        let Some(net) = self.psets.net.borrow().clone() else {
            self.notify_err("下载更新失败：网络任务不可用");
            return;
        };
        self.set_pset_update_view(id, Some(UpdateView::Downloading(version.clone())));
        let pkg = MarketPkg {
            id: o.market_id.clone(),
            version,
            url: url.clone(),
            name: String::new(),
        };
        let (m, id2) = (self.clone(), id.to_string());
        net.spawn(
            move |cancel| download_dict(&url, cancel),
            move |r| {
                m.on_pset_update_downloaded(
                    &id2,
                    pkg,
                    r.unwrap_or_else(|| Err("下载线程异常中断".into())),
                )
            },
        );
    }

    pub(crate) fn on_pset_update_downloaded(
        &self,
        id: &str,
        pkg: MarketPkg,
        res: Result<String, String>,
    ) {
        let offer = || Some(UpdateView::Available(pkg.version.clone()));
        let p = match res.and_then(|c| self.preview_pset(&c).map(|p| (c, p))) {
            Ok(x) => x,
            Err(e) => {
                self.notify_err(&format!("下载更新失败：{e}"));
                self.set_pset_update_view(id, offer());
                return;
            }
        };
        self.set_pset_update_view(id, offer());
        let (content, preview) = p;
        let source = format!("市场 · {}", pkg.id);
        self.open_pset_confirm(
            PSetMode::Update(id.to_string(), pkg),
            content,
            &preview,
            &source,
        );
    }
}

#[cfg(test)]
#[path = "phrase_sets_tests.rs"]
mod tests;
