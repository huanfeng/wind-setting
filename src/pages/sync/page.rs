//! 同步页的卡片：服务器、设备互联、状态、设备、内容、安全；未配置时只有服务器卡（二级导航也只列它）。

use std::cell::RefCell;
use std::rc::Rc;

use windui::prelude::*;

use super::clip::BTN_VIEW;
use super::dialogs::{btn, btn2, dialog_frame_w};
use super::{ANCHOR, SyncUi, model::*};
use crate::search::anchor;
use crate::state::AppState;
use crate::widgets::{
    CardItem, Vis, card_pad, list_heading_ext, list_row, section_items, setting_row,
    setting_row_desc_signal,
};

/// 一张卡：`(二级导航名, 卡片, 何时显示)`；导航名为空的不进二级导航。
pub type Card = (Option<&'static str>, Element, Vis);

/// 二级导航与卡片标题；未配置时只显示第一项。
pub(super) const NAV: [&str; 6] = ["服务器", "设备互联", "状态", "设备", "内容", "安全"];
/// 设备卡的搜索锚点（搜「本机」「设备号」「显示名称」「设备」落到这张卡）。
pub const DEVICES_ANCHOR: &str = "sync:devices";
/// 同步密钥对话框的标题（入口是服务器卡里的一行）。
pub(super) const KEY_TITLE: &str = "同步密钥";
/// 内容卡标题；二级导航里叫「内容」。
pub(super) const CONTENT_TITLE: &str = "同步内容";
pub(super) const ROW_DEVICES: &str = "设备";
pub(super) const ROW_DEVICES_DIALOG: &str = "设备名册";
const DEVICES_W: i32 = 600;
const DEVICES_LIST_H: i32 = 360;
pub(super) const BTN_MODIFY: &str = "修改…";
pub(super) const ROW_GROUP: &str = "同步组";
pub(super) const ROW_USAGE: &str = "已用空间";
/// 官方同步：服务器卡的账号中心按钮与重新登录行。
pub(super) const BTN_ACCOUNT: &str = "账号中心";
pub(super) const ROW_RELOGIN: &str = "需要登录";
pub(super) const RELOGIN_DESC: &str = "登录已失效或尚未登录，登录后继续同步";
pub(super) const BTN_RELOGIN: &str = "重新登录";

/// 未配置时服务器卡首行的介绍。
pub(super) const WIZARD_INTRO: &str = "用官方同步、WebDAV 或 S3 在多台设备间同步，数据先在本机加密";
/// 已配置时服务器卡首行的标题前缀，后接存储类型（「已配置 · 官方同步」）。
pub(super) const WIZARD_CONFIGURED: &str = "已配置";

/// 已配置时首行的标题。
pub(super) fn configured_title(kind: StorageKind) -> String {
    let name = match kind {
        StorageKind::Official => "官方同步",
        StorageKind::Webdav => "WebDAV",
        StorageKind::S3 => "S3",
        StorageKind::Unknown => return WIZARD_UNKNOWN.to_string(),
    };
    format!("{WIZARD_CONFIGURED} · {name}")
}
/// 未加入但留有配置时服务器卡首行的标题。
pub(super) const WIZARD_PARTIAL: &str = "未完成配置";
/// 已保存的存储类型本版本不认识时服务器卡首行的标题。
pub(super) const WIZARD_UNKNOWN: &str = "需要更新版本";
pub(super) const BTN_IMPORT_LINK: &str = "从配置文本导入…";
pub(super) const BTN_EXPORT_LINK: &str = "导出配置文本…";
pub(super) const BTN_CLEAR: &str = "清除同步配置…";

pub(super) fn wizard_button(configured: bool) -> &'static str {
    if configured {
        "重新配置…"
    } else {
        "开始配置…"
    }
}

/// 第 `i` 张卡是否显示：未配置时只有服务器卡与设备互联卡（设备互联不需要存储），
/// 其余卡里没有能操作的东西。
pub(super) fn card_shown(i: usize, configured: bool) -> bool {
    i == 0 || i == super::clip::NAV_IDX || configured
}

