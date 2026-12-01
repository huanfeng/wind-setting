use super::*;
use serde_json::json;

fn dev_in(id: &str, group: &str, gname: &str, platform: &str, ts: i64) -> DeviceView {
    DeviceView {
        id: id.into(),
        name: format!("n-{id}"),
        platform: platform.into(),
        app_version: "0.132.0".into(),
        last_seen: ts,
        is_self: false,
        can_remove: true,
        readable: true,
        group: group.into(),
        group_name: gname.into(),
        outdated: false,
    }
}

fn today() -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 11, 25).unwrap()
}

fn local_ts(d: u32, h: u32) -> i64 {
    use chrono::TimeZone;
    chrono::Local
        .with_ymd_and_hms(2026, 11, d, h, 30, 0)
        .unwrap()
        .timestamp()
}

// ───────────────────────────── 步骤 ─────────────────────────────

#[test]
fn steps_are_numbered_one_to_five() {
    // 加入已有库：先粘贴密钥、看到云端有什么，再选内容、确认身份
    let n = |s: WizStep| s.number(false);
    assert_eq!(n(WizStep::Storage), Some(1));
    assert_eq!(n(WizStep::Test), Some(2));
    assert_eq!(n(WizStep::Key), Some(3));
    assert_eq!(n(WizStep::Content), Some(4));
    assert_eq!(n(WizStep::Identity), Some(5));
    assert_eq!(n(WizStep::Done), None);
    // 远端为空或本机已加入：内容步在同步密钥、确认身份之前
    let f = |s: WizStep| s.number(true);
    assert_eq!(f(WizStep::Content), Some(3));
    assert_eq!(f(WizStep::Key), Some(4));
    assert_eq!(f(WizStep::Identity), Some(4));
}

#[test]
fn created_key_skips_identity_and_import_asks_it() {
    assert_eq!(next_step(WizStep::Key, false, "init", false), WizStep::Done);
    assert_eq!(
        next_step(WizStep::Key, false, "import", false),
        WizStep::Content,
        "加入已有库：看过云端内容再选，然后才确认身份"
    );
}

#[test]
fn test_step_goes_to_key_unless_already_joined() {
    assert_eq!(next_step(WizStep::Storage, false, "", false), WizStep::Test);
    assert_eq!(next_step(WizStep::Test, false, "", false), WizStep::Key);
    // 已加入、或远端还没有库：先选内容；选完去哪由内容步自己记着
    assert_eq!(next_step(WizStep::Test, true, "", false), WizStep::Content);
    assert_eq!(
        next_step(WizStep::Test, false, "empty", false),
        WizStep::Content
    );
    assert_eq!(
        next_step(WizStep::Key, false, "import", false),
        WizStep::Content
    );
    assert_eq!(next_step(WizStep::Content, true, "", false), WizStep::Done);
    assert_eq!(
        next_step(WizStep::Content, true, "", true),
        WizStep::Identity
    );
    assert_eq!(
        next_step(WizStep::Identity, false, "", false),
        WizStep::Done
    );
}

#[test]
fn back_only_returns_to_storage_before_unlocking() {
    assert_eq!(back_step(WizStep::Storage), None);
    assert_eq!(back_step(WizStep::Content), None, "连接已通过，不回头");
    assert_eq!(back_step(WizStep::Test), Some(WizStep::Storage));
    assert_eq!(back_step(WizStep::Key), Some(WizStep::Storage));
    assert_eq!(back_step(WizStep::Identity), None, "同步密钥已生效，回不去");
    assert_eq!(back_step(WizStep::Done), None);
}

#[test]
fn done_text_per_route() {
    assert!(done_text(WizStep::Key, "init").contains("第一台"));
    assert!(done_text(WizStep::Identity, "").contains("已确认"));
    assert!(done_text(WizStep::Test, "").contains("重新开启"));
}

// ───────────────────────────── 命令 ─────────────────────────────

fn webdav() -> Form {
    Form {
        wd_url: "https://dav/".into(),
        wd_user: "u".into(),
        ..Form::default()
    }
}

#[test]
fn storage_check_needs_location_and_secret() {
    let blank = Form::default();
    assert!(check_wizard_storage(&blank, &blank, false, "pw").is_err());
    assert!(check_wizard_storage(&blank, &webdav(), false, "").is_err());
    assert_eq!(check_wizard_storage(&blank, &webdav(), false, "pw"), Ok(()));
    assert_eq!(
        check_wizard_storage(&webdav(), &webdav(), true, ""),
        Ok(()),
        "已存密码且位置没变可以留空"
    );
    let moved = Form {
        wd_url: "https://other/".into(),
        ..webdav()
    };
    assert!(
        check_wizard_storage(&webdav(), &moved, true, "").is_err(),
        "换位置 core 会清掉旧密码"
    );
    assert_eq!(
        check_wizard_storage(&webdav(), &webdav(), false, ""),
        Ok(()),
        "已有存储参数可留空：core 有已存密码就继续，没有则测试连接报错"
    );
}

#[test]
fn test_steps_save_enabled_settings_first_then_secret_test_status() {
    let steps = wizard_test_steps(&webdav(), vec![json!({ "password": "hunter2" })]);
    let names: Vec<String> = steps
        .iter()
        .map(|(m, p)| match p.get("op").and_then(Value::as_str) {
            Some(op) => format!("{m}:{op}"),
            None => m.to_string(),
        })
        .collect();
    assert_eq!(
        names,
        [
            "sync.setSettings",
            "sync.command:set_secret",
            "sync.command:test_connection",
            "sync.status"
        ]
    );
    assert_eq!(steps[0].1["settings"]["enabled"], json!(true));
    assert!(
        !steps[0].1.to_string().contains("hunter2"),
        "机密不进 sync.setSettings"
    );
}

#[test]
fn test_steps_without_new_secret_skip_set_secret() {
    let steps = wizard_test_steps(&webdav(), Vec::new());
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[1].1["op"], "test_connection");
}

#[test]
fn fresh_remote_creates_key_existing_remote_imports() {
    assert_eq!(wizard_key_steps(false, ""), Ok(create_key_steps()));
    assert_eq!(
        wizard_key_steps(false, "zzzz"),
        Ok(create_key_steps()),
        "远端为空时不看输入框"
    );
    assert_eq!(wizard_key_steps(true, " "), Err("请粘贴同步密钥"));
    let k = wizard_key_steps(true, "abcd-efgh").unwrap();
    assert_eq!(
        k[0].1,
        json!({ "op": "import_key", "args": { "key": "abcd-efgh" } })
    );
    assert!(
        k.iter().all(|(m, _)| *m != "sync.setSettings"),
        "同步密钥不经 sync.setSettings"
    );
}

#[test]
fn identity_steps_wrap_commands() {
    assert_eq!(
        identity_steps(&IdentityChoice::Join("g".into())),
        vec![(
            "sync.command",
            json!({ "op": "join_group", "args": { "group": "g", "mode": "theirs" } })
        )]
    );
}

// ───────────────────────────── 身份选项 ─────────────────────────────

#[test]
fn identity_view_when_my_id_exists() {
    let devs = vec![
        dev_in("me", "g1", "家里", "windows", local_ts(25, 9)),
        dev_in("o", "g2", "", "windows", 9),
    ];
    let (opts, def) = identity_options_for(PlatformClass::Desktop, "me", &devs, false);
    let v = identity_view(&opts, &def, "me", &devs, today());
    assert_eq!(v.mine, "恢复为 me（上次活跃：今天 09:30）");
    assert_eq!(v.default_mode, 0);
    assert_eq!(
        identity_pick(&v, 0, 0, 0),
        Some(IdentityChoice::Restore("me".into()))
    );
    assert_eq!(identity_pick(&v, 1, 0, 0), Some(IdentityChoice::NewDevice));
}

