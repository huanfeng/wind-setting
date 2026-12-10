//! 同步页的对话框。

use windui::prelude::*;

use super::{SyncUi, model::*};
use crate::state::AppState;

/// 本页全部对话框挂到字段注册表的 `dialogs`（同扩展程序卡），随页面生命周期。
pub(super) fn mount(ui: &SyncUi, state: &AppState) {
    let all = [
        super::wizard::wizard_dialog(ui),
        super::wizard::identity_dialog(ui),
        key_view_dialog(ui),
        link_export_dialog(ui),
        clear_dialog(ui),
        conflicts_dialog(ui),
        conflict_confirm_dialog(ui),
        mass_delete_dialog(ui),
        reset_dialog(ui),
        remove_device_dialog(ui),
        purge_dialog(ui),
        usage_dialog(ui),
        rename_dialog(ui),
        group_dialog(ui),
        base_dialog(ui),
    ];
    state.fields.dialogs.borrow_mut().extend(all);
    state
        .fields
        .dialogs
        .borrow_mut()
        .extend(super::clip::clip_dialogs(ui));
    if wind_sync_ipc::ANY_FILE {
        state
            .fields
            .dialogs
            .borrow_mut()
            .extend(super::transfer::transfer_dialogs(ui));
    }
}

fn dialog_frame(title: &str, body: Element, footer: Element) -> Element {
    dialog_frame_w(460, title, body, footer)
}

pub(super) fn dialog_frame_w(width: i32, title: &str, body: Element, footer: Element) -> Element {
    Element::col()
        .width(width)
        .bg_role(Role::Surface)
        .border_role(Role::Border, 1)
        .corner(12.0)
        .shadow(Shadow::new(0.0, 16.0, 40.0, Color::rgba(0, 0, 0, 130)))
        .child(
            Element::label(title)
                .font_size(14.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .width_match()
                .padding_xy(18, 14),
        )
        .child(Element::divider())
        .child(body)
        .child(Element::divider())
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .padding_xy(16, 12)
                .spacing(8)
                .child(Element::leaf().weight(1.0))
                .child(footer),
        )
}

fn mass_delete_dialog(ui: &SyncUi) -> Element {
    let visible = ui.mass_dialog;
    let body = Element::col().width_match().padding_xy(18, 14).child(
        Element::label(
            "这些文件在本机看似被删除。确认后，这些删除会同步到所有设备，其他设备上对应的文件也会被删掉。请确认不是误操作。",
        )
        .font_size(12.5)
        .fg_role(Role::Warning)
        .width_match()
        .max_lines(5),
    );
    let (u, busy, g) = (ui.clone(), ui.busy, ui.mass_guard.clone());
    let footer = Element::row()
        .spacing(8)
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| {
                    g.disarm();
                    visible.set(false);
                }),
        )
        .child(
            Element::button("确认删除并同步")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.confirm_mass_delete()),
        );
    Element::dialog(visible, dialog_frame("确认大批量删除", body, footer))
}

fn remove_device_dialog(ui: &SyncUi) -> Element {
    let visible = ui.remove_dialog;
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(8)
        .child(
            Element::label_signal(ui.remove_name.map(|n| format!("移除设备：{n}")))
                .font_size(13.0)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(2),
        )
        .child(
            Element::label(REMOVE_DEVICE_WARN)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(6),
        );
    let (u, busy, g) = (ui.clone(), ui.busy, ui.remove_guard.clone());
    let footer = Element::row()
        .spacing(8)
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| {
                    g.disarm();
                    visible.set(false);
                }),
        )
        .child(
            Element::button("移除")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.confirm_remove()),
        );
    Element::dialog(visible, dialog_frame("移除设备", body, footer))
}

/// 清除已移除设备留在远端的学习数据：列出设备号，确认后逐个清除。
fn purge_dialog(ui: &SyncUi) -> Element {
    let visible = ui.purge_dialog;
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(8)
        .child(
            Element::label_signal(
                ui.removed_with_data
                    .map(|d| format!("设备：{}", d.join("、"))),
            )
            .font_size(13.0)
            .fg_role(Role::Text)
            .width_match()
            .max_lines(4),
        )
        .child(
            Element::label(PURGE_WARN)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(4),
        );
    let (u, busy, g) = (ui.clone(), ui.busy, ui.purge_guard.clone());
    let footer = Element::row()
        .spacing(8)
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| {
                    g.disarm();
                    visible.set(false);
                }),
        )
        .child(
            Element::button("清除")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.confirm_purge()),
        );
    Element::dialog(visible, dialog_frame("清除已移除设备的数据", body, footer))
}

