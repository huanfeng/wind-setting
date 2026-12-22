//! 短语组（命令短语域中栏「系统短语」下的各组）：列表、开关、生效方案、恢复默认、删除、检查更新，
//! 以及协议 / 本地文件导入前的确认（含运行指令的提示）。界面见 `phrase_groups_view`。
//!
//! 选中某组时右栏是信息卡 + 系统短语表（按条目的 `group` 过滤），条目的单条操作走短语表。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use super::market_shared::{MarketPkg, UOrigin, UpdateView, off_after_toggle, origin_json};
use super::spec::LogicalTab;
use super::state::{DOMAIN_PHRASE, DictManagerState, DomainKind, PendingAction};
use crate::dict_url_import::{
    download_dict, download_url, fetch_latest_version, has_update, meta_url,
};
use crate::net_task::NetTasks;
use crate::rpc;

/// 示例里单条文字最多显示的字符数。
const EXAMPLE_TEXT_MAX: usize = 30;

/// `phraseGroups.list` 的一项。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PGroupInfo {
    pub id: String,
    pub label: String,
    /// 用户层（可删）；否则随包。
    pub user: bool,
    pub enabled: bool,
    pub off_schemas: Vec<String>,
    pub default_enabled: bool,
    pub default_off_schemas: Vec<String>,
    pub entries: u64,
    /// 含运行指令的条目数。
    pub effects: u64,
    pub file: String,
    pub origin: Option<UOrigin>,
    pub modified: bool,
    /// 用户层文件替代了同 id 的随包组。
    pub shadows_builtin: bool,
}

impl PGroupInfo {
    pub fn market(&self) -> Option<&UOrigin> {
        self.origin.as_ref().filter(|o| o.is_market())
    }

    /// 开关或生效方案与文件头默认不同（可「恢复默认」）。
    pub fn deviates(&self) -> bool {
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort();
            v
        };
        // 用户层组的开关是装的时候定的，恢复默认不动它
        (!self.user && self.enabled != self.default_enabled)
            || sorted(&self.off_schemas) != sorted(&self.default_off_schemas)
    }
}

fn strings_of(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn u64_of(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// `phraseGroups.list` 的返回 → 列表（缺 `id` 的项丢弃）。
pub(crate) fn parse_list(v: &Value) -> Vec<PGroupInfo> {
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
            let flag = |k: &str, d: bool| it.get(k).and_then(Value::as_bool).unwrap_or(d);
            Some(PGroupInfo {
                label,
                user: str_of(it, "layer") == "user",
                enabled: flag("enabled", true),
                off_schemas: strings_of(it, "offSchemas"),
                default_enabled: flag("defaultEnabled", true),
                default_off_schemas: strings_of(it, "defaultOffSchemas"),
                shadows_builtin: flag("shadowsBuiltin", false),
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

/// 中栏副文字：N 条 · 有更新 · 来源（市场 / 已替代随包）· 已修改 · 含运行指令 M 条。
/// 窄栏会截尾，要紧的放前面；随包 / 本地的不标来源。
pub(crate) fn nav_subtitle(d: &PGroupInfo, update: bool) -> String {
    let mut parts = vec![format!("{} 条", d.entries)];
    if update {
        parts.push("有更新".to_string());
    }
    match d.market() {
        Some(o) if !o.version.is_empty() => parts.push(format!("市场 v{}", o.version)),
        Some(_) => parts.push("市场".to_string()),
        None => {}
    }
    if d.shadows_builtin {
        parts.push("已替代随包".to_string());
    }
    if d.modified {
        parts.push("已修改".to_string());
    }
    if d.effects > 0 {
        parts.push(format!("含运行指令 {} 条", d.effects));
    }
    parts.join(" · ")
}

/// 右栏信息卡里的来源一行。
pub(crate) fn origin_text(d: &PGroupInfo) -> String {
    let mut s = match d.market() {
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
        None if d.user => "本地导入".to_string(),
        None => "随包".to_string(),
    };
    if d.shadows_builtin {
        s.push_str("，已替代随包版本（删除即恢复）");
    }
    s
}

/// 一个含运行指令的示例条目。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Example {
    pub code: String,
    pub text: String,
    pub functions: Vec<String>,
}

/// `phraseGroups.preview` 的结果。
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
        return Err("短语组里没有条目".to_string());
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

/// `phraseGroups.import` 的参数。`pkg` 为市场来源（带 id 与 origin），否则本地文件。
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

/// `phraseGroups.update` 的参数。
pub(crate) fn update_params(id: &str, pkg: &MarketPkg, content: &str) -> Value {
    json!({ "id": id, "content": content, "origin": origin_json(pkg) })
}

/// 已装的短语组里由这个市场条目装来的那个（只认市场来源）。
pub(crate) fn installed_of<'a>(list: &'a [PGroupInfo], market_id: &str) -> Option<&'a PGroupInfo> {
    list.iter()
        .find(|d| d.market().is_some_and(|o| o.market_id == market_id))
}

/// id 撞上的、不是这个市场条目装来的短语组：随包组可被市场版替代，其余（本地的）装不了。
pub(crate) fn id_clash<'a>(list: &'a [PGroupInfo], id: &str) -> Option<&'a PGroupInfo> {
    list.iter().find(|d| d.id == id)
}

