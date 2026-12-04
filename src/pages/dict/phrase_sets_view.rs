//! 短语集的界面：命令短语域中栏的「短语集」分组与底栏、右栏只读信息卡、确认对话框。
//! 状态见 `phrase_sets`。

use windui::prelude::*;

use super::phrase_sets::{PSetInfo, nav_subtitle, origin_text};
use super::sidebar::{SIDE_PAD, group_title, selectable};
use super::state::DictManagerState;
use super::universal_market::UpdateView;

const NAV_ROW_H: i32 = 44;
const ROW_PAD_X: i32 = 10;
const CARD_LABEL_W: i32 = 72;

/// 分组标题。
pub(crate) const GROUP_TITLE: &str = "短语集";

/// 没有短语集时中栏的说明。
const EMPTY_NOTE: &str = "还没有短语集。可从市场安装，或从 .toml 文件导入。";

// ── 中栏 ─────────────────────────────────────────────────

/// 「短语集」分组：标题（右键导入）+ 各短语集一行。
pub(crate) fn build_nav_group(mgr: &DictManagerState) -> Element {
    let m_menu = mgr.clone();
    let mut col = Element::col()
        .width_match()
        .spacing(1)
        .child(group_title(GROUP_TITLE).on_context_menu(move || m_menu.pset_group_menu_items()));
    let list = mgr.psets.list.get();
    if list.is_empty() {
        return col.child(
            Element::label(EMPTY_NOTE)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(3)
                .padding_xy(ROW_PAD_X, 6),
        );
    }
    for d in list {
        col = col.child(nav_row(mgr, d));
    }
    col
}

fn nav_row(mgr: &DictManagerState, d: PSetInfo) -> Element {
    let (m_sel, m_click, m_menu) = (mgr.clone(), mgr.clone(), mgr.clone());
    let (id_sel, id_click, id_menu) = (d.id.clone(), d.id.clone(), d.id.clone());
    let on = signal(d.enabled);
    let (m_on, id_on) = (mgr.clone(), d.id.clone());
    let mut sub = nav_subtitle(&d);
    if let Some(UpdateView::Available(_)) = mgr.pset_update_view(&d.id) {
        sub.push_str(" · 有更新");
    }
    selectable(
        NAV_ROW_H,
        move || m_sel.psets.current.get().as_deref() == Some(id_sel.as_str()),
        move || m_click.select_pset(&id_click),
        move |active| {
            let (m_on, id_on) = (m_on.clone(), id_on.clone());
            Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .corner(7.0)
                .cross(Align::Center)
                .spacing(4)
                .padding_xy(ROW_PAD_X, 0)
                .child(
                    Element::row().width(20).cross(Align::Center).child(
                        Element::checkbox("", on)
                            .small()
                            .tooltip("启用")
                            .on_toggle(move |_| {
                                let next = !on.get();
                                on.set(next);
                                if !m_on.set_pset_enabled(&id_on, next) {
                                    on.set(!next);
                                }
                            }),
                    ),
                )
                .child(
                    Element::col()
                        .weight(1.0)
                        .spacing(2)
                        .child(
                            Element::label(d.label.clone())
                                .font_size(12.5)
                                .font_weight(500)
                                .fg_role(if active {
                                    Role::Accent
                                } else {
                                    Role::TextMuted
                                })
                                .max_lines(1)
                                .truncate(Truncate::End)
                                .width_match(),
                        )
                        .child(
                            Element::label(sub.clone())
                                .font_size(11.0)
                                .fg_role(Role::TextDisabled)
                                .max_lines(1)
                                .truncate(Truncate::End)
                                .width_match(),
                        ),
                )
        },
    )
    .on_context_menu(move || m_menu.pset_menu_items(&id_menu))
}

