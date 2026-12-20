//! 候选符号是全局数据，表的开关仍归「输入 → Emoji/OpenCC」。
//! 表的内容由核心解析并保存。编辑时固定表名及版本，避免刷新后覆盖别处的修改。
mod import_text;
mod palette;
mod picker;
pub(super) mod tables;

use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
use super::reactive::reactive_effect;
use super::sidebar::selectable;
use super::state::DictManagerState;
use crate::rpc::call_core;
use serde_json::json;
use windui::anim::{self, Easing, Transition};
use windui::core::{EventCtx, Widget};
use windui::prelude::*;

const ROW_HEIGHT: i32 = 34;

// 按钮换位时列表会重建整批行。只让两枚符号从旧位置滑到新位置，手柄和按钮保持不动。
// 拖动由 ReorderList 自己做让位和回落，不能重复播放。
struct SymbolSlide {
    from: i32,
    progress: Option<Transition<f32>>,
}

impl SymbolSlide {
    fn offset(from: i32, t: f32) -> Point {
        // 交会时向两侧稍微错开，避免两个符号在同一个位置叠成一团。
        let arc = (4.0 * t * (1.0 - t) * 14.0).round() as i32;
        Point::new(
            from * arc,
            (from as f32 * ROW_HEIGHT as f32 * (1.0 - t)).round() as i32,
        )
    }
}

impl Widget for SymbolSlide {
    fn on_update(&mut self, ctx: &mut EventCtx) {
        let slide = self.progress.get_or_insert_with(|| {
            let mut slide = Transition::new(0.0).movement();
            slide.retarget(1.0, 200, Easing::EaseInOut);
            slide
        });
        ctx.set_node_offset(ctx.id(), Self::offset(self.from, slide.value()));
        if slide.is_active() {
            anim::request_relayout();
        }
    }
}

