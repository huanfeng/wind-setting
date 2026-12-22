//! 用户短语分库（命令短语域中栏「用户短语」下的「默认」与各分库）：列表、开关、生效方案、新建 /
//! 改名 / 删除，以及「分库设置」对话框。文件与登记在 core（`phraseLibs.*`）。
//!
//! 「默认」就是原来的主用户短语（`phrase.*`）；选中某个分库时当前类别是 `WordCategory::PhraseLib`，
//! 列表与增删改走 `phraseLibs.*`，分库名由 `scoped_params` 带上。分库的开关与「不生效的方案」
//! 同系统短语组一样按方案关闭。

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Value, json};
use windui::prelude::*;

use super::market_shared::off_after_toggle;
use super::phrase_groups_view::scope_checks;
use super::spec::LogicalTab;
use super::state::{DictManagerState, PendingAction};
use super::user_libs::{UserLib, validate_name};
use crate::rpc;

/// 中栏里「用户短语」下「默认」那一行显示的名字。
pub const DEFAULT_LABEL: &str = "默认";

/// 短语分库的「编辑文件」参数。
pub(crate) fn plib_edit_target(name: &str) -> Value {
    json!({ "kind": "phrase_lib", "name": name })
}

/// `phraseLibs.list` 的一项。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PLibInfo {
    pub name: String,
    pub enabled: bool,
    pub off_schemas: Vec<String>,
    pub entries: u64,
    pub file: String,
    /// 文件解析失败（core 把它隔离了，不往里写）。
    pub broken: bool,
}