#[test]
fn identity_view_lists_devices_and_groups_otherwise() {
    let devs = vec![
        dev_in("w1", "g1", "家里", "windows", local_ts(24, 8)),
        dev_in("w2", "g1", "家里", "linux", local_ts(25, 9)),
        dev_in("w3", "g2", "", "windows", local_ts(20, 9)),
    ];
    let (opts, def) = identity_options_for(PlatformClass::Desktop, "mine", &devs, false);
    let v = identity_view(&opts, &def, "mine", &devs, today());
    assert_eq!(v.mine, "");
    assert_eq!(v.default_mode, 2, "默认新建独立组");
    let ids: Vec<&str> = v.devices.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["w2", "w1", "w3"]);
    assert!(v.devices[0].1.contains("n-w2") && v.devices[0].1.contains("w2"));
    assert_eq!(
        v.groups,
        vec![
            ("g1".to_string(), "家里 · 2 台".to_string()),
            ("g2".to_string(), "g2 · 1 台".to_string())
        ]
    );
    assert_eq!(
        identity_pick(&v, 0, 1, 0),
        Some(IdentityChoice::Restore("w1".into()))
    );
    assert_eq!(
        identity_pick(&v, 1, 0, 1),
        Some(IdentityChoice::Join("g2".into()))
    );
    assert_eq!(identity_pick(&v, 2, 0, 0), Some(IdentityChoice::NewGroup));
    assert_eq!(identity_pick(&v, 0, 9, 0), None, "下标越界不猜");
}

#[test]
fn identity_view_with_empty_roster_only_offers_new_group() {
    let (opts, def) = identity_options_for(PlatformClass::Desktop, "mine", &[], false);
    let v = identity_view(&opts, &def, "mine", &[], today());
    assert!(v.devices.is_empty() && v.groups.is_empty());
    assert_eq!(
        identity_pick(&v, v.default_mode, 0, 0),
        Some(IdentityChoice::NewGroup)
    );
}

// ───────────────────────────── 界面状态 ─────────────────────────────

#[test]
fn storage_step_rejects_missing_password_without_advancing() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Webdav.choice_index());
    ui.wd_url.set("https://dav/".into());
    ui.wd_user.set("u".into());
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Storage);
    assert!(!ui.wiz_err.get().is_empty());
}

#[test]
fn storage_step_advances_and_clears_secret_on_dispatch() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Webdav.choice_index());
    ui.wd_url.set("https://dav/".into());
    ui.wd_user.set("u".into());
    ui.wd_password.set("hunter2".into());
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Test);
    assert_eq!(ui.wd_password.get(), "");
}

#[test]
fn reconfigure_prefills_storage_and_flags_relocation() {
    let ui = SyncUi::new();
    ui.apply_form(&webdav());
    ui.open_wizard();
    assert_eq!(ui.wd_url.get(), webdav().wd_url, "重新配置预填当前存储");
    let saved = ui.saved.borrow().clone();
    assert!(!relocated_without_secret(&saved, &ui.storage_form(), ""));
    assert!(
        ui.secret_hint.get().starts_with("已保存") || ui.secret_hint.get().starts_with("如已保存")
    );
    ui.wd_url.set("https://other/dav/".into());
    ui.update_secret_hint();
    assert_eq!(ui.secret_hint.get(), RELOCATED_PLACEHOLDER);
    assert!(relocated_without_secret(&saved, &ui.storage_form(), ""));
    assert!(
        !relocated_without_secret(&saved, &ui.storage_form(), "pw"),
        "填了就不再提示"
    );
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Storage);
    assert_eq!(ui.wiz_err.get(), "请填写密码");
}

fn test_reply(remote_initialized: bool, joined: bool) -> Result<Vec<Value>, (usize, String)> {
    Ok(vec![
        json!({ "ok": true }),
        json!({ "ok": true, "remote_initialized": remote_initialized, "joined": joined }),
        json!({ "installed": true, "device": "me" }),
    ])
}

#[test]
fn test_failure_stays_with_inline_error() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Test);
    ui.on_wizard(WizOp::Test, Err((2, "401 Unauthorized".into())));
    assert!(!ui.wiz_test_ok.get());
    assert_eq!(ui.wiz_err.get(), "测试连接失败：401 Unauthorized");
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Test, "失败不前进");
}

#[test]
fn test_result_decides_key_form() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Test);
    ui.on_wizard(WizOp::Test, test_reply(false, false));
    assert!(ui.wiz_test_ok.get() && !ui.wiz_remote_init.get());
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Content, "远端为空：先选内容");
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Key);
}

const KEY: &str = "abcd-efgh-ijkl-mnop-qrst-uvwx-yz23-4567-abcd-efgh-ijkl-mnop-qrst";

#[test]
fn created_key_must_be_acked_before_finishing() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.on_wizard(
        WizOp::CreateKey,
        Ok(vec![json!({ "ok": true, "key": KEY }), json!({})]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Key, "先显示密钥，不直接完成");
    assert_eq!(ui.new_key.get(), KEY);
    assert!(!ui.key_ack.get());
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Key, "没勾「我已保存」不能前进");
    ui.close_wizard();
    assert!(ui.wizard.get(), "没勾「我已保存」不能关");
    ui.wizard_back();
    assert_eq!(ui.wiz_step.get(), WizStep::Key, "密钥已生成，回不去");
    ui.key_ack.set(true);
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Done);
    assert!(ui.wiz_done.get().contains("第一台"));
    ui.close_wizard();
    assert!(!ui.wizard.get());
    assert_eq!(ui.new_key.get(), "", "关向导即清掉密钥");
    assert!(!ui.key_ack.get());
}

#[test]
fn reopening_wizard_forgets_previous_key() {
    let ui = SyncUi::new();
    ui.new_key.set(KEY.into());
    ui.key_ack.set(true);
    ui.open_wizard();
    assert_eq!(ui.new_key.get(), "");
    assert!(!ui.key_ack.get());
}

#[test]
fn create_key_failure_keeps_create_form() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.on_wizard(WizOp::CreateKey, Err((1, "x".into())));
    assert!(!ui.wiz_remote_init.get(), "不切粘贴形态");
    assert_eq!(ui.wiz_err.get(), "生成同步密钥失败：x");
    ui.on_wizard(WizOp::CreateKey, Err((0, "core 无响应".into())));
    assert!(!ui.wiz_remote_init.get());
}

#[test]
fn create_key_reply_alone_shows_key() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.on_wizard(
        WizOp::CreateKey,
        Ok(vec![json!({ "ok": true, "key": KEY })]),
    );
    assert_eq!(ui.new_key.get(), KEY);
}

const TAKEN: &str = "远端已有同步库，请粘贴同步密钥加入";

#[test]
fn already_exists_but_local_key_verifies_shows_exported_key() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.on_wizard(WizOp::CreateKey, Err((0, TAKEN.into())));
    assert!(!ui.wiz_remote_init.get(), "先核对本机密钥，不急着切粘贴");
    ui.on_wizard(
        WizOp::Recover,
        Ok(vec![
            json!({ "ok": true, "remote_initialized": true, "joined": true }),
        ]),
    );
    ui.on_wizard(WizOp::RecoverExport, Ok(vec![json!({ "key": KEY })]));
    assert_eq!(ui.new_key.get(), KEY, "上次建库其实成功了：把密钥补给用户");
    assert!(!ui.key_ack.get());
    assert!(!ui.wiz_remote_init.get());
    assert_eq!(ui.wiz_err.get(), "");
}

#[test]
fn already_exists_and_not_ours_switches_to_paste() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.on_wizard(WizOp::CreateKey, Err((0, TAKEN.into())));
    ui.on_wizard(
        WizOp::Recover,
        Ok(vec![
            json!({ "ok": true, "remote_initialized": true, "joined": false }),
        ]),
    );
    assert!(ui.wiz_remote_init.get(), "改成粘贴形态");
    assert_eq!(ui.wiz_err.get(), TAKEN);
    assert_eq!(ui.new_key.get(), "");
}