/// 空间占用明细：分类、各设备、存储服务给出的用量。
fn usage_dialog(ui: &SyncUi) -> Element {
    let visible = ui.usage_dialog;
    let rows = Element::switcher(ui.usage_rows, |rows: Vec<(String, String)>| {
        let mut col = Element::col().width_match().spacing(8);
        for (label, value) in rows {
            col = col.child(
                Element::row()
                    .width_match()
                    .cross(Align::Center)
                    .spacing(12)
                    .child(
                        Element::label(label)
                            .font_size(12.5)
                            .fg_role(Role::Text)
                            .max_lines(1)
                            .weight(1.0),
                    )
                    .child(
                        Element::label(value)
                            .font_size(12.5)
                            .fg_role(Role::TextMuted)
                            .max_lines(1),
                    ),
            );
        }
        col
    });
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(10)
        .child(rows)
        .child(
            Element::label_signal(ui.usage_desc)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(3),
        )
        .child(muted(USAGE_NOTE));
    Element::dialog_closable(
        visible,
        dialog_frame(
            "空间占用",
            body,
            btn("关闭").on_click(move |_| visible.set(false)),
        ),
        move |_| visible.set(false),
    )
}

/// 改号与显示名称：两项都不变时保存只关框。
fn rename_dialog(ui: &SyncUi) -> Element {
    let visible = ui.rename_dialog;
    let err = ui.rename_err;
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(12)
        .child(field(
            "设备号",
            Element::text_input(ui.rename_id, "小写字母、数字、短横线，最长 24 个字符")
                .width_match(),
        ))
        .child(muted(
            "设备号用来区分同一存储里的各台设备；与另一台设备撞号时，给本机换一个就行。",
        ))
        .child(field(
            "显示名称",
            Element::text_input(ui.rename_name, "其他设备上看到的名字").width_match(),
        ))
        .child(
            Element::label_signal(err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(3)
                .visible_when(move || !err.get().is_empty()),
        );
    let (u, busy) = (ui.clone(), ui.busy);
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            btn("保存")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.save_rename()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame("修改设备名称与设备号", body, footer),
        move |_| visible.set(false),
    )
}

/// 更换组：加入已有组（带替换方向与确认文案）/ 新建独立组 / 重命名本组。
fn group_dialog(ui: &SyncUi) -> Element {
    let visible = ui.group_dialog;
    let (mode, pick, mine, choices) = (
        ui.group_mode,
        ui.group_pick,
        ui.group_mine,
        ui.group_choices,
    );
    let err = ui.group_err;
    let cap = |t: &str| muted(t).padding_xy(22, 0);
    let list = Element::switcher(choices, move |cs: Vec<(String, String)>| {
        let mut col = Element::col().width_match().spacing(6).padding_xy(22, 0);
        match cs.as_slice() {
            [] => col.child(muted("没有可加入的其他组")),
            [(_, label)] => col.child(
                Element::label(format!("加入「{label}」"))
                    .font_size(13.0)
                    .fg_role(Role::Text),
            ),
            _ => {
                for (i, (_, label)) in cs.iter().enumerate() {
                    col = col.child(Element::radio(label.as_str(), pick, i));
                }
                col
            }
        }
    });
    let join = Element::col()
        .width_match()
        .spacing(6)
        .padding_xy(0, 2)
        .child(cap("加入哪个组"))
        .child(list)
        .child(
            Element::col()
                .width_match()
                .spacing(6)
                .child(Element::leaf().height(6))
                .child(cap("以哪边的设置为准"))
                .child(
                    Element::col()
                        .width_match()
                        .spacing(6)
                        .padding_xy(22, 0)
                        .child(Element::radio("用组内设置替换本机", mine, 0))
                        .child(Element::radio("用本机设置替换组内", mine, 1))
                        .child(
                            Element::label_signal(
                                mine.map(|m| join_confirm_text(*m == 0).to_string()),
                            )
                            .font_size(12.5)
                            .fg_role(Role::Warning)
                            .width_match()
                            .max_lines(3),
                        ),
                )
                .visible_when(move || !choices.get().is_empty()),
        )
        .visible_when(move || mode.get() == 0);
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(12)
        .child(Element::radio("加入已有组", mode, 0))
        .child(join)
        .child(Element::radio("新建独立组", mode, 1))
        .child(
            Element::col()
                .width_match()
                .spacing(4)
                .child(Element::text_input(ui.group_new_name, "组名（可不填）").width_match())
                .child(cap("本机退出当前组，单独成组"))
                .visible_when(move || mode.get() == 1),
        )
        .child(Element::radio("重命名本组", mode, 2))
        .child(
            Element::col()
                .width_match()
                .spacing(4)
                .child(Element::text_input(ui.group_rename, "新的组名").width_match())
                .child(cap("只改组的显示名，组内设备不变"))
                .visible_when(move || mode.get() == 2),
        )
        .child(
            Element::label_signal(err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(3)
                .visible_when(move || !err.get().is_empty()),
        );
    let (u, busy) = (ui.clone(), ui.busy);
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            btn("确定")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.save_group()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame("修改同步组", body, footer),
        move |_| visible.set(false),
    )
}

