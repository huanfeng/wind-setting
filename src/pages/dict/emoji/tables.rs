//! 词表的整表操作。文件选择留在设置端，核心只接受表名和原文。
use super::super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
use super::super::state::{DOMAIN_EMOJI, DictManagerState, PendingAction};
use crate::rpc::call_core;
use serde_json::{Value, json};
use std::{fs, path::Path};
use windui::core::EventCtx;
use windui::prelude::*;

const MAX_BYTES: usize = 2 * 1024 * 1024;
#[derive(Clone, Copy)]
pub(in crate::pages::dict) struct TableDialog {
    visible: Signal<bool>,
    importing: Signal<bool>,
    title: Signal<String>,
    name: Signal<String>,
    body: Signal<String>,
    feedback: Signal<String>,
    checked: Signal<Option<(u64, u64)>>,
}

// 保存对话框已让用户确认替换。新建词表仍由核心单独防止覆盖。
pub(super) fn export_to(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|e| format!("导出失败，{e}"))
}

fn import_summary(info: &Value) -> String {
    let hint = if info["moduleEnabled"] == true {
        "确认后沿用已开启的同名词表开关。"
    } else {
        "确认后新建独立词表。"
    };
    format!("检查通过，共 {} 条。{hint}", info["count"])
}

impl TableDialog {
    pub(super) fn new() -> Self {
        Self {
            visible: signal(false),
            importing: signal(false),
            title: signal(String::new()),
            name: signal(String::new()),
            body: signal(String::new()),
            feedback: signal(String::new()),
            checked: signal(None),
        }
    }

    pub(super) fn open(self, import: bool) {
        self.importing.set(import);
        self.title.set(
            if import {
                "导入词表"
            } else {
                "新建词表"
            }
            .into(),
        );
        self.name.set(String::new());
        self.body.set(String::new());
        self.feedback.set(String::new());
        self.checked.set(None);
        self.visible.set(true);
    }
    // WindUI 文本框的普通粘贴会过滤 Tab。与配置导入一样，从事件上下文读原文。
    fn paste(self, ctx: &mut EventCtx) {
        self.checked.set(None);
        match ctx.clipboard_get() {
            Some(text) if text.len() > MAX_BYTES => self.feedback.set("词表超过 2 MB。".into()),
            Some(text) if !text.trim().is_empty() => {
                self.body.set(text);
                self.feedback.set(String::new());
            }
            _ => self.feedback.set("剪贴板中没有可导入的文本。".into()),
        }
    }
    fn pick(self, ctx: &mut EventCtx) {
        ctx.request_pick_file(
            PickDialog::new()
                .title("选择 OpenCC 词表")
                .filter("UTF-8 词表", &["txt"]),
            move |path| {
                let Some(path) = path else {
                    return crate::file_pick::report_failure(|msg| {
                        self.feedback.set(msg.to_string())
                    });
                };
                if !self.visible.get() {
                    return;
                }
                self.checked.set(None);
                // 用公共编码诊断，读入前先限制文件大小。
                let input = match fs::metadata(&path) {
                    Ok(meta) if !meta.is_file() => Err("请选择普通文本文件。".into()),
                    Ok(meta) if meta.len() > MAX_BYTES as u64 => Err("词表超过 2 MB。".into()),
                    Ok(_) => crate::text_file::read_utf8(&path),
                    Err(e) => Err(format!("读文件失败: {e}")),
                };
                match input {
                    Ok(text) => {
                        self.body.set(text);
                        self.name.set(
                            path.file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        );
                        self.feedback.set(String::new());
                    }
                    Err(e) => self.feedback.set(e),
                }
            },
        );
    }
    fn stamp(self) -> (u64, u64) {
        (self.name.version(), self.body.version())
    }
    fn ready(self) -> bool {
        self.checked.get() == Some(self.stamp())
    }
    fn submit(self, mgr: &DictManagerState) {
        if !self.visible.get() {
            return;
        }
        let id = self.name.get().trim().to_owned();
        if id.is_empty() {
            self.feedback.set("请先填写表名。".into());
            return;
        }
        let preview = self.importing.get() && !self.ready();
        let mut args = json!({"id":id,"preview":preview});
        if self.importing.get() {
            if self.body.with(|s| s.len() > MAX_BYTES) {
                self.feedback.set("词表超过 2 MB。".into());
                return;
            }
            args["text"] =
                Value::String(self.body.with(|text| super::import_text::opencc_text(text)));
        }
        match call_core("emoji.createTable", &args) {
            Ok(v) if v["id"] == id && v["preview"] == preview && v["revision"].is_string() => {
                if preview {
                    self.checked.set(Some(self.stamp()));
                    self.feedback.set(import_summary(&v));
                } else {
                    self.visible.set(false);
                    self.body.set(String::new());
                    mgr.emoji.selected.set(id.clone());
                    mgr.search.set(String::new());
                    mgr.reload();
                    if v["enabled"] == true && v["reloaded"] != true && v["count"] != 0 {
                        mgr.notify_err(&format!("已新建「{id}」，但词表未能载入。"));
                    } else if v["moduleEnabled"] == true {
                        mgr.notify_ok(&format!("已新建「{id}」，沿用已开启的词表开关"));
                    } else {
                        mgr.notify_ok(&format!("已新建「{id}」"));
                    }
                }
            }
            Ok(_) => self.feedback.set("没有收到核心确认，请刷新检查。".into()),
            Err(e) => {
                self.checked.set(None);
                self.feedback.set(e)
            }
        }
    }
}