/// 同步页的卡片。
pub fn build_page(_app: &Rc<RefCell<AppState>>, state: &AppState) -> Vec<Card> {
    let ui = state.sync.clone();
    ui.load_once();
    super::dialogs::mount(&ui, state);

    let cfg = ui.configured;
    // 定长数组：卡数与 NAV 不一致时编译不过，zip 不会悄悄截断。
    let cards: [Element; NAV.len()] = [
        anchor::wrap(server_card(&ui), ANCHOR, state.jump),
        super::clip::hub_card(&ui, state.tab),
        status_card(&ui),
        anchor::wrap(devices_card(&ui), DEVICES_ANCHOR, state.jump),
        content_card(&ui),
        security_card(&ui),
    ];
    let mut out: Vec<Card> = NAV
        .iter()
        .zip(cards)
        .enumerate()
        .map(|(i, (name, el))| (Some(*name), el, vis(move || card_shown(i, cfg.get()))))
        .collect();
    // 设备互联放在最下面，与数据配置同步分开；同步剪贴板、文件互传是它里面的两个子分类。
    let hub = out.remove(super::clip::NAV_IDX);
    let hub = if wind_sync_ipc::ANY_FILE {
        // 搜索「文件互传」落到这张卡
        (
            hub.0,
            anchor::wrap(hub.1, super::transfer::ANCHOR, state.jump),
            hub.2,
        )
    } else {
        hub
    };
    out.push(hub);
    out
}

fn vis(f: impl Fn() -> bool + 'static) -> Vis {
    Rc::new(f)
}

/// 右侧的值文字（设备号、时间等）。
fn value(text: Signal<String>) -> Element {
    Element::label_signal(text)
        .font_size(13.0)
        .fg_role(Role::TextMuted)
        .max_lines(1)
}

fn value_and(text: Signal<String>, button: Element) -> Element {
    Element::row()
        .cross(Align::Center)
        .spacing(12)
        .child(value(text))
        .child(button)
}

/// 服务器卡：配置的唯一入口。未配置时是介绍 + 开始配置；已配置时首行是「已配置 · 类型」与账号或服务器信息
/// （官方同步另有「账号中心」），下面是重新登录、已用空间、同步密钥；末行是配置文本的导入导出与清除同步配置。
fn server_card(ui: &SyncUi) -> Element {
    let (installed, busy, cfg, residue) = (ui.installed, ui.busy, ui.configured, ui.has_residue);
    let (unknown, kind) = (ui.storage_unknown, ui.storage_kind);
    let ready = move || installed.get() && !busy.get();
    let (u_start, u_import, u_export, u_clear) = (ui.clone(), ui.clone(), ui.clone(), ui.clone());
    let (u_resume, u_redo) = (ui.clone(), ui.clone());
    let actions = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .padding_xy(0, 10)
        .child(
            btn2(BTN_EXPORT_LINK)
                .enabled_when(ready)
                .on_click(move |_| u_export.open_link_export())
                .visible_when(move || cfg.get()),
        )
        .child(
            btn2(BTN_IMPORT_LINK)
                .enabled_when(ready)
                .on_click(move |_| u_import.open_wizard_link()),
        )
        .child(Element::leaf().weight(1.0))
        .child(
            Element::button(BTN_CLEAR)
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_clear.open_clear_dialog())
                .visible_when(move || cfg.get() || residue.get()),
        );
    let mut items = vec![
        CardItem::RowWhen(
            Element::label(
                "未安装同步组件（wind_input_sync），暂不能使用。请重新运行安装程序并选择包含数据同步。",
            )
            .font_size(12.5)
            .fg_role(Role::Warning)
            .width_match()
            .max_lines(3)
            .padding_xy(0, 10),
            vis(move || !installed.get()),
        ),
        CardItem::RowWhen(
            setting_row(
                WIZARD_INTRO,
                None,
                btn(wizard_button(false))
                    .enabled_when(ready)
                    .on_click(move |_| u_start.open_wizard()),
            ),
            vis(move || !cfg.get() && !residue.get()),
        ),
        CardItem::RowWhen(
            setting_row_desc_signal(
                WIZARD_PARTIAL,
                ui.residue_line,
                btn(wizard_button(false))
                    .enabled_when(ready)
                    .on_click(move |_| u_resume.open_wizard()),
            ),
            vis(move || !cfg.get() && residue.get() && !unknown.get()),
        ),
        CardItem::RowWhen(
            setting_row_desc_signal(
                WIZARD_UNKNOWN,
                ui.residue_line,
                btn(wizard_button(true))
                    .enabled_when(ready)
                    .on_click(move |_| u_redo.open_wizard()),
            ),
            vis(move || !cfg.get() && unknown.get()),
        ),
    ];
    // 标题随类型变：每种类型一行，按已保存的类型显示其一
    for k in [StorageKind::Official, StorageKind::Webdav, StorageKind::S3] {
        items.push(CardItem::RowWhen(
            setting_row_desc_signal(
                &configured_title(k),
                ui.storage_detail,
                header_buttons(ui, k),
            ),
            vis(move || cfg.get() && kind.get() == k),
        ));
    }
    items.extend(storage_rows(ui));
    // 没配存储时也显示（设备互联同样用这把密钥）
    items.push(super::key::key_row(ui));
    items.push(CardItem::Row(actions));
    section_items(NAV[0], items)
}

