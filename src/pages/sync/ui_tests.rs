use super::*;
use serde_json::json;

#[test]
fn secret_hint_follows_saved_backend_and_has_secret() {
    let ui = SyncUi::new();
    assert_eq!(ui.secret_hint.get(), "未设置");
    ui.apply_form(&Form {
        wd_url: "https://a/dav/".into(),
        wd_user: "u".into(),
        ..Form::default()
    });
    assert_eq!(ui.secret_hint.get(), "如已保存过密码可留空");
    ui.apply_status(&json!({ "installed": true, "has_secret": true }));
    assert!(ui.secret_hint.get().starts_with("已保存"));
}

#[test]
fn status_drives_configured_identity_and_duplicate() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({
        "installed": true, "enabled": true, "joined": true, "needs_identity": true,
        "phase": "error", "last_error": "另一台设备在使用相同设备号（d1），请给本机改号"
    }));
    assert!(ui.configured.get() && ui.needs_identity.get() && ui.dup_device.get());
    ui.apply_status(&json!({ "installed": true, "enabled": false, "joined": true }));
    assert!(ui.configured.get(), "总开关关掉不等于未配置");
    assert!(!ui.enabled.get(), "总开关跟着状态里的 enabled");
    assert!(!ui.dup_device.get());
    ui.apply_status(&json!({ "installed": true, "enabled": false, "joined": false }));
    assert!(!ui.configured.get());
}

#[test]
fn layout_texts_follow_the_spec() {
    use super::page::*;
    assert_eq!(NAV, ["服务器", "设备互联", "状态", "设备", "内容", "安全"]);
    assert_eq!(KEY_TITLE, "同步密钥");
    assert_eq!(configured_title(StorageKind::Official), "已配置 · 官方同步");
    assert_eq!(configured_title(StorageKind::Webdav), "已配置 · WebDAV");
    assert_eq!(configured_title(StorageKind::S3), "已配置 · S3");
    assert_eq!((BTN_MODIFY, ROW_GROUP), ("修改…", "同步组"));
    assert_eq!(
        WIZARD_INTRO,
        "用官方同步、WebDAV 或 S3 在多台设备间同步，数据先在本机加密"
    );
    assert_eq!(
        (wizard_button(false), wizard_button(true)),
        ("开始配置…", "重新配置…")
    );
    assert_eq!(
        (BTN_IMPORT_LINK, BTN_EXPORT_LINK, BTN_CLEAR),
        ("从配置文本导入…", "导出配置文本…", "清除同步配置…")
    );
}

#[test]
fn server_card_shows_kind_and_detail_once_loaded() {
    let ui = SyncUi::new();
    assert_eq!(ui.storage_detail.get(), "");
    ui.apply_form(&Form {
        kind: StorageKind::S3,
        s3_endpoint: "https://s3.example.com".into(),
        s3_bucket: "wind".into(),
        ..Form::default()
    });
    assert_eq!(ui.storage_kind.get(), StorageKind::S3);
    assert_eq!(ui.storage_detail.get(), "https://s3.example.com · w***");
}

#[test]
fn unconfigured_page_shows_only_server_and_clip_cards() {
    use super::page::{NAV, card_shown};
    let shown = |cfg| (0..NAV.len()).filter(|&i| card_shown(i, cfg)).count();
    assert_eq!(shown(false), 2, "服务器卡与剪贴板卡（不需要存储）");
    assert!(card_shown(0, false));
    assert_eq!(shown(true), NAV.len());
}

#[test]
fn hooks_open_their_dialog_signals() {
    let ui = SyncUi::new();
    ui.open_rename_dialog();
    ui.open_group_dialog();
    ui.open_identity_dialog();
    ui.open_wizard();
    assert!(ui.rename_dialog.get() && ui.group_dialog.get());
    assert!(ui.identity_dialog.get() && ui.wizard.get());
}

#[test]
fn key_set_and_link_export_are_separate_dialogs() {
    let ui = SyncUi::new();
    ui.open_link_export();
    assert!(ui.link_export_dialog.get() && !ui.key_set_dialog.get());
    ui.close_link_export();
    assert!(!ui.link_export_dialog.get());
}

fn status_with(phase: &str, err: &str) -> Value {
    json!({ "installed": true, "phase": phase, "last_error": err })
}

const MASS_ERR: &str = "本机有 25/25 个文件看似被删除，为防误删已暂停。确认无误请点「继续同步」";

#[test]
fn mass_delete_status_shows_confirm_not_error() {
    let ui = SyncUi::new();
    ui.apply_status(&status_with("halted", MASS_ERR));
    assert_eq!(ui.mass_text.get(), MASS_ERR);
    assert_eq!(ui.error.get(), "", "不用红色错误样式");
    ui.apply_status(&status_with("idle", ""));
    assert_eq!(ui.mass_text.get(), "", "恢复后确认入口消失");
}

#[test]
fn editing_error_is_a_notice_with_retry_hint() {
    let ui = SyncUi::new();
    ui.apply_status(&status_with("error", "a.toml 正在被编辑，本轮暂不同步"));
    assert_eq!(ui.error.get(), "", "不走红色错误样式");
    assert!(ui.notice.get().contains("会自动重试"));
    assert_eq!(ui.phase.get(), "稍后自动重试");
    ui.apply_status(&status_with("error", "401"));
    assert_eq!(ui.error.get(), "401");
    assert_eq!(ui.notice.get(), "");
}

#[test]
fn mass_delete_needs_second_confirmation() {
    let ui = SyncUi::new();
    assert!(!ui.take_mass_confirm(), "没点过入口不放行");
    ui.request_mass_delete();
    assert!(ui.mass_dialog.get(), "第一次点击只弹确认框");
    assert!(ui.take_mass_confirm(), "框里确认才放行");
    assert!(!ui.mass_dialog.get());
    assert!(!ui.take_mass_confirm(), "确认只用一次");
    ui.request_mass_delete();
    ui.mass_guard.disarm();
    assert!(!ui.take_mass_confirm(), "取消后收回");
}

