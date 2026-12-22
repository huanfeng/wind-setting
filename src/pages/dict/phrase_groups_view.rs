//! 短语组的界面：命令短语域中栏「系统短语」下的各组行与底栏、右栏上方的信息卡、确认对话框。
//! 状态见 `phrase_groups`；两级折叠的中栏骨架见 `category_nav`。

use windui::prelude::*;

use super::category_nav::NavNode;
use super::market_shared::UpdateView;
use super::phrase_groups::{PGroupInfo, nav_subtitle, origin_text};
use super::sidebar::{SIDE_PAD, selectable};
use super::state::DictManagerState;
use crate::state::SchemaInfo;

const NAV_ROW_H: i32 = 30;
const ROW_PAD_X: i32 = 10;
const CARD_LABEL_W: i32 = 72;

/// 没有短语组时中栏的说明。
const EMPTY_NOTE: &str = "还没有短语组。可从市场安装，或从 .toml 文件导入。";

// ── 中栏 ─────────────────────────────────────────────────

pub(crate) fn empty_note() -> Element {
    Element::label(EMPTY_NOTE)
        .font_size(12.0)
        .fg_role(Role::TextMuted)
        .width_match()
        .max_lines(3)
        .padding_xy(ROW_PAD_X, 6)
}

/// 「系统短语」下的一个短语组行：勾选框 + 显示名 + 副文字。
pub(crate) fn nav_row(mgr: &DictManagerState, id: &str) -> Element {
    let Some(d) = mgr.pgroups.list.get().into_iter().find(|d| d.id == id) else {
        return Element::leaf().height(0);
    };
    let (m_sel, m_click, m_menu) = (mgr.clone(), mgr.clone(), mgr.clone());
    let node = NavNode::PhraseGroup(d.id.clone());
    let (id_click, id_menu) = (d.id.clone(), d.id.clone());
    let on = signal(d.enabled);
    let (m_on, id_on) = (mgr.clone(), d.id.clone());
    let update = matches!(
        mgr.pgroup_update_view(&d.id),
        Some(UpdateView::Available(_))
    );
    // 行内只留名称与条数，其余（来源、版本、修改、运行指令）放悬停提示里。
    let sub = nav_subtitle(&d, update);
    selectable(
        NAV_ROW_H,
        move || m_sel.is_nav_selected(&node),
        move || m_click.select_pgroup(&id_click),
        move |active| {
            let (m_on, id_on) = (m_on.clone(), id_on.clone());
            Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .corner(7.0)
                .cross(Align::Center)
                .spacing(4)
                .padding_xy(ROW_PAD_X, 0)
                .tooltip(format!("{}\n{}", d.label, sub))
                .child(
                    Element::row().width(20).cross(Align::Center).child(
                        Element::checkbox("", on)
                            .small()
                            .tooltip("启用")
                            .on_toggle(move |_| {
                                let next = !on.get();
                                on.set(next);
                                if !m_on.set_pgroup_enabled(&id_on, next) {
                                    on.set(!next);
                                }
                            }),
                    ),
                )
                .child(
                    Element::label(d.label.clone())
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
                )
                .child(
                    Element::label(d.entries.to_string())
                        .font_size(11.0)
                        .fg_role(Role::TextDisabled)
                        .max_lines(1),
                )
        },
    )
    .on_context_menu(move || m_menu.nav_menu_items(&NavNode::PhraseGroup(id_menu.clone())))
}

/// 中栏底栏：新建短语分库、导入短语组。
pub(crate) fn build_nav_footer(mgr: &DictManagerState) -> Element {
    let (m_new, m_imp) = (mgr.clone(), mgr.clone());
    Element::col()
        .width_match()
        .child(Element::divider())
        .child(
            Element::col()
                .width_match()
                .spacing(6)
                .padding_xy(SIDE_PAD + ROW_PAD_X, 8)
                .child(
                    Element::button("新建短语分库…")
                        .small()
                        .outline_soft()
                        .width_match()
                        .tooltip("在「用户短语」下新建一个分库，可单独开关、按方案关闭")
                        .on_click(move |_| m_new.open_new_plib()),
                )
                .child(
                    Element::button("导入短语组…")
                        .small()
                        .outline_soft()
                        .width_match()
                        .tooltip(crate::text_file::UTF8_ONLY)
                        .on_click(move |ctx| m_imp.pick_pgroup_file(ctx)),
                ),
        )
}