/// 已配置首行右侧：官方同步先给「账号中心」（有地址时），再给「重新配置…」。
fn header_buttons(ui: &SyncUi, kind: StorageKind) -> Element {
    let (installed, busy, manage) = (ui.installed, ui.busy, ui.manage_url);
    let u_again = ui.clone();
    let again = btn2(wizard_button(true))
        .enabled_when(move || installed.get() && !busy.get())
        .on_click(move |_| u_again.open_wizard());
    if kind != StorageKind::Official {
        return again;
    }
    Element::row()
        .cross(Align::Center)
        .spacing(8)
        .child(
            btn2(BTN_ACCOUNT)
                .visible_when(move || !manage.get().is_empty())
                .on_click(move |ctx| {
                    if let Err(e) = crate::open_external::open_url(&manage.get()) {
                        ctx.toast_err(e);
                    }
                }),
        )
        .child(again)
}

/// 已配置时的存储行：登录失效时的「重新登录」、已用空间与它的警示。
/// 用量取账号口径（官方同步），满额与只读用警示色。
fn storage_rows(ui: &SyncUi) -> Vec<CardItem> {
    let (busy, cfg) = (ui.busy, ui.configured);
    let (u_refresh, u_detail, u_relogin) = (ui.clone(), ui.clone(), ui.clone());
    let (usage_busy, ready, syncing) = (ui.usage_busy, ui.usage_ready, ui.syncing);
    let (relogin, warn) = (ui.needs_relogin, ui.usage_warn);
    vec![
        CardItem::RowWhen(
            setting_row(
                ROW_RELOGIN,
                Some(RELOGIN_DESC),
                btn(BTN_RELOGIN)
                    .enabled_when(move || !busy.get())
                    .on_click(move |_| u_relogin.open_relogin()),
            ),
            vis(move || cfg.get() && relogin.get()),
        ),
        CardItem::RowWhen(
            setting_row_desc_signal(
                ROW_USAGE,
                ui.usage_desc,
                Element::row()
                    .cross(Align::Center)
                    .spacing(12)
                    .child(value(ui.usage_line))
                    .child(
                        btn2("刷新")
                            .enabled_when(move || {
                                !busy.get() && !usage_busy.get() && !syncing.get()
                            })
                            .on_click(move |_| u_refresh.refresh_usage()),
                    )
                    .child(
                        btn2("明细…")
                            .visible_when(move || ready.get())
                            .on_click(move |_| u_detail.open_usage_dialog()),
                    ),
            ),
            vis(move || cfg.get()),
        ),
        CardItem::RowWhen(
            Element::label_signal(warn)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(3)
                .padding_xy(0, 10),
            vis(move || cfg.get() && !warn.get().is_empty()),
        ),
    ]
}

