//! 「候选补充」：Emoji/OpenCC 词表。用户词表可编辑，系统词表只读，都能单独开关。
//! 最少字数等全局设置统一在「输入 → Emoji/OpenCC」调整。
//! 表的内容由核心解析并保存。编辑时固定表名及版本，避免刷新后覆盖别处的修改。
//! 这里管理词表选择和加载。词条操作、预览规则、编辑历史与界面分别放在子模块中。

mod editor;
mod history;
mod import_text;
mod palette;
mod picker;
mod preview;
pub(super) mod tables;
mod view;

#[cfg(test)]
mod tests;

use super::reactive::reactive_effect;
use super::state::DictManagerState;
use super::widgets::{bool_of, str_of, u64_of};
use crate::rpc::call_core;
use history::SymbolHistory;
use preview::DisplayMode;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
use windui::core::EventCtx;
use windui::prelude::*;

pub(crate) use view::build_dialog;
pub(super) use view::{build_tables, symbol_label};

/// 一张词表（`emoji.tables` 的一项）。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TableInfo {
    pub id: String,
    pub label: String,
    pub description: String,
    /// 用户词表：可编辑、导出、删除。
    pub editable: bool,
    /// 随总开关生效，不能单独开关。
    pub fixed: bool,
    pub enabled: bool,
    pub count: u64,
    pub broken: bool,
}

fn tables_of(v: &Value) -> Vec<TableInfo> {
    v["tables"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| TableInfo {
            id: str_of(t, "id"),
            label: str_of(t, "label"),
            description: str_of(t, "description"),
            editable: bool_of(t, "editable", false),
            fixed: bool_of(t, "fixed", false),
            enabled: bool_of(t, "enabled", false),
            count: u64_of(t, "count"),
            broken: bool_of(t, "broken", false),
        })
        .filter(|t| !t.id.is_empty())
        .collect()
}

/// 打开设置窗的 Emoji/OpenCC 设置；建词库窗时注入。
pub(super) type OpenSettings = Rc<RefCell<Option<OpenFn>>>;
type OpenFn = Rc<dyn Fn(&mut EventCtx)>;

#[derive(Clone, Copy)]
pub(super) struct EmojiUi {
    picker: picker::Picker,
    files: tables::TableDialog,
    module_on: Signal<bool>,
    readonly: Signal<bool>,
    tables: Signal<Vec<TableInfo>>,
    selected: Signal<String>,
    revision: Signal<String>,
    visible: Signal<bool>,
    title: Signal<String>,
    draft_id: Signal<String>,
    draft_revision: Signal<String>,
    original: Signal<String>,
    word: Signal<String>,
    input: Signal<String>,
    symbols: Signal<Vec<String>>,
    base_symbols: Signal<Vec<String>>,
    history: SymbolHistory,
    hint: Signal<String>,
    preview: Signal<String>,
    feedback: Signal<String>,
    enabled: Signal<bool>,
    min_chars: Signal<usize>,
    limit: Signal<usize>,
    mode: Signal<DisplayMode>,
}

impl EmojiUi {
    pub(super) fn new() -> Self {
        Self {
            picker: picker::Picker::new(),
            files: tables::TableDialog::new(),
            module_on: signal(false),
            readonly: signal(false),
            tables: signal(vec![]),
            selected: signal(String::new()),
            revision: signal(String::new()),
            visible: signal(false),
            title: signal(String::new()),
            draft_id: signal(String::new()),
            draft_revision: signal(String::new()),
            original: signal(String::new()),
            word: signal(String::new()),
            input: signal(String::new()),
            symbols: signal(vec![]),
            base_symbols: signal(vec![]),
            history: SymbolHistory::new(),
            hint: signal(String::new()),
            preview: signal(String::new()),
            feedback: signal(String::new()),
            enabled: signal(false),
            min_chars: signal(2),
            limit: signal(3),
            mode: signal(DisplayMode::After),
        }
    }

    pub(super) fn has_table(self) -> bool {
        self.revision.with(|r| !r.is_empty())
    }

    /// 选中的是系统词表。
    pub(super) fn is_readonly(self) -> bool {
        self.readonly.get()
    }

    pub(super) fn info(self, id: &str) -> Option<TableInfo> {
        self.tables.with(|v| v.iter().find(|t| t.id == id).cloned())
    }
}