/// 这次确认是哪一种。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PGroupMode {
    File,
    Install(MarketPkg),
    /// 安装并替代同 id 的随包组。
    InstallOver(MarketPkg),
    /// 更新已装的短语组（id）。
    Update(String, MarketPkg),
}

#[derive(Clone, Debug)]
pub(crate) struct PendingPGroup {
    pub content: String,
    pub mode: PGroupMode,
}

/// 导入 / 安装 / 更新确认对话框的状态。
#[derive(Clone)]
pub struct PGroupDialog {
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
    pending: Rc<RefCell<Option<PendingPGroup>>>,
}

impl PGroupDialog {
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

/// 短语组的状态。
#[derive(Clone)]
pub struct PhraseGroupState {
    pub list: Signal<Vec<PGroupInfo>>,
    /// 选中的短语组；`Some` 时右栏在系统短语表上方显示它的信息卡，表只列这一组的条目。
    pub current: Signal<Option<String>>,
    /// 设置对话框的内容版本：开关 / 方案勾选 / 更新状态变了就重建。
    pub card_epoch: Signal<Vec<u64>>,
    /// 「短语组设置」对话框（开关、生效方案、来源、恢复默认、删除）。
    pub settings_visible: Signal<bool>,
    pub settings_title: Signal<String>,
    pub dialog: PGroupDialog,
    pub(super) updates: Rc<RefCell<HashMap<String, UpdateView>>>,
    pub(super) net: Rc<RefCell<Option<Rc<NetTasks>>>>,
}

impl PhraseGroupState {
    pub fn new() -> Self {
        Self {
            list: signal(Vec::new()),
            current: signal(None),
            card_epoch: signal(vec![0]),
            settings_visible: signal(false),
            settings_title: signal(String::new()),
            dialog: PGroupDialog::new(),
            updates: Default::default(),
            net: Default::default(),
        }
    }
}

impl Default for PhraseGroupState {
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
    pub(crate) fn set_pgroup_net(&self, net: Rc<NetTasks>) {
        *self.pgroups.net.borrow_mut() = Some(net);
    }

    /// 当前停在「命令短语」域。
    pub fn in_phrase_domain(&self) -> bool {
        self.domain_kind() == DomainKind::Phrase
    }

    /// 右栏正显示某个短语组。
    pub fn pgroup_open(&self) -> bool {
        self.selected_pgroup_id().is_some()
    }

    /// 选中的短语组 id（只在命令短语域有意义）。
    pub fn selected_pgroup_id(&self) -> Option<String> {
        self.in_phrase_domain()
            .then(|| self.pgroups.current.get())
            .flatten()
    }

    pub fn selected_pgroup(&self) -> Option<PGroupInfo> {
        let id = self.pgroups.current.get()?;
        self.pgroups.list.get().into_iter().find(|d| d.id == id)
    }