fn dev(id: &str, self_: bool, readable: bool, ts: i64) -> DeviceView {
    DeviceView {
        id: id.into(),
        name: if readable {
            format!("n-{id}")
        } else {
            String::new()
        },
        platform: "macos".into(),
        app_version: "0.132.0".into(),
        last_seen: ts,
        is_self: self_,
        can_remove: !self_,
        readable,
        group: "g1".into(),
        group_name: String::new(),
        outdated: false,
    }
}

#[test]
fn remove_needs_second_confirmation() {
    let ui = SyncUi::new();
    assert_eq!(ui.take_remove_confirm(), None, "没点过入口不放行");
    ui.request_remove(&dev("b", false, true, 1));
    assert!(ui.remove_dialog.get(), "第一次点击只弹确认框");
    assert_eq!(ui.remove_name.get(), "n-b");
    assert_eq!(ui.take_remove_confirm().as_deref(), Some("b"));
    assert!(!ui.remove_dialog.get());
    assert_eq!(ui.take_remove_confirm(), None, "确认只用一次");
    ui.request_remove(&dev("b", false, true, 1));
    ui.remove_guard.disarm();
    assert_eq!(ui.take_remove_confirm(), None, "取消后收回");
    assert!(REMOVE_DEVICE_WARN.contains("重置远端"));
}

#[test]
fn device_name_over_64_chars_is_rejected() {
    assert_eq!(check_device_name("  我的电脑 ").unwrap(), "我的电脑");
    assert_eq!(check_device_name("").unwrap(), "");
    assert!(check_device_name(&"字".repeat(64)).is_ok());
    assert!(check_device_name(&"字".repeat(65)).is_err());
}

#[test]
fn status_drives_status_value_and_sync_now_gate() {
    let ui = SyncUi::new();
    let base = json!({ "installed": true, "enabled": true, "joined": true, "phase": "idle" });
    ui.apply_status(&base);
    assert_eq!(ui.phase.get(), "空闲，已是最新");
    assert!(ui.can_sync.get());
    let mut v = base.clone();
    v["needs_identity"] = json!(true);
    ui.apply_status(&v);
    assert_eq!(ui.phase.get(), "需要确认本机身份");
    assert!(!ui.can_sync.get(), "确认身份前 core 拒绝立即同步");
    let mut v = base.clone();
    v["last_error"] = json!("另一台设备在使用相同设备号（d1），请给本机改号");
    ui.apply_status(&v);
    assert_eq!(ui.phase.get(), "需要给本机改号");
    assert!(!ui.can_sync.get());
}

#[test]
fn interval_change_while_busy_is_deferred_not_sent() {
    let ui = SyncUi::new();
    ui.busy.set(true);
    ui.interval.set(30.0);
    ui.save_interval();
    assert!(ui.interval_pending.get(), "等在途命令结束再发");
    assert_eq!(ui.saved.borrow().interval_min, 15, "没发就不改已保存值");
}

#[test]
fn sync_mode_change_is_saved_like_interval_and_follows_the_form() {
    let ui = SyncUi::new();
    assert_eq!(ui.mode.get(), SyncMode::Periodic.index(), "缺省定时");
    ui.busy.set(true);
    ui.mode.set(SyncMode::Manual.index());
    ui.save_interval();
    assert!(ui.interval_pending.get(), "有写入在途：等它结束再发");
    assert_eq!(
        ui.saved.borrow().mode,
        SyncMode::Periodic,
        "没发就不改已保存值"
    );
    // 从 core 读回设置：分段跟着变
    ui.apply_form(&Form {
        mode: SyncMode::Realtime,
        ..Form::default()
    });
    assert_eq!(ui.mode.get(), SyncMode::Realtime.index());
}

#[test]
fn rename_dialog_opens_with_current_values_and_rejects_bad_id() {
    let ui = SyncUi::new();
    ui.device.set("d1".into());
    ui.saved.borrow_mut().device_name = "书房".into();
    ui.open_rename_dialog();
    assert_eq!(ui.rename_id.get(), "d1");
    assert_eq!(ui.rename_name.get(), "书房");
    ui.rename_id.set("Bad_".into());
    ui.save_rename();
    assert!(!ui.rename_err.get().is_empty());
    assert!(ui.rename_dialog.get(), "校验失败框不关");
}

#[test]
fn rename_with_nothing_changed_just_closes() {
    let ui = SyncUi::new();
    ui.device.set("d1".into());
    ui.open_rename_dialog();
    ui.save_rename();
    assert!(!ui.rename_dialog.get());
    assert_eq!(ui.rename_err.get(), "");
}

#[test]
fn group_dialog_defaults_to_new_group_when_nothing_to_join() {
    let ui = SyncUi::new();
    ui.group.set("g1".into());
    ui.group_name.set("家里".into());
    ui.open_group_dialog();
    assert_eq!(ui.group_mode.get(), 1);
    assert_eq!(ui.group_rename.get(), "家里", "重命名预填当前组名");
    ui.group_mode.set(2);
    ui.group_rename.set("  ".into());
    ui.save_group();
    assert_eq!(ui.group_err.get(), "组名不能为空");
}