#[test]
fn import_on_empty_remote_switches_to_create() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.wiz_remote_init.set(true);
    ui.on_wizard(WizOp::ImportKey, Err((0, "远端还没有同步库".into())));
    assert!(!ui.wiz_remote_init.get(), "改成生成形态");
    assert_eq!(ui.wiz_err.get(), "远端还没有同步库");
}

#[test]
fn imported_key_goes_to_identity_and_is_cleared() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.wiz_remote_init.set(true);
    ui.import_key.set(KEY.into());
    ui.on_wizard(
        WizOp::ImportKey,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "installed": true, "needs_identity": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Content, "先选内容再确认身份");
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Identity);
    assert_eq!(ui.import_key.get(), "", "用过即清");
}

#[test]
fn wrong_key_says_so_and_keeps_input() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.wiz_remote_init.set(true);
    ui.import_key.set("bad".into());
    ui.on_wizard(WizOp::ImportKey, Err((0, "同步密钥不对".into())));
    assert_eq!(ui.wiz_step.get(), WizStep::Key);
    assert_eq!(ui.wiz_err.get(), "同步密钥不对");
    assert_eq!(ui.import_key.get(), "bad", "失败不清，免得重贴");
}

#[test]
fn empty_paste_is_refused_without_sending() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.wiz_remote_init.set(true);
    ui.wizard_next();
    assert_eq!(ui.wiz_err.get(), "请粘贴同步密钥");
    assert!(!ui.busy.get());
}

#[test]
fn retry_allowed_only_when_password_already_stored() {
    assert!(can_retry_test(None, 0), "没发新密码：重试照旧");
    assert!(!can_retry_test(Some(1), 0), "设置都没存上");
    assert!(!can_retry_test(Some(1), 1), "密码没存上，重试也没用");
    assert!(can_retry_test(Some(1), 2), "密码已存，测试失败可重试");
}

#[test]
fn test_retry_follows_failed_step() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Webdav.choice_index());
    ui.wd_url.set("https://dav/".into());
    ui.wd_user.set("u".into());
    ui.wd_password.set("pw".into());
    ui.wizard_next();
    ui.on_wizard(WizOp::Test, Err((1, "写入凭据失败".into())));
    assert!(!ui.wiz_can_retry.get());
    ui.on_wizard(WizOp::Test, Err((2, "超时".into())));
    assert!(ui.wiz_can_retry.get());
    ui.on_wizard(WizOp::Test, test_reply(true, false));
    assert!(!ui.wiz_can_retry.get(), "通过后不再出重试");
}

#[test]
fn identity_view_takes_default_from_options() {
    let devs = vec![
        dev_in("w1", "g1", "家里", "windows", 5),
        dev_in("w2", "g2", "", "windows", 9),
    ];
    let (opts, _) = identity_options_for(PlatformClass::Desktop, "mine", &devs, false);
    let v = identity_view(
        &opts,
        &IdentityChoice::Join("g1".into()),
        "mine",
        &devs,
        today(),
    );
    assert_eq!((v.default_mode, v.default_sub), (1, 1));
    let v = identity_view(
        &opts,
        &IdentityChoice::Restore("w1".into()),
        "mine",
        &devs,
        today(),
    );
    assert_eq!((v.default_mode, v.default_sub), (0, 1));
}

#[test]
fn devices_reply_builds_options_with_default() {
    let roster = || {
        Ok(vec![json!({ "devices": [
            { "id": "desktop-7f3k", "name": "台式机", "platform": "windows", "last_seen": 1,
              "readable": true, "is_self": false, "group": "g", "group_name": "家里" }
        ] })])
    };
    for (default, mode) in [("restore", 0), ("new_device", 1)] {
        let ui = SyncUi::new();
        ui.apply_status(&json!({
            "installed": true, "joined": true, "needs_identity": true,
            "device": "desktop-7f3k", "same_id_default": default
        }));
        ui.open_identity_dialog();
        assert!(ui.identity_dialog.get() && !ui.id_loaded.get());
        ui.on_wizard(WizOp::Devices, roster());
        assert!(ui.id_loaded.get());
        assert!(ui.id_view.get().mine.starts_with("恢复为 desktop-7f3k"));
        assert_eq!(ui.id_mode.get(), mode, "same_id_default = {default}");
    }
}

#[test]
fn confirming_identity_closes_dialog_or_finishes_wizard() {
    let ui = SyncUi::new();
    ui.open_identity_dialog();
    ui.on_wizard(WizOp::Confirm, Ok(vec![json!({ "ok": true })]));
    assert!(!ui.identity_dialog.get());

    ui.open_wizard();
    ui.wiz_step.set(WizStep::Identity);
    ui.on_wizard(WizOp::Confirm, Err((0, "网络断了".into())));
    assert_eq!(ui.wiz_step.get(), WizStep::Identity);
    assert_eq!(ui.id_err.get(), "确认身份失败：网络断了");
    ui.on_wizard(WizOp::Confirm, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Done);
}

#[test]
fn late_wizard_reply_after_close_is_ignored() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Test);
    ui.close_wizard();
    ui.on_wizard(WizOp::Test, test_reply(true, false));
    assert!(!ui.wiz_test_ok.get());
    assert!(!ui.busy.get());
}

#[test]
fn switching_wizard_key_form_clears_pasted_key() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.wiz_step.set(WizStep::Key);
    ui.wiz_remote_init.set(true);
    ui.import_key.set("pasted".into());
    ui.on_wizard(WizOp::ImportKey, Err((0, "远端还没有同步库".into())));
    assert_eq!(ui.import_key.get(), "");
}

// ───────────────────────────── 产出密钥的命令在途 ─────────────────────────────

#[test]
fn key_yielding_ops_are_the_ones_that_bring_back_a_key() {
    for op in [WizOp::CreateKey, WizOp::Recover, WizOp::RecoverExport] {
        assert!(op.yields_key(), "{op:?}");
    }
    for op in [WizOp::Test, WizOp::ImportKey, WizOp::ImportLink] {
        assert!(!op.yields_key(), "{op:?}");
    }
}

/// 生成密钥 / 建库在途时关框，回执里的新密钥会被丢掉、用户从没见过：在途期间不许关，回执一到就解除。
#[test]
fn dialogs_stay_open_while_a_key_is_on_its_way() {
    let ui = SyncUi::new();
    ui.wizard.set(true);
    ui.busy.set(true);
    ui.key_pending.set(true);
    ui.close_wizard();
    assert!(ui.wizard.get(), "建库在途不关");
    ui.on_wizard(WizOp::CreateKey, Err((0, "网络错误".into())));
    assert!(!ui.key_pending.get(), "回执一到就解除");
    ui.close_wizard();
    assert!(!ui.wizard.get());
}

const ENC_LINK: &str = "windinput-sync#e1.abcdef";

fn link_wizard(configured: bool) -> SyncUi {
    let ui = SyncUi::new();
    if configured {
        ui.apply_status(&json!({ "installed": true, "joined": true }));
    }
    ui.open_wizard_link();
    ui
}

fn inspected() -> Result<Vec<Value>, (usize, String)> {
    Ok(vec![json!({
        "encrypted": true,
        "backend": { "type": "webdav", "url": "https://dav.example.com/dav/", "user": "me" },
        "skip_cert_verify": false
    })])
}

/// 粘贴、core 要口令、填口令后解析通过，停在确认页。
fn at_confirm(configured: bool) -> SyncUi {
    let ui = link_wizard(configured);
    ui.link_text.set(ENC_LINK.into());
    ui.on_wizard(
        WizOp::InspectLink,
        need_pass("need_passphrase", "这段配置文本设了口令，请输入口令"),
    );
    ui.link_pass.set("12345678".into());
    ui.on_wizard(WizOp::InspectLink, inspected());
    ui
}

fn need_pass(code: &str, text: &str) -> Result<Vec<Value>, (usize, String)> {
    Ok(vec![
        json!({ "encrypted": true, "error_code": code, "error": text }),
    ])
}