fn export(mgr: &DictManagerState, ctx: &mut EventCtx) {
    let ui = mgr.emoji;
    let id = ui.selected.get();
    let revision = ui.revision.get();
    if revision.is_empty() {
        return;
    }
    let mgr = mgr.clone();
    ctx.request_save_file(
        PickDialog::new()
            .title("导出词表")
            .file_name(format!("{id}.txt"))
            .filter("OpenCC 文本", &["txt"]),
        move |path| {
            let Some(path) = path else {
                return crate::file_pick::report_failure(|msg| mgr.notify_err(msg));
            };
            let result = call_core("emoji.exportTable", &json!({"id":id,"revision":revision}))
                .and_then(|v| {
                    v["text"]
                        .as_str()
                        .ok_or_else(|| "没有收到词表内容。".to_string())
                        .and_then(|s| export_to(&path, s))
                });
            match result {
                Ok(()) => mgr.notify_ok(&format!("已导出「{id}」")),
                Err(e) => mgr.notify_err(&e),
            }
        },
    );
}

pub(super) fn set_enabled(mgr: &DictManagerState, id: &str, on: bool) -> Result<(), String> {
    let ui = mgr.emoji;
    let result = call_core(
        "config.setEmojiModule",
        &json!({"id":id,"expected":!on,"enabled":on}),
    );
    mgr.reload();
    let result = result?;
    if result["enabled"] != on || !ui.info(id).is_some_and(|t| t.enabled == on) {
        return Err("未能确认开关，请刷新后检查。".into());
    }
    if on && !ui.enabled.get() && ui.selected.with(|s| s == id) {
        mgr.notify_info("已启用此表，但 Emoji/OpenCC 总开关未开")
    } else {
        mgr.notify_ok(if on { "已启用" } else { "已停用" })
    }
    Ok(())
}

impl DictManagerState {
    /// 栏顶「+」与「用户词表」标题的菜单。
    pub(in crate::pages::dict) fn emoji_add_menu_items(&self) -> Vec<MenuItem> {
        let files = self.emoji.files;
        let m = self.clone();
        vec![
            MenuItem::run("新建词表…", move |_| files.open(false), false),
            MenuItem::run("从文件或剪贴板导入…", move |_| files.open(true), false),
            MenuItem::separator(),
            MenuItem::run("打开词表目录", move |_| m.open_emoji_dir(), false),
        ]
    }