#[test]
fn group_dialog_lists_other_same_class_groups() {
    let ui = SyncUi::new();
    let class = platform_class(std::env::consts::OS);
    let p = if class == PlatformClass::Mobile {
        "android"
    } else {
        "windows"
    };
    let mk = |id: &str, g: &str, n: &str| DeviceView {
        id: id.into(),
        name: id.into(),
        platform: p.into(),
        app_version: String::new(),
        last_seen: 1,
        is_self: false,
        can_remove: true,
        readable: true,
        group: g.into(),
        group_name: n.into(),
        outdated: false,
    };
    ui.devices.set(vec![
        mk("a", "g1", "家里"),
        mk("b", "g2", "公司"),
        mk("c", "g2", "公司"),
    ]);
    ui.group.set("g1".into());
    ui.open_group_dialog();
    assert_eq!(ui.group_mode.get(), 0);
    assert_eq!(
        ui.group_choices.get(),
        vec![("g2".to_string(), "公司 · 2 台".to_string())]
    );
}

#[test]
fn group_mine_choice_maps_to_join_mode() {
    let ui = SyncUi::new();
    ui.group_choices
        .set(vec![("g2".to_string(), "公司 · 2 台".to_string())]);
    ui.group_mode.set(0);
    let mode_of = |ui: &SyncUi| {
        let c = group_change_commands(&ui.group_change().unwrap());
        c[0].1["mode"].as_str().unwrap().to_string()
    };
    assert_eq!(mode_of(&ui), "theirs", "默认用组内设置");
    ui.group_mine.set(1);
    assert_eq!(mode_of(&ui), "mine");
}

#[test]
fn rename_without_known_device_id_is_refused() {
    let ui = SyncUi::new();
    ui.open_rename_dialog();
    ui.rename_id.set("d2".into());
    ui.save_rename();
    assert!(ui.rename_err.get().contains("设备号"));
    assert!(ui.rename_dialog.get());
}

fn joined_ui(enabled: bool) -> SyncUi {
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "installed": true, "enabled": enabled, "joined": true }));
    *ui.saved.borrow_mut() = Form {
        enabled,
        ..Form::default()
    };
    ui
}

#[test]
fn master_switch_reverts_when_nothing_is_sent() {
    let ui = joined_ui(true);
    ui.enabled.set(false);
    ui.set_master(false);
    assert!(ui.enabled.get(), "没接通道：退回已保存的开");
    // windui 的 Sender 在测试里造不出来，busy 与无通道共用同一条退回分支。
    ui.busy.set(true);
    ui.enabled.set(false);
    ui.set_master(false);
    assert!(ui.enabled.get(), "有写入在途：退回已保存的开");
}

#[test]
fn master_switch_reverts_on_failed_command_and_saves_on_success() {
    let ui = joined_ui(true);
    windui::testing::run_with_ctx(|ctx| {
        ui.enabled.set(false);
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "disable".into(),
                result: Err("boom".into()),
            },
        );
        assert!(
            ui.enabled.get() && ui.saved.borrow().enabled,
            "失败：开关退回"
        );
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "disable".into(),
                result: Ok(json!({})),
            },
        );
        assert!(!ui.saved.borrow().enabled, "回执写入 enabled=false");
        assert!(!ui.enabled.get());
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "enable".into(),
                result: Ok(json!({})),
            },
        );
        assert!(ui.saved.borrow().enabled && ui.enabled.get());
    });
}

#[test]
fn status_does_not_overwrite_switch_while_busy() {
    let ui = joined_ui(true);
    ui.busy.set(true);
    ui.apply_status(&json!({ "installed": true, "enabled": false, "joined": true }));
    assert!(ui.enabled.get(), "写入在途时状态可能是旧的，不动开关");
    ui.busy.set(false);
    ui.apply_status(&json!({ "installed": true, "enabled": false, "joined": true }));
    assert!(!ui.enabled.get());
}

#[test]
fn unconfigured_switch_shows_off() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "installed": true, "enabled": true, "joined": false }));
    assert!(
        !ui.configured.get() && !ui.enabled.get(),
        "未配置：开关显示为关"
    );
}

// ───────────────────────────── 同步密钥 ─────────────────────────────

const KEY: &str = "abcd-efgh-ijkl-mnop-qrst-uvwx-yz23-4567-abcd-efgh-ijkl-mnop-qrst";

#[test]
fn reset_shows_new_key_and_needs_ack_to_close() {
    let ui = SyncUi::new();
    ui.open_reset_dialog();
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "reset_remote".into(),
                result: Ok(json!({ "ok": true, "key": KEY })),
            },
        );
    });
    assert!(ui.reset_dialog.get(), "重置后留在框里显示新密钥");
    assert_eq!(ui.new_key.get(), KEY);
    ui.close_reset_dialog();
    assert!(ui.reset_dialog.get(), "没勾「我已保存」不能关");
    ui.key_ack.set(true);
    ui.close_reset_dialog();
    assert!(!ui.reset_dialog.get());
    assert_eq!(ui.new_key.get(), "");
}

#[test]
fn late_reset_key_is_dropped_after_close() {
    let ui = SyncUi::new();
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "reset_remote".into(),
                result: Ok(json!({ "ok": true, "key": KEY })),
            },
        );
    });
    assert_eq!(ui.new_key.get(), "");
}

#[test]
fn reset_dialog_stays_open_while_reset_in_flight() {
    let ui = SyncUi::new();
    ui.open_reset_dialog();
    ui.busy.set(true);
    ui.close_reset_dialog();
    assert!(ui.reset_dialog.get(), "新密钥回来前关框会把它丢掉");
}

// ───────────────────────────── 同步内容与清除已移除设备 ─────────────────────────────

#[test]
fn content_card_hidden_when_unconfigured() {
    use super::page::{NAV, card_shown};
    let i = NAV
        .iter()
        .position(|n| *n == "内容")
        .expect("导航里有「内容」");
    assert!(!card_shown(i, false));
    assert!(card_shown(i, true));
    assert!(
        i < NAV.iter().position(|n| *n == "安全").unwrap(),
        "内容卡在安全卡之前"
    );
}

