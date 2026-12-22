//! 用户短语分库的界面：中栏分库行、新建 / 改名对话框、分库设置对话框。状态见 `phrase_libs`。

use windui::prelude::*;

use super::category_nav::NavNode;
use super::phrase_libs::{DEFAULT_LABEL, plib_scope_checks};
use super::sidebar::selectable;
use super::state::DictManagerState;

const NAV_ROW_H: i32 = 30;
const ROW_PAD_X: i32 = 10;
const CARD_LABEL_W: i32 = 72;

/// 「用户短语」下的一个分库行：勾选框 + 名字 + 末尾条数。
pub(crate) fn nav_row(mgr: &DictManagerState, name: &str) -> Element {
    let Some(l) = mgr.plib_info(name) else {
        return Element::leaf().height(0);
    };
    // 空名 = 「默认」库（主用户短语）：同样有开关，只是不能改名删除
    let is_default = name.is_empty();
    let label = if is_default {
        DEFAULT_LABEL.to_string()
    } else {
        l.name.clone()
    };
    let (m_sel, m_click, m_menu, m_on) = (mgr.clone(), mgr.clone(), mgr.clone(), mgr.clone());
    let node = if is_default {
        NavNode::PhraseMain(mgr.phrase_user_tab_index())
    } else {
        NavNode::PhraseLib(l.name.clone())
    };
    let menu_node = node.clone();
    let (n_click, n_on) = (l.name.clone(), l.name.clone());
    let on = signal(l.enabled);
    let tip = if l.broken {
        format!("{label}\n文件格式有问题，已被忽略")
    } else {
        label.clone()
    };
    selectable(
        NAV_ROW_H,
        move || m_sel.is_nav_selected(&node),
        move || {
            m_click.select_plib((!n_click.is_empty()).then(|| n_click.clone()));
        },
        move |active| {
            let (m_on, n_on) = (m_on.clone(), n_on.clone());
            let mut row = Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .corner(7.0)
                .cross(Align::Center)
                .spacing(4)
                .padding_xy(ROW_PAD_X, 0)
                .tooltip(tip.clone())
                .child(
                    Element::row().width(20).cross(Align::Center).child(
                        Element::checkbox("", on)
                            .small()
                            .tooltip("启用")
                            .on_toggle(move |_| {
                                let next = !on.get();
                                on.set(next);
                                if !m_on.set_plib_enabled(&n_on, next) {
                                    on.set(!next);
                                }
                            }),
                    ),
                )
                .child(
                    Element::label(label.clone())
                        .font_size(12.5)
                        .font_weight(500)
                        .fg_role(if active {
                            Role::Accent
                        } else {
                            Role::TextMuted
                        })
                        .weight(1.0)
                        .max_lines(1)
                        .truncate(Truncate::End)
                        .height(17),
                );
            if l.broken {
                row = row.child(Element::label("⚠").font_size(11.0).fg_role(Role::Warning));
            }
            row.child(
                Element::label(l.entries.to_string())
                    .font_size(11.0)
                    .fg_role(Role::TextDisabled)
                    .max_lines(1),
            )
        },
    )
    .on_context_menu(move || m_menu.nav_menu_items(&menu_node))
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

fn card_row(label: &str, value: Element) -> Element {
    Element::row()
        .width_match()
        .cross(Align::Start)
        .spacing(8)
        .child(
            Element::label(label)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width(CARD_LABEL_W),
        )
        .child(value.weight(1.0))
}

fn build_settings_body(mgr: &DictManagerState) -> Element {
    let Some(l) = mgr.selected_plib_info() else {
        return Element::leaf().height(0);
    };
    let on = signal(l.enabled);
    let (m_on, n_on) = (mgr.clone(), l.name.clone());
    let enable = Element::checkbox(
        if l.name.is_empty() {
            "启用默认库"
        } else {
            "启用此分库"
        },
        on,
    )
    .small()
    .on_toggle(move |_| {
        let next = !on.get();
        on.set(next);
        if !m_on.set_plib_enabled(&n_on, next) {
            on.set(!next);
        }
    });

    let schemas = mgr.schemas.borrow().clone();
    let checks = plib_scope_checks(&schemas, &l);
    let scope = if checks.is_empty() {
        Element::label("没有可选的方案")
            .font_size(12.5)
            .fg_role(Role::TextMuted)
    } else {
        let (m, n) = (mgr.clone(), l.name.clone());
        super::phrase_groups_view::scope_flow(checks, move |sid, on| m.set_plib_scope(&n, sid, on))
    };

    let (m_re, n_re) = (mgr.clone(), l.name.clone());
    let (m_del, n_del) = (mgr.clone(), l.name.clone());
    let is_default = l.name.is_empty();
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
            Element::label(format!("{} 条", l.entries))
                .font_size(12.5)
                .fg_role(Role::Text),
        ))
        .child(card_row(
            "文件",
            Element::label(l.file.clone())
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .max_lines(2)
                .width_match(),
        ))
        .child(buttons.visible(!is_default))
}

/// 「短语分库设置」对话框（工具栏「设置…」或中栏右键打开），内容随 `card_epoch` 重建。
pub(crate) fn build_settings_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let m = mgr.clone();
    let body = dialog_body().child(
        Element::host_signal(mgr.plibs.card_epoch, move |_| build_settings_body(&m)).width_match(),
    );
    let visible = mgr.plibs.settings_visible;
    let footer = dialog_footer().child(Element::leaf().weight(1.0)).child(
        Element::button("关闭")
            .small()
            .on_click(move |_| visible.set(false)),
    );
    let content = dialog_frame(
        520,
        dialog_header(mgr.plibs.settings_title),
        body,
        Some(footer),
    );
    Element::dialog(visible, content)
}
