//! 候选符号按用户表编辑。最少字数等全局设置统一在「输入 → Emoji/OpenCC」调整。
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
use crate::rpc::call_core;
use history::SymbolHistory;
use preview::DisplayMode;
use serde_json::json;
use windui::prelude::*;

pub(crate) use view::build_dialog;
pub(super) use view::{build_tables, symbol_label};

#[derive(Clone, Copy)]
pub(super) struct EmojiUi {
    picker: picker::Picker,
    files: tables::TableDialog,
    module_on: Signal<bool>,
    tables: Signal<Vec<String>>,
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
}

impl DictManagerState {
    pub(super) fn reload_emoji(&self) {
        let ui = self.emoji;
        ui.revision.set(String::new());
        self.pane_title.set("候选符号".into());
        self.pane_subtitle.set(String::new());
        let result = call_core("emoji.modules", &json!({}));
        let ids: Vec<_> = result
            .as_ref()
            .ok()
            .and_then(|v| v["modules"].as_array())
            .into_iter()
            .flatten()
            .filter(|v| v["user"] == true && v["editable"] == true)
            .filter_map(|v| v["id"].as_str().map(str::to_owned))
            .collect();
        if !ids.contains(&ui.selected.get()) {
            ui.selected.set(ids.first().cloned().unwrap_or_default());
        }
        if ui.tables.get() != ids {
            ui.tables.set(ids);
            self.bump_nav_epoch();
        }
        let id = ui.selected.get();
        let load = result.and_then(|modules| {
            if id.is_empty() {
                if modules["modules"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|m| m["user"] == true && m.get("editable").is_none())
                }) {
                    return Err("请先升级清风核心，再编辑用户词表。".into());
                }
                return Err("暂无用户表。可点击「新建词表」或「导入」开始。".into());
            }
            call_core("emoji.readTable", &json!({"id":id}))
        });
        let data = match load {
            Ok(v) if v["items"].is_array() && v["revision"].is_string() => v,
            other => {
                self.apply_rows(&json!([]));
                let reason = other
                    .err()
                    .filter(|e| !e.contains("unknown method"))
                    .unwrap_or_else(|| {
                        "此版本的清风核心不支持候选符号编辑，请先升级核心。".to_string()
                    });
                self.empty_msg.set(reason);
                return;
            }
        };
        ui.module_on.set(data["moduleEnabled"] == true);
        ui.enabled.set(data["enabled"] == true);
        ui.load_preview_settings(&data);
        ui.revision
            .set(data["revision"].as_str().unwrap_or_default().into());
        self.pane_subtitle.set(if ui.enabled.get() {
            id
        } else {
            format!("{id}（未启用）")
        });
        self.apply_rows(&data["items"]);
        if ui.visible.get() && ui.draft_id.get() == ui.selected.get() {
            ui.refresh_preview();
        }
    }
}