#[test]
fn content_card_toggles_persist() {
    let ui = joined_ui(true);
    // 设置里的开关值落到界面
    ui.apply_form(&Form::from_settings(&json!({
        "settings": { "content": { "learned": false } }
    })));
    assert!(!ui.content_learned.get() && ui.content_completion.get() && ui.content_stats.get());
    // 没接通道：没发出去，开关退回已保存的值
    ui.content_learned.set(true);
    ui.set_content(|c| c.learned = true);
    assert!(!ui.content_learned.get(), "没发出去：退回已保存");
    // 回执成功：已保存值跟上开关；失败：开关退回
    windui::testing::run_with_ctx(|ctx| {
        ui.content_stats.set(false);
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "content".into(),
                result: Err("boom".into()),
            },
        );
        assert!(ui.content_stats.get() && ui.saved.borrow().content.stats);
        ui.content_stats.set(false);
        ui.content_sent.set(Some(ui.content_now()));
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "content".into(),
                result: Ok(json!({})),
            },
        );
        assert!(!ui.saved.borrow().content.stats);
        assert!(!ui.content_stats.get());
    });
}

#[test]
fn purge_row_shows_count_and_confirms() {
    let ui = joined_ui(true);
    ui.apply_status(&json!({
        "installed": true, "enabled": true, "joined": true,
        "removed_with_data": ["old-a", "old-b"]
    }));
    assert_eq!(ui.purge_text.get(), "已移除设备的数据：2 台");
    assert!(ui.take_purge_confirm().is_none(), "没点过入口不放行");
    ui.request_purge();
    assert!(ui.purge_dialog.get(), "第一次点击只弹确认框");
    assert_eq!(
        ui.take_purge_confirm(),
        Some(vec!["old-a".to_string(), "old-b".to_string()])
    );
    assert!(!ui.purge_dialog.get());
    assert!(ui.take_purge_confirm().is_none(), "确认只用一次");
    ui.request_purge();
    ui.purge_guard.disarm();
    assert!(ui.take_purge_confirm().is_none(), "取消后收回");
    assert!(PURGE_WARN.contains("无法恢复"));
}

#[test]
fn purge_row_hidden_when_none() {
    let ui = joined_ui(true);
    ui.apply_status(&json!({
        "installed": true, "enabled": true, "joined": true,
        "removed_with_data": ["old-a"]
    }));
    ui.apply_status(&json!({ "installed": true, "enabled": true, "joined": true }));
    assert!(ui.purge_text.get().is_empty(), "字段缺省：行隐藏");
}

#[test]
fn content_card_title_differs_from_nav_name() {
    use super::page::{CONTENT_TITLE, NAV};
    assert_eq!(CONTENT_TITLE, "同步内容");
    assert!(NAV.contains(&"内容"));
}

#[test]
fn content_dispatch_defers_while_busy_instead_of_reverting() {
    assert_eq!(content_dispatch(false, true), ContentDispatch::Send);
    assert_eq!(content_dispatch(true, true), ContentDispatch::Defer);
    assert_eq!(content_dispatch(false, false), ContentDispatch::Revert);
    assert_eq!(content_dispatch(true, false), ContentDispatch::Revert);
}

#[test]
fn content_toggle_in_flight_then_second_toggle_both_written() {
    let ui = joined_ui(true);
    // 第一个开关已发出（在途），用户又拨了第二个：signals 都是新值，pending 置位
    ui.content_learned.set(false);
    ui.content_sent.set(Some(Content {
        learned: false,
        ..Content::default()
    }));
    ui.content_stats.set(false);
    ui.content_pending.set(true);
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "content".into(),
                result: Ok(json!({})),
            },
        );
    });
    assert_eq!(
        ui.saved.borrow().content,
        Content {
            learned: false,
            ..Content::default()
        },
        "第一次回执只落第一个开关"
    );
    assert!(!ui.content_pending.get(), "pending 已消费");
    assert_eq!(
        ui.content_sent.get(),
        Some(Content {
            learned: false,
            completion: true,
            stats: false,
            ..Content::default()
        }),
        "按当前开关值重发，两项都在里面"
    );
    assert!(!ui.content_stats.get(), "在途时不把开关退回");
}

#[test]
fn content_failure_reverts_and_drops_pending() {
    let ui = joined_ui(true);
    ui.content_learned.set(false);
    ui.content_stats.set(false);
    ui.content_pending.set(true);
    ui.content_sent.set(Some(Content {
        learned: false,
        ..Content::default()
    }));
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "content".into(),
                result: Err("boom".into()),
            },
        );
    });
    assert_eq!(ui.content_now(), Content::default());
    assert!(!ui.content_pending.get());
}

#[test]
fn usage_row_follows_status() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "installed": true, "joined": true }));
    assert_eq!(ui.usage_line.get(), "未统计");
    assert!(!ui.usage_ready.get(), "没统计过不给明细");
    ui.apply_status(&json!({
        "installed": true, "joined": true,
        "usage": { "computed_at": 1_795_000_000, "total": 2048,
                   "devices": [{ "id": "pc", "learned": 1024, "stats": 0 }] }
    }));
    assert_eq!(ui.usage_line.get(), "已用 2.0 KB");
    assert!(ui.usage_desc.get().starts_with("统计于"));
    assert!(ui.usage_ready.get());
    assert!(ui.usage_rows.get().iter().any(|(l, _)| l == "pc"));
    ui.apply_status(&json!({ "installed": true, "joined": true, "usage_busy": true }));
    assert_eq!(ui.usage_line.get(), "统计中…");
    assert!(ui.usage_busy.get());
    ui.apply_status(&json!({ "installed": true, "joined": true, "phase": "syncing" }));
    assert!(ui.syncing.get(), "同步中刷新置灰");
    ui.apply_status(&json!({ "installed": true, "joined": true, "phase": "idle" }));
    assert!(!ui.syncing.get());
}