    /// 打开当前短语组的设置对话框。
    pub fn open_pgroup_settings(&self) {
        let Some(d) = self.selected_pgroup() else {
            return;
        };
        self.pgroups
            .settings_title
            .set(format!("短语组设置 · {}", d.label));
        self.bump_pgroup_card();
        self.pgroups.settings_visible.set(true);
    }

    pub(super) fn bump_pgroup_card(&self) {
        let e = self.pgroups.card_epoch.get().first().copied().unwrap_or(0);
        self.pgroups.card_epoch.set(vec![e + 1]);
    }

    pub(crate) fn pgroup_label(&self, id: &str) -> String {
        self.pgroups
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .map_or_else(|| id.to_string(), |d| d.label)
    }

    /// 重取列表（命令短语域的 [`Self::reload`] 调用）；有变化时重建中栏与信息卡。
    pub(crate) fn refresh_phrase_groups(&self) {
        let list = match rpc::call_core("phraseGroups.list", &json!({})) {
            Ok(v) => parse_list(&v),
            Err(e) => {
                tracing::debug!("取短语组列表失败：{e}");
                Vec::new()
            }
        };
        let cur = self.pgroups.current.get();
        let next = cur.clone().filter(|id| list.iter().any(|d| &d.id == id));
        let changed = list != self.pgroups.list.get() || next != cur;
        self.pgroups.list.set(list);
        if next != cur {
            self.clear_selection();
            self.pgroups.current.set(next);
            self.refresh_pane_titles();
        }
        if changed {
            self.bump_nav_epoch();
            self.bump_pgroup_card();
        }
    }

    /// 选中一个短语组：表格停在系统短语并只列这一组的条目（条目已载入，客户端按 `group` 过滤）。
    pub fn select_pgroup(&self, id: &str) {
        if self.pgroups.current.get().as_deref() == Some(id) {
            return;
        }
        self.cats.close();
        // 先切子标签再写选中：子标签的重载在下一帧才跑，那时选中已在
        if let Some(i) = self
            .tabs_for_domain()
            .iter()
            .position(|t| *t == LogicalTab::PhraseSystem)
            && self.sub_tab.get() != i
        {
            self.sub_tab.set(i);
        }
        // 多选不跨组：别组勾着的行在过滤后看不见，批量会作用到它们
        self.clear_selection();
        self.pgroups.current.set(Some(id.to_string()));
        self.bump_pgroup_card();
        self.refresh_pane_titles();
        self.rebuild_list();
    }

    /// 选了别的节点或切了域：右栏回到全部系统短语。返回此前是否选着某组。
    pub(crate) fn clear_pgroup_selection(&self) -> bool {
        if self.pgroups.current.get().is_none() {
            return false;
        }
        self.clear_selection();
        self.pgroups.current.set(None);
        self.bump_pgroup_card();
        true
    }

    fn set_pgroup_update_view(&self, id: &str, v: Option<UpdateView>) {
        {
            let mut m = self.pgroups.updates.borrow_mut();
            match v {
                Some(v) => m.insert(id.to_string(), v),
                None => m.remove(id),
            };
        }
        self.bump_pgroup_card();
        self.bump_nav_epoch();
    }

    pub(crate) fn pgroup_update_view(&self, id: &str) -> Option<UpdateView> {
        self.pgroups.updates.borrow().get(id).cloned()
    }