#[test]
fn passphrase_box_appears_when_core_asks() {
    let ui = link_wizard(false);
    ui.link_text.set(ENC_LINK.into());
    assert!(!ui.link_need_pass.get(), "先不带口令解析");
    ui.on_wizard(
        WizOp::InspectLink,
        need_pass("need_passphrase", "这段配置文本设了口令，请输入口令"),
    );
    assert!(ui.link_need_pass.get());
    assert_eq!(ui.wiz_err.get(), "这段配置文本设了口令，请输入口令");
    assert!(ui.link_rows.get().is_empty());
    ui.wizard_next();
    assert_eq!(
        ui.wiz_err.get(),
        "这段配置文本设了口令，请输入口令",
        "口令框露出后必填"
    );
    ui.link_pass.set("wrong-pass".into());
    ui.on_wizard(WizOp::InspectLink, need_pass("bad_passphrase", "口令不对"));
    assert_eq!(ui.wiz_err.get(), "口令不对");
    assert!(ui.link_need_pass.get() && ui.link_rows.get().is_empty());
}

#[test]
fn broken_text_reported_inline() {
    let ui = link_wizard(false);
    ui.link_text.set("bad".into());
    ui.on_wizard(
        WizOp::InspectLink,
        Ok(vec![json!({ "error_code": "broken", "error": "配置文本不完整或已损坏，请重新复制完整内容" })]),
    );
    assert_eq!(
        ui.wiz_err.get(),
        "配置文本不完整或已损坏，请重新复制完整内容"
    );
    assert!(!ui.link_need_pass.get());
}

#[test]
fn import_rejecting_passphrase_goes_back_to_paste_with_box() {
    let ui = at_confirm(false);
    ui.link_need_pass.set(false);
    ui.on_wizard(WizOp::ImportLink, Err((0, "口令不对".into())));
    assert!(ui.link_rows.get().is_empty(), "回粘贴页");
    assert!(ui.link_need_pass.get());
    assert_eq!(ui.wiz_err.get(), "口令不对");
}

#[test]
fn inspect_shows_storage_for_confirmation() {
    let ui = at_confirm(false);
    assert_eq!(ui.wiz_step.get(), WizStep::Storage);
    let rows = ui.link_rows.get();
    assert!(rows.contains(&(
        "地址".to_string(),
        "https://dav.example.com/dav/".to_string()
    )));
    assert!(rows.contains(&("用户名".to_string(), "me".to_string())));
    assert_eq!(ui.link_text.get(), ENC_LINK, "确认前不清，导入要用");
}

#[test]
fn inspect_failure_stays_on_paste() {
    let ui = link_wizard(false);
    ui.link_text.set(ENC_LINK.into());
    ui.on_wizard(WizOp::InspectLink, Err((0, "缺少参数 link".into())));
    assert!(ui.link_rows.get().is_empty());
    assert_eq!(ui.wiz_err.get(), "导入配置文本失败：缺少参数 link");
    assert_eq!(ui.link_text.get(), ENC_LINK, "失败不清，免得重贴");
}

#[test]
fn link_import_goes_to_identity_and_clears_inputs() {
    let ui = at_confirm(false);
    ui.on_wizard(
        WizOp::ImportLink,
        Ok(vec![
            json!({ "ok": true, "settings": {} }),
            json!({ "installed": true, "joined": true, "needs_identity": true }),
        ]),
    );
    assert_eq!(
        ui.wiz_step.get(),
        WizStep::Content,
        "确认身份之前先选同步内容"
    );
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Identity, "同粘贴密钥加入之后");
    assert_eq!(
        (ui.link_text.get(), ui.link_pass.get()),
        (String::new(), String::new())
    );
    assert!(ui.link_rows.get().is_empty());
    assert!(ui.link_mode.get(), "导入流程到底都不切回手动填写");
}

#[test]
fn link_import_without_identity_finishes() {
    let ui = at_confirm(false);
    ui.on_wizard(
        WizOp::ImportLink,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "installed": true, "joined": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Done);
    assert_eq!(ui.wiz_done.get(), "已加入同步库，同步会在后台开始。");
}

#[test]
fn link_import_failure_stays_on_confirm_with_text_kept() {
    let ui = at_confirm(false);
    ui.on_wizard(WizOp::ImportLink, Err((0, "认证失败：401".into())));
    assert_eq!(ui.wiz_step.get(), WizStep::Storage);
    assert_eq!(ui.wiz_err.get(), "导入配置文本失败：认证失败：401");
    assert!(!ui.link_rows.get().is_empty());
    assert_eq!(ui.link_text.get(), ENC_LINK);
}

#[test]
fn link_import_timeout_is_unknown_not_error() {
    let ui = at_confirm(false);
    ui.link_importing.set(true);
    ui.on_wizard(
        WizOp::ImportLink,
        Err((0, "导入仍在进行，结果未知，请稍后刷新同步状态".into())),
    );
    assert!(ui.link_unknown.get());
    assert_eq!(ui.wiz_err.get(), "", "不当失败");
    assert!(!ui.link_importing.get(), "结束了，向导可以关");
    ui.close_wizard();
    assert!(!ui.wizard.get());
}

#[test]
fn wizard_cannot_close_while_importing() {
    let ui = at_confirm(false);
    ui.link_importing.set(true);
    ui.close_wizard();
    assert!(ui.wizard.get());
}

#[test]
fn link_import_checks_before_sending() {
    let ui = link_wizard(false);
    ui.wizard_next();
    assert_eq!(ui.wiz_err.get(), "请粘贴配置文本");
    ui.link_text.set(ENC_LINK.into());
    ui.link_need_pass.set(true);
    ui.wizard_next();
    assert_eq!(ui.wiz_err.get(), "这段配置文本设了口令，请输入口令");
    assert!(!ui.busy.get() && ui.link_rows.get().is_empty());
}

#[test]
fn configured_device_must_ack_replacement() {
    let ui = at_confirm(true);
    ui.wizard_next();
    assert!(ui.wiz_err.get().contains("将替换当前存储与同步密钥"));
    ui.link_ack.set(true);
    ui.wizard_next();
    assert_eq!(ui.wiz_err.get(), "", "勾了就放行（单测无通道，不真发）");
    assert!(!ui.link_importing.get(), "没发出去不算在途");
}

#[test]
fn back_from_confirm_keeps_text_and_drops_ack() {
    let ui = at_confirm(true);
    ui.link_ack.set(true);
    ui.link_back();
    assert!(ui.link_rows.get().is_empty() && !ui.link_ack.get());
    assert_eq!(ui.link_text.get(), ENC_LINK);
}

#[test]
fn reopening_forgets_link_input_and_picks_the_flow() {
    let ui = at_confirm(true);
    ui.link_ack.set(true);
    ui.close_wizard();
    ui.open_wizard();
    assert!(!ui.link_mode.get(), "「开始配置…」从手动填写开始");
    assert_eq!(ui.link_text.get(), "");
    assert!(!ui.link_ack.get() && ui.link_rows.get().is_empty());
    assert!(!ui.link_need_pass.get(), "换一段文本重新来");
    ui.open_wizard_link();
    assert!(ui.link_mode.get() && ui.wiz_step.get() == WizStep::Storage);
}

fn unknown_after_confirm(configured: bool) -> SyncUi {
    let ui = at_confirm(configured);
    ui.on_wizard(
        WizOp::ImportLink,
        Err((0, "导入仍在进行，结果未知，请稍后刷新同步状态".into())),
    );
    assert!(ui.link_unknown.get());
    ui
}

fn imported_storage() -> Form {
    Form {
        enabled: true,
        wd_url: "https://dav.example.com/dav/".into(),
        wd_user: "me".into(),
        ..Form::default()
    }
}

#[test]
fn back_is_refused_while_result_unknown() {
    let ui = unknown_after_confirm(false);
    ui.link_back_clicked();
    assert!(
        !ui.link_rows.get().is_empty(),
        "结果未知时不回粘贴页，免得二次导入"
    );
}