#[test]
fn usage_rows_use_roster_names_once_loaded() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({
        "installed": true, "joined": true,
        "usage": { "computed_at": 1, "total": 1,
                   "devices": [{ "id": "pc", "learned": 1, "stats": 0 },
                               { "id": "gone", "learned": 1, "stats": 0 }] }
    }));
    ui.devices.set(vec![dev("pc", true, true, 1)]);
    ui.update_usage_rows();
    let labels: Vec<String> = ui.usage_rows.get().into_iter().map(|(l, _)| l).collect();
    assert!(labels.contains(&"n-pc".to_string()), "{labels:?}");
    assert!(labels.contains(&"已移除的设备（gone）".to_string()));
}

#[test]
fn usage_dialog_opens_and_closes() {
    let ui = SyncUi::new();
    ui.open_usage_dialog();
    assert!(ui.usage_dialog.get());
    ui.usage_dialog.set(false);
    assert_eq!(super::page::ROW_USAGE, "已用空间");
}

#[test]
fn exported_link_is_copied_only_while_dialog_open() {
    use std::cell::RefCell;
    use std::rc::Rc;
    use windui::core::{ClipboardProvider, Tree};
    struct Clip(Rc<RefCell<String>>);
    impl ClipboardProvider for Clip {
        fn get_text(&self) -> Option<String> {
            Some(self.0.borrow().clone())
        }
        fn set_text(&self, t: &str) {
            *self.0.borrow_mut() = t.to_string();
        }
    }
    let clip = Rc::new(RefCell::new(String::new()));
    let mut tree = Tree::new();
    let root = Element::leaf().build(&mut tree);
    tree.root = Some(root);
    tree.clipboard = Some(Box::new(Clip(clip.clone())));
    let ui = SyncUi::new();
    let reply = || SyncMsg::Command {
        op: "export_link".into(),
        result: Ok(json!({ "link": "windinput-sync#x", "encrypted": false })),
    };
    let res = windui::testing::run_with_ctx_in(&mut tree, root, |ctx| ui.on_msg(ctx, reply()));
    assert_eq!(*clip.borrow(), "", "框已关，凭据不进剪贴板");
    assert!(res.toast.is_none(), "也不报「已复制」");
    ui.key_set_dialog.set(true);
    let _ = windui::testing::run_with_ctx_in(&mut tree, root, |ctx| ui.on_msg(ctx, reply()));
    assert_eq!(*clip.borrow(), "", "只开着「指定密钥」不算");
    ui.link_export_dialog.set(true);
    let res = windui::testing::run_with_ctx_in(&mut tree, root, |ctx| ui.on_msg(ctx, reply()));
    assert_eq!(*clip.borrow(), "windinput-sync#x");
    assert_eq!(
        res.toast.map(|t| t.text).as_deref(),
        Some("已复制配置文本（未加口令），粘贴后请立即清空剪贴板")
    );
}

#[test]
fn closing_link_export_forgets_passphrase() {
    let ui = SyncUi::new();
    ui.open_link_export();
    ui.export_pass.set("pw".into());
    ui.close_link_export();
    assert_eq!(ui.export_pass.get(), "");
    ui.export_pass.set("left".into());
    ui.open_link_export();
    assert_eq!(ui.export_pass.get(), "", "重开从空口令开始");
}

#[test]
fn self_card_name_follows_status_then_settings() {
    let ui = SyncUi::new();
    assert_eq!(ui.name_line.get(), "未设置");
    ui.apply_form(&Form {
        device_name: "书房".into(),
        ..Form::default()
    });
    assert_eq!(ui.name_line.get(), "书房");
    ui.apply_status(&json!({ "installed": true, "device_name": "书房" }));
    ui.apply_form(&Form::default());
    assert_eq!(
        ui.name_line.get(),
        "书房",
        "设置为空时显示同步进程取的默认名"
    );
}

#[test]
fn short_export_passphrase_is_refused_without_sending() {
    let ui = SyncUi::new();
    ui.open_link_export();
    ui.export_pass.set("short".into());
    ui.export_link();
    assert_eq!(ui.export_err.get(), "口令至少 8 个字符，或留空不加密");
    assert!(!ui.busy.get());
    ui.close_link_export();
    assert_eq!(ui.export_err.get(), "");
}

// ───────────────────────────── 重置远端与清除配置 ─────────────────────────────

#[test]
fn reset_needs_the_confirm_word_typed() {
    let ui = SyncUi::new();
    ui.reset_typed.set("留着".into());
    ui.open_reset_dialog();
    assert_eq!(ui.reset_typed.get(), "", "每次打开都要重新输入");
    ui.reset_typed.set("重置".into());
    ui.confirm_reset();
    ui.reset_typed.set(RESET_CONFIRM_WORD.into());
    assert!(
        ui.reset_guard.take().is_some(),
        "没打对字时不消耗闸，也不发命令"
    );
}

#[test]
fn clear_config_needs_confirmation_and_resets_to_unconfigured() {
    let ui = joined_ui(true);
    ui.devices.set(vec![dev("d1", true, true, 0)]);
    assert!(!ui.clear_guard.take(), "没点「清除同步配置…」不放行");
    ui.open_clear_dialog();
    assert!(ui.clear_dialog.get());
    ui.close_clear_dialog();
    assert!(
        !ui.clear_dialog.get() && !ui.clear_guard.take(),
        "取消即收闸"
    );
    ui.open_clear_dialog();
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "clear_config".into(),
                result: Ok(json!({ "ok": true })),
            },
        );
    });
    assert!(!ui.clear_dialog.get());
    assert!(!ui.configured.get() && !ui.enabled.get());
    assert!(ui.devices.get().is_empty() && !ui.devices_loaded.get());
    assert!(!ui.has_residue.get());
}