    /// 开关。返回是否成功（中栏勾选框据此回滚）。
    pub fn set_pgroup_enabled(&self, id: &str, enabled: bool) -> bool {
        let label = self.pgroup_label(id);
        let ok = match rpc::call_core(
            "phraseGroups.setEnabled",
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

    /// 勾选 / 取消一个方案的生效。返回是否成功（勾选框据此回滚）。
    pub fn set_pgroup_scope(&self, id: &str, schema_id: &str, on: bool) -> bool {
        let Some(d) = self.pgroups.list.get().into_iter().find(|d| d.id == id) else {
            return false;
        };
        let off = off_after_toggle(&d.off_schemas, schema_id, on);
        let ok = match rpc::call_core(
            "phraseGroups.setScope",
            &json!({ "id": id, "offSchemas": off }),
        ) {
            Ok(_) => true,
            Err(e) => {
                self.notify_err(&format!("操作失败：{e}"));
                false
            }
        };
        self.reload();
        ok
    }

    /// 开关与生效方案回到文件头的默认。
    pub fn reset_pgroup(&self, id: &str) {
        let label = self.pgroup_label(id);
        match rpc::call_core("phraseGroups.reset", &json!({ "id": id })) {
            Ok(_) => self.notify_ok(&format!("「{label}」已恢复默认")),
            Err(e) => self.notify_err(&format!("操作失败：{e}")),
        }
        self.reload();
    }

    /// 删除前确认。只有用户层能删；遮蔽了随包组的，删后随包版本恢复。
    pub fn request_delete_pgroup(&self, id: &str) {
        let Some(d) = self.pgroups.list.get().into_iter().find(|d| d.id == id) else {
            return;
        };
        if !d.user {
            return;
        }
        *self.pending.borrow_mut() = Some(PendingAction::DeletePhraseGroup(id.to_string()));
        self.confirm_msg.set(if d.shadows_builtin {
            format!(
                "确定删除短语组「{}」？会删除文件，不能恢复；随包版本会恢复生效。",
                d.label
            )
        } else {
            format!("确定删除短语组「{}」？会删除文件，不能恢复。", d.label)
        });
        self.confirm_visible.set(true);
    }

    pub(crate) fn do_delete_pgroup(&self, id: &str) {
        let label = self.pgroup_label(id);
        match rpc::call_core("phraseGroups.delete", &json!({ "id": id })) {
            Ok(_) => self.notify_ok(&format!("已删除短语组「{label}」")),
            Err(e) => self.notify_err(&format!("操作失败：{e}")),
        }
        self.reload();
    }

    fn preview_pgroup(&self, content: &str) -> Result<Preview, String> {
        rpc::call_core("phraseGroups.preview", &json!({ "content": content }))
            .map_err(|e| e.to_string())
            .and_then(|v| parse_preview(&v))
    }

    /// 填确认框并弹出。`source` 是来源行；`label` 为空时显示名可改。
    fn open_pgroup_confirm(&self, mode: PGroupMode, content: String, p: &Preview, source: &str) {
        let d = &self.pgroups.dialog;
        let mut warn: Vec<String> = Vec::new();
        match &mode {
            PGroupMode::Update(id, pkg) => {
                let old = self.pgroups.list.get().into_iter().find(|x| &x.id == id);
                let from = old
                    .as_ref()
                    .and_then(|o| o.market().map(|m| m.version.clone()))
                    .unwrap_or_default();
                d.title.set("更新短语组".into());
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
                    warn.push("本地改过这个短语组，更新会覆盖你的修改。".into());
                }
            }
            PGroupMode::Install(_) | PGroupMode::InstallOver(_) | PGroupMode::File => {
                let (title, ok, en) = if matches!(mode, PGroupMode::File) {
                    ("导入短语组", "导入", "导入后启用")
                } else {
                    ("安装短语组", "安装", "安装后启用")
                };
                d.title.set(title.into());
                d.ok_label.set(ok.into());
                d.enable_label.set(en.into());
                d.updating.set(false);
                d.enable.set(true);
                d.name_editable.set(p.label.is_empty());
                let name = if p.label.is_empty() {
                    match &mode {
                        PGroupMode::Install(pkg) | PGroupMode::InstallOver(pkg) => {
                            Some(pkg.name.clone())
                                .filter(|n| !n.is_empty())
                                .unwrap_or_else(|| pkg.id.clone())
                        }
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
                if let PGroupMode::InstallOver(pkg) = &mode {
                    let old = self.pgroup_label(&pkg.id);
                    warn.push(format!(
                        "将以市场版替代随包的「{old}」；之后删除市场版即恢复随包版本。"
                    ));
                }
            }
        }
        let w = effects_warning(p);
        if !w.is_empty() {
            warn.push(w);
        }
        d.warn.set(warn.join("\n"));
        *d.pending.borrow_mut() = Some(PendingPGroup { content, mode });
        d.visible.set(true);
    }

    /// 协议下载完成：校验预览，切到命令短语域弹确认框（同 id 已装则是更新）。
    pub(crate) fn open_pgroup_install(&self, pkg: MarketPkg, content: String) {
        if pkg.id.trim().is_empty() {
            self.notify_err("链接缺少短语组 id，没有安装");
            return;
        }
        let p = match self.preview_pgroup(&content) {
            Ok(p) => p,
            Err(e) => {
                self.notify_err(&format!("短语组无法安装：{e}"));
                return;
            }
        };
        self.navigate_to(DOMAIN_PHRASE, None);
        self.reload();
        let list = self.pgroups.list.get();
        let new_source = format!("市场 · {} · {}", pkg.id, version_text(&pkg.version));
        let (mode, source) = match (installed_of(&list, &pkg.id), id_clash(&list, &pkg.id)) {
            (Some(old), _) => (
                PGroupMode::Update(old.id.clone(), pkg.clone()),
                format!("市场 · {}", pkg.id),
            ),
            (None, Some(c)) if !c.user => (PGroupMode::InstallOver(pkg.clone()), new_source),
            (None, Some(c)) => {
                self.notify_err(&format!(
                    "已有同名的本地短语组「{}」，请先改名或删除",
                    c.label
                ));
                return;
            }
            (None, None) => (PGroupMode::Install(pkg.clone()), new_source),
        };
        self.open_pgroup_confirm(mode, content, &p, &source);
    }

    /// 「从文件导入短语组…」。
    pub fn pick_pgroup_file(&self, ctx: &mut EventCtx) {
        let state = self.clone();
        ctx.request_pick_file(
            PickDialog::new()
                .title("选择短语组文件")
                .filter("短语组（TOML）", &["toml"]),
            move |path| match path {
                Some(path) => state.open_pgroup_file(&path),
                None => crate::file_pick::report_failure(|m| state.notify_err(m)),
            },
        );
    }

    pub(crate) fn open_pgroup_file(&self, path: &Path) {
        let content =
            match crate::text_file::read_utf8_limited(path, crate::text_file::IMPORT_MAX_BYTES) {
                Ok(c) => c,
                Err(e) => {
                    self.notify_err(&e);
                    return;
                }
            };
        let p = match self.preview_pgroup(&content) {
            Ok(p) => p,
            Err(e) => {
                self.notify_err(&format!("短语组无法导入：{e}"));
                return;
            }
        };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.open_pgroup_confirm(
            PGroupMode::File,
            content,
            &p,
            &format!("本地文件 · {file_name}"),
        );
        if p.label.is_empty() {
            self.pgroups
                .dialog
                .name
                .set(super::user_libs::name_from_file(path));
        }
    }

    pub fn pgroup_import_ready(&self) -> bool {
        let d = &self.pgroups.dialog;
        d.updating.get() || !d.name.get().trim().is_empty()
    }

    pub fn cancel_pgroup_import(&self) {
        *self.pgroups.dialog.pending.borrow_mut() = None;
        self.pgroups.dialog.visible.set(false);
    }

    /// 「安装 / 导入 / 更新」：成功关对话框并选中它；失败留着对话框。
    pub fn submit_pgroup_import(&self) {
        if !self.pgroup_import_ready() {
            return;
        }
        let Some(p) = self.pgroups.dialog.pending.borrow().clone() else {
            return;
        };
        let name = self.pgroups.dialog.name.get().trim().to_string();
        let enable = self.pgroups.dialog.enable.get();
        match &p.mode {
            PGroupMode::Update(id, pkg) => {
                if self.run_pgroup_update(id, pkg, &p.content) {
                    self.cancel_pgroup_import();
                }
            }
            PGroupMode::File | PGroupMode::Install(_) | PGroupMode::InstallOver(_) => {
                let pkg = match &p.mode {
                    PGroupMode::Install(pkg) | PGroupMode::InstallOver(pkg) => Some(pkg),
                    _ => None,
                };
                let params = import_params(pkg, &name, &p.content, enable);
                match rpc::call_core("phraseGroups.import", &params) {
                    Ok(v) => {
                        let id = v.get("id").and_then(Value::as_str).unwrap_or(&name);
                        let n = u64_of(&v, "entries");
                        self.cancel_pgroup_import();
                        self.reload();
                        self.select_pgroup(id);
                        let label = self.pgroup_label(id);
                        self.notify_ok(&format!("已导入「{label}」{n} 条"));
                    }
                    Err(e) => self.notify_err(&format!("导入失败：{e}")),
                }
            }
        }
    }

    /// 写入更新。返回是否成功。
    fn run_pgroup_update(&self, id: &str, pkg: &MarketPkg, content: &str) -> bool {
        let label = self.pgroup_label(id);
        match rpc::call_core("phraseGroups.update", &update_params(id, pkg, content)) {
            Ok(v) => {
                let n = u64_of(&v, "entries");
                self.set_pgroup_update_view(id, None);
                self.reload();
                self.select_pgroup(id);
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

    pub fn check_pgroup_update(&self, id: &str) {
        let Some(o) = self
            .pgroups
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
        let Some(net) = self.pgroups.net.borrow().clone() else {
            self.notify_err("检查更新失败：网络任务不可用");
            return;
        };
        self.set_pgroup_update_view(id, Some(UpdateView::Checking));
        let (m, id2) = (self.clone(), id.to_string());
        net.spawn(
            move |cancel| fetch_latest_version(&meta, cancel),
            move |r| {
                m.on_pgroup_update_checked(
                    &id2,
                    r.unwrap_or_else(|| Err("检查线程异常中断".into())),
                )
            },
        );
    }

    pub(crate) fn on_pgroup_update_checked(&self, id: &str, res: Result<String, String>) {
        let Some(d) = self.pgroups.list.get().into_iter().find(|d| d.id == id) else {
            self.set_pgroup_update_view(id, None);
            return;
        };
        let installed = d.market().map(|o| o.version.clone()).unwrap_or_default();
        match res {
            Ok(v) if has_update(&installed, &v) => {
                self.notify_info(&format!("「{}」有新版本 v{v}", d.label));
                self.set_pgroup_update_view(id, Some(UpdateView::Available(v)));
            }
            Ok(_) => {
                self.notify_ok(&format!("「{}」已是最新版本", d.label));
                self.set_pgroup_update_view(id, Some(UpdateView::Latest));
            }
            Err(e) => {
                self.notify_err(&format!("检查更新失败：{e}"));
                self.set_pgroup_update_view(id, None);
            }
        }
    }

    /// 「更新」：后台下载新版本，回来后走带运行指令提示的更新确认框。
    pub fn download_pgroup_update(&self, id: &str) {
        let Some(UpdateView::Available(version)) = self.pgroup_update_view(id) else {
            return;
        };
        let Some(o) = self
            .pgroups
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
        let Some(net) = self.pgroups.net.borrow().clone() else {
            self.notify_err("下载更新失败：网络任务不可用");
            return;
        };
        self.set_pgroup_update_view(id, Some(UpdateView::Downloading(version.clone())));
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
                m.on_pgroup_update_downloaded(
                    &id2,
                    pkg,
                    r.unwrap_or_else(|| Err("下载线程异常中断".into())),
                )
            },
        );
    }

    pub(crate) fn on_pgroup_update_downloaded(
        &self,
        id: &str,
        pkg: MarketPkg,
        res: Result<String, String>,
    ) {
        let offer = || Some(UpdateView::Available(pkg.version.clone()));
        let p = match res.and_then(|c| self.preview_pgroup(&c).map(|p| (c, p))) {
            Ok(x) => x,
            Err(e) => {
                self.notify_err(&format!("下载更新失败：{e}"));
                self.set_pgroup_update_view(id, offer());
                return;
            }
        };
        self.set_pgroup_update_view(id, offer());
        let (content, preview) = p;
        let source = format!("市场 · {}", pkg.id);
        self.open_pgroup_confirm(
            PGroupMode::Update(id.to_string(), pkg),
            content,
            &preview,
            &source,
        );
    }
}

#[cfg(test)]
#[path = "phrase_groups_tests.rs"]
mod tests;