#[test]
fn unknown_import_advances_to_identity_once_landed() {
    let ui = unknown_after_confirm(false);
    // 还在导入：状态没变，保持提示。
    ui.apply_status(&json!({ "installed": true, "joined": false }));
    assert!(ui.link_unknown.get());
    assert_eq!(ui.wiz_step.get(), WizStep::Storage);
    ui.apply_form(&imported_storage());
    ui.apply_status(&json!({ "installed": true, "joined": true, "needs_identity": true }));
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    assert!(!ui.link_unknown.get() && ui.link_rows.get().is_empty());
}

#[test]
fn unknown_import_on_configured_device_waits_for_new_storage() {
    let ui = unknown_after_confirm(true);
    ui.apply_form(&Form {
        wd_url: "https://old.example.com/".into(),
        wd_user: "me".into(),
        ..Form::default()
    });
    ui.apply_status(&json!({ "installed": true, "joined": true }));
    assert!(ui.link_unknown.get(), "已配置但还是旧存储：仍在导入");
    ui.apply_form(&imported_storage());
    assert_eq!(ui.wiz_step.get(), WizStep::Done, "同一套身份，不用再确认");
}

#[test]
fn landed_step_rules() {
    let t = imported_storage();
    assert_eq!(
        link_landed_step(&t, &t, true, true),
        Some(WizStep::Identity)
    );
    assert_eq!(link_landed_step(&t, &t, true, false), Some(WizStep::Done));
    assert_eq!(link_landed_step(&t, &t, false, false), None);
    assert_eq!(link_landed_step(&Form::default(), &t, true, true), None);
}

#[test]
fn rejected_settings_show_reason_and_block_import() {
    let ui = link_wizard(false);
    ui.link_text.set("windinput-sync#eyJ2IjoxfQ".into());
    ui.on_wizard(
        WizOp::InspectLink,
        Ok(vec![json!({
            "encrypted": false, "error_code": "invalid_settings",
            "error": "WebDAV 明文 http 只允许内网地址",
            "backend": { "type": "webdav", "url": "http://dav.example.com/", "user": "me" }
        })]),
    );
    assert!(!ui.link_rows.get().is_empty(), "仍列出存储");
    assert_eq!(ui.link_reject.get(), "WebDAV 明文 http 只允许内网地址");
    assert_eq!(ui.wiz_err.get(), "");
    ui.wizard_next();
    assert!(
        !ui.link_importing.get() && ui.wiz_err.get().is_empty(),
        "不发导入"
    );
    ui.link_back_clicked();
    assert!(ui.link_rows.get().is_empty() && ui.link_reject.get().is_empty());
}

#[test]
fn second_import_busy_is_shown_as_is() {
    let ui = at_confirm(false);
    ui.on_wizard(
        WizOp::ImportLink,
        Err((0, "正在导入配置文本，请稍后".into())),
    );
    assert_eq!(ui.wiz_err.get(), "正在导入配置文本，请稍后");
    assert!(!ui.link_unknown.get());
}

#[test]
fn refreshing_without_landing_allows_going_back() {
    let ui = unknown_after_confirm(false);
    // 单测无通道：只记下点过刷新，状态由下面手动送达。
    ui.refresh_link_status();
    ui.apply_status(&json!({
        "installed": true, "joined": false, "phase": "error", "last_error": "认证失败：401"
    }));
    assert!(ui.link_unknown.get(), "没落地，提示还在");
    assert_eq!(
        ui.error.get(),
        "认证失败：401",
        "确认页显示状态里的最近错误"
    );
    ui.link_back_clicked();
    assert!(
        ui.link_rows.get().is_empty(),
        "刷新过仍未落地：可以返回修改重试"
    );
    assert!(!ui.link_unknown.get() && !ui.link_refreshed.get());
}

#[test]
fn imported_but_adopt_failed_is_shown_verbatim_and_waits_for_status() {
    let ui = at_confirm(false);
    let e = format!("{}：权限不足", wind_sync_ipc::LINK_IMPORT_ADOPT_FAILED);
    ui.on_wizard(WizOp::ImportLink, Err((0, e.clone())));
    assert_eq!(ui.wiz_err.get(), e, "原文显示，不加「导入配置文本失败：」");
    assert!(ui.link_unknown.get(), "按已导入等状态，不许再导一次");
    ui.apply_form(&imported_storage());
    ui.apply_status(&json!({ "installed": true, "joined": true, "needs_identity": true }));
    assert_eq!(
        ui.wiz_step.get(),
        WizStep::Content,
        "设置读到后先选内容，再确认身份"
    );
    assert_eq!(ui.wiz_err.get(), "");
}

/// 从未知存储类型重新配置：已存的机密属于原来的存储，不能留空密码。
#[test]
fn storage_check_from_unknown_needs_secret() {
    let unknown = Form::from_settings(&json!({ "backend": { "type": "unknown" } }));
    assert_eq!(
        check_wizard_storage(&unknown, &webdav(), true, ""),
        Err("请填写密码")
    );
    let s3 = Form {
        kind: StorageKind::S3,
        s3_endpoint: "https://s3".into(),
        s3_bucket: "b".into(),
        s3_access_key_id: "AK".into(),
        ..Form::default()
    };
    assert_eq!(
        check_wizard_storage(&unknown, &s3, true, ""),
        Err("请填写 Secret")
    );
    assert_eq!(
        check_wizard_storage(&unknown, &webdav(), true, "pw"),
        Ok(())
    );
}

// ───────────────────────────── 官方同步 ─────────────────────────────

#[test]
fn official_goes_through_login_step() {
    assert_eq!(
        next_step(WizStep::Storage, false, "official", false),
        WizStep::Login
    );
    assert_eq!(next_step(WizStep::Storage, false, "", false), WizStep::Test);
    for (joined, needs) in [(false, false), (true, false), (true, true)] {
        assert_eq!(
            next_step(WizStep::Login, joined, "", needs),
            next_step(WizStep::Test, joined, "", needs),
            "登录通过与测试通过去向一致"
        );
    }
    assert_eq!(WizStep::Login.number(false), Some(2));
    assert_eq!(back_step(WizStep::Login), Some(WizStep::Storage));
    assert_eq!(done_text(WizStep::Login, ""), done_text(WizStep::Test, ""));
}

fn official(id: &str) -> Form {
    Form {
        kind: StorageKind::Official,
        official_account_id: id.into(),
        ..Form::default()
    }
}

#[test]
fn official_skips_address_and_secret_check() {
    assert_eq!(
        check_wizard_storage(&Form::default(), &official(""), false, ""),
        Ok(())
    );
    assert_eq!(
        check_wizard_storage(&webdav(), &official(""), true, ""),
        Ok(())
    );
}

#[test]
fn official_login_steps_args() {
    assert_eq!(
        official_login_steps("browser", None),
        vec![(
            "sync.command",
            json!({ "op": "login_start", "args": { "method": "browser" } })
        )]
    );
    assert_eq!(
        official_login_steps("device", Some("acc-1")),
        vec![(
            "sync.command",
            json!({ "op": "login_start", "args": { "method": "device", "expect_account": "acc-1" } })
        )]
    );
    assert_eq!(
        official_login_steps("browser", Some("")),
        official_login_steps("browser", None),
        "空账号不算期望"
    );
}

#[test]
fn official_bind_steps_enable_and_test() {
    let form = Form {
        enabled: false,
        interval_min: 30,
        ..official("")
    };
    let steps = official_bind_steps(&form, "acc-1", "a***@example.com");
    let names: Vec<String> = steps
        .iter()
        .map(|(m, p)| match p.get("op").and_then(Value::as_str) {
            Some(op) => format!("{m}:{op}"),
            None => m.to_string(),
        })
        .collect();
    assert_eq!(
        names,
        [
            "sync.setSettings",
            "sync.command:test_connection",
            "sync.status"
        ]
    );
    let s = &steps[0].1["settings"];
    assert_eq!(s["enabled"], json!(true));
    assert_eq!(s["interval_min"], json!(30));
    assert_eq!(
        s["backend"],
        json!({ "type": "official", "account_id": "acc-1", "account": "a***@example.com" })
    );
}