/// 「重置远端…」：照打「重置远端」才能确认；成功后在同一个框里显示新的同步密钥，勾选已保存才能关。
fn reset_dialog(ui: &SyncUi) -> Element {
    let (visible, typed, key, busy) = (ui.reset_dialog, ui.reset_typed, ui.new_key, ui.busy);
    let confirm = Element::col()
        .width_match()
        .spacing(10)
        .child(tone(
            "这会删除远端存储里全部同步数据（含其他设备上传的内容），以本机当前数据重新上传，并生成新的同步密钥。其他设备需要用新密钥重新加入。此操作不可撤销。",
            Role::Danger,
        ))
        .child(field(
            &format!("请输入「{RESET_CONFIRM_WORD}」以确认"),
            Element::text_input(typed, "").width_match(),
        ))
        .visible_when(move || key.get().is_empty());
    let done = Element::col()
        .width_match()
        .spacing(10)
        .child(tone(
            "远端已重置，将以本机数据为准重新上传。新的同步密钥：",
            Role::Success,
        ))
        .child(new_key_block(ui))
        .visible_when(move || !key.get().is_empty());
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .child(confirm)
        .child(done);
    let (u, u2, u3) = (ui.clone(), ui.clone(), ui.clone());
    let key_ack = ui.key_ack;
    let footer = Element::row()
        .spacing(8)
        .child(
            btn2("取消")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u2.close_reset_dialog())
                .visible_when(move || key.get().is_empty()),
        )
        .child(
            Element::button("重置远端")
                .small()
                .danger()
                .enabled_when(move || reset_word_ok(&typed.get()) && !busy.get())
                .on_click(move |_| u.confirm_reset())
                .visible_when(move || key.get().is_empty()),
        )
        .child(
            btn("完成")
                .enabled_when(move || key_ack.get())
                .on_click(move |_| u3.close_reset_dialog())
                .visible_when(move || !key.get().is_empty()),
        );
    Element::dialog(visible, dialog_frame("重置远端", body, footer))
}

/// 显示同步密钥：等宽两行 + 「复制」（复制的是原串）。字体缺失时 windui 回退系统默认。
pub(super) fn key_box(key: Signal<String>) -> Element {
    Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(10)
        .child(
            Element::label_signal(key.map(|k| key_lines(k)))
                .font_family("Consolas")
                .font_size(14.0)
                .fg_role(Role::Text)
                .max_lines(2)
                .bg_role(Role::InputBg)
                .border_role(Role::InputBorder, 1)
                .corner(6.0)
                .padding_xy(12, 8)
                .weight(1.0),
        )
        .child(btn2("复制").on_click(move |ctx| {
            ctx.clipboard_set(&key.get());
            ctx.toast_ok("已复制同步密钥，粘贴后请清空剪贴板");
        }))
}

/// 刚生成的同步密钥：密钥框 + 生成后提示 + 「我已保存同步密钥」。
pub(super) fn new_key_block(ui: &SyncUi) -> Element {
    Element::col()
        .width_match()
        .spacing(8)
        .child(key_box(ui.new_key))
        .child(tone(KEY_SAVED_HINT, Role::Warning))
        .child(Element::checkbox(KEY_ACK, ui.key_ack))
}

/// 粘贴同步密钥的输入框（明文，便于核对）。
pub(super) fn key_input(key: Signal<String>) -> Element {
    Element::text_input(key, KEY_PLACEHOLDER)
        .font_family("Consolas")
        .width_match()
}