/// 清除成功到刷新回来之间点「开始配置…」：不预填旧存储，也不因旧的 has_secret 免填密码。
#[test]
fn wizard_after_clear_starts_blank_and_asks_password() {
    let ui = joined_ui(true);
    ui.apply_status(
        &json!({ "installed": true, "joined": true, "has_secret": true, "device": "pc" }),
    );
    ui.apply_form(&Form {
        enabled: true,
        wd_url: "https://a/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    });
    ui.open_clear_dialog();
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "clear_config".into(),
                result: Ok(json!({ "ok": true })),
            },
        );
    });
    ui.open_wizard();
    assert_eq!(
        ui.storage_form().kind,
        StorageKind::Official,
        "清除后向导默认官方同步"
    );
    ui.backend.set(StorageKind::Webdav.choice_index());
    assert_eq!(
        (ui.wd_url.get(), ui.wd_user.get()),
        (String::new(), String::new())
    );
    assert_eq!(ui.secret_hint.get(), "未设置");
    ui.wd_url.set("https://a/dav".into());
    ui.wd_user.set("u".into());
    ui.wizard_next();
    assert_eq!(ui.wiz_err.get(), "请填写密码");
}

/// 没加入但留着存储设置 / 密码 / 设备号（向导半途、清了一半、远端被重置）：仍可清除。
#[test]
fn residue_without_joining_still_offers_clear() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "installed": true, "joined": false }));
    assert!(!ui.has_residue.get());
    ui.apply_status(&json!({ "installed": true, "joined": false, "device": "pc" }));
    assert!(
        !ui.has_residue.get(),
        "设备号是同步进程派生上报的，不算残留（导入后取消不该停在「未完成配置」）"
    );
    let ui = SyncUi::new();
    ui.apply_form(&Form {
        wd_url: "https://a/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    });
    assert!(ui.has_residue.get());
    assert_eq!(ui.residue_line.get(), "WebDAV · a · 未加入同步");
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "installed": true, "has_secret": true }));
    assert!(ui.has_residue.get());
    assert_eq!(
        ui.residue_line.get(),
        "本机留有部分同步配置，可重新配置或清除"
    );
}

#[test]
fn clear_config_failure_keeps_dialog_and_rearms() {
    let ui = joined_ui(true);
    ui.open_clear_dialog();
    ui.clear_guard.take();
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "clear_config".into(),
                result: Err("同步进程未运行".into()),
            },
        );
    });
    assert!(ui.clear_dialog.get() && ui.configured.get());
    assert!(ui.clear_guard.take(), "失败后可直接再点一次");
}

fn clear_reply(ui: &SyncUi, result: Result<Value, String>) {
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Command {
                op: "clear_config".into(),
                result,
            },
        );
    });
}

/// 清除超时：不算失败，框里改为结果未知；状态显示已清除就自动关框。
#[test]
fn clear_unknown_waits_for_status_then_closes() {
    let ui = joined_ui(true);
    ui.open_clear_dialog();
    ui.confirm_clear();
    clear_reply(&ui, Err(wind_sync_ipc::CLEAR_UNKNOWN.into()));
    assert!(ui.clear_dialog.get() && ui.clear_unknown.get());
    assert!(ui.configured.get(), "结果未知时不先当已清除");
    ui.confirm_clear();
    assert!(!ui.busy.get(), "刷新之前不许再清");
    ui.apply_status(&json!({ "installed": true, "joined": true, "device": "pc" }));
    assert!(ui.clear_dialog.get(), "仍已加入：保持提示");
    ui.apply_form(&Form::default());
    ui.apply_status(&json!({ "installed": true, "joined": false, "device": "pc-2" }));
    assert!(!ui.clear_dialog.get() && !ui.clear_unknown.get());
}

/// 刷新后仍有残留：放开「清除」重试。
#[test]
fn clear_unknown_allows_retry_after_refresh() {
    let ui = joined_ui(true);
    ui.open_clear_dialog();
    ui.confirm_clear();
    clear_reply(&ui, Err(wind_sync_ipc::CLEAR_UNKNOWN.into()));
    assert!(!ui.clear_guard.take(), "结果未知时不重新上闸");
    ui.refresh_clear_status();
    assert!(ui.clear_refreshed.get());
    assert!(ui.clear_guard.take(), "刷新过就能再点「清除」");
    ui.close_clear_dialog();
    ui.open_clear_dialog();
    assert!(!ui.clear_unknown.get(), "重开从头确认");
}

/// 已保存的是更新版本的存储类型：向导卡给重新配置与清除，打开向导从单选列表第一项重新选。
#[test]
fn unknown_storage_is_read_only_until_reconfigured() {
    let ui = SyncUi::new();
    let f = Form::from_settings(&json!({
        "enabled": true,
        "backend": { "type": "unknown" },
    }));
    ui.apply_form(&f);
    ui.apply_status(&json!({ "installed": true, "has_secret": true, "joined": false }));
    assert!(ui.storage_unknown.get() && ui.has_residue.get() && !ui.configured.get());
    assert_eq!(ui.storage_detail.get(), "未知存储类型（需要更新版本）");
    assert_eq!(
        ui.residue_line.get(),
        "此版本不认识已保存的存储类型，可升级，或重新配置、清除"
    );
    ui.open_wizard();
    assert_eq!(ui.backend.get(), 0);
    assert_eq!(ui.storage_form().kind, StorageKind::Official);
    ui.backend.set(1);
    assert_eq!(ui.storage_form().kind, StorageKind::Webdav);
    ui.backend.set(2);
    assert_eq!(ui.storage_form().kind, StorageKind::S3);
}