fn status_card(ui: &SyncUi) -> Element {
    let busy = ui.busy;
    let (u_now, u_id, u_dup, u_mass, u_conf) =
        (ui.clone(), ui.clone(), ui.clone(), ui.clone(), ui.clone());
    let (needs_identity, dup) = (ui.needs_identity, ui.dup_device);
    let can_sync = ui.can_sync;
    let (error, notice, mass) = (ui.error, ui.notice, ui.mass_text);
    let conflicts = ui.conflict_summary;
    let u_int = ui.clone();
    let (interval, mode) = (ui.interval, ui.mode);
    let interval_saver = crate::pages::dict::reactive::reactive_effect(
        move || {
            interval
                .version()
                .wrapping_mul(31)
                .wrapping_add(mode.version())
        },
        move || u_int.save_interval(),
    );
    let (u_master, enabled) = (ui.clone(), ui.enabled);
    section_items(
        NAV[2],
        vec![
            CardItem::Row(setting_row(
                "数据同步",
                Some("关闭后暂停同步，配置都保留"),
                Element::switch(enabled).on_switch_change(move |_ctx, on| u_master.set_master(on)),
            )),
            CardItem::Row(setting_row_desc_signal(
                "状态",
                ui.pending,
                value_and(
                    ui.phase,
                    btn("立即同步")
                        .enabled_when(move || can_sync.get() && enabled.get() && !busy.get())
                        .on_click(move |_| u_now.sync_now()),
                ),
            )),
            CardItem::RowWhen(
                setting_row(
                    "需要确认本机身份",
                    None,
                    btn("确认身份…")
                        .enabled_when(move || !busy.get())
                        .on_click(move |_| u_id.open_identity_dialog()),
                ),
                vis(move || needs_identity.get()),
            ),
            CardItem::RowWhen(
                Element::row()
                    .width_match()
                    .cross(Align::Center)
                    .spacing(12)
                    .padding_xy(0, 10)
                    .child(
                        Element::label_signal(error)
                            .font_size(12.5)
                            .fg_role(Role::Danger)
                            .max_lines(4)
                            .weight(1.0),
                    )
                    .child(
                        btn2("给本机改号…")
                            .visible_when(move || dup.get())
                            .on_click(move |_| u_dup.open_rename_dialog()),
                    ),
                vis(move || !error.get().is_empty()),
            ),
            CardItem::RowWhen(
                Element::label_signal(notice)
                    .font_size(12.5)
                    .fg_role(Role::TextMuted)
                    .width_match()
                    .max_lines(4)
                    .padding_xy(0, 10),
                vis(move || !notice.get().is_empty()),
            ),
            CardItem::RowWhen(
                setting_row_desc_signal(
                    "同步已暂停",
                    mass,
                    Element::button("确认删除…")
                        .small()
                        .danger()
                        .enabled_when(move || !busy.get())
                        .on_click(move |_| u_mass.request_mass_delete()),
                ),
                vis(move || !mass.get().is_empty()),
            ),
            CardItem::Row(setting_row("上次成功", None, value(ui.last_ok))),
            CardItem::RowWhen(
                setting_row(
                    "冲突",
                    Some("两台设备改了同一个文件，需要你决定保留哪份"),
                    value_and(
                        conflicts,
                        btn2("查看…").on_click(move |_| u_conf.conflicts_dialog.set(true)),
                    ),
                ),
                vis(move || !conflicts.get().is_empty()),
            ),
            CardItem::Row(setting_row(
                "同步方式",
                Some(MODE_DESC),
                Element::row()
                    .cross(Align::Center)
                    .child(Element::segmented(SyncMode::LABELS.to_vec(), mode))
                    .child(interval_saver),
            )),
            // 手动模式不按间隔跑，间隔没有意义
            CardItem::RowWhen(
                setting_row(
                    "同步间隔",
                    Some(INTERVAL_DESC),
                    Element::number_input(interval, 1.0, MAX_INTERVAL_MIN as f64, 1.0).unit("分钟"),
                ),
                vis(move || SyncMode::from_index(mode.get()) != SyncMode::Manual),
            ),
        ],
    )
}