pub(super) fn muted(text: &str) -> Element {
    Element::label(text)
        .font_size(12.5)
        .fg_role(Role::TextMuted)
        .width_match()
        .max_lines(5)
}

pub(super) fn tone(text: &str, role: Role) -> Element {
    Element::label(text)
        .font_size(12.5)
        .fg_role(role)
        .width_match()
        .max_lines(5)
}

pub(super) fn field(label: &str, control: Element) -> Element {
    Element::col()
        .width_match()
        .spacing(4)
        .child(Element::label(label).font_size(12.5).fg_role(Role::Text))
        .child(control)
}

pub(super) fn btn(text: &str) -> Element {
    Element::button(text).small()
}

pub(super) fn btn2(text: &str) -> Element {
    Element::button(text).small().outline_soft()
}

/// 存储类型单选列表：一项 = 单选 + 紧贴的说明。
fn storage_kind_choices(pick: Signal<usize>) -> Element {
    STORAGE_CHOICES.iter().enumerate().fold(
        Element::col().width_match().spacing(8),
        |col, (i, (_, label, cap))| {
            col.child(
                Element::col()
                    .width_match()
                    .spacing(2)
                    .child(Element::radio(*label, pick, i))
                    .child(muted(cap).padding_xy(26, 0)),
            )
        },
    )
}

/// 向导第 1 步的存储类型与参数。改了已保存的存储位置时，密码框下方就地提示要重填密码。
pub(super) fn storage_fields(ui: &SyncUi) -> Element {
    let b = ui.backend;
    let is_wd = move || StorageKind::from_choice(b.get()) == StorageKind::Webdav;
    let is_s3 = move || StorageKind::from_choice(b.get()) == StorageKind::S3;
    let is_official = move || StorageKind::from_choice(b.get()) == StorageKind::Official;
    let inp = |s: Signal<String>, ph: &str| Element::text_input(s, ph).width_match();
    let hint = ui.secret_hint;
    let skip = ui.skip_cert_verify;
    let secret = move |s: Signal<String>| {
        Element::switcher(hint, move |h| {
            Element::text_input(s, h)
                .password()
                .reveal_toggle()
                .width_match()
        })
    };
    let u = ui.clone();
    let (wd_pw, s3_pw) = (ui.wd_password, ui.s3_secret);
    let relocated = move || {
        let f = u.storage_form();
        let secret = if f.kind == StorageKind::S3 {
            s3_pw.get()
        } else {
            wd_pw.get()
        };
        relocated_without_secret(&u.saved.borrow(), &f, &secret)
    };
    let relocated_hint =
        move || tone(RELOCATED_HINT, Role::Warning).visible_when(relocated.clone());
    // 改了位置相关字段就重算密码框占位（已保存 / 新位置的密码）。
    let fields = [
        ui.wd_url,
        ui.wd_user,
        ui.s3_endpoint,
        ui.s3_region,
        ui.s3_bucket,
        ui.s3_prefix,
        ui.s3_access_key_id,
    ];
    let (u_hint, backend) = (ui.clone(), ui.backend);
    let hint_updater = crate::pages::dict::reactive::reactive_effect(
        move || fields.iter().map(|f| f.version()).sum::<u64>() + backend.version(),
        move || u_hint.update_secret_hint(),
    );
    let two = |a: Element, b: Element| {
        Element::row()
            .width_match()
            .spacing(12)
            .child(a.weight(1.0))
            .child(b.weight(1.0))
    };
    Element::col()
        .width_match()
        .spacing(12)
        .child(field(
            "存储类型",
            Element::col()
                .width_match()
                .child(storage_kind_choices(ui.backend))
                .child(hint_updater),
        ))
        .child(
            Element::col()
                .width_match()
                .spacing(12)
                .child(field(
                    "WebDAV 地址",
                    inp(ui.wd_url, "https://dav.example.com/dav/"),
                ))
                .child(two(
                    field("用户名", inp(ui.wd_user, "")),
                    field("密码", secret(ui.wd_password)),
                ))
                .child(relocated_hint())
                .visible_when(is_wd),
        )
        .child(
            Element::col()
                .width_match()
                .spacing(12)
                .child(field(
                    "Endpoint",
                    inp(ui.s3_endpoint, "https://s3.example.com"),
                ))
                .child(two(
                    field("Bucket", inp(ui.s3_bucket, "")),
                    field("Region", inp(ui.s3_region, "auto")),
                ))
                .child(two(
                    field("Access Key ID", inp(ui.s3_access_key_id, "")),
                    field("Secret", secret(ui.s3_secret)),
                ))
                .child(relocated_hint())
                .child(two(
                    field("路径前缀（可留空）", inp(ui.s3_prefix, "windinput/")),
                    field(
                        "寻址方式",
                        Element::checkbox("Path-style（MinIO 等自建服务）", ui.s3_path_style),
                    ),
                ))
                .visible_when(is_s3),
        )
        .child(muted(OFFICIAL_LEAD).visible_when(is_official))
        .child(
            Element::col()
                .width_match()
                .spacing(6)
                .visible_when(move || !is_official())
                .child(Element::checkbox(
                    "跳过证书验证（自签名证书的自建服务）",
                    ui.skip_cert_verify,
                ))
                .child(
                    Element::label(SKIP_CERT_WARN)
                        .font_size(12.0)
                        .fg_role(Role::Warning)
                        .width_match()
                        .max_lines(3)
                        .visible_when(move || skip.get()),
                ),
        )
}

