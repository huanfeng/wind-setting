//! 候选符号的整表操作。文件选择留在设置端，核心只接受表名和原文。
use super::super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
use super::super::state::{DOMAIN_EMOJI, DictManagerState};
use crate::rpc::call_core;
use serde_json::{Value, json};
use std::{fs, io::Read, path::Path};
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

fn read_from(path: &Path) -> Result<String, String> {
    let mut value = String::new();
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("请选择普通文本文件。".into());
    }
    file.take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut value)
        .map_err(|_| "无法读取，请选择 UTF-8 文本文件。".to_string())?;
    if value.len() > MAX_BYTES {
        return Err("词表超过 2 MB。".into());
    }
    Ok(value)
}

pub(super) fn export_to(path: &Path, text: &str) -> Result<(), String> {
    wind_config::emoji_table::write_new(path, text).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "文件已存在，请换一个名字导出。".into()
        } else {
            format!("导出失败，{e}")
        }
    })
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
                "导入候选符号"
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
                match read_from(&path) {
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
            .title("导出候选符号")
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

pub(super) fn toggle(mgr: &DictManagerState) -> Result<(), String> {
    let ui = mgr.emoji;
    let id = ui.selected.get();
    let was = ui.module_on.get();
    let result = call_core(
        "config.setEmojiModule",
        &json!({"id":id,"expected":was,"enabled":!was}),
    );
    mgr.reload();
    let result = result?;
    if result["needsRestart"] != false
        || result["id"] != id
        || result["enabled"] != !was
        || ui.selected.get() != id
        || ui.revision.get().is_empty()
        || ui.module_on.get() == was
    {
        return Err("未能确认开关，请在附加模块中检查。".into());
    }
    if !was && !ui.enabled.get() {
        mgr.notify_info("已选中此表。请在输入设置中打开 Emoji/OpenCC 总开关。")
    } else {
        mgr.notify_ok(if was {
            "已停用此表"
        } else {
            "已启用此表"
        })
    }
    Ok(())
}

pub(in crate::pages::dict) fn actions(mgr: &DictManagerState) -> Element {
    let ui = mgr.emoji;
    let domain = mgr.domain;
    let exp = mgr.clone();
    let switch = |label: &'static str, was: bool| {
        let m = mgr.clone();
        Element::button(label)
            .small()
            .outline_soft()
            .enabled_when(move || ui.revision.with(|s| !s.is_empty()))
            .visible_when(move || ui.module_on.get() == was && ui.revision.with(|s| !s.is_empty()))
            .on_click(move |_| {
                if let Err(e) = toggle(&m) {
                    m.notify_err(&e)
                }
            })
    };
    Element::row()
        .spacing(6)
        .cross(Align::Center)
        .visible_when(move || domain.get() == DOMAIN_EMOJI)
        .child(switch("启用此表", false))
        .child(switch("停用此表", true))
        .child(
            Element::button("导入")
                .small()
                .outline_soft()
                .tooltip("从文件或剪贴板新建词表")
                .on_click(move |_| ui.files.open(true)),
        )
        .child(
            Element::button("导出")
                .small()
                .outline_soft()
                .tooltip("导出当前词表的 OpenCC 原文")
                .enabled_when(move || ui.revision.with(|s| !s.is_empty()))
                .on_click(move |ctx| export(&exp, ctx)),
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