fn apply_min_chars(expected: usize, next: usize) -> Result<(), String> {
    // 由核心在同一把配置锁下核对旧值并更新，不能退回先读后写。
    let result = call_core(
        "config.setEmojiMinChars",
        &json!({"expected":expected,"value":next}),
    )?;
    if result["value"] != next || result["needsRestart"] != false {
        return Err("未能确认最少字数已生效，请在输入设置中检查。".into());
    }
    Ok(())
}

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
    undo: Signal<std::collections::VecDeque<Vec<String>>>,
    redo: Signal<std::collections::VecDeque<Vec<String>>>,
    button_swap: Signal<Option<(u64, usize)>>,
    opened_min: Signal<usize>,
    pending_min: Signal<Option<usize>>,
    hint: Signal<String>,
    preview: Signal<String>,
    feedback: Signal<String>,
    enabled: Signal<bool>,
    min_chars: Signal<usize>,
    limit: Signal<usize>,
    accepts: Signal<bool>,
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
            undo: signal(Default::default()),
            redo: signal(Default::default()),
            button_swap: signal(None),
            opened_min: signal(2),
            pending_min: signal(None),
            hint: signal(String::new()),
            preview: signal(String::new()),
            feedback: signal(String::new()),
            enabled: signal(false),
            min_chars: signal(2),
            limit: signal(3),
            accepts: signal(true),
        }
    }

    // 排序、移出和一次批量加入各占一步。文本框使用原生的文字撤销。
    fn replace_symbols(self, next: Vec<String>) {
        if self.symbols.with(|v| *v == next) {
            return;
        }
        let before = self.symbols.get();
        self.undo.update(|history| {
            if history.len() == 32 {
                history.pop_front();
            }
            history.push_back(before);
        });
        self.redo.set(Default::default());
        self.feedback.set(String::new());
        self.symbols.set(next);
    }

    fn history_step(self, redo: bool) {
        let (from, to) = if redo {
            (self.redo, self.undo)
        } else {
            (self.undo, self.redo)
        };
        let mut taken = None;
        from.update(|history| taken = history.pop_back());
        if let Some(next) = taken {
            let current = self.symbols.get();
            to.update(|history| history.push_back(current));
            self.symbols.set(next);
            self.feedback.set(String::new());
        }
    }

    fn append(self, value: &str) {
        let mut items = self.symbols.get();
        let prev = items.len();
        for v in value.split_whitespace() {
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

    fn shift(self, from: usize, to: usize) {
        let mut list = self.symbols.get();
        if from >= list.len() || from == to {
            return;
        }
        let v = list.remove(from);
        list.insert(to.min(list.len()), v);
        self.replace_symbols(list);
    }

    fn move_button(self, symbol: &str, step: isize) {
        let Some(from) = self.symbols.with(|v| v.iter().position(|s| s == symbol)) else {
            return;
        };
        let Some(to) = from.checked_add_signed(step) else {
            return;
        };
        if from.abs_diff(to) != 1 || self.symbols.with(|v| to >= v.len()) {
            return;
        }
        self.shift(from, to);
        self.button_swap
            .set(Some((self.symbols.version(), from.min(to))));
    }

    fn row_symbol(self, symbol: String) -> Element {
        let direction = self.button_swap.get().and_then(|(version, upper)| {
            if self.symbols.version() != version {
                return None;
            }
            self.symbols.with(|rows| {
                if rows.get(upper) == Some(&symbol) {
                    Some(1)
                } else if rows.get(upper + 1) == Some(&symbol) {
                    Some(-1)
                } else {
                    None
                }
            })
        });
        let holder = Element::row()
            .cross(Align::Center)
            .height(ROW_HEIGHT - 2)
            .padding_xy(14, 0)
            .weight(1.0)
            .child(
                symbol_label(symbol)
                    .font_size(17.0)
                    .weight(1.0)
                    .max_lines(1),
            );
        match direction {
            Some(from) => holder
                .widget(SymbolSlide {
                    from,
                    progress: None,
                })
                .reactive(),
            None => holder,
        }
    }

    fn word_len(self) -> usize {
        self.word.with(|s| s.trim().chars().count())
    }

    fn suggested_min(self) -> Option<usize> {
        if !self.enabled.get() || !self.accepts.get() || self.pending_min.get().is_some() {
            return None;
        }
        let n = self.word_len();
        if n > 0 && n < self.opened_min.get() {
            Some(n)
        } else if n == 1 && self.opened_min.get() == 1 {
            Some(2)
        } else {
            None
        }
    }

    fn plan_min(self, next: Option<usize>) {
        self.pending_min.set(next);
        self.feedback.set(String::new());
        self.refresh_preview();
    }

    fn cancel(self) {
        self.visible.set(false);
        self.pending_min.set(None);
    }

    fn refresh_preview(self) {
        let min = self.pending_min.get().unwrap_or(self.opened_min.get());
        self.hint.set(if self.pending_min.get().is_some() {
            format!(
                "保存后，所有词表的最少字数将从 {} 字改为 {min} 字。",
                self.opened_min.get()
            )
        } else if !self.enabled.get() {
            "此表未启用。可在「输入 → 附加模块」中启用后使用。".to_string()
        } else if self.suggested_min().is_some() {
            "最少字数对所有词表生效。可以先预览，再决定是否保存。".to_string()
        } else {
            "仅预览本表，假设此词为首选。拖动手柄可以排序。".to_string()
        });
        let word = self.word.get();
        let word = word.trim();
        let text = if word.is_empty() {
            "输入候选词后预览".to_string()
        } else if !self.accepts.get() {
            "当前设置不追加符号".into()
        } else if word.chars().count() < min {
            format!("「{word}」少于 {min} 字，暂不追加符号")
        } else {
            let mut seen = std::collections::HashSet::from([word.replace('\u{fe0f}', "")]);
            let mut text = format!("1  {word}");
            let mut count = 0;
            // 与核心 plan_emoji_insertions 一致。只拆分预览，原词表中的空白留在草稿里。
            let symbols = self.symbols.get();
            for s in symbols.iter().flat_map(|v| v.split_whitespace()) {
                if !seen.insert(s.replace('\u{fe0f}', "")) {
                    continue;
                }
                if count >= self.limit.get() {
                    text.push_str("    …（达到上限）");
                    break;
                }
                count += 1;
                text.push_str(&format!("     {}  {}", count + 1, s));
            }
            text
        };
        self.preview.set(text);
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
        ui.accepts.set(
            data["scope"] != "off"
                && data["maxHosts"] != 0
                && data["maxPerWord"] != 0
                && data["showAs"] != "comment",
        );
        ui.min_chars
            .set(data["minChars"].as_u64().unwrap_or(2) as usize);
        ui.limit
            .set(data["maxPerWord"].as_u64().unwrap_or(3) as usize);
        ui.revision
            .set(data["revision"].as_str().unwrap_or_default().into());
        self.pane_subtitle.set(if ui.enabled.get() {
            id
        } else {
            format!("{id}（未启用）")
        });
        self.apply_rows(&data["items"]);
    }

    pub(super) fn open_emoji(&self, word: &str, symbols: &str) {
        let ui = self.emoji;
        if ui.revision.get().is_empty() {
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
        ui.opened_min.set(ui.min_chars.get());
        ui.pending_min.set(None);
        ui.button_swap.set(None);
        ui.undo.set(Default::default());
        ui.redo.set(Default::default());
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

    fn save_emoji(&self) {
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
        let pending = ui.pending_min.get();
        let unchanged = word == ui.original.get() && values == ui.base_symbols.get();
        if unchanged && pending.is_none() {
            ui.cancel();
            return;
        }
        if let Some(next) = pending {
            // 单独改开关不应改写词条，也不应重排手工维护的文件。
            let live = match call_core("emoji.readTable", &json!({"id":ui.draft_id.get()})) {
                Ok(table) => table,
                Err(e) => {
                    ui.feedback.set(e);
                    return;
                }
            };
            if live["revision"] != ui.draft_revision.get()
                || live["enabled"] != true
                || live["minChars"] != ui.opened_min.get() && live["minChars"] != next
            {
                self.reload();
                ui.feedback
                    .set("词表或设置已变化，请重新打开词条后再试。".into());
                return;
            }
            if unchanged {
                match apply_min_chars(ui.opened_min.get(), next) {
                    Err(e) => {
                        self.reload();
                        ui.feedback.set(e);
                    }
                    Ok(()) => {
                        ui.cancel();
                        self.reload();
                        self.notify_ok(&format!("所有词表的最少字数已设为 {next} 字"));
                    }
                }
                return;
            }
        }
        self.save_emoji_entry(word, values, pending);
    }

    // 词条保存与配置更新分两步，单独处理第一步已经落盘的情形。
    fn save_emoji_entry(&self, word: String, values: Vec<String>, pending: Option<usize>) {
        let ui = self.emoji;
        let p = json!({
            "id":ui.draft_id.get(), "revision":ui.draft_revision.get(),
            "original":ui.original.get(), "word":word, "symbols":values.join(" ")
        });
        match call_core("emoji.saveEntry", &p) {
            Err(msg) => ui.feedback.set(msg),
            Ok(v) if v["revision"].is_string() => {
                if let Some(next) = pending {
                    // 词条先成功才写配置。第二步失败时保留新版本，重试不会重复添加。
                    ui.draft_revision
                        .set(v["revision"].as_str().unwrap().into());
                    ui.original.set(word);
                    ui.base_symbols.set(values);
                    if v["enabled"] != true || v["reloaded"] != true {
                        ui.cancel();
                        self.reload();
                        self.notify_err("词条已保存，词表未载入，最少字数未改。");
                        return;
                    }
                    if let Err(reason) = apply_min_chars(ui.opened_min.get(), next) {
                        // 词条已落盘。即使用户直接取消重试，列表也要基于新版本继续编辑。
                        self.reload();
                        ui.feedback.set(format!("词条已保存。{reason}"));
                        return;
                    }
                }
                ui.cancel();
                self.reload();
                if v["enabled"] != true {
                    self.notify_info("已保存。请在输入设置的「附加模块」中启用此表。")
                } else if v["reloaded"] == true {
                    if let Some(n) = pending {
                        self.notify_ok(&format!("词条已保存，所有词表的最少字数已设为 {n} 字"))
                    } else {
                        self.notify_ok("已保存并重新载入符号表")
                    }
                } else {
                    self.notify_err("文件已保存，但符号表未能重新载入。")
                }
            }
            Ok(_) => ui.feedback.set("没有收到保存确认，请刷新核对。".into()),
        }
    }
}

pub(super) fn symbol_label(text: impl Into<String>) -> Element {
    let label = Element::label(text.into());
    #[cfg(windows)]
    let label = label.font_family("Segoe UI Emoji");
    label
}

pub(super) fn build_tables(mgr: &DictManagerState) -> Element {
    let mut list = Element::col().width_match().spacing(3);
    let ui = mgr.emoji;
    list = list.child(
        Element::button("+ 新建词表")
            .small()
            .outline_soft()
            .width_match()
            .on_click(move |_| ui.files.open(false)),
    );
    for id in ui.tables.get() {
        let current = id.clone();
        let dest = id.clone();
        let m = mgr.clone();
        list = list.child(selectable(
            32,
            move || ui.selected.get() == current,
            move || {
                if ui.selected.get() != dest {
                    m.search.set(String::new());
                }
                ui.selected.set(dest.clone());
                m.reload();
            },
            move |active| {
                Element::row()
                    .width_match()
                    .height(32)
                    .corner(7.0)
                    .padding_xy(8, 0)
                    .cross(Align::Center)
                    .child(
                        Element::label(id.clone())
                            .font_size(13.0)
                            .weight(1.0)
                            .max_lines(1)
                            .truncate(Truncate::End)
                            .fg_role(if active {
                                Role::Accent
                            } else {
                                Role::TextMuted
                            }),
                    )
            },
        ));
    }
    list.child(
        Element::label("仅列出用户对照表")
            .font_size(11.0)
            .fg_role(Role::TextMuted)
            .width_match()
            .padding_xy(8, 10),
    )
}

fn symbol_order(ui: EmojiUi) -> Element {
    Element::reorder_list_signal(ui.symbols, move |symbol: String, handle| {
        let first = ui.symbols.with(|v| v.first() == Some(&symbol));
        let last = ui.symbols.with(|v| v.last() == Some(&symbol));
        let up = symbol.clone();
        let down = symbol.clone();
        let take = symbol.clone();
        Element::row()
            .width_match()
            .height(ROW_HEIGHT)
            .padding_xy(5, 1)
            .spacing(6)
            .cross(Align::Center)
            .child(handle)
            .child(ui.row_symbol(symbol))
            .child(
                Element::button("上移")
                    .small()
                    .outline_soft()
                    .disabled(first)
                    .on_click(move |_| ui.move_button(&up, -1)),
            )
            .child(
                Element::button("下移")
                    .small()
                    .outline_soft()
                    .disabled(last)
                    .on_click(move |_| ui.move_button(&down, 1)),
            )
            .child(
                Element::button("移出")
                    .small()
                    .outline_soft()
                    .on_click(move |_| {
                        let mut next = ui.symbols.get();
                        next.retain(|s| s != &take);
                        ui.replace_symbols(next);
                    }),
            )
    })
    .on_reorder(move |_, from, to| ui.shift(from, to))
}

pub(super) fn build_dialog(mgr: &DictManagerState) -> Element {
    let ui = mgr.emoji;
    let submit = mgr.clone();
    let add = move || {
        ui.append(&ui.input.get());
        ui.input.set(String::new());
    };
    let input = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .child(
            Element::text_input(ui.input, "自定义符号，多个用空格隔开")
                .weight(1.0)
                .on_submit(move |_| add()),
        )
        .child(
            Element::button("加入")
                .small()
                .outline_soft()
                .on_click(move |_| add()),
        );
    let order = symbol_order(ui);
    let preview = Element::row()
        .width_match()
        .height(42)
        .padding_xy(10, 0)
        .cross(Align::Center)
        .spacing(6)
        .bg_role_alpha(Role::Accent, windui::theme::SELECTED_ALPHA)
        .corner(7.0)
        .child(
            Element::label_signal(ui.preview)
                .font_family(if cfg!(windows) {
                    "Segoe UI Emoji"
                } else {
                    "sans-serif"
                })
                .weight(1.0)
                .max_lines(1)
                .truncate(Truncate::End)
                .fg_role(Role::Accent)
                .font_size(16.0),
        )
        .child(
            Element::button("允许单字")
                .small()
                .visible_when(move || ui.suggested_min() == Some(1))
                .tooltip("预览允许单字后的效果，保存时应用到所有词表")
                .on_click(move |_| ui.plan_min(ui.suggested_min())),
        )
        .child(
            Element::button("放宽字数")
                .small()
                .visible_when(move || ui.word_len() > 1 && ui.suggested_min().is_some())
                .on_click(move |_| ui.plan_min(ui.suggested_min())),
        )
        .child(
            Element::button("仅限多字")
                .small()
                .outline_soft()
                .visible_when(move || ui.word_len() == 1 && ui.suggested_min() == Some(2))
                .tooltip("预览最少 2 字的效果，保存时应用到所有词表")
                .on_click(move |_| ui.plan_min(ui.suggested_min())),
        )
        .child(
            Element::button("撤销调整")
                .small()
                .outline_soft()
                .visible_when(move || ui.pending_min.get().is_some())
                .on_click(move |_| ui.plan_min(None)),
        );
    let confirm = mgr.clone();
    let body = dialog_body()
        .spacing(6)
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(10)
                .child(Element::label("候选词").font_size(13.0))
                .child(Element::text_input(ui.word, "例如：测试").weight(1.0)),
        )
        .child(preview)
        .child(
            Element::label_signal(ui.hint)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .max_lines(1),
        )
        .child(Element::scroll().width_match().height(104).child(order))
        .child(picker::search(ui))
        .child(picker::grid(ui))
        .child(input);
    let footer = dialog_footer()
        .child(
            Element::button("撤销")
                .small()
                .outline_soft()
                .enabled_when(move || ui.undo.with(|v| !v.is_empty()))
                .tooltip("撤销上一次符号编辑")
                .on_click(move |_| ui.history_step(false)),
        )
        .child(
            Element::button("重做")
                .small()
                .outline_soft()
                .enabled_when(move || ui.redo.with(|v| !v.is_empty()))
                .tooltip("重做符号编辑")
                .on_click(move |_| ui.history_step(true)),
        )
        .child(
            Element::label_signal(ui.feedback)
                .font_size(12.0)
                .fg_role(Role::Text)
                .max_lines(2)
                .weight(1.0),
        )
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| ui.cancel()),
        )
        .child(
            Element::button("保存并应用")
                .small()
                .visible_when(move || ui.pending_min.get().is_some())
                .on_click(move |_| confirm.save_emoji()),
        )
        .child(
            Element::button("保存到词表")
                .small()
                .visible_when(move || ui.pending_min.get().is_none())
                .on_click(move |_| submit.save_emoji()),
        );
    let frame = dialog_frame(
        590,
        dialog_header(ui.title),
        Element::scroll().height(358).width_match().child(body),
        Some(footer),
    );
    Element::stack()
        .fill()
        .child(reactive_effect(
            move || {
                ui.symbols
                    .version()
                    .wrapping_mul(1_000_003)
                    .wrapping_add(ui.word.version())
            },
            move || {
                if ui.visible.get() {
                    ui.refresh_preview()
                }
            },
        ))
        .child(Element::dialog(ui.visible, frame))
}