pub(crate) fn parse_plibs(v: &Value) -> Vec<PLibInfo> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|it| {
            Some(PLibInfo {
                name: it.get("name")?.as_str()?.to_string(),
                enabled: it.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                off_schemas: it
                    .get("offSchemas")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                entries: it.get("entries").and_then(Value::as_u64).unwrap_or(0),
                file: it
                    .get("file")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                broken: it.get("broken").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

#[derive(Clone, Debug)]
enum Prompt {
    Create,
    Rename(String),
}

/// 短语分库的状态。
#[derive(Clone)]
pub struct PhraseLibsState {
    pub list: Signal<Vec<PLibInfo>>,
    /// 选中的分库；`None` = 默认（主用户短语）。
    pub current: Signal<Option<String>>,
    /// 「默认」的条数（中栏显示）。
    pub main_count: Signal<Option<u64>>,
    /// 「默认」库的开关与不生效的方案（`phraseLibs.defaults`）。
    pub default_scope: Signal<(bool, Vec<String>)>,
    prompt: Rc<RefCell<Option<Prompt>>>,
    pub prompt_visible: Signal<bool>,
    pub prompt_title: Signal<String>,
    pub name: Signal<String>,
    pub name_error: Signal<String>,
    pub settings_visible: Signal<bool>,
    pub settings_title: Signal<String>,
    pub card_epoch: Signal<Vec<u64>>,
}

impl PhraseLibsState {
    pub fn new() -> Self {
        Self {
            list: signal(Vec::new()),
            current: signal(None),
            main_count: signal(None),
            default_scope: signal((true, Vec::new())),
            prompt: Rc::new(RefCell::new(None)),
            prompt_visible: signal(false),
            prompt_title: signal(String::new()),
            name: signal(String::new()),
            name_error: signal(String::new()),
            settings_visible: signal(false),
            settings_title: signal(String::new()),
            card_epoch: signal(vec![0]),
        }
    }
}

impl Default for PhraseLibsState {
    fn default() -> Self {
        Self::new()
    }
}

impl DictManagerState {
    /// 当前选中的短语分库：只在命令短语域的「用户短语」子标签上有；`None` = 默认。
    pub(crate) fn selected_plib(&self) -> Option<String> {
        if !self.in_phrase_domain()
            || self.pgroups.current.get().is_some()
            || self.current_tab() != LogicalTab::PhraseUser
        {
            return None;
        }
        self.plibs.current.get()
    }

    /// 「用户短语」子标签的下标（「默认」节点用；没有这个子标签时给 0）。
    pub(crate) fn phrase_user_tab_index(&self) -> usize {
        self.tabs_for_domain()
            .iter()
            .position(|t| *t == LogicalTab::PhraseUser)
            .unwrap_or(0)
    }

    /// 「用户短语」子标签（没选着系统短语组）：「默认」与各分库的设置都在这里。
    pub fn plib_pane_active(&self) -> bool {
        self.in_phrase_domain()
            && self.pgroups.current.get().is_none()
            && self.current_tab() == LogicalTab::PhraseUser
    }

    /// 分库 `name` 的概要；空串 = 「默认」库（主用户短语）。
    pub fn plib_info(&self, name: &str) -> Option<PLibInfo> {
        if name.is_empty() {
            let (enabled, off_schemas) = self.plibs.default_scope.get();
            return Some(PLibInfo {
                name: String::new(),
                enabled,
                off_schemas,
                entries: self.plibs.main_count.get().unwrap_or(0),
                file: "phrases.dict.yaml".into(),
                broken: false,
            });
        }
        self.plibs.list.get().into_iter().find(|l| l.name == name)
    }

    /// 选中的库（含「默认」）的概要。
    pub fn selected_plib_info(&self) -> Option<PLibInfo> {
        if !self.plib_pane_active() {
            return None;
        }
        self.plib_info(&self.selected_plib().unwrap_or_default())
    }

    fn bump_plib_card(&self) {
        let e = self.plibs.card_epoch.get().first().copied().unwrap_or(0);
        self.plibs.card_epoch.set(vec![e + 1]);
    }

    /// 重取分库列表与「默认」的条数（命令短语域的 [`Self::reload`] 调用）；有变化时重建中栏与设置卡。
    pub(crate) fn refresh_phrase_libs(&self) {
        let list = match rpc::call_core("phraseLibs.list", &json!({})) {
            Ok(v) => parse_plibs(&v),
            Err(e) => {
                tracing::debug!("取用户短语分库列表失败：{e}");
                Vec::new()
            }
        };
        let main = rpc::call_core("phrase.listUser", &json!({ "offset": 0, "limit": 1 }))
            .ok()
            .and_then(|v| v.get("total").and_then(Value::as_u64));
        let dflt = rpc::call_core("phraseLibs.defaults", &json!({}))
            .ok()
            .map(|v| {
                (
                    v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    v.get("offSchemas")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|s| s.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                )
            })
            .unwrap_or((true, Vec::new()));
        let cur = self.plibs.current.get();
        let next = cur.clone().filter(|n| list.iter().any(|l| &l.name == n));
        let changed = list != self.plibs.list.get()
            || next != cur
            || main != self.plibs.main_count.get()
            || dflt != self.plibs.default_scope.get();
        self.plibs.list.set(list);
        self.plibs.default_scope.set(dflt);
        self.plibs.main_count.set(main);
        if next != cur {
            self.clear_selection();
            self.plibs.current.set(next);
            self.refresh_pane_titles();
        }
        if changed {
            self.bump_nav_epoch();
            self.bump_plib_card();
        }
    }

    /// 选中「默认」（`None`）或某个分库：切到「用户短语」子标签并重载。
    pub fn select_plib(&self, want: Option<String>) {
        self.cats.close();
        self.clear_pgroup_selection();
        let tab = self
            .tabs_for_domain()
            .iter()
            .position(|t| *t == LogicalTab::PhraseUser);
        let switching = tab.is_some_and(|i| self.sub_tab.get() != i);
        if self.plibs.current.get() != want {
            // 多选不跨库
            self.clear_selection();
            self.plibs.current.set(want);
            self.bump_plib_card();
        }
        match tab {
            Some(i) if switching => self.sub_tab.set(i),
            _ => {
                self.reset_table_view();
                self.reload();
            }
        }
    }

    /// 选了别的节点或切了域：丢掉分库选中（回到「默认」）。返回此前是否选着某个分库。
    pub(crate) fn clear_plib_selection(&self) -> bool {
        if self.plibs.current.get().is_none() {
            return false;
        }
        self.clear_selection();
        self.plibs.current.set(None);
        self.bump_plib_card();
        true
    }

    // ── 开关与范围 ───────────────────────────────────────

    pub fn set_plib_enabled(&self, name: &str, enabled: bool) -> bool {
        self.plib_write(
            "phraseLibs.setEnabled",
            json!({ "name": name, "enabled": enabled }),
            if enabled { "已启用" } else { "已停用" },
        )
    }

    pub fn set_plib_scope(&self, name: &str, schema_id: &str, on: bool) -> bool {
        let Some(l) = self.plib_info(name) else {
            return false;
        };
        let off = off_after_toggle(&l.off_schemas, schema_id, on);
        self.plib_write(
            "phraseLibs.setScope",
            json!({ "name": name, "offSchemas": off }),
            "",
        )
    }

    fn plib_write(&self, method: &str, params: Value, ok_msg: &str) -> bool {
        match rpc::call_core(method, &params) {
            Ok(_) => {
                self.reload();
                if !ok_msg.is_empty() {
                    self.notify_ok(ok_msg);
                }
                true
            }
            Err(e) => {
                self.notify_err(&format!("操作失败：{e}"));
                self.reload();
                false
            }
        }
    }

    // ── 新建 / 改名 / 删除 ────────────────────────────────

    pub fn open_new_plib(&self) {
        *self.plibs.prompt.borrow_mut() = Some(Prompt::Create);
        self.plibs.prompt_title.set("新建短语分库".into());
        self.plibs.name.set(String::new());
        self.plibs.name_error.set(String::new());
        self.plibs.prompt_visible.set(true);
    }

    pub fn open_rename_plib(&self, name: &str) {
        *self.plibs.prompt.borrow_mut() = Some(Prompt::Rename(name.to_string()));
        self.plibs.prompt_title.set("重命名短语分库".into());
        self.plibs.name.set(name.to_string());
        self.plibs.name_error.set(String::new());
        self.plibs.prompt_visible.set(true);
    }

    pub fn cancel_plib_prompt(&self) {
        *self.plibs.prompt.borrow_mut() = None;
        self.plibs.prompt_visible.set(false);
    }

    /// 「确定」：新建或改名。失败留着对话框，错误显示在名字下面。
    pub fn submit_plib_prompt(&self) {
        let name = self.plibs.name.get().trim().to_string();
        let Some(prompt) = self.plibs.prompt.borrow().clone() else {
            return;
        };
        let renaming = match &prompt {
            Prompt::Rename(old) => Some(old.as_str()),
            Prompt::Create => None,
        };
        let existing: Vec<UserLib> = self
            .plibs
            .list
            .get()
            .iter()
            .map(|l| UserLib {
                name: l.name.clone(),
                label: l.name.clone(),
                enabled: l.enabled,
                entries: l.entries,
                file: l.file.clone(),
                issues: Vec::new(),
            })
            .collect();
        if let Err(e) = validate_name(&name, &existing, renaming) {
            self.plibs.name_error.set(e.replace("分库", "短语分库"));
            return;
        }
        let (method, params, msg) = match &prompt {
            Prompt::Create => (
                "phraseLibs.create",
                json!({ "name": name }),
                format!("已新建短语分库「{name}」"),
            ),
            Prompt::Rename(old) => (
                "phraseLibs.rename",
                json!({ "name": old, "newName": name }),
                format!("已改名为「{name}」"),
            ),
        };
        match rpc::call_core(method, &params) {
            Ok(_) => {
                self.cancel_plib_prompt();
                self.notify_ok(&msg);
                if let Prompt::Rename(old) = &prompt
                    && self.plibs.current.get().as_deref() == Some(old.as_str())
                {
                    self.plibs.current.set(Some(name.clone()));
                }
                self.refresh_phrase_libs();
                if matches!(prompt, Prompt::Create) {
                    self.select_plib(Some(name));
                } else {
                    self.reload();
                }
            }
            Err(e) => self.plibs.name_error.set(e),
        }
    }

    pub fn request_delete_plib(&self, name: &str) {
        *self.pending.borrow_mut() = Some(PendingAction::DeletePhraseLib(name.into()));
        self.confirm_msg.set(format!(
            "确定删除短语分库「{name}」？会删除文件及其中全部短语，不能恢复。"
        ));
        self.confirm_visible.set(true);
    }

    pub(crate) fn do_delete_plib(&self, name: &str) {
        match rpc::call_core("phraseLibs.delete", &json!({ "name": name })) {
            Ok(_) => {
                self.notify_ok(&format!("已删除短语分库「{name}」"));
                if self.plibs.current.get().as_deref() == Some(name) {
                    self.clear_plib_selection();
                }
                self.plibs.settings_visible.set(false);
            }
            Err(e) => self.notify_err(&format!("删除失败：{e}")),
        }
        self.reset_table_view();
        self.reload();
    }

    /// 「编辑文件」：用外部编辑器改一个分库的文件（同一套编辑会话）。
    pub fn edit_plib_file(&self, name: &str) {
        self.begin_and_open(&plib_edit_target(name));
    }

    /// 「打开分库目录」。
    pub fn open_plibs_dir(&self) {
        let path = match rpc::call_core("data.locate", &json!({ "path": "phrases" })) {
            Ok(v) => v
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            Err(e) => {
                self.notify_err(&format!("找不到分库目录：{e}"));
                return;
            }
        };
        if let Err(e) = super::file_edit::open_path(&path) {
            self.notify_err(&format!("没能打开文件夹（{e}），目录在 {path}"));
        }
    }

    pub fn open_plib_settings(&self) {
        let Some(l) = self.selected_plib_info() else {
            return;
        };
        let shown = if l.name.is_empty() {
            DEFAULT_LABEL
        } else {
            &l.name
        };
        self.plibs
            .settings_title
            .set(format!("短语库设置 · {shown}"));
        self.bump_plib_card();
        self.plibs.settings_visible.set(true);
    }

    // ── 菜单 ─────────────────────────────────────────────

    /// 「默认」的右键菜单：设置、开关，再接新建分库。
    pub fn plib_default_menu_items(&self) -> Vec<MenuItem> {
        let (m_set, m_on) = (self.clone(), self.clone());
        let on = self.plibs.default_scope.get().0;
        let mut items = vec![
            MenuItem::run("设置…", move |_| m_set.open_plib_settings(), false),
            MenuItem::run(
                if on { "停用" } else { "启用" },
                move |_| {
                    m_on.set_plib_enabled("", !on);
                },
                false,
            ),
            MenuItem::separator(),
        ];
        items.extend(self.plib_group_menu_items());
        items
    }

    /// 「用户短语」标题的右键菜单。
    pub fn plib_group_menu_items(&self) -> Vec<MenuItem> {
        let m = self.clone();
        vec![MenuItem::run(
            "新建短语分库…",
            move |_| m.open_new_plib(),
            false,
        )]
    }

    /// 一个分库的右键菜单（调用前已选中它）。
    pub fn plib_menu_items(&self, name: &str) -> Vec<MenuItem> {
        let Some(l) = self.plibs.list.get().into_iter().find(|l| l.name == name) else {
            return Vec::new();
        };
        let (m_set, m_on, m_re, m_del) = (self.clone(), self.clone(), self.clone(), self.clone());
        let (n_on, n_re, n_del) = (l.name.clone(), l.name.clone(), l.name.clone());
        let (m_edit, n_edit, m_dir) = (self.clone(), l.name.clone(), self.clone());
        let next = !l.enabled;
        let mut items = vec![
            MenuItem::run("设置…", move |_| m_set.open_plib_settings(), false),
            MenuItem::run(
                if l.enabled { "停用" } else { "启用" },
                move |_| {
                    m_on.set_plib_enabled(&n_on, next);
                },
                false,
            ),
            MenuItem::run("编辑文件", move |_| m_edit.edit_plib_file(&n_edit), false),
            MenuItem::run("重命名…", move |_| m_re.open_rename_plib(&n_re), false),
            MenuItem::run("打开分库目录", move |_| m_dir.open_plibs_dir(), false),
            MenuItem::separator(),
            MenuItem::run("删除…", move |_| m_del.request_delete_plib(&n_del), false).danger(),
            MenuItem::separator(),
        ];
        items.extend(self.plib_group_menu_items());
        items
    }
}

/// 分库设置对话框里生效方案的勾选行（与系统短语组同一份换算）。
pub(crate) fn plib_scope_checks(
    schemas: &[crate::state::SchemaInfo],
    l: &PLibInfo,
) -> Vec<super::phrase_groups_view::ScopeCheck> {
    scope_checks(schemas, &l.off_schemas)
}

#[cfg(test)]
#[path = "phrase_libs_tests.rs"]
mod tests;