/// 降级后状态快照仍报已加入：存储类型未知时照样只读，先到状态还是先到设置都一样。
#[test]
fn unknown_storage_overrides_joined_status() {
    let unknown =
        Form::from_settings(&json!({ "enabled": true, "backend": { "type": "unknown" } }));
    let joined = json!({ "installed": true, "has_secret": true, "joined": true, "enabled": true });

    let ui = SyncUi::new();
    ui.apply_status(&joined);
    assert!(ui.configured.get(), "前提：认识的存储下已加入即已配置");
    ui.apply_form(&unknown);
    assert!(!ui.configured.get() && ui.storage_unknown.get());
    assert!(!ui.enabled.get());

    let ui = SyncUi::new();
    ui.apply_form(&unknown);
    ui.apply_status(&joined);
    assert!(!ui.configured.get() && ui.storage_unknown.get() && ui.has_residue.get());
}

fn official_saved(ui: &SyncUi) {
    ui.apply_form(&Form::from_settings(&json!({
        "enabled": true,
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***@example.com" },
    })));
}

#[test]
fn storage_card_official_rows() {
    let ui = SyncUi::new();
    official_saved(&ui);
    ui.apply_status(&json!({ "installed": true, "joined": true, "has_secret": true }));
    assert_eq!(ui.usage_line.get(), "暂无", "还没取到账号状态");
    assert_eq!(ui.manage_url.get(), "", "没有账号中心地址不显示按钮");
    assert_eq!(ui.storage_kind.get(), StorageKind::Official);
    assert_eq!(ui.storage_detail.get(), "账号 a***@example.com");
    ui.apply_status(&json!({
        "installed": true, "joined": true, "has_secret": true,
        "official": { "account": "a***@example.com", "used": 2048, "quota": 4096,
                      "state": "active", "manage_url": "https://account.example.com/" }
    }));
    assert_eq!(ui.usage_line.get(), "2.0 KB / 4.0 KB");
    assert_eq!(ui.manage_url.get(), "https://account.example.com/");
    assert_eq!(ui.usage_warn.get(), "");
    assert!(!ui.needs_relogin.get());
    assert!(ui.remote_writable.get());
    // 满额：说明改用警示色
    ui.apply_status(&json!({
        "installed": true, "joined": true, "has_secret": true,
        "official": { "used": 4096, "quota": 4096, "state": "active", "manage_url": "https://account.example.com/" }
    }));
    assert_eq!(ui.usage_warn.get(), "云端空间已满，新改动暂不上传");
    assert_eq!(ui.usage_desc.get(), "");
    // 只读：重置远端置灰
    ui.apply_status(&json!({
        "installed": true, "joined": true, "has_secret": true,
        "official": { "used": 10, "quota": 4096, "state": "read_only" }
    }));
    assert!(ui.usage_warn.get().starts_with("官方同步已到期"));
    assert!(!ui.remote_writable.get());
}

/// 收到首份状态前不显示「需要登录」：默认的空状态没有令牌，会让这一行闪一下。
#[test]
fn relogin_row_waits_for_first_status() {
    let ui = SyncUi::new();
    official_saved(&ui);
    assert!(!ui.needs_relogin.get());
    // 同步进程还在启动：has_secret 只是默认值，不能就此要求重新登录
    ui.apply_status(
        &json!({ "installed": true, "joined": true, "has_secret": false, "phase": "starting" }),
    );
    assert!(!ui.needs_relogin.get());
    ui.apply_status(
        &json!({ "installed": true, "joined": true, "has_secret": false, "phase": "needs_setup" }),
    );
    assert!(ui.needs_relogin.get());
}

#[test]
fn storage_card_offers_relogin_when_token_invalid() {
    let ui = SyncUi::new();
    official_saved(&ui);
    ui.apply_status(&json!({
        "installed": true, "joined": true, "has_secret": true,
        "phase": "error", "last_error": wind_sync_ipc::RELOGIN
    }));
    assert!(ui.needs_relogin.get());
    ui.open_relogin();
    assert!(ui.wizard.get());
    assert_eq!(ui.wiz_step.get(), WizStep::Login);
    assert_eq!(ui.login_expect.borrow().as_deref(), Some("acc-1"));
}

#[test]
fn non_official_storage_keeps_generic_usage() {
    let ui = SyncUi::new();
    ui.apply_form(&Form {
        wd_url: "https://a/dav/".into(),
        wd_user: "u".into(),
        ..Form::default()
    });
    ui.apply_status(&json!({ "installed": true, "joined": true }));
    assert_eq!(ui.usage_line.get(), "未统计");
    assert!(!ui.needs_relogin.get() && ui.remote_writable.get());
}

#[test]
fn login_page_shows_device_code() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Official.choice_index());
    ui.wizard_next();
    ui.use_device_code();
    assert_eq!(ui.login_method.get(), "device");
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "id": 1 })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "id": 1, "state": "waiting", "method": "device",
                   "user_code": "WXYZ-1234", "verification_uri": "https://example.com/device" }
    }));
    assert_eq!(ui.login_code.get(), "WXYZ-1234");
    assert_eq!(ui.login_uri.get(), "https://example.com/device");
}

/// 登录等待中不发 setSettings（core 会放掉登录保活）：同步间隔改动推迟。
#[test]
fn interval_change_waits_while_login_pending() {
    let ui = joined_ui(true);
    ui.login_phase.set(LoginPhase::Waiting);
    ui.interval.set(30.0);
    ui.save_interval();
    assert!(ui.interval_pending.get());
    ui.login_phase.set(LoginPhase::Idle);
}

#[test]
fn official_usage_row_falls_back_to_usage_stats_before_account_status() {
    let ui = SyncUi::new();
    *ui.saved.borrow_mut() = Form {
        kind: StorageKind::Official,
        ..Form::default()
    };
    ui.apply_status(&json!({ "installed": true, "joined": true }));
    assert_eq!(
        ui.usage_line.get(),
        OFFICIAL_USAGE_NONE,
        "没有任何统计：暂无"
    );
    ui.apply_status(&json!({
        "installed": true, "joined": true,
        "usage": {
            "computed_at": 1, "total": 237_363, "blobs": 0, "devices": [], "other": 0,
            "provider": { "used": 237_363, "available": 104_600_000u64, "quota": 104_857_600u64 }
        }
    }));
    assert_eq!(ui.usage_line.get(), "231.8 KB / 100.0 MB");
}

