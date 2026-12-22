//! 用户短语分库的界面：中栏分库行、新建 / 改名对话框、分库设置对话框。状态见 `phrase_libs`。

use windui::prelude::*;

use super::category_nav::NavNode;
use super::phrase_groups_view::{scope_checks, scope_flow};
use super::state::DictManagerState;
use super::widgets::{
    NavCheck, card_row, card_text, live_checkbox, live_settings_dialog, nav_check_row,
};

/// 「用户短语」下的一个分库行：勾选框 + 名字 + 末尾条数。
pub(crate) fn nav_row(mgr: &DictManagerState, name: &str) -> Element {
    let Some(l) = mgr.plib_info(name) else {
        return Element::leaf().height(0);
    };
    let (m_sel, m_click, m_menu, m_on) = (mgr.clone(), mgr.clone(), mgr.clone(), mgr.clone());
    let node = if l.is_default() {
        NavNode::PhraseMain(mgr.phrase_user_tab_index())
    } else {
        NavNode::PhraseLib(l.name.clone())
    };
    let n_menu = node.clone();
    let (n_click, n_on) = (l.name.clone(), l.name.clone());
    let label = l.label().to_string();
    nav_check_row(
        NavCheck {
            tip: if l.broken {
                format!("{label}\n文件格式有问题，已被忽略")
            } else {
                label.clone()
            },
            label,
            enabled: l.enabled,
            warn: l.broken,
            count: l.entries,
            locked: None,
        },
        move || m_sel.is_nav_selected(&node),
        move || m_click.select_plib((!n_click.is_empty()).then(|| n_click.clone())),
        move |on| m_on.set_plib_enabled(&n_on, on),
    )
    .on_context_menu(move || m_menu.nav_menu_items(&n_menu))
}

// ── 新建 / 改名 ─────────────────────────────────────────

pub(crate) fn build_prompt_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let p = mgr.plibs.clone();
    let m_sub = mgr.clone();
    let name_row = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .child(
            Element::label("名字")
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width(40),
        )
        .child(
            Element::text_input(p.name, "例如：工作、邮箱")
                .weight(1.0)
                .on_submit(move |_| m_sub.submit_plib_prompt()),
        );
    let err = p.name_error;
    let body = dialog_body().spacing(8).child(name_row).child(
        Element::label_signal(err)
            .font_size(12.0)
            .fg_role(Role::Danger)
            .width_match()
            .max_lines(3)
            .visible_when(move || !err.get().is_empty()),
    );
    let (m_cancel, m_ok) = (mgr.clone(), mgr.clone());
    let footer = dialog_footer()
        .child(Element::leaf().weight(1.0))
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| m_cancel.cancel_plib_prompt()),
        )
        .child(
            Element::button("确定")
                .small()
                .on_click(move |_| m_ok.submit_plib_prompt()),
        );
    let content = dialog_frame(380, dialog_header(p.prompt_title), body, Some(footer));
    Element::dialog(p.prompt_visible, content)
}

// ── 设置 ───────────────────────────────────────────────

fn build_settings_body(mgr: &DictManagerState) -> Element {
    let Some(l) = mgr.selected_plib_info() else {
        return Element::leaf().height(0);
    };
    let (m_on, n_on) = (mgr.clone(), l.name.clone());
    let enable = live_checkbox(
        if l.is_default() {
            "启用默认库"
        } else {
            "启用此分库"
        },
        signal(l.enabled),
        move |on| m_on.set_plib_enabled(&n_on, on),
    );
    let checks = scope_checks(&mgr.schemas.borrow(), &l.off_schemas);
    let (m_sc, n_sc) = (mgr.clone(), l.name.clone());
    let scope = scope_flow(checks, move |sid, on| m_sc.set_plib_scope(&n_sc, sid, on));

    let (m_re, n_re) = (mgr.clone(), l.name.clone());
    let (m_del, n_del) = (mgr.clone(), l.name.clone());
    let buttons = Element::row()
        .cross(Align::Center)
        .spacing(8)
        .child(
            Element::button("重命名…")
                .small()
                .outline_soft()
                .on_click(move |_| m_re.open_rename_plib(&n_re)),
        )
        .child(
            Element::button("删除…")
                .small()
                .outline_soft()
                .danger()
                .on_click(move |_| m_del.request_delete_plib(&n_del)),
        );

    Element::col()
        .width_match()
        .spacing(10)
        .child(card_row("状态", enable).cross(Align::Center))
        .child(card_row("生效方案", scope))
        .child(card_row(
            "条数",
            card_text(format!("{} 条", l.entries), Role::Text),
        ))
        .child(card_row("文件", card_text(l.file.clone(), Role::TextMuted)))
        .child(buttons.visible(!l.is_default()))
}

/// 「短语分库设置」对话框（工具栏「设置…」或中栏右键打开），内容随 `card_epoch` 重建。
pub(crate) fn build_settings_dialog(mgr: &DictManagerState) -> Element {
    let (p, m) = (&mgr.plibs, mgr.clone());
    live_settings_dialog(
        p.settings_title,
        p.settings_visible,
        p.card_epoch,
        move || build_settings_body(&m),
    )
}