#[cfg(test)]
mod tests {
    use super::super::spec::WordCategory;
    use super::super::state::{DOMAIN_EMOJI, DomainSlot, GLOBAL_DOMAINS, domain_slot};
    use super::*;
    use crate::rpc;

    #[test]
    fn editor_undo_redo_stops_at_this_entry() {
        let mgr = DictManagerState::new();
        let u = mgr.emoji;
        u.revision.set("one".into());
        mgr.open_emoji("天气", "⛅ ☀️");
        u.shift(1, 0);
        u.append("🌦️");
        u.history_step(false);
        assert_eq!(u.symbols.get(), ["☀️", "⛅"]);
        u.history_step(false);
        assert_eq!(u.symbols.get(), ["⛅", "☀️"]);
        u.history_step(true);
        assert_eq!(u.symbols.get(), ["☀️", "⛅"]);
        u.append("🌧️");
        u.history_step(true);
        assert_eq!(u.symbols.get(), ["☀️", "⛅", "🌧️"]);
        u.cancel();
        mgr.open_emoji("测试", "🔎 📝");
        u.history_step(false);
        assert_eq!(u.symbols.get(), ["🔎", "📝"]);
    }
    #[test]
    fn table_export_cannot_overwrite_an_existing_file() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let out = std::env::temp_dir().join(format!("wind-emoji-export-{unique}.txt"));
        let source = "# 保留注释\r\n灵感\t💡 ✨\r\n";
        super::tables::export_to(&out, source).unwrap();
        assert!(super::tables::export_to(&out, "其他内容").is_err());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), source);
    }
    fn with_mock(f: impl FnOnce()) {
        let _guard = rpc::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("WIND_RPC_MOCK");
        // SAFETY: 同设置端其余 RPC 测试，在 ENV_LOCK 下切换与恢复。
        unsafe {
            std::env::set_var("WIND_RPC_MOCK", "1");
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        for method in [
            "emoji.modules",
            "emoji.saveEntry",
            "config.setEmojiMinChars",
            "emoji.readTable",
        ] {
            rpc::force_mock_reply(method, None);
        }
        rpc::take_mock_calls();
        // SAFETY: 恢复环境时仍持有 ENV_LOCK。
        unsafe {
            match previous {
                Some(v) => std::env::set_var("WIND_RPC_MOCK", v),
                None => std::env::remove_var("WIND_RPC_MOCK"),
            }
        }
        if let Err(e) = outcome {
            std::panic::resume_unwind(e);
        }
    }

    #[test]
    fn partial_save_refreshes_list_before_cancel_or_discarding_minimum() {
        with_mock(|| {
            for cancel in [true, false] {
                rpc::force_mock_reply("emoji.readTable", None);
                let m = DictManagerState::new();
                m.set_schemas_no_reload(&[]);
                assert_eq!(m.apply_deep_link("emoji", None), None);
                m.reload();
                let ui = m.emoji;
                m.open_edit("一", "① ⑴ 1️⃣", 0, 0);
                ui.append("❶");
                ui.plan_min(Some(1));
                rpc::force_mock_reply(
                    "emoji.saveEntry",
                    Some(json!({"enabled":true,"reloaded":true,"revision":"v2"})),
                );
                // 预检后写词成功，第二步写配置失败。列表重读须看到已经落盘的新版本。
                rpc::force_mock_reply(
                    "emoji.readTable",
                    Some(json!({
                        "enabled":true,"minChars":2,"revision":"v2","items":[{"word":"一","symbols":"① ⑴ 1️⃣ ❶"}]
                    })),
                );
                rpc::take_mock_calls();
                m.save_emoji_entry(ui.word.get(), ui.symbols.get(), ui.pending_min.get());
                assert!(ui.visible.get());
                assert!(ui.feedback.get().contains("词条已保存"));
                assert_eq!(ui.draft_revision.get(), "v2");
                if cancel {
                    ui.cancel();
                } else {
                    ui.plan_min(None);
                    m.save_emoji();
                }
                assert!(!ui.visible.get());
                assert_eq!(ui.revision.get(), "v2");
                let row = m
                    .visible_rows()
                    .into_iter()
                    .find(|r| r.code == "一")
                    .unwrap();
                assert_eq!(row.text, "① ⑴ 1️⃣ ❶");
                m.open_edit(&row.code, &row.text, 0, 0);
                assert_eq!(ui.draft_revision.get(), "v2");
                assert_eq!(ui.symbols.get().last().unwrap(), "❶");
                assert_eq!(
                    rpc::take_mock_calls()
                        .iter()
                        .filter(|(m, _)| m == "emoji.saveEntry")
                        .count(),
                    1
                );
            }
        });
    }

    #[test]
    fn emoji_global_navigation_and_draft() {
        with_mock(|| {
            let m = DictManagerState::new();
            m.set_schemas_no_reload(&[]);
            assert_eq!(domain_slot(GLOBAL_DOMAINS), DomainSlot::Schema(0));
            assert_eq!(domain_slot(DOMAIN_EMOJI), DomainSlot::Emoji);
            assert_eq!(m.apply_deep_link("emoji", None), None);
            m.reload();
            assert_eq!(m.current_category(), WordCategory::Emoji);
            assert_eq!(m.current_schema_id(), None);
            assert_eq!(m.emoji.tables.get(), ["猫猫"]);
            assert_eq!(m.visible_rows().len(), 3);
            rpc::force_mock_reply(
                "emoji.modules",
                Some(json!({"modules":[
                    {"id":"仅定制层","user":true,"editable":false},
                    {"id":"内置","user":false,"editable":false},
                    {"id":"猫猫","user":true,"editable":true}
                ]})),
            );
            m.reload();
            assert_eq!(m.emoji.tables.get(), ["猫猫"]);
            rpc::force_mock_reply(
                "emoji.modules",
                Some(json!({"modules":[{"id":"旧核心","user":true}]})),
            );
            rpc::take_mock_calls();
            m.reload();
            assert!(m.emoji.tables.get().is_empty());
            assert!(m.empty_msg.get().contains("升级"));
            assert!(
                rpc::take_mock_calls()
                    .iter()
                    .all(|(method, _)| method != "emoji.readTable")
            );
            rpc::force_mock_reply("emoji.modules", None);
            m.reload();
            m.search.set("📝".into());
            assert_eq!(m.visible_rows()[0].code, "测试");
            rpc::take_mock_calls();
            let was = m.emoji.module_on.get();
            // 模拟模式拒绝写入。失败也不能退回到整表覆盖。
            assert!(tables::toggle(&m).is_err());
            let calls = rpc::take_mock_calls();
            assert!(
                calls
                    .iter()
                    .any(|(method, args)| method == "config.setEmojiModule"
                        && args == &json!({"id":"猫猫","expected":was,"enabled":!was}))
            );
            assert!(!calls.iter().any(|(method, _)| method == "config.setItems"));
            // 打开后直接保存、调整后撤销，都不该改写原文。
            for undo in [false, true] {
                m.open_edit("测试", "甲　乙 丙", 0, 0);
                if undo {
                    m.emoji.shift(1, 0);
                    m.emoji.history_step(false);
                }
                rpc::take_mock_calls();
                m.save_emoji();
                assert!(!m.emoji.visible.get());
                assert!(
                    !rpc::take_mock_calls()
                        .iter()
                        .any(|(m, _)| m == "emoji.saveEntry")
                );
                assert_eq!(m.emoji.symbols.get(), ["甲　乙", "丙"]);
            }
            m.open_edit("测试", "🔎 📝", 0, 0);
            let u = m.emoji;
            u.shift(1, 0);
            u.append("👨‍👩‍👧‍👦 🔎");
            assert_eq!(u.symbols.get(), ["📝", "🔎", "👨‍👩‍👧‍👦"]);
            u.refresh_preview();
            assert!(u.preview.get().contains("2  📝"));
            u.word.set("一".to_owned());
            u.refresh_preview();
            assert!(u.preview.get().contains("少于 2 字"));
            u.word.set("测试".to_owned());
            rpc::take_mock_calls();
            rpc::force_mock_reply(
                "emoji.saveEntry",
                Some(json!({"enabled":true,"reloaded":true,"revision":"r2"})),
            );
            m.save_emoji();
            let calls = rpc::take_mock_calls();
            let (_, params) = calls
                .iter()
                .find(|(method, _)| method == "emoji.saveEntry")
                .unwrap();
            assert_eq!(params["symbols"], "📝 🔎 👨‍👩‍👧‍👦");
            assert_eq!(params["id"], "猫猫");
            assert_eq!(params["revision"], "demo");
            assert_eq!(params["original"], "测试");
            assert!(!u.visible.get());
            // 单独改最少字数不得重写词条。保存成功但配置冲突时保留新版本与草稿。
            rpc::force_mock_reply(
                "emoji.readTable",
                Some(json!({"enabled":true,"minChars":2,"revision":"demo","items":[]})),
            );
            m.reload();
            m.open_edit("一", "① ⑴ 1️⃣", 0, 0);
            u.plan_min(u.suggested_min());
            assert_eq!(u.pending_min.get(), Some(1));
            // 旧状态必须随同新值发送，冲突时未写表，不能退回分开的读/写请求。
            rpc::take_mock_calls();
            m.save_emoji();
            assert!(u.visible.get());
            assert!(!u.feedback.get().is_empty());
            let calls = rpc::take_mock_calls();
            assert!(calls.iter().all(|(method, _)| !matches!(
                method.as_str(),
                "config.getItem" | "config.setItems" | "emoji.saveEntry"
            )));
            assert!(
                calls
                    .iter()
                    .any(|(method, params)| method == "config.setEmojiMinChars"
                        && params == &json!({"expected":2,"value":1}))
            );
            u.append("1");
            rpc::force_mock_reply(
                "emoji.saveEntry",
                Some(json!({"enabled":true,"reloaded":true,"revision":"new"})),
            );
            m.save_emoji();
            assert!(u.visible.get());
            assert_eq!(u.draft_revision.get(), "new");
            assert!(u.feedback.get().contains("词条已保存"));
            rpc::force_mock_reply(
                "emoji.readTable",
                Some(json!({"enabled":true,"minChars":1,"revision":"new","items":[]})),
            );
            rpc::force_mock_reply(
                "config.setEmojiMinChars",
                Some(json!({"value":1,"needsRestart":true})),
            );
            m.save_emoji();
            assert!(u.visible.get());
            assert!(u.feedback.get().contains("未能确认"));
            rpc::force_mock_reply(
                "config.setEmojiMinChars",
                Some(json!({"value":1,"needsRestart":false})),
            );
            rpc::take_mock_calls();
            m.save_emoji();
            assert!(!u.visible.get());
            assert!(
                rpc::take_mock_calls()
                    .iter()
                    .all(|(m, _)| m != "emoji.saveEntry" && m != "config.setItems")
            );
        });
    }

    #[test]
    fn button_swap_moves_both_symbols_and_respects_motion_level() {
        use windui::{
            anim::MotionLevel, core::Tree, geometry::Size, testing::set_frame_clock_ms,
            text::NullTextEngine,
        };
        let old = (anim::motion_level(), anim::time_scale(), anim::clock_ms());
        anim::set_motion_level(MotionLevel::Full);
        anim::set_time_scale(1.0);
        let ui = EmojiUi::new();
        ui.append("🔎 📝 ✅");
        let mut tree = Tree::new();
        let id = symbol_order(ui).build(&mut tree);
        tree.root = Some(id);
        let mut frame = |t| {
            set_frame_clock_ms(t);
            tree.layout_root(Size::new(530, 150), &mut NullTextEngine);
            tree.get(id)
                .unwrap()
                .children
                .iter()
                .map(|row| {
                    let holder = tree.get(*row).unwrap().children[1];
                    tree.get(holder).unwrap().offset
                })
                .collect::<Vec<_>>()
        };
        frame(900);
        ui.move_button("📝", -1);
        assert_eq!(ui.symbols.get(), ["📝", "🔎", "✅"]);
        let start = frame(1000);
        let middle = frame(1100);
        let end = frame(1200);
        assert_eq!(start[0].y, ROW_HEIGHT);
        assert_eq!(start[1].y, -ROW_HEIGHT);
        assert_eq!(middle[0].y, 17);
        assert_eq!(middle[1].y, -17);
        assert!(middle[0].x - middle[1].x >= 24);
        assert!(end.iter().all(|item| item.y == 0));
        ui.move_button("📝", 1);
        frame(1300);
        assert_eq!(frame(1400)[1].y, -17);
        assert_eq!(frame(1500)[1].y, 0);
        anim::set_motion_level(MotionLevel::Reduced);
        ui.move_button("📝", -1);
        assert!(frame(1600).iter().all(|item| item.y == 0));
        anim::set_motion_level(old.0);
        anim::set_time_scale(old.1);
        set_frame_clock_ms(old.2);
    }

    #[test]
    fn single_character_preview_can_be_undone_or_cancelled() {
        let ui = EmojiUi::new();
        ui.enabled.set(true);
        ui.word.set("一".into());
        ui.append("① ⑴ 1️⃣");
        assert_eq!(ui.suggested_min(), Some(1));
        ui.plan_min(ui.suggested_min());
        assert!(ui.preview.get().contains("①"));
        assert!(ui.hint.get().contains("所有词表"));
        assert_eq!(ui.min_chars.get(), 2);
        ui.plan_min(None);
        assert!(ui.preview.get().contains("少于 2 字"));
        ui.plan_min(Some(1));
        ui.cancel();
        assert_eq!(ui.pending_min.get(), None);
        ui.opened_min.set(1);
        assert_eq!(ui.suggested_min(), Some(2));
        ui.enabled.set(false);
        assert_eq!(ui.suggested_min(), None);
        ui.enabled.set(true);
        ui.accepts.set(false);
        assert_eq!(ui.suggested_min(), None);
        ui.accepts.set(true);
        ui.opened_min.set(4);
        ui.word.set("测试".into());
        assert_eq!(ui.suggested_min(), Some(2));
    }

    #[test]
    fn emoji_preview_splits_unicode_spaces_before_dedup_and_limit() {
        let m = DictManagerState::new();
        let ui = m.emoji;
        ui.revision.set("test".into());
        ui.limit.set(2);
        m.open_emoji("测试", "甲　甲　乙 丙");
        assert_eq!(
            ui.preview.get(),
            "1  测试     2  甲     3  乙    …（达到上限）"
        );
        assert_eq!(ui.symbols.get(), ["甲　甲　乙", "丙"]);
        assert_eq!(ui.base_symbols.get(), ui.symbols.get());
        ui.limit.set(3);
        ui.refresh_preview();
        assert_eq!(ui.preview.get(), "1  测试     2  甲     3  乙     4  丙");
    }

    #[test]
    fn emoji_preview_deduplicates_display_variants_only() {
        let ui = EmojiUi::new();
        ui.word.set("爱心".into());
        ui.limit.set(2);
        ui.append("❤ ❤️ 💛 💜");
        ui.refresh_preview();
        assert!(ui.preview.get().contains("3  💛"));
        assert!(ui.preview.get().contains("达到上限"));
        assert_eq!(ui.symbols.get(), ["❤", "❤️", "💛", "💜"]);
    }
}
