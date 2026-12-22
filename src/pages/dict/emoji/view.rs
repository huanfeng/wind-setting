//! 词表导航、排序列表、编辑对话框与跳转到输入设置的入口。
use super::super::category_nav::{FOLD_EMOJI_SYS, FOLD_EMOJI_USER};
use super::super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
use super::super::sidebar::fold_group_title;
use super::super::widgets::{NAV_ROW_PAD_X, NavCheck, nav_check_row};
use super::{DictManagerState, EmojiUi, TableInfo, picker, reactive_effect, tables};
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

pub(super) const USER_TITLE: &str = "用户词表";
pub(super) const SYS_TITLE: &str = "系统词表";

/// 中栏：可折叠的「用户词表」「系统词表」两组，行首勾选启用（样式同方案的词库列表）。
pub(in crate::pages::dict) fn build_tables(mgr: &DictManagerState) -> Element {
    let tables = mgr.emoji.tables.get();
    let mut col = Element::col().width_match().spacing(1);
    for (title, key, editable) in [
        (USER_TITLE, FOLD_EMOJI_USER, true),
        (SYS_TITLE, FOLD_EMOJI_SYS, false),
    ] {
        let rows: Vec<_> = tables.iter().filter(|t| t.editable == editable).collect();
        if rows.is_empty() && !editable {
            continue;
        }
        let collapsed = mgr.nav_fold_collapsed(key);
        let holds = rows.iter().any(|t| mgr.emoji.selected.get() == t.id);
        let m = mgr.clone();
        let head = fold_group_title(title, !collapsed, collapsed && holds, move || {
            m.toggle_nav_fold(key)
        });
        let m = mgr.clone();
        col = col.child(if editable {
            head.on_context_menu(move || m.emoji_add_menu_items())
        } else {
            head
        });
        if collapsed {
            continue;
        }
        if rows.is_empty() {
            col = col.child(
                Element::label("还没有词表，点上方「+」新建或导入")
                    .font_size(12.0)
                    .fg_role(Role::TextMuted)
                    .width_match()
                    .max_lines(2)
                    .padding_xy(NAV_ROW_PAD_X, 6),
            );
        }
        for t in rows {
            col = col.child(table_row(mgr, t));
        }
    }
    col
}

fn table_row(mgr: &DictManagerState, t: &TableInfo) -> Element {
    let ui = mgr.emoji;
    let (id_sel, id_click, id_on, id_menu) =
        (t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone());
    let (m_click, m_on, m_menu) = (mgr.clone(), mgr.clone(), mgr.clone());
    let mut tip = t.label.clone();
    if t.broken {
        tip.push_str("\n文件缺失或无法读取");
    } else if !t.description.is_empty() {
        tip = format!("{tip}\n{}", t.description);
    }
    nav_check_row(
        NavCheck {
            label: t.label.clone(),
            tip,
            enabled: t.enabled,
            warn: t.broken,
            count: t.count,
            locked: t
                .fixed
                .then_some("随 Emoji/OpenCC 总开关启用，不能单独关闭"),
        },
        move || ui.selected.with(|s| *s == id_sel),
        move || m_click.select_emoji_table(&id_click),
        move |on| match tables::set_enabled(&m_on, &id_on, on) {
            Ok(()) => true,
            Err(e) => {
                m_on.notify_err(&e);
                false
            }
        },
    )
    .on_context_menu(move || {
        m_menu.select_emoji_table(&id_menu);
        m_menu.emoji_table_menu_items(&id_menu)
    })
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
        let msg = "当前界面已隐藏 Emoji/OpenCC 设置。";
        let mgr = &state.dict_mgr;
        if mgr.emoji.visible.get() {
            mgr.emoji.feedback.set(msg.into());
        } else {
            mgr.notify_info(msg);
        }
        return;
    };
    crate::search::jump::request(state.tab, state.jump, target);
    drop(state);
    crate::open_main_window(ctx, app);
}

pub(crate) fn build_dialog(app: Rc<RefCell<AppState>>) -> Element {
    let submit = app.borrow().dict_mgr.clone();
    let ui = submit.emoji;
    // 弱引用：mgr 归 AppState 所有，强引用会成环
    let weak = Rc::downgrade(&app);
    *submit.emoji_settings.borrow_mut() = Some(Rc::new(move |ctx: &mut EventCtx| {
        if let Some(app) = weak.upgrade() {
            open_emoji_settings(ctx, &app);
        }
    }));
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