impl DictManagerState {
    /// 「系统短语」标题的右键菜单。
    pub fn pgroup_group_menu_items(&self) -> Vec<MenuItem> {
        let m = self.clone();
        vec![MenuItem::run(
            "从文件导入短语组…",
            move |ctx| m.pick_pgroup_file(ctx),
            false,
        )]
    }

    /// 一个短语组的右键菜单（调用前已选中它）：停用 / 启用、恢复默认（有改动时）、
    /// 检查更新（市场来源）、删除（用户层）。
    pub fn pgroup_menu_items(&self, id: &str) -> Vec<MenuItem> {
        let Some(d) = self.pgroups.list.get().into_iter().find(|d| d.id == id) else {
            return Vec::new();
        };
        let (m_on, id_on, next) = (self.clone(), d.id.clone(), !d.enabled);
        let m_set = self.clone();
        let mut items = vec![MenuItem::run(
            "设置…",
            move |_| m_set.open_pgroup_settings(),
            false,
        )];
        items.push(MenuItem::run(
            if d.enabled { "停用" } else { "启用" },
            move |_| {
                m_on.set_pgroup_enabled(&id_on, next);
            },
            false,
        ));
        if d.deviates() {
            let (m_rs, id_rs) = (self.clone(), d.id.clone());
            items.push(MenuItem::run(
                "恢复默认",
                move |_| m_rs.reset_pgroup(&id_rs),
                false,
            ));
        }
        if d.market().is_some() {
            let (m_up, id_up) = (self.clone(), d.id.clone());
            items.push(MenuItem::run(
                "检查更新",
                move |_| m_up.check_pgroup_update(&id_up),
                false,
            ));
        }
        if d.user {
            let (m_del, id_del) = (self.clone(), d.id.clone());
            items.push(MenuItem::separator());
            items.push(
                MenuItem::run(
                    "删除…",
                    move |_| m_del.request_delete_pgroup(&id_del),
                    false,
                )
                .danger(),
            );
        }
        items.push(MenuItem::separator());
        items.extend(self.pgroup_group_menu_items());
        items
    }
}

// ── 右栏信息卡 ───────────────────────────────────────────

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

/// 生效方案的一个勾选框。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ScopeCheck {
    pub id: String,
    pub name: String,
    /// 勾着（不在 `offSchemas` 里）。
    pub checked: bool,
    /// 该方案自己关了短语（`[phrases] enabled = false`）：勾不勾都不起作用，选项置灰。
    pub phrases_off: bool,
}

/// 生效方案勾选框：含混输（按它自己的 id），不在 `offSchemas` 里的就勾着。隐藏方案不列——范围按当前
/// 激活的方案判，临时进入的方案勾不勾都不起作用。
pub(crate) fn scope_checks(schemas: &[SchemaInfo], off: &[String]) -> Vec<ScopeCheck> {
    schemas
        .iter()
        .filter(|s| !s.hidden)
        .map(|s| ScopeCheck {
            id: s.id.clone(),
            name: if s.name.is_empty() { &s.id } else { &s.name }.clone(),
            checked: !off.contains(&s.id),
            phrases_off: s.phrases_off,
        })
        .collect()
}

/// 方案关了短语时，它那一项上的悬停说明。
const PHRASES_OFF_TIP: &str =
    "该方案已关闭短语（方案配置 [phrases] enabled = false），这里的设置对它不起作用";

/// 生效方案的勾选区：每项一个复选框，关了短语的方案置灰并带说明；`on_set(方案 id, 勾选)` 返回
/// 是否写成功，失败时复选框退回。
pub(crate) fn scope_flow(
    checks: Vec<ScopeCheck>,
    on_set: impl Fn(&str, bool) -> bool + Clone + 'static,
) -> Element {
    let mut flow = Element::flow().width_match().spacing(14).run_spacing(4);
    for c in checks {
        let sig = signal(c.checked);
        let (sid, on_set) = (c.id.clone(), on_set.clone());
        let mut cb = Element::checkbox(c.name, sig).small();
        if c.phrases_off {
            cb = cb.enabled(false).tooltip(PHRASES_OFF_TIP);
        } else {
            cb = cb.on_toggle(move |_| {
                let next = !sig.get();
                sig.set(next);
                if !on_set(&sid, next) {
                    sig.set(!next);
                }
            });
        }
        flow = flow.child(cb);
    }
    flow
}