fn official_inspected() -> Result<Vec<Value>, (usize, String)> {
    Ok(vec![json!({
        "encrypted": false,
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***@example.com" },
        "skip_cert_verify": false
    })])
}

/// 官方账号的配置文本：确认页的按钮先登录（带期望账号），登录成功才 import_link。
#[test]
fn link_official_logs_in_before_import() {
    let _m = MockRun::start();
    let ui = link_wizard(false);
    ui.link_text.set("windinput-sync#abc".into());
    ui.on_wizard(WizOp::InspectLink, official_inspected());
    assert!(ui.link_official.get(), "确认页按钮是「登录并导入」");
    assert!(
        ui.link_rows
            .get()
            .contains(&("账号".to_string(), "a***@example.com".to_string()))
    );
    ui.inline_rpc.set(true);
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Login, "先登录");
    assert_eq!(ui.login_expect.borrow().as_deref(), Some("acc-1"));
    assert_eq!(ui.login_phase.get(), LoginPhase::Waiting);
    // 等待中：还没导入
    ui.apply_status(
        &json!({ "installed": true, "login": { "state": "waiting", "method": "browser" } }),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Login);
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "method": "browser", "account_id": "acc-1", "account": "a***@example.com" }
    }));
    assert_eq!(ui.wiz_step.get(), WizStep::Done, "登录成功后直接导入");
    assert_eq!(ui.link_text.get(), "", "导入后清掉配置文本");
}

#[test]
fn link_errors_about_login_shown_verbatim() {
    use wind_sync_ipc::{LINK_ERR_OTHER_ACCOUNT, LINK_NEED_LOGIN};
    assert_eq!(link_error_text(LINK_NEED_LOGIN), LINK_NEED_LOGIN);
    assert_eq!(
        link_error_text(LINK_ERR_OTHER_ACCOUNT),
        LINK_ERR_OTHER_ACCOUNT
    );
}

fn official_wizard() -> SyncUi {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Official.choice_index());
    ui.wizard_next();
    ui
}

#[test]
fn official_storage_step_starts_browser_login_without_saving() {
    let ui = official_wizard();
    assert_eq!(ui.wiz_step.get(), WizStep::Login);
    assert_eq!(ui.login_phase.get(), LoginPhase::Starting);
    assert_eq!(ui.login_method.get(), "browser");
    ui.on_wizard(
        WizOp::LoginStart,
        Ok(vec![
            json!({ "url": "https://auth.example.com/authorize?x=1" }),
        ]),
    );
    assert_eq!(ui.login_phase.get(), LoginPhase::Waiting);
    assert_eq!(ui.login_url.get(), "https://auth.example.com/authorize?x=1");
}

#[test]
fn login_ok_binds_then_follows_test_route() {
    let ui = official_wizard();
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "url": "https://a/" })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "acc-1", "account": "a***@example.com" }
    }));
    assert_eq!(ui.login_phase.get(), LoginPhase::Binding);
    // 远端为空：先选内容，再去生成同步密钥
    ui.on_wizard(
        WizOp::Bind,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "ok": true, "remote_initialized": false, "joined": false }),
            json!({ "installed": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Key);
    assert!(!ui.wiz_remote_init.get());
    // 之后再来的 ok 状态不再重复绑定
    ui.apply_status(
        &json!({ "installed": true, "login": { "state": "ok", "account_id": "acc-1" } }),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Key);
}

/// 绑定成功后，页面记着的「已保存设置」也要带上账号：之后改间隔、内容开关、总开关都从它出发，
/// 账号为空就会被核心拒绝（「请先登录清风账号」）。
#[test]
fn saved_settings_carry_the_account_after_official_bind() {
    let ui = official_wizard();
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "url": "https://a/" })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "acc-1", "account": "a***@example.com" }
    }));
    ui.on_wizard(
        WizOp::Bind,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "ok": true, "remote_initialized": false, "joined": false }),
            json!({ "installed": true }),
        ]),
    );
    let saved = ui.saved.borrow();
    assert_eq!(saved.kind, StorageKind::Official);
    assert_eq!(saved.official_account_id, "acc-1");
    assert!(saved.enabled);
}

/// 官方登录绑定成功后，内容步「下一步」保存的设置要带上刚登录的账号：
/// 底稿此前还是登录之前那份不带账号的，核心校验会回「请先登录清风账号」，用户点不了下一步。
#[test]
fn content_step_after_official_login_saves_with_the_logged_in_account() {
    let ui = official_wizard();
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "url": "https://a/" })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "acc-1", "account": "a***@example.com" }
    }));
    ui.on_wizard(
        WizOp::Bind,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "ok": true, "remote_initialized": false, "joined": false }),
            json!({ "installed": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    let steps = ui.content_step_steps();
    let backend = &steps[0].1["settings"]["backend"];
    assert_eq!(backend["type"], "official");
    assert_eq!(backend["account_id"], "acc-1", "{backend}");
    assert_eq!(steps[0].1["settings"]["enabled"], true);
}

#[test]
fn login_error_offers_retry() {
    let ui = official_wizard();
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "url": "https://a/" })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "error", "method": "browser", "error": "等待授权超时，请重试" }
    }));
    assert_eq!(ui.login_phase.get(), LoginPhase::Failed);
    assert_eq!(ui.login_err.get(), "等待授权超时，请重试");
    ui.retry_login();
    assert_eq!(ui.login_phase.get(), LoginPhase::Starting);
    assert_eq!(ui.login_err.get(), "");
}

#[test]
fn stale_login_status_before_reply_is_ignored() {
    let ui = official_wizard();
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "old" }
    }));
    assert_eq!(
        ui.login_phase.get(),
        LoginPhase::Starting,
        "回执前的状态可能是上一次的"
    );
}

/// mock + 当场执行，并清空本线程的命令记录；返回的守卫在测试结束时还原环境变量。
struct MockRun(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl MockRun {
    fn start() -> MockRun {
        let g = crate::rpc::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // SAFETY: 持有 ENV_LOCK，测试间不并发改环境变量。
        unsafe { std::env::set_var("WIND_RPC_MOCK", "1") };
        super::SENT.with(|s| s.borrow_mut().clear());
        MockRun(g)
    }
}

impl Drop for MockRun {
    fn drop(&mut self) {
        unsafe { std::env::remove_var("WIND_RPC_MOCK") };
    }
}

fn sent_ops() -> Vec<String> {
    super::SENT.with(|s| {
        s.borrow()
            .iter()
            .map(|(m, p)| match p.get("op").and_then(Value::as_str) {
                Some(op) => op.to_string(),
                None => m.to_string(),
            })
            .collect()
    })
}

fn inline_official_wizard() -> SyncUi {
    let ui = SyncUi::new();
    ui.inline_rpc.set(true);
    ui.open_wizard();
    ui.backend.set(StorageKind::Official.choice_index());
    ui.wizard_next();
    assert_eq!(ui.login_phase.get(), LoginPhase::Waiting);
    ui
}

#[test]
fn back_or_close_from_login_cancels() {
    let _m = MockRun::start();
    let ui = inline_official_wizard();
    ui.wizard_back();
    assert_eq!(ui.wiz_step.get(), WizStep::Storage);
    assert_eq!(ui.login_phase.get(), LoginPhase::Idle);
    assert_eq!(sent_ops(), ["login_start", "login_cancel"]);

    super::SENT.with(|s| s.borrow_mut().clear());
    let ui = inline_official_wizard();
    ui.close_wizard();
    assert!(!ui.wizard.get());
    assert_eq!(ui.login_phase.get(), LoginPhase::Idle);
    assert_eq!(sent_ops(), ["login_start", "login_cancel"]);
}

/// 已登录、绑定失败后关向导：也要取消，同步进程手里没用上的令牌随之吊销。
#[test]
fn close_after_failed_bind_cancels_login() {
    let _m = MockRun::start();
    let ui = inline_official_wizard();
    *ui.login_account.borrow_mut() = Some(("acc-1".into(), "a***".into()));
    ui.login_phase.set(LoginPhase::Failed);
    super::SENT.with(|s| s.borrow_mut().clear());
    ui.close_wizard();
    assert_eq!(sent_ops(), ["login_cancel"]);
}

/// 重新登录时总开关关着：只写回一次设置（开关原样），不测连接，完成文案不说重新开启。
#[test]
fn relogin_keeps_master_switch_off() {
    let _m = MockRun::start();
    let ui = SyncUi::new();
    ui.inline_rpc.set(true);
    ui.apply_form(&Form::from_settings(&json!({
        "enabled": false,
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***@example.com" },
    })));
    ui.open_relogin();
    assert_eq!(ui.login_phase.get(), LoginPhase::Waiting);
    super::SENT.with(|s| s.borrow_mut().clear());
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "acc-1", "account": "a***@example.com" }
    }));
    let sent = super::SENT.with(|s| s.borrow().clone());
    assert_eq!(sent_ops(), ["sync.setSettings"], "不测连接");
    assert_eq!(sent[0].1["settings"]["enabled"], json!(false));
    assert_eq!(
        sent[0].1["settings"]["backend"]["account_id"],
        json!("acc-1")
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Done);
    assert!(!ui.wiz_done.get().contains("重新开启"));
}