#[test]
fn conflict_use_copy_asks_first_and_keep_current_does_not() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({
        "installed": true, "joined": true,
        "conflicts": 1,
        "conflict_paths": ["themes/t/a.conflict-pc-2026-11-24.toml"]
    }));
    assert_eq!(ui.conflict_paths.get().len(), 1);
    // 保留当前版本：不弹确认
    ui.resolve_conflict("themes/t/a.conflict-pc-2026-11-24.toml", false);
    assert!(!ui.conflict_confirm_dialog.get());
    // 采用副本会覆盖当前文件：先弹确认并记下是哪一条
    ui.resolve_conflict("themes/t/a.conflict-pc-2026-11-24.toml", true);
    assert!(ui.conflict_confirm_dialog.get());
    assert_eq!(
        ui.conflict_confirm.get(),
        "themes/t/a.conflict-pc-2026-11-24.toml"
    );
    ui.confirm_use_copy();
    assert!(!ui.conflict_confirm_dialog.get() && ui.conflict_confirm.get().is_empty());
}

#[test]
fn status_line_shows_local_changes_and_stale_hint_in_manual_mode() {
    let ui = SyncUi::new();
    ui.apply_form(&Form {
        mode: SyncMode::Manual,
        ..Form::default()
    });
    let long_ago = chrono::Local::now().timestamp() - 10 * 86_400;
    ui.apply_status(&json!({
        "installed": true, "joined": true, "enabled": true,
        "local_changes": 4, "last_ok": long_ago
    }));
    let line = ui.pending.get();
    assert!(line.contains("本机有 4 项改动还没同步"), "{line}");
    assert!(line.contains("已 10 天没有同步"), "{line}");
    // 切回定时：不再催
    ui.apply_form(&Form::default());
    assert!(
        !ui.pending.get().contains("没有同步"),
        "{}",
        ui.pending.get()
    );
}

#[test]
fn manual_device_refresh_marks_loading_only_when_it_can_send() {
    let ui = SyncUi::new();
    // 没接通道（测试里）：发不出去，不能卡在「刷新中」
    ui.refresh_devices_clicked();
    assert!(!ui.devices_loading.get());
    // 回执到了就解除
    ui.devices_loading.set(true);
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(ctx, SyncMsg::Devices(Ok(json!({ "devices": [] }))))
    });
    assert!(!ui.devices_loading.get());
    ui.devices_loading.set(true);
    windui::testing::run_with_ctx(|ctx| ui.on_msg(ctx, SyncMsg::Devices(Err("x".into()))));
    assert!(!ui.devices_loading.get());
}

#[test]
fn device_card_shows_a_placeholder_until_the_roster_arrives() {
    let ui = SyncUi::new();
    assert_eq!(
        ui.devices_hint.get(),
        DEVICES_LOADING,
        "没读到之前不能是空卡片"
    );
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(
            ctx,
            SyncMsg::Devices(Ok(
                json!({ "devices": [{ "id": "pc", "name": "pc", "self": true }] }),
            )),
        )
    });
    assert_eq!(ui.devices_hint.get(), "", "有设备了：占位撤掉");
    windui::testing::run_with_ctx(|ctx| {
        ui.on_msg(ctx, SyncMsg::Devices(Ok(json!({ "devices": [] }))))
    });
    assert_eq!(
        ui.devices_hint.get(),
        DEVICES_EMPTY,
        "读到了但一台都没有：说明白"
    );
    // 读取失败：错误行自己会说明，占位撤掉
    windui::testing::run_with_ctx(|ctx| ui.on_msg(ctx, SyncMsg::Devices(Err("x".into()))));
    assert_eq!(ui.devices_hint.get(), "");
}

// ───────────────────────────── 设备卡：摘要行与名册对话框 ─────────────────────────────

#[test]
fn devices_dialog_reads_roster_only_when_not_loaded_yet() {
    let ui = SyncUi::new();
    assert!(!ui.devices_dialog.get() && !ui.devices_loaded.get());
    ui.open_devices_dialog();
    assert!(ui.devices_dialog.get());
    assert!(ui.devices_loaded.get(), "没读过：打开时触发读取并记下");
    ui.devices_dialog.set(false);
    ui.devices_loaded.set(true);
    ui.devices_loading.set(false);
    ui.open_devices_dialog();
    assert!(ui.devices_dialog.get());
}

fn feed(ui: &SyncUi, msg: SyncMsg) {
    windui::testing::run_with_ctx(|ctx| ui.on_msg(ctx, msg));
}

#[test]
fn devices_line_follows_roster_and_failure() {
    let ui = SyncUi::new();
    assert_eq!(ui.devices_line.get(), "读取中…");
    feed(&ui, SyncMsg::Devices(Err("boom".into())));
    assert_eq!(ui.devices_line.get(), "读取失败，点查看");
    feed(
        &ui,
        SyncMsg::Devices(Ok(json!({ "devices": [
        { "id": "me", "name": "我", "is_self": true, "group": "g" },
        { "id": "d2", "name": "他", "group": "g" },
    ] }))),
    );
    assert_eq!(ui.devices_line.get(), "共 2 台");
}

#[test]
fn merged_device_card_keeps_nav_and_cards_in_step() {
    use super::page::{DEVICES_ANCHOR, NAV, card_shown};
    assert_eq!(NAV.len(), 6);
    assert!(!NAV.contains(&"本机"));
    let i = NAV.iter().position(|n| *n == "设备").unwrap();
    assert!(!card_shown(i, false) && card_shown(i, true));
    assert_eq!(DEVICES_ANCHOR, "sync:devices");
}