/// 来源一行：市场装的后面跟检查更新的按钮与进度。
fn source_row(mgr: &DictManagerState, d: &PGroupInfo) -> Element {
    let text = card_text(origin_text(d), Role::Text).weight(1.0);
    if d.market().is_none() {
        return text;
    }
    let note = |t: String, role: Role| Element::label(t).font_size(12.5).fg_role(role).max_lines(1);
    let (m, id) = (mgr.clone(), d.id.clone());
    let tail = match mgr.pgroup_update_view(&d.id) {
        Some(UpdateView::Checking) => note("正在检查…".into(), Role::TextMuted),
        Some(UpdateView::Downloading(v)) => note(format!("正在下载 v{v}…"), Role::TextMuted),
        Some(UpdateView::Available(v)) => Element::row()
            .cross(Align::Center)
            .spacing(8)
            .child(note(format!("有新版本 v{v}"), Role::Accent))
            .child(
                Element::button("更新")
                    .small()
                    .on_click(move |_| m.download_pgroup_update(&id)),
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
                    .on_click(move |_| m.check_pgroup_update(&id)),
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

/// 设置对话框的正文：来源、状态、生效方案、运行指令、文件，以及恢复默认 / 删除。
fn build_settings_body(mgr: &DictManagerState) -> Element {
    let Some(d) = mgr.selected_pgroup() else {
        return Element::leaf().height(0);
    };
    let on = signal(d.enabled);
    let (m_on, id_on) = (mgr.clone(), d.id.clone());
    let enable = Element::checkbox("启用此短语组", on)
        .small()
        .on_toggle(move |_| {
            let next = !on.get();
            on.set(next);
            if !m_on.set_pgroup_enabled(&id_on, next) {
                on.set(!next);
            }
        });

    let schemas = mgr.schemas.borrow().clone();
    let checks = scope_checks(&schemas, &d.off_schemas);
    let scope = if checks.is_empty() {
        card_text("没有可选的方案", Role::TextMuted)
    } else {
        let (m, id) = (mgr.clone(), d.id.clone());
        scope_flow(checks, move |sid, on| m.set_pgroup_scope(&id, sid, on))
    };

    let (m_rs, id_rs) = (mgr.clone(), d.id.clone());
    let deviates = d.deviates();
    let mut buttons = Element::row().cross(Align::Center).spacing(8).child(
        Element::button("恢复默认")
            .small()
            .outline_soft()
            .tooltip("开关与生效方案回到文件里写的默认")
            .on_click(move |_| m_rs.reset_pgroup(&id_rs))
            .enabled(deviates),
    );
    if d.user {
        let (m_del, id_del) = (mgr.clone(), d.id.clone());
        buttons = buttons.child(
            Element::button("删除…")
                .small()
                .outline_soft()
                .danger()
                .on_click(move |_| m_del.request_delete_pgroup(&id_del)),
        );
    }

    let mut card = Element::col()
        .width_match()
        .spacing(10)
        .child(card_row("来源", source_row(mgr, &d)).cross(Align::Center))
        .child(card_row("状态", enable).cross(Align::Center))
        .child(card_row("生效方案", scope))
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
    card.child(buttons)
}

/// 「短语组设置」对话框（由工具栏的「设置…」或中栏右键打开），内容随 `card_epoch` 重建。
pub(crate) fn build_settings_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let m = mgr.clone();
    let body = dialog_body().child(
        Element::host_signal(mgr.pgroups.card_epoch, move |_| build_settings_body(&m))
            .width_match(),
    );
    let visible = mgr.pgroups.settings_visible;
    let footer = dialog_footer().child(Element::leaf().weight(1.0)).child(
        Element::button("关闭")
            .small()
            .on_click(move |_| visible.set(false)),
    );
    let content = dialog_frame(
        520,
        dialog_header(mgr.pgroups.settings_title),
        body,
        Some(footer),
    );
    Element::dialog(visible, content)
}

// ── 确认对话框 ───────────────────────────────────────────

/// 安装 / 导入 / 更新确认：来源、条数、运行指令与示例、显示名（正文没有名字时）、安装后启用。
pub(crate) fn build_confirm_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let d = mgr.pgroups.dialog.clone();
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
            Element::text_input(d.name, "短语组的名字")
                .weight(1.0)
                .on_submit(move |_| m_sub.submit_pgroup_import()),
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
                .on_click(move |_| m_cancel.cancel_pgroup_import()),
        )
        .child(
            Element::button(d.ok_label)
                .small()
                .on_click(move |_| m_ok.submit_pgroup_import())
                .enabled_when(move || m_ready.pgroup_import_ready()),
        );
    let content = dialog_frame(480, dialog_header(d.title), body, Some(footer));
    Element::dialog(d.visible, content)
}