#[test]
fn relogin_with_switch_on_binds_and_tests() {
    let _m = MockRun::start();
    let ui = SyncUi::new();
    ui.inline_rpc.set(true);
    ui.apply_form(&Form::from_settings(&json!({
        "enabled": true,
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***" },
    })));
    ui.open_relogin();
    super::SENT.with(|s| s.borrow_mut().clear());
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "acc-1", "account": "a***" }
    }));
    assert_eq!(
        sent_ops(),
        ["sync.setSettings", "test_connection", "sync.status"]
    );
}

/// 重新登录而总开关开着：完成页说同步会继续。
#[test]
fn relogin_with_switch_on_says_sync_continues() {
    let ui = SyncUi::new();
    ui.apply_form(&Form::from_settings(&json!({
        "enabled": true,
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***" },
    })));
    ui.open_relogin();
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "url": "https://a/" })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "ok", "account_id": "acc-1", "account": "a***" }
    }));
    assert_eq!(ui.login_phase.get(), LoginPhase::Binding);
    ui.on_wizard(
        WizOp::Bind,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "ok": true, "remote_initialized": true, "joined": true }),
            json!({ "installed": true, "joined": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Done);
    assert_eq!(ui.wiz_done.get(), "已重新登录，同步会继续。");
}

#[test]
fn other_account_hint_only_when_reconfiguring_official() {
    use wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT;
    let saved = official("acc-1");
    assert_eq!(
        login_error_hint(&saved, LINK_ERR_OTHER_ACCOUNT, false),
        SWITCH_ACCOUNT_HINT
    );
    assert_eq!(
        login_error_hint(&saved, LINK_ERR_OTHER_ACCOUNT, true),
        "",
        "导入配置文本照旧"
    );
    assert_eq!(
        login_error_hint(&webdav(), LINK_ERR_OTHER_ACCOUNT, false),
        ""
    );
    assert_eq!(login_error_hint(&saved, "等待授权超时，请重试", false), "");

    let ui = SyncUi::new();
    ui.apply_form(&saved);
    ui.open_wizard();
    ui.wizard_next();
    ui.on_wizard(WizOp::LoginStart, Ok(vec![json!({ "url": "https://a/" })]));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "error", "method": "browser", "error": LINK_ERR_OTHER_ACCOUNT }
    }));
    assert_eq!(ui.login_err.get(), LINK_ERR_OTHER_ACCOUNT);
    assert_eq!(ui.login_hint.get(), SWITCH_ACCOUNT_HINT);
}

/// 已保存的是未知存储类型：向导默认选官方同步，但下一步只去登录，不发 setSettings。
#[test]
fn unknown_saved_storage_does_not_save_as_official_before_login() {
    let ui = SyncUi::new();
    ui.apply_form(&Form::from_settings(
        &json!({ "backend": { "type": "unknown" } }),
    ));
    ui.open_wizard();
    assert_eq!(ui.storage_form().kind, StorageKind::Official);
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Login);
    assert_eq!(ui.saved.borrow().kind, StorageKind::Unknown);
}

/// 已存官方账号 A 时导入账号 B 的配置文本：确认页就拦下，不给「登录并导入」。
#[test]
fn link_of_other_official_account_is_refused_before_login() {
    let saved = official("acc-0");
    let target = link_target(&official_inspected().unwrap()[0]);
    assert!(link_switches_account(&saved, &target));
    assert!(
        !link_switches_account(&official("acc-1"), &target),
        "同账号照常"
    );
    assert!(
        !link_switches_account(&webdav(), &target),
        "原先不是官方同步照常"
    );
    assert!(!link_switches_account(&saved, &webdav()));

    let _m = MockRun::start();
    let ui = link_wizard(true);
    ui.apply_form(&saved);
    ui.link_text.set("windinput-sync#abc".into());
    ui.on_wizard(WizOp::InspectLink, official_inspected());
    assert!(!ui.link_official.get());
    assert!(ui.link_reject.get().contains(SWITCH_ACCOUNT_HINT));
    super::SENT.with(|s| s.borrow_mut().clear());
    ui.inline_rpc.set(true);
    ui.link_ack.set(true);
    ui.wizard_next();
    assert!(sent_ops().is_empty(), "不发起登录：{:?}", sent_ops());
    assert_ne!(ui.wiz_step.get(), WizStep::Login);
}

/// 登录绑定时关掉「跳过证书验证」：官方同步不用这个开关。
#[test]
fn official_bind_clears_skip_cert() {
    let form = Form {
        skip_cert_verify: true,
        ..webdav()
    };
    for steps in [
        official_bind_steps(&form, "acc-1", "a***"),
        official_relogin_off_steps(&form, "acc-1", "a***"),
    ] {
        assert!(steps[0].1["settings"].get("skip_cert_verify").is_none());
    }
}

/// 只认本次回执编号的登录状态：编号不同的 ok / error 都不理。
#[test]
fn login_status_with_other_id_is_ignored() {
    let ui = official_wizard();
    ui.on_wizard(
        WizOp::LoginStart,
        Ok(vec![json!({ "id": 5, "url": "https://a/" })]),
    );
    ui.apply_status(&json!({
        "installed": true,
        "login": { "id": 4, "state": "ok", "account_id": "old" }
    }));
    ui.apply_status(&json!({
        "installed": true,
        "login": { "id": 4, "state": "error", "error": "已取消登录" }
    }));
    assert_eq!(ui.login_phase.get(), LoginPhase::Waiting);
    ui.apply_status(&json!({
        "installed": true,
        "login": { "id": 5, "state": "error", "error": "已取消登录" }
    }));
    assert_eq!(ui.login_phase.get(), LoginPhase::Failed);
}

/// 截止时间已过仍在等：按超时失败，并取消同步进程里的这次登录。
#[test]
fn expired_waiting_login_fails_as_timed_out() {
    let l = |expires_at| LoginView {
        state: "waiting".into(),
        expires_at,
        ..LoginView::default()
    };
    assert!(login_expired(&l(100), 100));
    assert!(!login_expired(&l(100), 99));
    assert!(!login_expired(&l(0), 1_000), "截止时间未知不判超时");

    let _m = MockRun::start();
    let ui = inline_official_wizard();
    super::SENT.with(|s| s.borrow_mut().clear());
    ui.apply_status(&json!({
        "installed": true,
        "login": { "state": "waiting", "method": "browser", "expires_at": 1 }
    }));
    assert_eq!(ui.login_phase.get(), LoginPhase::Failed);
    assert_eq!(ui.login_err.get(), LOGIN_TIMED_OUT);
    assert_eq!(sent_ops(), ["login_cancel"]);
}