/// 「查看…」：只有同步密钥，默认遮住，点眼睛显示；同步密钥回来前显示「正在读取…」，关框即清。
fn key_view_dialog(ui: &SyncUi) -> Element {
    let key = ui.exported_key;
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(10)
        .child(muted(
            "其他设备加入同步时粘贴这串同步密钥。它能解开全部同步数据。",
        ))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(10)
                .child(
                    Element::text_input(key, "正在读取…")
                        .password()
                        .reveal_toggle()
                        .read_only()
                        .font_family("Consolas")
                        .weight(1.0),
                )
                .child(
                    btn2("复制")
                        .enabled_when(move || !key.get().is_empty())
                        .on_click(move |ctx| {
                            ctx.clipboard_set(&key.get());
                            ctx.toast_ok("已复制同步密钥，粘贴后请清空剪贴板");
                        }),
                ),
        )
        .child(tone(
            "同步数据只有用这串密钥才能解开。请离线保存（如密码管理器），不要发给他人或存到网盘；丢失后已同步的数据将无法解开。",
            Role::Warning,
        ));
    let (u, u2) = (ui.clone(), ui.clone());
    Element::dialog_closable(
        ui.export_dialog,
        dialog_frame(
            "同步密钥",
            body,
            btn("完成").on_click(move |_| u.close_export()),
        ),
        move |_| u2.close_export(),
    )
}

/// 「导出配置文本…」：填口令（可留空）后复制；另一台设备在「从配置文本导入…」里粘贴即可加入。
fn link_export_dialog(ui: &SyncUi) -> Element {
    let (u, busy) = (ui.clone(), ui.busy);
    let err = ui.export_err;
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(10)
        .child(muted(
            "配置文本含存储设置与同步密钥。在其他设备的同步页点「从配置文本导入…」，粘贴即可加入。",
        ))
        .child(field(
            "导入口令",
            Element::text_input(ui.export_pass, "至少 8 位，留空则不加密")
                .password()
                .reveal_toggle()
                .width_match(),
        ))
        .child(
            Element::label_signal(err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(2)
                .visible_when(move || !err.get().is_empty()),
        )
        .child(tone(LINK_WARN, Role::Warning));
    let (u_close, u_close2) = (ui.clone(), ui.clone());
    let footer = Element::row()
        .spacing(8)
        .child(btn2("关闭").on_click(move |_| u_close.close_link_export()))
        .child(
            btn("复制配置文本")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.export_link()),
        );
    Element::dialog_closable(
        ui.link_export_dialog,
        dialog_frame("导出配置文本", body, footer),
        move |_| u_close2.close_link_export(),
    )
}

/// 测试连接发现存储目录不存在：问是否创建；「创建」带 `create_base` 重测。
fn base_dialog(ui: &SyncUi) -> Element {
    let body = Element::col().width_match().padding_xy(18, 14).child(
        Element::label_signal(ui.base_addr.map(|a| base_create_prompt(a)))
            .font_size(13.0)
            .fg_role(Role::Text)
            .width_match()
            .max_lines(4),
    );
    let (u_ok, u_cancel, u_x, busy) = (ui.clone(), ui.clone(), ui.clone(), ui.busy);
    let footer = Element::row()
        .spacing(8)
        .child(
            btn2("取消")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_cancel.decline_create_base()),
        )
        .child(
            Element::button("创建")
                .small()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_ok.confirm_create_base()),
        );
    Element::dialog_closable(
        ui.base_dialog,
        dialog_frame("创建存储目录？", body, footer),
        move |_| u_x.decline_create_base(),
    )
}