    /// 一张词表的右键菜单（右键时已先选中它）。系统词表只有开关。
    pub(super) fn emoji_table_menu_items(&self, id: &str) -> Vec<MenuItem> {
        let Some(t) = self.emoji.info(id) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if !t.fixed {
            let (m, id, next) = (self.clone(), t.id.clone(), !t.enabled);
            items.push(MenuItem::run(
                if t.enabled { "停用" } else { "启用" },
                move |_| {
                    if let Err(e) = set_enabled(&m, &id, next) {
                        m.notify_err(&e);
                    }
                },
                false,
            ));
        }
        if t.editable {
            let (m_exp, m_dir, m_del) = (self.clone(), self.clone(), self.clone());
            if self.emoji.has_table() {
                items.push(MenuItem::run(
                    "导出…",
                    move |ctx| export(&m_exp, ctx),
                    false,
                ));
            }
            items.push(MenuItem::run(
                "打开词表目录",
                move |_| m_dir.open_emoji_dir(),
                false,
            ));
            items.push(MenuItem::separator());
            items.push(
                MenuItem::run(
                    "删除词表…",
                    move |_| m_del.request_delete_emoji_table(),
                    false,
                )
                .danger(),
            );
        }
        items
    }

    fn open_emoji_dir(&self) {
        if let Err(e) = crate::dialogs::emoji_modules_dialog::open_tables_dir("emoji") {
            self.notify_err(&e);
        }
    }

    pub(super) fn request_delete_emoji_table(&self) {
        let ui = self.emoji;
        let Some(t) = ui.info(&ui.selected.get()).filter(|t| t.editable) else {
            return;
        };
        self.confirm_msg.set(format!(
            "确定删除词表「{}」？其中 {} 条词条会一并删除，不可恢复；需要保留可先导出。",
            t.label, t.count
        ));
        *self.pending.borrow_mut() = Some(PendingAction::DeleteEmojiTable {
            id: t.id,
            revision: ui.has_table().then(|| ui.revision.get()),
        });
        self.confirm_visible.set(true);
    }

    pub(in crate::pages::dict) fn delete_emoji_table(&self, id: &str, revision: Option<&str>) {
        let result = call_core("emoji.deleteTable", &json!({"id":id,"revision":revision}));
        self.reload();
        match result {
            Ok(_) => self.notify_ok(&format!("已删除词表「{id}」")),
            Err(e) => self.notify_err(&e),
        }
    }
}

/// 标题行右侧：用户词表的导出、删除，以及到 Emoji/OpenCC 设置的入口。
pub(in crate::pages::dict) fn actions(mgr: &DictManagerState) -> Element {
    let ui = mgr.emoji;
    let domain = mgr.domain;
    let (m_exp, m_del, m_set) = (mgr.clone(), mgr.clone(), mgr.clone());
    Element::row()
        .spacing(6)
        .cross(Align::Center)
        .visible_when(move || domain.get() == DOMAIN_EMOJI)
        .child(
            Element::button("导出")
                .small()
                .outline_soft()
                .tooltip("导出当前词表的 OpenCC 原文")
                .visible_when(move || ui.has_table())
                .on_click(move |ctx| export(&m_exp, ctx)),
        )
        .child(
            Element::button("删除词表")
                .small()
                .outline_soft()
                .danger()
                .visible_when(move || ui.info(&ui.selected.get()).is_some_and(|t| t.editable))
                .on_click(move |_| m_del.request_delete_emoji_table()),
        )
        .child(
            Element::button("输入设置")
                .small()
                .outline_soft()
                .tooltip("前往「输入 → Emoji/OpenCC」：总开关、显示位置、数量等")
                .on_click(move |ctx| {
                    let open = m_set.emoji_settings.borrow().clone();
                    if let Some(open) = open {
                        open(ctx);
                    }
                }),
        )
}