#[test]
fn create_base_steps_keep_flow_and_flag_test_connection() {
    let steps = wizard_create_base_steps(&webdav());
    let names: Vec<_> = steps
        .iter()
        .map(|(m, p)| match p.get("op").and_then(Value::as_str) {
            Some(op) => format!("{m}:{op}"),
            None => m.to_string(),
        })
        .collect();
    assert_eq!(
        names,
        [
            "sync.setSettings",
            "sync.command:test_connection",
            "sync.status"
        ],
        "密码已存上，不重发 set_secret"
    );
    assert_eq!(steps[1].1["args"], json!({ "create_base": true }));
    assert_eq!(
        wizard_test_steps(&webdav(), Vec::new())[1].1["args"],
        json!({}),
        "普通测试不带 create_base"
    );
}

fn base_missing_ui() -> SyncUi {
    let ui = SyncUi::new();
    ui.inline_rpc.set(true);
    ui.open_wizard();
    *ui.wiz_sent.borrow_mut() = Some((webdav(), Some(1)));
    ui.on_wizard(
        WizOp::Test,
        Err((
            2,
            "存储目录不存在：https://dav.example.com/dav/WindInput".into(),
        )),
    );
    ui
}

#[test]
fn missing_base_asks_instead_of_failing() {
    let _m = MockRun::start();
    let ui = base_missing_ui();
    assert!(ui.base_dialog.get());
    assert_eq!(ui.base_addr.get(), "https://dav.example.com/dav/WindInput");
    assert!(!ui.wiz_test_ok.get());
    assert!(sent_ops().is_empty(), "问之前不发任何创建");
}

#[test]
fn other_test_failures_do_not_ask() {
    let _m = MockRun::start();
    let ui = SyncUi::new();
    ui.open_wizard();
    *ui.wiz_sent.borrow_mut() = Some((webdav(), Some(1)));
    ui.on_wizard(WizOp::Test, Err((2, "401".into())));
    assert!(!ui.base_dialog.get());
    assert!(ui.wiz_err.get().contains("401"));
}

#[test]
fn confirm_create_base_resends_with_flag() {
    let _m = MockRun::start();
    let ui = base_missing_ui();
    ui.confirm_create_base();
    assert!(!ui.base_dialog.get());
    let sent = super::SENT.with(|s| s.borrow().clone());
    let t = sent
        .iter()
        .find(|(_, p)| p.get("op").and_then(Value::as_str) == Some("test_connection"))
        .expect("重发了 test_connection");
    assert_eq!(t.1["args"]["create_base"], json!(true));
    assert!(ui.wiz_test_ok.get(), "沿用原有成功处理");
}

#[test]
fn decline_create_base_stays_with_hint() {
    let _m = MockRun::start();
    let ui = base_missing_ui();
    ui.decline_create_base();
    assert!(!ui.base_dialog.get());
    assert_eq!(ui.wiz_err.get(), BASE_DECLINED);
    assert!(ui.wiz_can_retry.get());
    assert!(sent_ops().is_empty());
}

#[test]
fn create_base_failing_again_does_not_loop() {
    let _m = MockRun::start();
    let ui = base_missing_ui();
    ui.base_dialog.set(false);
    ui.base_creating.set(true);
    ui.on_wizard(WizOp::Test, Err((2, "存储目录不存在：https://x/y".into())));
    assert!(!ui.base_dialog.get(), "带 create_base 仍失败就照常报错");
    assert!(!ui.wiz_err.get().is_empty());
}

// ───────────────────────────── 同步内容步 ─────────────────────────────

fn limited() -> Content {
    Content {
        stats: false,
        themes: false,
        ..Content::default()
    }
}

/// 测试连接通过、停在第 2 步。
fn connected(remote_initialized: bool, joined: bool) -> SyncUi {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Webdav.choice_index());
    ui.wd_url.set("https://dav/".into());
    ui.wd_user.set("u".into());
    ui.wd_password.set("pw".into());
    ui.wizard_next();
    ui.on_wizard(
        WizOp::Test,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "ok": true }),
            json!({ "ok": true, "remote_initialized": remote_initialized, "joined": joined }),
            json!({ "installed": true, "joined": joined, "needs_identity": joined }),
        ]),
    );
    ui
}

#[test]
fn storage_goes_to_the_connection_test_not_to_content() {
    let ui = SyncUi::new();
    ui.open_wizard();
    ui.backend.set(StorageKind::Webdav.choice_index());
    ui.wd_url.set("https://dav/".into());
    ui.wd_user.set("u".into());
    ui.wd_password.set("pw".into());
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Test);
}

#[test]
fn empty_remote_asks_content_before_creating_the_key() {
    let ui = connected(false, false);
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    assert_eq!(ui.wiz_no.get(), "3 / 5");
    assert!(ui.wiz_content_hint.get().contains("还没有数据"));
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Key, "选完内容再生成密钥");
    assert_eq!(ui.wiz_no.get(), "4 / 5");
}

#[test]
fn existing_remote_shows_cloud_content_after_the_key_is_pasted() {
    let ui = connected(true, false);
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Key);
    ui.on_wizard(
        WizOp::ImportKey,
        Ok(vec![
            json!({ "ok": true }),
            json!({ "installed": true, "joined": true, "needs_identity": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    assert_eq!(ui.wiz_no.get(), "4 / 5");
    assert!(
        ui.wiz_content_hint.get().contains("正在统计"),
        "云端内容统计出来前先提示"
    );
    ui.apply_status(&json!({
        "installed": true,
        "usage": { "computed_at": 1, "total": 3000, "blobs": 2000,
                   "resources": { "themes": 2000, "extensions": 0, "schemas": 10 } }
    }));
    let h = ui.wiz_content_hint.get();
    assert!(h.contains("云端已有") && h.contains("主题"), "{h}");
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Identity);
    assert_eq!(ui.wiz_no.get(), "5 / 5");
}

#[test]
fn already_joined_device_asks_content_then_identity() {
    let ui = connected(true, true);
    ui.wizard_next();
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    assert_eq!(ui.wiz_content_hint.get(), "", "没有现成的云端用量就不提示");
    ui.on_wizard(WizOp::Content, Ok(vec![json!({ "ok": true })]));
    assert_eq!(ui.wiz_step.get(), WizStep::Identity);
}

#[test]
fn reconfigure_content_step_starts_from_current_settings_not_all_on() {
    let ui = SyncUi::new();
    ui.apply_form(&Form {
        content: limited(),
        ..webdav()
    });
    ui.open_wizard();
    assert_eq!(ui.wiz_content_now(), limited(), "重新配置读取当前配置");
}

#[test]
fn content_step_has_no_back_and_failure_stays() {
    let ui = connected(false, false);
    ui.wizard_next();
    assert_eq!(back_step(ui.wiz_step.get()), None);
    ui.on_wizard(WizOp::Content, Err((0, "写入失败".into())));
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    assert!(ui.wiz_err.get().contains("保存同步内容"));
}

#[test]
fn link_import_asks_content_before_identity() {
    let ui = at_confirm(false);
    ui.on_wizard(
        WizOp::ImportLink,
        Ok(vec![
            json!({ "ok": true, "settings": {} }),
            json!({ "installed": true, "joined": true, "needs_identity": true }),
        ]),
    );
    assert_eq!(ui.wiz_step.get(), WizStep::Content);
    assert_eq!(ui.wiz_no.get(), "4 / 5");
}

#[test]
fn unknown_import_arms_auto_recheck_and_stops_when_cleared() {
    let ui = unknown_after_confirm(false);
    assert!(
        ui.link_recheck_at.get().is_some(),
        "结果未知：自动复查已排上"
    );
    let armed = ui.link_recheck_at.get();
    ui.schedule_link_recheck();
    assert_eq!(ui.link_recheck_at.get(), armed, "窗口内不重复排");
    ui.link_unknown.set(false);
    ui.schedule_link_recheck();
    assert!(ui.link_recheck_at.get().is_none(), "不再未知：复查链停");
}
