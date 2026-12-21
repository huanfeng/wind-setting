//! 词表导航、排序列表、编辑对话框与跳转到输入设置的入口。
use super::super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
use super::super::sidebar::selectable;
use super::{DictManagerState, EmojiUi, picker, reactive_effect};
use crate::state::AppState;
use std::{cell::RefCell, rc::Rc};
use windui::core::EventCtx;
use windui::prelude::*;

const ROW_HEIGHT: i32 = 34;

pub(in crate::pages::dict) fn symbol_label(text: impl Into<String>) -> Element {
    let label = Element::label(text.into());
    #[cfg(windows)]
    let label = label.font_family("Segoe UI Emoji");
    label
}

pub(in crate::pages::dict) fn build_tables(mgr: &DictManagerState) -> Element {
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
        let take = symbol.clone();
        Element::row()
            .width_match()
            .height(ROW_HEIGHT)
            .padding_xy(5, 1)
            .spacing(6)
            .cross(Align::Center)
            .child(handle)
            .child(
                symbol_label(symbol)
                    .font_size(17.0)
                    .weight(1.0)
                    .max_lines(1),
            )
            .child(
                Element::button("移出")
                    .small()
                    .outline_soft()
                    .on_click(move |_| ui.remove_symbol(&take)),
            )
    })
    .on_reorder(move |_, from, to| ui.shift(from, to))
}

pub(super) fn open_emoji_settings(ctx: &mut EventCtx, app: &Rc<RefCell<AppState>>) {
    // 词库窗与设置窗独立。只激活设置窗，不关闭正在编辑的草稿。
    let state = app.borrow();
    let master = "input.emoji.enabled";
    let target = state
        .search
        .visible_target("input.emoji.min_word_chars")
        .filter(|_| state.current_config.get_bool(master) != Some(false))
        .or_else(|| state.search.visible_target(master));
    let Some(target) = target else {
        state
            .dict_mgr
            .emoji
            .feedback
            .set("当前界面已隐藏 Emoji/OpenCC 设置。".into());
        return;
    };
    crate::search::jump::request(state.tab, state.jump, target);
    drop(state);
    crate::open_main_window(ctx, app);
}

pub(crate) fn build_dialog(app: Rc<RefCell<AppState>>) -> Element {
    let submit = app.borrow().dict_mgr.clone();
    let ui = submit.emoji;
    let add = move || {
        ui.append(&ui.input.get());
        ui.input.set(String::new());
    };
    let input = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .child(
            Element::text_input(ui.input, "自定义符号，多个用半角空格隔开")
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
            Element::button("去设置")
                .small()
                .outline_soft()
                .visible_when(move || ui.too_short())
                .tooltip("前往「输入 → Emoji/OpenCC」调整所有词表的最少字数")
                .on_click(move |ctx| open_emoji_settings(ctx, &app)),
        );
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
                .enabled_when(move || ui.history.can_undo())
                .tooltip("撤销上一次符号编辑")
                .on_click(move |_| ui.history_step(false)),
        )
        .child(
            Element::button("重做")
                .small()
                .outline_soft()
                .enabled_when(move || ui.history.can_redo())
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
            Element::button("保存到词表")
                .small()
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