/// 「清除同步配置…」：说明清掉什么、不动什么，确认后发 `clear_config`。
fn clear_dialog(ui: &SyncUi) -> Element {
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(10)
        .child(tone(CLEAR_WHAT, Role::Danger))
        .child(muted(CLEAR_KEEP))
        .child({
            let (unknown, refreshed) = (ui.clear_unknown, ui.clear_refreshed);
            let u_refresh = ui.clone();
            Element::col()
                .width_match()
                .spacing(8)
                .child(tone(CLEAR_UNKNOWN_TEXT, Role::Warning))
                .child(
                    tone(CLEAR_PENDING_TEXT, Role::Warning).visible_when(move || refreshed.get()),
                )
                .child(
                    Element::row().child(
                        btn2("刷新状态").on_click(move |_| u_refresh.refresh_clear_status()),
                    ),
                )
                .visible_when(move || unknown.get())
        });
    let (unknown, refreshed) = (ui.clear_unknown, ui.clear_refreshed);
    let (u, u_cancel, u_x, busy) = (ui.clone(), ui.clone(), ui.clone(), ui.busy);
    let footer = Element::row()
        .spacing(8)
        .child(
            btn2("取消")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_cancel.close_clear_dialog()),
        )
        .child(
            Element::button("清除")
                .small()
                .danger()
                .enabled_when(move || !busy.get() && (!unknown.get() || refreshed.get()))
                .on_click(move |_| u.confirm_clear()),
        );
    Element::dialog_closable(
        ui.clear_dialog,
        dialog_frame("清除同步配置", body, footer),
        move |_| u_x.close_clear_dialog(),
    )
}

/// 冲突副本列表（同步进程给的路径，新到旧），每条可直接处理。
fn conflicts_dialog(ui: &SyncUi) -> Element {
    let visible = ui.conflicts_dialog;
    let (u, busy) = (ui.clone(), ui.busy);
    let rows = Element::switcher(ui.conflict_paths, move |paths: Vec<String>| {
        let mut col = Element::col().width_match().spacing(10);
        for path in paths {
            let (u_keep, u_copy) = (u.clone(), u.clone());
            let (p_keep, p_copy) = (path.clone(), path.clone());
            col = col.child(
                Element::col()
                    .width_match()
                    .spacing(4)
                    .child(
                        Element::label(path)
                            .font_size(12.5)
                            .fg_role(Role::Text)
                            .width_match()
                            .max_lines(2),
                    )
                    .child(
                        Element::row()
                            .spacing(8)
                            .child(
                                btn2("保留当前版本")
                                    .enabled_when(move || !busy.get())
                                    .on_click(move |_| u_keep.resolve_conflict(&p_keep, false)),
                            )
                            .child(
                                btn2("采用此副本")
                                    .enabled_when(move || !busy.get())
                                    .on_click(move |_| u_copy.resolve_conflict(&p_copy, true)),
                            ),
                    ),
            );
        }
        col
    });
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(10)
        .child(
            Element::label(CONFLICT_HELP)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(4),
        )
        .child(rows);
    let footer = Element::row()
        .spacing(8)
        .child(btn2("打开用户目录").on_click(|ctx| {
            if let Err(e) = crate::log_tools::open_dir(crate::log_tools::DirKind::UserData) {
                ctx.toast_err(format!("打开用户目录失败：{e}"));
            }
        }))
        .child(btn("关闭").on_click(move |_| visible.set(false)));
    Element::dialog(visible, dialog_frame("冲突副本", body, footer))
}

/// 「采用此副本」的二次确认：它会覆盖当前文件。
fn conflict_confirm_dialog(ui: &SyncUi) -> Element {
    let visible = ui.conflict_confirm_dialog;
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(8)
        .child(
            Element::label_signal(ui.conflict_confirm)
                .font_size(12.5)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(3),
        )
        .child(
            Element::label(CONFLICT_USE_COPY_WARN)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(4),
        );
    let (u, busy) = (ui.clone(), ui.busy);
    let confirm = ui.conflict_confirm;
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| {
            confirm.set(String::new());
            visible.set(false);
        }))
        .child(
            Element::button("采用副本")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.confirm_use_copy()),
        );
    Element::dialog(visible, dialog_frame("采用冲突副本", body, footer))
}