/// 设备卡：本机的显示名称、设备号、同步组（各自的对话框改），末行「设备」是名册摘要，
/// 完整名册在「查看…」对话框里（见 [`devices_dialog`]，行数不定长不放在页面上）。
fn devices_card(ui: &SyncUi) -> Element {
    let (u_rename, u_group, needs_identity) = (ui.clone(), ui.clone(), ui.needs_identity);
    let name = ui.name_line;
    let u_rename2 = u_rename.clone();
    let (line, err, u_view) = (ui.devices_line, ui.devices_err, ui.clone());
    let summary = Element::row()
        .cross(Align::Center)
        .spacing(12)
        .child(
            Element::label_signal(line)
                .font_size(13.0)
                .fg_role(Role::TextMuted)
                .max_lines(1)
                .visible_when(move || err.get().is_empty()),
        )
        .child(
            Element::label_signal(line)
                .font_size(13.0)
                .fg_role(Role::Warning)
                .max_lines(1)
                .visible_when(move || !err.get().is_empty()),
        )
        .child(btn2(BTN_VIEW).on_click(move |_| u_view.open_devices_dialog()));
    section_items(
        NAV[3],
        vec![
            CardItem::Row(setting_row(
                "显示名称",
                None,
                value_and(
                    name,
                    btn2(BTN_MODIFY).on_click(move |_| u_rename2.open_rename_dialog()),
                ),
            )),
            CardItem::Row(setting_row(
                "设备号",
                None,
                value_and(
                    ui.device,
                    btn2(BTN_MODIFY).on_click(move |_| u_rename.open_rename_dialog()),
                ),
            )),
            CardItem::Row(setting_row(
                ROW_GROUP,
                None,
                value_and(
                    ui.group_line,
                    // 身份未确认时 core 拒绝换组，先置灰
                    btn2(BTN_MODIFY)
                        .enabled_when(move || !needs_identity.get())
                        .on_click(move |_| u_group.open_group_dialog()),
                ),
            )),
            CardItem::Row(setting_row(ROW_DEVICES, None, summary)),
        ],
    )
}

/// 设备名册对话框：固定宽高，列表区内部滚动；按组分列，本组在前；本机标「本机」，
/// 其他设备可移除（二次确认）。
pub(super) fn devices_dialog(ui: &SyncUi) -> Element {
    let (u, group, devices_err) = (ui.clone(), ui.group, ui.devices_err);
    let (u_purge, purge_text, busy) = (ui.clone(), ui.purge_text, ui.busy);
    let visible = ui.devices_dialog;
    let list = Element::switcher(ui.devices, move |devs: Vec<DeviceView>| {
        let today = chrono::Local::now().date_naive();
        let mut col = Element::col().width_match();
        for (gi, g) in group_devices(&devs, &group.get()).into_iter().enumerate() {
            let title = format!("{} · {} 台", g.name, g.devices.len());
            col = col.child(list_heading_ext(&title, None, gi == 0));
            for (i, d) in g.devices.into_iter().enumerate() {
                let row = device_row(&u, &d, today);
                col = col.child(if i == 0 { card_pad(row) } else { list_row(row) });
            }
        }
        col
    });
    let hint = ui.devices_hint;
    let (u_refresh, loading) = (ui.clone(), ui.devices_loading);
    let body = Element::col()
        .width_match()
        .child(
            Element::label_signal(devices_err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(3)
                .padding_xy(16, 10)
                .visible_when(move || !devices_err.get().is_empty()),
        )
        .child(
            Element::label_signal(hint)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(2)
                .padding_xy(16, 10)
                .visible_when(move || !hint.get().is_empty()),
        )
        .child(list)
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(12)
                .padding_xy(16, 10)
                .child(
                    Element::label_signal(purge_text)
                        .font_size(13.0)
                        .fg_role(Role::TextMuted)
                        .max_lines(1)
                        .weight(1.0),
                )
                .child(
                    btn2("清除…")
                        .enabled_when(move || !busy.get())
                        .on_click(move |_| u_purge.request_purge()),
                )
                .visible_when(move || !purge_text.get().is_empty()),
        );
    let b = Element::scroll()
        .width_match()
        .height(DEVICES_LIST_H)
        .child(body);
    // 读取在途时换成置灰的「刷新中…」：存储慢（WebDAV 网盘）时要让人看得出它在工作，而不是按钮失灵
    let footer = Element::row()
        .spacing(8)
        .child(
            btn2("刷新")
                .on_click(move |_| u_refresh.refresh_devices_clicked())
                .visible_when(move || !loading.get()),
        )
        .child(
            btn2("刷新中…")
                .enabled_when(|| false)
                .visible_when(move || loading.get()),
        )
        .child(btn("关闭").on_click(move |_| visible.set(false)));
    Element::dialog_closable(
        visible,
        dialog_frame_w(DEVICES_W, ROW_DEVICES_DIALOG, b, footer),
        move |_| visible.set(false),
    )
}