/// 表格上方的说明：总开关未开时先说它，其次是系统词表的例子。
fn pane_note(master: bool, t: &TableInfo) -> String {
    let mut parts = Vec::new();
    if !master {
        parts.push("Emoji/OpenCC 总开关未开，所有词表暂不生效，可点「输入设置」开启。".to_string());
    }
    if !t.editable {
        parts.push(format!("系统词表，只读。{}", t.description));
    }
    parts.join("")
}

impl DictManagerState {
    /// 正在看一张系统词表。
    pub(super) fn emoji_readonly_pane(&self) -> bool {
        self.domain.get() == super::state::DOMAIN_EMOJI && self.emoji.is_readonly()
    }

    pub(super) fn select_emoji_table(&self, id: &str) {
        if self.emoji.selected.with(|s| s == id) {
            return;
        }
        self.search.set(String::new());
        self.emoji.selected.set(id.to_owned());
        self.reload();
    }

    fn set_emoji_readonly(&self, readonly: bool) {
        if self.emoji.readonly.get() != readonly {
            self.emoji.readonly.set(readonly);
            // 操作列有无随之变化，整表重建
            self.bump_table_epoch();
        }
    }

    fn show_emoji_problem(&self, msg: String) {
        self.apply_rows(&json!([]));
        self.empty_msg.set(msg);
    }

    pub(super) fn reload_emoji(&self) {
        let ui = self.emoji;
        ui.revision.set(String::new());
        self.pane_title.set("候选补充".into());
        self.pane_subtitle.set(String::new());
        self.domain_note.set(String::new());
        let list = match call_core("emoji.tables", &json!({})) {
            Ok(v) if v["tables"].is_array() => v,
            other => {
                ui.tables.set(vec![]);
                self.set_emoji_readonly(false);
                self.bump_nav_epoch();
                self.show_emoji_problem(
                    other
                        .err()
                        .filter(|e| !e.contains("unknown method"))
                        .unwrap_or_else(|| {
                            "此版本的清风核心不支持词表管理，请先升级核心。".to_string()
                        }),
                );
                return;
            }
        };
        let tables = tables_of(&list);
        if !tables.iter().any(|t| ui.selected.with(|s| *s == t.id)) {
            // 没选过或选中的已不在：先看自己的词表
            let first = tables.iter().find(|t| t.editable).or(tables.first());
            ui.selected
                .set(first.map(|t| t.id.clone()).unwrap_or_default());
        }
        if ui.tables.with(|old| *old != tables) {
            ui.tables.set(tables);
            self.bump_nav_epoch();
        }
        let Some(info) = ui.info(&ui.selected.get()) else {
            self.set_emoji_readonly(false);
            self.show_emoji_problem("没有词表。可点中栏标题旁的「+」新建或导入。".into());
            return;
        };
        self.set_emoji_readonly(!info.editable);
        self.pane_title.set(
            if info.editable {
                view::USER_TITLE
            } else {
                view::SYS_TITLE
            }
            .into(),
        );
        self.pane_subtitle.set(if info.enabled {
            info.label.clone()
        } else {
            format!("{}（未启用）", info.label)
        });
        self.domain_note
            .set(pane_note(list["enabled"] == true, &info));
        let mut data = match call_core("emoji.readTable", &json!({"id":info.id})) {
            Ok(v) if v["items"].is_array() && (!info.editable || v["revision"].is_string()) => v,
            other => {
                self.show_emoji_problem(
                    other
                        .err()
                        .unwrap_or_else(|| "没有收到词表内容，请刷新重试。".into()),
                );
                return;
            }
        };
        ui.module_on.set(data["moduleEnabled"] == true);
        ui.enabled.set(data["enabled"] == true);
        ui.load_preview_settings(&data);
        if info.editable {
            ui.revision
                .set(data["revision"].as_str().unwrap_or_default().into());
        } else if let Some(items) = data["items"].as_array_mut() {
            for v in items {
                v["readonly"] = json!(true);
            }
        }
        self.apply_rows(&data["items"]);
        if ui.visible.get() && ui.draft_id.get() == ui.selected.get() {
            ui.refresh_preview();
        }
    }
}