/// 中栏底栏：导入短语集。
pub(crate) fn build_nav_footer(mgr: &DictManagerState) -> Element {
    let m = mgr.clone();
    Element::col()
        .width_match()
        .child(Element::divider())
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .padding_xy(SIDE_PAD + ROW_PAD_X, 8)
                .child(
                    Element::button("导入短语集…")
                        .small()
                        .outline_soft()
                        .width_match()
                        .tooltip(crate::text_file::UTF8_ONLY)
                        .on_click(move |ctx| m.pick_pset_file(ctx)),
                ),
        )
}

impl DictManagerState {
    /// 「短语集」标题的右键菜单。
    pub fn pset_group_menu_items(&self) -> Vec<MenuItem> {
        let m = self.clone();
        vec![MenuItem::run(
            "从文件导入短语集…",
            move |ctx| m.pick_pset_file(ctx),
            false,
        )]
    }

    /// 一个短语集的右键菜单（右键先选中它）：停用 / 启用、检查更新（仅市场来源）、删除。
    pub fn pset_menu_items(&self, id: &str) -> Vec<MenuItem> {
        self.select_pset(id);
        let Some(d) = self.psets.list.get().into_iter().find(|d| d.id == id) else {
            return Vec::new();
        };
        let (m_on, id_on, next) = (self.clone(), d.id.clone(), !d.enabled);
        let mut items = vec![MenuItem::run(
            if d.enabled { "停用" } else { "启用" },
            move |_| {
                m_on.set_pset_enabled(&id_on, next);
            },
            false,
        )];
        if d.market().is_some() {
            let (m_up, id_up) = (self.clone(), d.id.clone());
            items.push(MenuItem::run(
                "检查更新",
                move |_| m_up.check_pset_update(&id_up),
                false,
            ));
        }
        let (m_del, id_del) = (self.clone(), d.id.clone());
        items.push(MenuItem::separator());
        items.push(
            MenuItem::run("删除…", move |_| m_del.request_delete_pset(&id_del), false).danger(),
        );
        items
    }
}

// ── 右栏 ─────────────────────────────────────────────────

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

fn card_text(text: impl Into<String>, role: Role) -> Element {
    Element::label(text.into())
        .font_size(12.5)
        .fg_role(role)
        .max_lines(3)
        .width_match()
}

/// 来源一行：市场装的后面跟检查更新的按钮与进度。
fn source_row(mgr: &DictManagerState, d: &PSetInfo) -> Element {
    let text = card_text(origin_text(d), Role::Text).weight(1.0);
    if d.market().is_none() {
        return text;
    }
    let note = |t: String, role: Role| Element::label(t).font_size(12.5).fg_role(role).max_lines(1);
    let (m, id) = (mgr.clone(), d.id.clone());
    let tail = match mgr.pset_update_view(&d.id) {
        Some(UpdateView::Checking) => note("正在检查…".into(), Role::TextMuted),
        Some(UpdateView::Downloading(v)) => note(format!("正在下载 v{v}…"), Role::TextMuted),
        Some(UpdateView::Available(v)) => Element::row()
            .cross(Align::Center)
            .spacing(8)
            .child(note(format!("有新版本 v{v}"), Role::Accent))
            .child(
                Element::button("更新")
                    .small()
                    .on_click(move |_| m.download_pset_update(&id)),
            ),
        latest => {
            let mut row = Element::row().cross(Align::Center).spacing(8);
            if latest == Some(UpdateView::Latest) {
                row = row.child(note("已是最新".into(), Role::TextMuted));
            }
            row.child(
                Element::button("检查更新")
                    .small()
                    .outline_soft()
                    .on_click(move |_| m.check_pset_update(&id)),
            )
        }
    };
    Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .child(text)
        .child(tail)
}

