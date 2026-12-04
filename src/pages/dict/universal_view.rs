//! 通用词库的界面：中栏的库列表与底栏、右栏的信息卡与词条表。状态见 `universal`。
//!
//! 中栏行比分库行高一档：显示名下面还有一行来源与条数。右栏不走通用表格框架——词条只有
//! 文字、拼音、权重三列，编辑是取全量改完整写，与按条 RPC 的那套类别不同。

use windui::core::EventCtx;
use windui::prelude::*;

use super::reactive::reactive_effect;
use super::sidebar::{SIDE_PAD, fold_group_title, selectable};
use super::state::DictManagerState;
use super::universal::{
    UDictInfo, UNavRow, group_fold_key, nav_rows, nav_subtitle, origin_text, scope_checks,
    status_lines,
};
use super::universal_market::UpdateView;

/// 中栏一行的高度（两行字）。
const NAV_ROW_H: i32 = 44;
/// 行内左右内边距，同中栏其他行。
const ROW_PAD_X: i32 = 10;
/// 分组下的库的缩进。
const GROUP_INDENT: i32 = 10;
/// 信息卡里左侧标签列的宽度。
const CARD_LABEL_W: i32 = 64;
/// 搜索框最大宽度，同其他类别。
const SEARCH_MAX_W: i32 = 260;

/// 没有任何通用词库时中栏与右栏的说明。
pub(crate) const EMPTY_NOTE: &str =
    "还没有通用词库。通用词库只存文字（可带拼音），按各方案的规则自动生成编码。";

// ── 中栏 ─────────────────────────────────────────────────

/// 中栏列表：各库一行（开关 + 显示名 + 来源与条数）；一个都没有时是一句说明。
pub(crate) fn build_nav_list(mgr: &DictManagerState) -> Element {
    let list = mgr.uni.list.get();
    let mut col = Element::col().width_match().spacing(1);
    if list.is_empty() {
        return col.child(
            Element::label(EMPTY_NOTE)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(4)
                .padding_xy(ROW_PAD_X, 6),
        );
    }
    for r in nav_rows(&list, &mgr.nav_collapsed.borrow()) {
        col = col.child(match r {
            UNavRow::Group { name, count } => group_row(mgr, name, count),
            UNavRow::Lib { d, indent } => nav_row(mgr, d, indent),
        });
    }
    col
}

/// 分组标题：可折叠，带组内库数；右键全部启用 / 停用。
fn group_row(mgr: &DictManagerState, name: String, count: usize) -> Element {
    let key = group_fold_key(&name);
    let collapsed = mgr.nav_fold_collapsed(&key);
    let (m, k) = (mgr.clone(), key);
    let (m_menu, n_menu) = (mgr.clone(), name.clone());
    fold_group_title(
        &format!("{name}（{count}）"),
        !collapsed,
        collapsed && mgr.universal_group_holds_selection(&name),
        move || m.toggle_nav_fold(&k),
    )
    .on_context_menu(move || {
        let (m_on, m_off) = (m_menu.clone(), m_menu.clone());
        let (n_on, n_off) = (n_menu.clone(), n_menu.clone());
        vec![
            MenuItem::run(
                "全部启用",
                move |_| {
                    m_on.set_universal_group_enabled(&n_on, true);
                },
                false,
            ),
            MenuItem::run(
                "全部停用",
                move |_| {
                    m_off.set_universal_group_enabled(&n_off, false);
                },
                false,
            ),
        ]
    })
}