fn device_row(ui: &SyncUi, d: &DeviceView, today: chrono::NaiveDate) -> Element {
    let mut title = Element::row().cross(Align::Center).spacing(8).child(
        Element::label(d.title())
            .font_size(13.5)
            .fg_role(Role::Text),
    );
    if d.is_self {
        title = title.child(Element::badge("本机"));
    }
    let left = Element::col().weight(1.0).spacing(3).child(title).child(
        Element::label(d.detail(today))
            .font_size(12.0)
            .fg_role(Role::TextMuted),
    );
    let mut row = Element::row()
        .width_match()
        .cross(Align::Center)
        .padding_xy(0, 10)
        .child(left);
    if d.removable() {
        let (u, d2, busy) = (ui.clone(), d.clone(), ui.busy);
        row = row.child(
            btn2("移除…")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.request_remove(&d2)),
        );
    }
    row
}

/// 同步内容卡：学习类三项与资源类三项各一个开关，改了即存。
/// 资源类体量大，关闭即整类退出同步（本机文件保留，其他设备不受影响）。
fn content_card(ui: &SyncUi) -> Element {
    let (u1, u2, u3) = (ui.clone(), ui.clone(), ui.clone());
    let (u4, u5, u6) = (ui.clone(), ui.clone(), ui.clone());
    let (on_s, on_t, on_e) = (ui.content_schemas, ui.content_themes, ui.content_extensions);
    section_items(
        CONTENT_TITLE,
        vec![
            CardItem::Heading("学习与统计".into()),
            CardItem::Row(setting_row(
                "学习数据",
                Some("临时词、选词计数、联想历史"),
                Element::switch(ui.content_learned)
                    .on_switch_change(move |_ctx, on| u1.set_content(|c| c.learned = on)),
            )),
            CardItem::Row(setting_row(
                "补全历史",
                Some("邮箱后缀、网址、快捷输入历史"),
                Element::switch(ui.content_completion)
                    .on_switch_change(move |_ctx, on| u2.set_content(|c| c.completion = on)),
            )),
            CardItem::Row(setting_row(
                "打字统计",
                Some("本机统计上传、其他设备统计下载"),
                Element::switch(ui.content_stats)
                    .on_switch_change(move |_ctx, on| u3.set_content(|c| c.stats = on)),
            )),
            CardItem::Heading("文件".into()),
            CardItem::Row(setting_row_desc_signal(
                "方案",
                ui.schemas_desc,
                Element::switch(ui.content_schemas)
                    .on_switch_change(move |_ctx, on| u6.set_content(|c| c.schemas = on)),
            )),
            CardItem::Row(setting_row_desc_signal(
                "主题",
                ui.themes_desc,
                Element::switch(ui.content_themes)
                    .on_switch_change(move |_ctx, on| u4.set_content(|c| c.themes = on)),
            )),
            CardItem::Row(setting_row_desc_signal(
                "扩展",
                ui.extensions_desc,
                Element::switch(ui.content_extensions)
                    .on_switch_change(move |_ctx, on| u5.set_content(|c| c.extensions = on)),
            )),
            CardItem::RowWhen(
                Element::label(RESOURCE_OFF_HINT)
                    .font_size(12.5)
                    .fg_role(Role::TextMuted)
                    .width_match()
                    .max_lines(3)
                    .padding_xy(0, 10),
                vis(move || !(on_s.get() && on_t.get() && on_e.get())),
            ),
        ],
    )
}

fn security_card(ui: &SyncUi) -> Element {
    let (busy, writable) = (ui.busy, ui.remote_writable);
    let u_reset = ui.clone();
    section_items(
        NAV[5],
        vec![
            CardItem::Row(setting_row(
                "重置远端",
                Some(RESET_DESC),
                Element::button("重置远端…")
                    .small()
                    .danger()
                    .enabled_when(move || !busy.get() && writable.get())
                    .on_click(move |_| u_reset.open_reset_dialog()),
            )),
            CardItem::RowWhen(
                Element::label(RESET_READ_ONLY)
                    .font_size(12.5)
                    .fg_role(Role::Warning)
                    .width_match()
                    .max_lines(2)
                    .padding_xy(0, 10),
                vis(move || !writable.get()),
            ),
        ],
    )
}