fn build_info_card(mgr: &DictManagerState) -> Element {
    let Some(d) = mgr.selected_pset() else {
        return Element::leaf().height(0);
    };
    let mut card = crate::widgets::card_frame()
        .width_match()
        .padding_xy(14, 10)
        .spacing(8)
        .child(card_row("来源", source_row(mgr, &d)).cross(Align::Center))
        .child(card_row(
            "状态",
            card_text(
                if d.enabled { "已启用" } else { "已停用" },
                if d.enabled {
                    Role::Text
                } else {
                    Role::TextMuted
                },
            ),
        ))
        .child(card_row(
            "条数",
            card_text(format!("{} 条", d.entries), Role::Text),
        ))
        .child(card_row(
            "运行指令",
            card_text(
                if d.effects == 0 {
                    "无".to_string()
                } else {
                    format!("{} 条短语含运行指令（上屏时执行操作）", d.effects)
                },
                if d.effects == 0 {
                    Role::Text
                } else {
                    Role::Warning
                },
            ),
        ));
    if !d.file.is_empty() {
        card = card.child(card_row("文件", card_text(d.file.clone(), Role::TextMuted)));
    }
    card
}

/// 右栏：标题 + 只读信息卡 + 说明。条目不在这里编辑。
pub fn build_pane(mgr: &DictManagerState) -> Element {
    let m_card = mgr.clone();
    let card =
        Element::host_signal(mgr.psets.card_epoch, move |_| build_info_card(&m_card)).width_match();
    let m_name = mgr.clone();
    let name = Element::host_signal(mgr.psets.card_epoch, move |_| {
        let Some(d) = m_name.selected_pset() else {
            return Element::leaf().width(0);
        };
        Element::row()
            .height(30)
            .cross(Align::Center)
            .spacing(6)
            .child(Element::label("·").font_size(14.0).fg_role(Role::TextMuted))
            .child(
                Element::label(d.label)
                    .font_size(14.0)
                    .fg_role(Role::TextMuted)
                    .max_lines(1)
                    .truncate(Truncate::End),
            )
    })
    .weight(1.0);
    Element::col()
        .fill()
        .bg_role(Role::SurfaceAlt)
        .padding_xy(20, 16)
        .spacing(12)
        .child(
            Element::row()
                .width_match()
                .height(30)
                .cross(Align::Center)
                .spacing(6)
                .child(
                    Element::label("短语集")
                        .font_size(15.0)
                        .font_weight(600)
                        .fg_role(Role::Text)
                        .max_lines(1),
                )
                .child(name),
        )
        .child(card)
        .child(
            Element::label(
                "短语集的条目由输入法合并进短语层，不在这里编辑；要修改请直接编辑它的文件。",
            )
            .font_size(12.0)
            .fg_role(Role::TextMuted)
            .width_match()
            .max_lines(3),
        )
}

// ── 确认对话框 ───────────────────────────────────────────

/// 安装 / 导入 / 更新确认：来源、条数、运行指令与示例、显示名（正文没有名字时）、安装后启用。
pub(crate) fn build_confirm_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let d = mgr.psets.dialog.clone();
    let (warn, updating, editable) = (d.warn, d.updating, d.name_editable);
    let m_sub = mgr.clone();
    let name_row = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .child(
            Element::label("显示名")
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width(52),
        )
        .child(
            Element::text_input(d.name, "短语集的名字")
                .weight(1.0)
                .on_submit(move |_| m_sub.submit_pset_import()),
        );
    let body = dialog_body()
        .child(
            Element::label_signal(d.info)
                .font_size(12.5)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(14),
        )
        .child(name_row.visible_when(move || !updating.get() && editable.get()))
        .child(
            Element::checkbox(d.enable_label, d.enable)
                .small()
                .visible_when(move || !updating.get()),
        )
        .child(
            Element::label_signal(warn)
                .font_size(12.0)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(4)
                .visible_when(move || !warn.get().is_empty()),
        );
    let (m_cancel, m_ok, m_ready) = (mgr.clone(), mgr.clone(), mgr.clone());
    let footer = dialog_footer()
        .child(Element::leaf().weight(1.0))
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| m_cancel.cancel_pset_import()),
        )
        .child(
            Element::button(d.ok_label)
                .small()
                .on_click(move |_| m_ok.submit_pset_import())
                .enabled_when(move || m_ready.pset_import_ready()),
        );
    let content = dialog_frame(480, dialog_header(d.title), body, Some(footer));
    Element::dialog(d.visible, content)
}