fn nav_row(mgr: &DictManagerState, d: UDictInfo, indent: bool) -> Element {
    let (m_sel, m_click, m_menu) = (mgr.clone(), mgr.clone(), mgr.clone());
    let (id_sel, id_click, id_menu) = (d.id.clone(), d.id.clone(), d.id.clone());
    let on = signal(d.enabled);
    let (m_on, id_on) = (mgr.clone(), d.id.clone());
    let mut sub = nav_subtitle(&d);
    if let Some(UpdateView::Available(_)) = mgr.universal_update_view(&d.id) {
        sub.push_str(" · 有更新");
    }
    selectable(
        NAV_ROW_H,
        move || m_sel.uni.current.get().as_deref() == Some(id_sel.as_str()),
        move || m_click.select_universal(&id_click),
        move |active| {
            let (m_on, id_on) = (m_on.clone(), id_on.clone());
            Element::row()
                .width_match()
                .height(NAV_ROW_H)
                .corner(7.0)
                .cross(Align::Center)
                .spacing(4)
                .padding_xy(ROW_PAD_X, 0)
                .child(Element::leaf().width(if indent { GROUP_INDENT } else { 0 }))
                .child(
                    Element::row().width(20).cross(Align::Center).child(
                        Element::checkbox("", on)
                            .small()
                            .tooltip("启用")
                            .on_toggle(move |_| {
                                let next = !on.get();
                                on.set(next);
                                if !m_on.set_universal_enabled(&id_on, next) {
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
    .on_context_menu(move || m_menu.universal_menu_items(&id_menu))
}

/// 中栏底栏：导入（独占一行），删除与打开目录并排。
pub(crate) fn build_nav_footer(mgr: &DictManagerState) -> Element {
    let (m_del, e_del, m_dir, m_imp) = (mgr.clone(), mgr.clone(), mgr.clone(), mgr.clone());
    let buttons = Element::col()
        .width_match()
        .spacing(6)
        .padding_xy(SIDE_PAD + ROW_PAD_X, 8)
        .child(
            Element::button("导入…")
                .small()
                .width_match()
                .tooltip(crate::text_file::UTF8_ONLY)
                .on_click(move |ctx| m_imp.pick_universal_import_file(ctx)),
        )
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(6)
                .child(
                    Element::button("删除")
                        .small()
                        .outline_soft()
                        .weight(1.0)
                        .enabled_when(move || e_del.uni.current.get().is_some())
                        .on_click(move |_| {
                            if let Some(id) = m_del.uni.current.get() {
                                m_del.request_delete_universal(&id);
                            }
                        }),
                )
                .child(
                    Element::button("打开目录")
                        .small()
                        .outline_soft()
                        .weight(1.0)
                        .on_click(move |_| m_dir.open_universal_dir()),
                ),
        );
    Element::col()
        .width_match()
        .child(Element::divider())
        .child(buttons)
}

impl DictManagerState {
    /// 一个库的右键菜单（右键先选中它）。
    pub fn universal_menu_items(&self, id: &str) -> Vec<MenuItem> {
        self.select_universal(id);
        let Some(d) = self.uni.list.get().into_iter().find(|d| d.id == id) else {
            return Vec::new();
        };
        let (m_on, id_on, next) = (self.clone(), d.id.clone(), !d.enabled);
        let (m_dir, m_del, id_del) = (self.clone(), self.clone(), d.id.clone());
        vec![
            MenuItem::run(
                if d.enabled { "停用" } else { "启用" },
                move |_| {
                    m_on.set_universal_enabled(&id_on, next);
                },
                false,
            ),
            MenuItem::run("打开目录", move |_| m_dir.open_universal_dir(), false),
            MenuItem::separator(),
            MenuItem::run(
                "删除…",
                move |_| m_del.request_delete_universal(&id_del),
                false,
            )
            .danger(),
        ]
    }
}

// ── 右栏 ─────────────────────────────────────────────────

/// 右栏：标题行 + 信息卡 + 工具栏 + 词条表 + 分页。没有任何库时只有标题与一句说明。
pub fn build_pane(mgr: &DictManagerState) -> Element {
    let list = mgr.uni.list;
    let has_list = move || !list.get().is_empty();
    let err = mgr.uni.error;

    let m_card = mgr.clone();
    let card =
        Element::host_signal(mgr.uni.card_epoch, move |_| build_info_card(&m_card)).width_match();

    let empty = Element::col()
        .width_match()
        .cross(Align::Center)
        .spacing(12)
        .padding_xy(0, 60)
        .child(
            Element::label(EMPTY_NOTE)
                .font_size(13.0)
                .fg_role(Role::TextMuted)
                .max_lines(3),
        )
        .child({
            let m = mgr.clone();
            Element::button("导入词库…")
                .small()
                .tooltip(crate::text_file::UTF8_ONLY)
                .on_click(move |ctx| m.pick_universal_import_file(ctx))
        })
        .visible_when(move || !has_list());

    let content = Element::col()
        .width_match()
        .weight(1.0)
        .spacing(12)
        .child(card)
        .child(build_toolbar(mgr))
        .child(
            crate::widgets::card_frame()
                .width_match()
                .weight(1.0)
                .padding_xy(4, 2)
                .clip()
                .child(build_table(mgr)),
        )
        .child(build_pagination(mgr))
        .visible_when(has_list);

    let search_v = mgr.uni.search;
    let m_se = mgr.clone();
    Element::stack()
        .fill()
        .child(
            Element::col()
                .fill()
                .bg_role(Role::SurfaceAlt)
                .padding_xy(20, 16)
                .spacing(12)
                .child(pane_heading(mgr))
                .child(
                    Element::label_signal(err)
                        .font_size(12.0)
                        .fg_role(Role::Warning)
                        .width_match()
                        .max_lines(2)
                        .visible_when(move || !err.get().is_empty()),
                )
                .child(empty)
                .child(content),
        )
        .child(reactive_effect(
            move || search_v.version(),
            move || m_se.on_universal_search_changed(),
        ))
}

/// 标题：「通用词库 · 选中的库名」（库名随 `card_epoch` 重建）。
fn pane_heading(mgr: &DictManagerState) -> Element {
    let m = mgr.clone();
    let name = Element::host_signal(mgr.uni.card_epoch, move |_| {
        let Some(d) = m.selected_universal() else {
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
    Element::row()
        .width_match()
        .height(30)
        .cross(Align::Center)
        .spacing(6)
        .child(
            Element::label("通用词库")
                .font_size(15.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .max_lines(1),
        )
        .child(name)
}

/// 来源一行：市场装的后面跟检查更新的按钮与进度。
fn source_row(mgr: &DictManagerState, d: &UDictInfo) -> Element {
    let text = card_text(origin_text(d), Role::Text).weight(1.0);
    if d.market().is_none() {
        return text;
    }
    let note = |t: String, role: Role| Element::label(t).font_size(12.5).fg_role(role).max_lines(1);
    let (m, id) = (mgr.clone(), d.id.clone());
    let tail = match mgr.universal_update_view(&d.id) {
        Some(UpdateView::Checking) => note("正在检查…".into(), Role::TextMuted),
        Some(UpdateView::Downloading(v)) => note(format!("正在下载 v{v}…"), Role::TextMuted),
        Some(UpdateView::Available(v)) => Element::row()
            .cross(Align::Center)
            .spacing(8)
            .child(note(format!("有新版本 v{v}"), Role::Accent))
            .child(
                Element::button("更新")
                    .small()
                    .on_click(move |_| m.download_universal_update(&id)),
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
                    .on_click(move |_| m.check_universal_update(&id)),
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

fn card_label(text: &str) -> Element {
    Element::label(text)
        .font_size(12.5)
        .fg_role(Role::TextMuted)
        .width(CARD_LABEL_W)
}

fn card_row(label: &str, value: Element) -> Element {
    Element::row()
        .width_match()
        .cross(Align::Start)
        .spacing(8)
        .child(card_label(label))
        .child(value.weight(1.0))
}

fn card_text(text: impl Into<String>, role: Role) -> Element {
    Element::label(text.into())
        .font_size(12.5)
        .fg_role(role)
        .max_lines(2)
        .width_match()
}

/// 信息卡：来源、生效方案、派生状态（随 `card_epoch` 整体重建）。
fn build_info_card(mgr: &DictManagerState) -> Element {
    let Some(d) = mgr.selected_universal() else {
        return Element::leaf().height(0);
    };
    let schemas = mgr.schemas.borrow().clone();
    let mut card = crate::widgets::card_frame()
        .width_match()
        .padding_xy(14, 10)
        .spacing(8)
        .child(card_row("来源", source_row(mgr, &d)).cross(Align::Center));

    let checks = scope_checks(&schemas, &d.off_schemas);
    let scope = if checks.is_empty() {
        card_text("没有能出码的方案（码表、拼音）", Role::TextMuted)
    } else {
        let mut flow = Element::flow().width_match().spacing(14).run_spacing(4);
        for (sid, name, checked) in checks {
            let sig = signal(checked);
            let (m, id) = (mgr.clone(), d.id.clone());
            flow = flow.child(Element::checkbox(name, sig).small().on_toggle(move |_| {
                let next = !sig.get();
                sig.set(next);
                if !m.set_universal_scope(&id, &sid, next) {
                    sig.set(!next);
                }
            }));
        }
        flow
    };
    card = card.child(card_row("生效方案", scope));

    let lines = status_lines(&d, &schemas);
    let status = if !d.enabled {
        card_text("已停用，不生成编码", Role::TextMuted)
    } else if lines.is_empty() {
        card_text("没有生效的方案", Role::TextMuted)
    } else {
        let mut col = Element::col().width_match().spacing(2);
        for (name, text, warn) in lines {
            col = col.child(
                Element::label(format!("{name}：{text}"))
                    .font_size(12.5)
                    .fg_role(if warn { Role::Warning } else { Role::Text })
                    .max_lines(2)
                    .width_match(),
            );
        }
        col
    };
    card = card.child(card_row("派生状态", status));
    if d.bad_lines > 0 {
        card = card.child(card_text(
            format!("⚠ 文件里有 {} 行格式不对，已跳过", d.bad_lines),
            Role::Warning,
        ));
    }
    card
}

/// 工具栏：搜索框靠右。
fn build_toolbar(mgr: &DictManagerState) -> Element {
    let small_h = windui::theme::current().metrics.control_h_sm;
    let m_add = mgr.clone();
    Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .child(
            Element::button("+ 添加")
                .small()
                .on_click(move |_| m_add.open_universal_add()),
        )
        .child(Element::leaf().weight(1.0))
        .child(
            Element::text_input(mgr.uni.search, "搜索文字或拼音")
                .height(small_h)
                .width(SEARCH_MAX_W),
        )
}

fn build_table(mgr: &DictManagerState) -> Element {
    let cols: Vec<(String, f32)> = vec![
        ("文字".into(), 2.2),
        ("拼音".into(), 2.0),
        ("权重".into(), 0.9),
    ];
    // 词条按文件顺序列，不提供排序：点表头不改任何东西。
    let sort = signal(None);
    let (m_act, m_dbl, m_menu) = (mgr.clone(), mgr.clone(), mgr.clone());
    Element::table_sortable_server(cols, mgr.uni.rows, sort, move |_, _| sort.set(None))
        .actions("操作", 1.7, move |row| row_actions(&m_act, row))
        .on_row_activate(move |_ctx, row| {
            if let Some(e) = m_dbl.universal_row(row) {
                m_dbl.open_universal_edit(&e);
            }
        })
        .on_row_context_menu(move |row| row_menu(&m_menu, row))
        .fill()
}

fn row_actions(mgr: &DictManagerState, row: usize) -> Element {
    let Some(e) = mgr.universal_row(row) else {
        return Element::leaf();
    };
    let (m_edit, m_del, e_edit) = (mgr.clone(), mgr.clone(), e.clone());
    Element::row()
        .cross(Align::Center)
        .spacing(6)
        .child(
            Element::button("编辑")
                .small()
                .outline_soft()
                .on_click(move |_| m_edit.open_universal_edit(&e_edit)),
        )
        .child(
            Element::button("删除")
                .small()
                .outline_soft()
                .on_click(move |_| m_del.request_delete_universal_entry(&e)),
        )
}

fn row_menu(mgr: &DictManagerState, row: usize) -> Vec<MenuItem> {
    let Some(e) = mgr.universal_row(row) else {
        return Vec::new();
    };
    let (m_edit, m_copy, m_del) = (mgr.clone(), mgr.clone(), mgr.clone());
    let (e_edit, text, e_del) = (e.clone(), e.text.clone(), e);
    vec![
        MenuItem::run("编辑…", move |_| m_edit.open_universal_edit(&e_edit), false),
        MenuItem::run(
            "复制文字",
            move |_| super::view::copy_to_clipboard(&m_copy, &text),
            false,
        ),
        MenuItem::separator(),
        MenuItem::run(
            "删除",
            move |_| m_del.request_delete_universal_entry(&e_del),
            false,
        )
        .danger(),
    ]
}

/// 词条对话框：文字、拼音（可空）、权重（可空）。
pub(crate) fn build_entry_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let d = mgr.uni.edit.clone();
    let field = |label: &'static str, input: Element| {
        Element::row()
            .width_match()
            .cross(Align::Center)
            .spacing(8)
            .child(
                Element::label(label)
                    .font_size(12.5)
                    .fg_role(Role::TextMuted)
                    .width(48),
            )
            .child(input.weight(1.0))
    };
    let submit = |m: DictManagerState| move |_: &mut EventCtx| m.submit_universal_edit();
    let err = d.error;
    let body = dialog_body()
        .child(field(
            "文字",
            Element::text_input(d.text, "词条").on_submit(submit(mgr.clone())),
        ))
        .child(field(
            "拼音",
            Element::text_input(d.pinyin, "可空，音节用空格分开，如 shen du")
                .on_submit(submit(mgr.clone())),
        ))
        .child(field(
            "权重",
            Element::text_input(d.weight, "可空，0–9999").on_submit(submit(mgr.clone())),
        ))
        .child(
            Element::label("拼音留空时按各方案自动注音；权重留空用默认。")
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(2),
        )
        .child(
            Element::label_signal(err)
                .font_size(12.0)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(2)
                .visible_when(move || !err.get().is_empty()),
        );
    let (m_cancel, m_ok) = (mgr.clone(), mgr.clone());
    let footer = dialog_footer()
        .child(Element::leaf().weight(1.0))
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| m_cancel.cancel_universal_edit()),
        )
        .child(
            Element::button("确定")
                .small()
                .on_click(move |_| m_ok.submit_universal_edit()),
        );
    let content = dialog_frame(420, dialog_header(d.title), body, Some(footer));
    Element::dialog(d.visible, content)
}

fn build_pagination(mgr: &DictManagerState) -> Element {
    let (m_prev, e_prev, m_next, e_next) = (mgr.clone(), mgr.clone(), mgr.clone(), mgr.clone());
    Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .padding_xy(2, 4)
        .child(
            Element::label_signal(mgr.uni.page_text)
                .font_size(11.5)
                .fg_role(Role::TextMuted)
                .max_lines(1)
                .weight(1.0),
        )
        .child(
            Element::button("‹ 上一页")
                .small()
                .outline_soft()
                .enabled_when(move || e_prev.universal_has_prev())
                .on_click(move |_| m_prev.universal_prev_page()),
        )
        .child(
            Element::button("下一页 ›")
                .small()
                .outline_soft()
                .enabled_when(move || e_next.universal_has_next())
                .on_click(move |_| m_next.universal_next_page()),
        )
}

/// 导入确认对话框：说明行（文件、条数、将生效的方案）、显示名、导入后启用、提示。
pub(crate) fn build_import_dialog(mgr: &DictManagerState) -> Element {
    use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
    let d = mgr.uni.import.clone();
    let (err, warn, updating) = (d.name_error, d.warn, d.updating);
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
            Element::text_input(d.name, "通用词库的名字")
                .weight(1.0)
                .on_submit(move |_| m_sub.submit_universal_import()),
        );
    let (name_v, m_name) = (d.name, mgr.clone());
    let body = dialog_body()
        .child(
            Element::label_signal(d.info)
                .font_size(12.5)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(6),
        )
        .child(name_row.visible_when(move || !updating.get()))
        .child(
            Element::label_signal(err)
                .font_size(12.0)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(1)
                .visible_when(move || !err.get().is_empty()),
        )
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
                .max_lines(3)
                .visible_when(move || !warn.get().is_empty()),
        )
        .child(reactive_effect(
            move || name_v.version(),
            move || m_name.on_universal_import_name_changed(),
        ));
    let (m_cancel, m_ok, m_ready) = (mgr.clone(), mgr.clone(), mgr.clone());
    let footer = dialog_footer()
        .child(Element::leaf().weight(1.0))
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| m_cancel.cancel_universal_import()),
        )
        .child(
            Element::button(d.ok_label)
                .small()
                .on_click(move |_| m_ok.submit_universal_import())
                .enabled_when(move || m_ready.universal_import_ready()),
        );
    let content = dialog_frame(460, dialog_header(d.title), body, Some(footer));
    Element::dialog(d.visible, content)
}