pub(in crate::pages::dict) fn dialog(mgr: &DictManagerState) -> Element {
    let t = mgr.emoji.files;
    let pick = Element::row()
        .width_match()
        .spacing(8)
        .cross(Align::Center)
        .visible_when(move || t.importing.get())
        .child(
            Element::button("选择文件…")
                .small()
                .outline_soft()
                .on_click(move |ctx| t.pick(ctx)),
        )
        .child(
            Element::button("粘贴词表")
                .small()
                .outline_soft()
                .tooltip("读取剪贴板原文，保留 Tab 分隔符")
                .on_click(move |ctx| t.paste(ctx)),
        )
        .child(
            Element::label("用此按钮粘贴可保留 Tab。")
                .font_size(12.0)
                .fg_role(Role::TextMuted),
        );
    let enter = mgr.clone();
    let body = dialog_body()
        .child(pick)
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(10)
                .child(Element::label("表名").font_size(13.0))
                .child(
                    Element::text_input(t.name, "例如 数学符号，无需填写 .txt")
                        .weight(1.0)
                        .on_submit(move |_| {
                            if !t.importing.get() {
                                t.submit(&enter);
                            }
                        }),
                ),
        )
        .child(
            Element::text_input(t.body, "手填示例：灵感 → 💡 ✨（箭头两侧留空格）")
                .multiline()
                .width_match()
                .height(142)
                .visible_when(move || t.importing.get()),
        )
        .child(
            Element::label("只新建用户表，不覆盖文件。已有的同名开关设置会保留。")
                .font_size(12.0)
                .width_match()
                .fg_role(Role::TextMuted),
        )
        .child(
            Element::label_signal(t.feedback)
                .width_match()
                .font_size(13.0)
                .max_lines(3)
                .visible_when(move || {
                    t.feedback.with(|s| !s.is_empty()) && (t.checked.get().is_none() || t.ready())
                }),
        );
    let save = |label: &'static str| {
        let m = mgr.clone();
        Element::button(label)
            .small()
            .on_click(move |_| t.submit(&m))
    };
    let footer = dialog_footer()
        .child(Element::leaf().weight(1.0))
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| t.visible.set(false)),
        )
        .child(save("新建").visible_when(move || !t.importing.get()))
        .child(save("检查格式").visible_when(move || t.importing.get() && !t.ready()))
        .child(save("确认导入").visible_when(move || t.importing.get() && t.ready()));
    Element::dialog(
        t.visible,
        dialog_frame(512, dialog_header(t.title), body, Some(footer)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use windui::core::{ClipboardProvider, Tree};

    #[test]
    fn import_warns_about_inherited_switch_even_when_global_is_off() {
        let active = json!({"count":2,"moduleEnabled":true,"enabled":false});
        let new = json!({"count":2,"moduleEnabled":false});
        assert!(import_summary(&active).contains("沿用已开启"));
        assert!(!import_summary(&new).contains("沿用"));
        assert!(import_summary(&new).contains("2 条"));
    }

    #[test]
    fn paste_keeps_tab_and_invalidates_previous_confirmation() {
        struct Clip;
        const DATA: &str = "# 说明\r\n方向\t↑ ↓ ← →\r\n";
        impl ClipboardProvider for Clip {
            fn get_text(&self) -> Option<String> {
                Some(DATA.to_owned())
            }
            fn set_text(&self, _: &str) {
                panic!("import should never modify the clipboard")
            }
        }
        let mgr = DictManagerState::new();
        let input = mgr.emoji.files;
        input.open(true);
        let mut tree = Tree::new();
        let root = dialog(&mgr).build(&mut tree);
        tree.root = Some(root);
        tree.clipboard = Some(Box::new(Clip));
        input.checked.set(Some(input.stamp()));
        windui::testing::run_with_ctx_in(&mut tree, root, |ctx| input.paste(ctx));
        assert_eq!(input.body.get(), DATA);
        assert!(!input.ready());
        input.checked.set(Some(input.stamp()));
        input.name.set("另一个表名".into());
        assert!(!input.ready());
    }
}
