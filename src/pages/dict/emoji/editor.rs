//! 编辑单个词条。保存与删除都使用用户开始操作时看到的表名和版本。
use super::super::spec::{WordCategory, spec_for};
use super::super::state::{DictManagerState, PendingAction};
use super::EmojiUi;
use crate::rpc::call_core;
use serde_json::json;

impl EmojiUi {
    fn replace_symbols(self, next: Vec<String>) {
        if self.symbols.with(|v| *v == next) {
            return;
        }
        self.history.record(self.symbols.get());
        self.feedback.set(String::new());
        self.symbols.set(next);
    }

    pub(super) fn history_step(self, redo: bool) {
        if let Some(next) = self.history.step(redo, self.symbols) {
            self.symbols.set(next);
            self.feedback.set(String::new());
        }
    }

    pub(super) fn remove_symbol(self, symbol: &str) {
        let mut next = self.symbols.get();
        next.retain(|s| s != symbol);
        self.replace_symbols(next);
    }

    pub(super) fn append(self, value: &str) {
        let mut items = self.symbols.get();
        let prev = items.len();
        if value.chars().any(char::is_control) {
            self.feedback
                .set("请用半角空格分隔符号，不能含换行或 Tab。".into());
            return;
        }
        // 与打开和保存词条一致。全角空格可能是符号的一部分。
        for v in value.split(' ').filter(|v| !v.trim().is_empty()) {
            if !items.iter().any(|s| s == v) {
                items.push(v.to_owned());
            }
        }
        if items.len() != prev {
            self.feedback.set(String::new());
            self.replace_symbols(items);
        } else {
            self.feedback.set(
                if value.trim().is_empty() {
                    "请填写符号。"
                } else {
                    "符号已经在列表里了。"
                }
                .into(),
            );
        }
    }

    pub(super) fn shift(self, from: usize, to: usize) {
        let mut list = self.symbols.get();
        if from >= list.len() || from == to {
            return;
        }
        let v = list.remove(from);
        list.insert(to.min(list.len()), v);
        self.replace_symbols(list);
    }

    pub(super) fn cancel(self) {
        self.visible.set(false);
    }
}

impl DictManagerState {
    // 页面或词表切换后，旧行按钮可能在下一帧才销毁。不能拿新版本编辑旧行。
    pub(in crate::pages::dict) fn emoji_row_is_current(&self, word: &str, symbols: &str) -> bool {
        self.emoji.has_table()
            && self
                .display_rows
                .borrow()
                .iter()
                .any(|row| row.code == word && row.text == symbols)
    }

    pub(in crate::pages::dict) fn request_emoji_delete(&self, word: &str) {
        let ui = self.emoji;
        let id = ui.selected.get();
        self.confirm_msg.set(format!(
            "确定从「{id}」删除「{word}」及其全部对应符号？此操作不可恢复。"
        ));
        *self.pending.borrow_mut() = Some(PendingAction::DeleteEmoji {
            id,
            revision: ui.revision.get(),
            word: word.into(),
        });
        self.confirm_visible.set(true);
    }

    pub(in crate::pages::dict) fn delete_emoji(&self, id: &str, revision: &str, word: &str) {
        let params = json!({"id":id, "revision":revision, "word":word});
        let result = call_core(spec_for(WordCategory::Emoji).rpc.remove, &params);
        self.reload();
        match result {
            Err(e) => self.notify_err(&e),
            Ok(v) if !v["revision"].is_string() => {
                self.notify_err("没有收到删除确认，请刷新核对。")
            }
            Ok(v) if v["enabled"] == true && v["reloaded"] != true && v["empty"] != true => {
                self.notify_err("词条已删除，但符号表未能重新载入。")
            }
            Ok(_) => self.notify_ok("已删除词条"),
        }
    }

    pub(in crate::pages::dict) fn open_emoji(&self, word: &str, symbols: &str) {
        let ui = self.emoji;
        if !ui.has_table() {
            self.notify_err("请先载入一张可编辑的用户表。");
            return;
        }
        ui.draft_id.set(ui.selected.get());
        ui.draft_revision.set(ui.revision.get());
        ui.title.set(format!(
            "{}候选符号 · {}",
            if word.is_empty() { "添加" } else { "编辑" },
            ui.selected.get()
        ));
        ui.original.set(word.into());
        ui.history.reset();
        ui.word.set(word.into());
        ui.picker.reset();
        ui.input.set(String::new());
        ui.symbols.set(
            symbols
                .split(' ')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        );
        ui.base_symbols.set(ui.symbols.get());
        ui.feedback.set(String::new());
        ui.refresh_preview();
        ui.visible.set(true);
    }

    pub(super) fn save_emoji(&self) {
        let ui = self.emoji;
        if !ui.visible.get() {
            return;
        }
        if !ui.input.get().trim().is_empty() {
            ui.feedback
                .set("还有未添加的符号，请先点「加入」。".to_string());
            return;
        }
        let word = ui.word.get().trim().to_owned();
        let values = ui.symbols.get();
        if word.is_empty() || values.is_empty() {
            ui.feedback.set("请填写候选词，并至少选择一个符号。".into());
            return;
        }
        if word == ui.original.get() && values == ui.base_symbols.get() {
            ui.cancel();
            return;
        }
        let p = json!({
            "id":ui.draft_id.get(), "revision":ui.draft_revision.get(),
            "original":ui.original.get(), "word":word, "symbols":values.join(" ")
        });
        match call_core("emoji.saveEntry", &p) {
            Err(msg) => ui.feedback.set(msg),
            Ok(v) if v["revision"].is_string() => {
                ui.cancel();
                self.reload();
                if v["enabled"] != true {
                    self.notify_info("已保存，词表尚未生效。")
                } else if v["reloaded"] == true {
                    self.notify_ok("已保存并重新载入符号表")
                } else {
                    self.notify_err("文件已保存，但符号表未能重新载入。")
                }
            }
            Ok(_) => ui.feedback.set("没有收到保存确认，请刷新核对。".into()),
        }
    }
}
