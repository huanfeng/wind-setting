use super::*;

#[test]
fn phase_maps_to_chinese_and_keeps_unknown() {
    assert_eq!(phase_text("not_installed"), "未安装同步组件");
    assert_eq!(phase_text("disabled"), "未启用");
    assert_eq!(phase_text("not_configured"), "未配置存储后端");
    assert_eq!(phase_text("needs_setup"), "需要生成或粘贴同步密钥");
    assert_eq!(phase_text("idle"), "空闲，已是最新");
    assert_eq!(phase_text("syncing"), "同步中…");
    assert_eq!(phase_text("error"), "出错");
    assert_eq!(phase_text("halted"), "已停止，需要处理");
    assert_eq!(phase_text("weird"), "状态：weird", "不认识的阶段原样带出");
    assert_eq!(phase_text(""), "状态未知");
}

#[test]
fn status_parses_and_summarises() {
    let s = StatusView::parse(&json!({
        "installed": true, "enabled": true, "phase": "idle", "last_ok": 0,
        "last_error": "", "pending": 3, "conflicts": 2, "has_secret": true
    }));
    assert!(s.installed && s.has_secret);
    assert_eq!(s.last_error, None, "空串错误不显示");
    assert_eq!(s.pending_text(), "3 项改动待上传");
    assert!(s.conflict_text().contains("2 个冲突副本"));
    assert!(s.conflict_text().contains(".conflict-"));
    assert!(
        !s.conflict_text().contains('\n'),
        "缺 conflict_paths 时只显示数量"
    );
    let p = StatusView::parse(&json!({
        "conflicts": 10,
        "conflict_paths": ["themes/a.conflict-d-1.json", "config.conflict-d-1.toml"]
    }));
    let t = p.conflict_text();
    assert!(t.contains("themes/a.conflict-d-1.json") && t.contains("10 个冲突副本"));
    assert!(t.contains("另有 8 个"));
    assert!(s.last_ok_text().starts_with("1970-01-01"));
    let none = StatusView::parse(&json!({}));
    assert_eq!(none.last_ok_text(), "尚未同步过");
    assert_eq!(none.conflict_text(), "");
    assert_eq!(none.pending_text(), "没有待上传的改动");
}

#[test]
fn secrets_never_enter_settings_and_empty_is_not_sent() {
    let f = Form {
        enabled: true,
        wd_url: "https://x/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    let text = f.to_settings().to_string();
    assert!(!text.contains("password") && !text.contains("secret"));
    assert!(
        secret_commands(StorageKind::Webdav, "", "zzz").is_empty(),
        "留空不覆盖已保存的"
    );
    let c = secret_commands(StorageKind::Webdav, "pw", "zzz");
    assert_eq!(c, vec![json!({ "password": "pw" })]);
    let c = secret_commands(StorageKind::S3, "pw", "sk");
    assert_eq!(c, vec![json!({ "password": "sk" })]);
}

#[test]
fn secret_placeholder_reveals_only_presence() {
    assert!(secret_placeholder(true, true).starts_with("已保存"));
    assert_eq!(secret_placeholder(false, false), "未设置");
    assert_eq!(
        secret_placeholder(false, true),
        "如已保存过密码可留空",
        "已有存储参数时 core 可能存着密码"
    );
}

#[test]
fn reset_requires_arming_and_is_single_use() {
    let g = ResetGuard::default();
    assert_eq!(g.take(), None, "没点「重置远端…」就不给确认参数");
    g.arm();
    assert_eq!(g.take(), Some(json!({ "confirm": true })));
    assert_eq!(g.take(), None, "确认只用一次");
    g.arm();
    g.disarm();
    assert_eq!(g.take(), None, "取消后收回");
}

#[test]
fn connection_text_follows_remote_state() {
    assert_eq!(
        connection_text(&json!({"ok": true, "remote_initialized": false})),
        "连接成功，存储里还没有同步库，下一步生成同步密钥"
    );
    assert_eq!(
        connection_text(&json!({"remote_initialized": true, "joined": false})),
        "连接成功，存储里已有同步库，下一步粘贴同步密钥加入"
    );
    assert!(
        connection_text(&json!({"remote_initialized": true, "joined": true})).contains("已加入")
    );
}

#[test]
fn form_round_trips_and_omits_blank_backend_when_disabled() {
    let blank = Form::default();
    assert!(blank.to_settings().get("backend").is_none());
    let s3 = Form {
        enabled: true,
        kind: StorageKind::S3,
        s3_endpoint: " https://s3.example.com ".into(),
        s3_bucket: "b".into(),
        s3_access_key_id: "AK".into(),
        s3_path_style: true,
        interval_min: 30,
        ..Form::default()
    };
    let v = s3.to_settings();
    assert_eq!(v["backend"]["type"], "s3");
    assert_eq!(v["backend"]["endpoint"], "https://s3.example.com");
    let back = Form::from_settings(&json!({ "settings": v }));
    assert_eq!(back.s3_endpoint, "https://s3.example.com");
    assert!(v.get("scope").is_none(), "同步范围已删除");
    assert_eq!(back.interval_min, 30);
    assert!(back.kind == StorageKind::S3 && back.s3_path_style && back.enabled);
}

#[test]
fn interval_is_clamped() {
    assert_eq!(clamp_interval(0.0), 1);
    assert_eq!(clamp_interval(99999.0), 1440);
    assert_eq!(clamp_interval(14.6), 15);
    assert_eq!(clamp_interval(f64::NAN), 15);
}

#[test]
fn outcome_texts_and_exported_key() {
    let ok = outcome("export_key", &Ok(json!({ "key": "abcd-efgh" })));
    assert!(ok.ok);
    assert_eq!(ok.key.as_deref(), Some("abcd-efgh"));
    assert_eq!(ok.toast, "", "查看密钥不弹提示");
    let empty = outcome("export_key", &Ok(json!({})));
    assert!(!empty.ok);
    let reset = outcome("reset_remote", &Ok(json!({ "ok": true, "key": "k2" })));
    assert!(reset.ok);
    assert_eq!(reset.key.as_deref(), Some("k2"), "重置远端回执带新密钥");
    let err = outcome("test_connection", &Err("401".into()));
    assert_eq!(err.toast, "测试连接失败：401");
    assert!(!err.ok);
    assert!(
        outcome("test_connection", &Ok(json!({})))
            .toast
            .starts_with("连接成功")
    );
}

#[test]
fn key_texts_follow_the_spec() {
    assert_eq!(
        KEY_SAVED_HINT,
        "请保存好同步密钥，其他设备加入时要用；丢失后无法解开已同步的数据"
    );
    assert_eq!(KEY_ACK, "我已保存同步密钥");
    assert_eq!(KEY_PLACEHOLDER, "粘贴同步密钥");
    assert_eq!(
        RESET_DESC,
        "清空远端全部同步数据并生成新的同步密钥，其他设备需要用新密钥重新加入"
    );
}

#[test]
fn wrong_key_error_is_shown_as_is() {
    assert_eq!(key_error_text("加入同步库", "同步密钥不对"), "同步密钥不对");
    assert_eq!(
        key_error_text("加入同步库", "远端数据无法解密：已损坏，或同步密钥不对"),
        "加入同步库失败：远端数据无法解密：已损坏，或同步密钥不对",
        "只认整句，别吞掉别的错误"
    );
    assert_eq!(
        key_error_text("加入同步库", "网络不可达"),
        "加入同步库失败：网络不可达"
    );
}

#[test]
fn key_steps_carry_key_only_in_commands() {
    assert_eq!(
        create_key_steps(),
        vec![("sync.command", json!({ "op": "create_key", "args": {} }))],
        "单发：读状态失败不能吞掉回执里的密钥"
    );
    assert_eq!(import_key_steps("  "), Err("请粘贴同步密钥"));
    assert_eq!(
        import_key_steps(" abcd-efgh ").unwrap(),
        vec![
            (
                "sync.command",
                json!({ "op": "import_key", "args": { "key": " abcd-efgh " } })
            ),
            ("sync.status", json!({})),
        ],
        "整理格式交给 core，原样转发"
    );
}

#[test]
fn key_from_reply_reads_key_field() {
    assert_eq!(
        key_from_reply(&json!({ "ok": true, "key": "k" })).as_deref(),
        Some("k")
    );
    assert_eq!(key_from_reply(&json!({ "ok": true, "key": "" })), None);
    assert_eq!(key_from_reply(&json!({ "ok": true })), None);
}

const MASS_ERR: &str = "本机有 25/25 个文件看似被删除，为防误删已暂停。确认无误请点「继续同步」";

#[test]
fn error_kinds_are_classified_by_phase_and_text() {
    assert_eq!(classify_error("halted", MASS_ERR), ErrorKind::MassDelete);
    assert_eq!(
        classify_error("error", "a.toml 正在被编辑，本轮暂不同步"),
        ErrorKind::Notice
    );
    assert_eq!(classify_error("error", "401"), ErrorKind::Danger);
    assert_eq!(classify_error("halted", "别的原因"), ErrorKind::Danger);
    assert_eq!(classify_error("idle", ""), ErrorKind::None);
}

#[test]
fn save_sets_settings_before_secret() {
    let steps = save_steps(
        json!({ "enabled": true }),
        vec![("set_secret", json!({ "password": "p" }))],
    );
    assert_eq!(steps[0].0, "sync.setSettings");
    assert_eq!(steps[1].0, "sync.command");
    assert_eq!(steps[1].1["op"], "set_secret");
    assert_eq!(steps.len(), 2);
}

#[test]
fn location_change_is_detected_only_for_locating_fields() {
    let old = Form {
        wd_url: "https://a/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    let mut new = old.clone();
    new.interval_min = 30;
    assert!(!backend_location_changed(&old, &new), "间隔不算换位置");
    new.wd_url = "https://b/dav".into();
    assert!(backend_location_changed(&old, &new));
    let first = Form::default();
    assert!(!backend_location_changed(&first, &new), "首次配置无旧密码");
    let mut s3 = old.clone();
    s3.kind = StorageKind::S3;
    s3.s3_bucket = "b".into();
    assert!(backend_location_changed(&old, &s3), "换后端类型");
}

/// 与 core 指纹对齐：末尾 `/`、区域、前缀、寻址方式不算换位置；桶与 Access Key ID 算。
#[test]
fn location_change_matches_core_fingerprint() {
    let old = Form {
        wd_url: "https://x/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    let slash = Form {
        wd_url: " https://x/dav/ ".into(),
        wd_user: "u ".into(),
        ..old.clone()
    };
    assert!(!backend_location_changed(&old, &slash));
    let s3 = Form {
        kind: StorageKind::S3,
        s3_endpoint: "https://s3.example.com".into(),
        s3_bucket: "b".into(),
        s3_access_key_id: "AK".into(),
        s3_region: "auto".into(),
        s3_prefix: "a/".into(),
        ..Form::default()
    };
    let same = Form {
        s3_endpoint: "https://s3.example.com/".into(),
        s3_region: "us-east-1".into(),
        s3_prefix: "b/".into(),
        s3_path_style: true,
        ..s3.clone()
    };
    assert!(!backend_location_changed(&s3, &same));
    for moved in [
        Form {
            s3_bucket: "c".into(),
            ..s3.clone()
        },
        Form {
            s3_access_key_id: "AK2".into(),
            ..s3.clone()
        },
    ] {
        assert!(backend_location_changed(&s3, &moved));
    }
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

fn dev_in(id: &str, group: &str, gname: &str, platform: &str, ts: i64) -> DeviceView {
    DeviceView {
        group: group.into(),
        group_name: gname.into(),
        platform: platform.into(),
        ..dev(id, false, true, ts)
    }
}

fn local_ts(y: i32, m: u32, d: u32, h: u32) -> i64 {
    use chrono::TimeZone;
    chrono::Local
        .with_ymd_and_hms(y, m, d, h, 30, 0)
        .unwrap()
        .timestamp()
}

#[test]
fn platform_names_are_mapped() {
    assert_eq!(platform_text("windows"), "Windows");
    assert_eq!(platform_text("macos"), "macOS");
    assert_eq!(platform_text("linux"), "Linux");
    assert_eq!(platform_text("android"), "Android");
    assert_eq!(platform_text("harmonyos"), "HarmonyOS");
    assert_eq!(platform_text("harmonyos_pc"), "HarmonyOS 电脑");
    assert_eq!(platform_text("haiku"), "haiku");
    assert_eq!(platform_text(""), "未知平台");
}

#[test]
fn last_seen_is_today_yesterday_or_date() {
    let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
    assert_eq!(
        last_seen_text(local_ts(2026, 11, 24, 9), today),
        "今天 09:30"
    );
    assert_eq!(
        last_seen_text(local_ts(2026, 11, 23, 22), today),
        "昨天 22:30"
    );
    assert_eq!(
        last_seen_text(local_ts(2026, 11, 20, 8), today),
        "2026-11-20"
    );
    assert_eq!(last_seen_text(0, today), "最后在线未知");
}

#[test]
fn remove_button_follows_core_removable() {
    let devs = parse_devices(&json!({ "devices": [
        { "id": "me", "is_self": true, "removable": false },
        { "id": "same", "is_self": false, "removable": false },
        { "id": "other", "is_self": false, "removable": true, "readable": false },
        { "id": "old" }
    ] }));
    let get = |id: &str| devs.iter().find(|d| d.id == id).unwrap();
    assert!(!get("me").removable());
    assert!(
        !get("same").removable() && !get("same").is_self,
        "未确认身份时别人的同号条目：不是本机，也不能移除"
    );
    assert!(get("other").removable(), "读不出的也能清理");
    assert!(!get("old").removable(), "缺字段不给移除");
}

#[test]
fn unreadable_device_shows_unknown() {
    let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
    let d = dev("x", false, false, local_ts(2026, 11, 24, 9));
    assert_eq!(d.title(), "未知设备（无法解密）");
    assert_eq!(d.detail(today), "今天 09:30", "不显示平台与版本");
    let ok = dev("y", false, true, local_ts(2026, 11, 24, 9));
    assert_eq!(ok.detail(today), "macOS · v0.132.0 · 今天 09:30");
}

#[test]
fn devices_parse_self_first_then_recent() {
    let v = json!({ "devices": [
        { "id": "b", "name": "B", "last_seen": 10, "readable": true },
        { "id": "a", "name": "A", "last_seen": 5, "is_self": true, "readable": true },
        { "id": "c", "name": "", "last_seen": 20, "readable": false },
        { "name": "no-id" }
    ]});
    let ids: Vec<_> = parse_devices(&v).into_iter().map(|d| d.id).collect();
    assert_eq!(ids, ["a", "c", "b"]);
}

#[test]
fn device_name_round_trips_in_settings() {
    let f = Form {
        device_name: " 书房 ".into(),
        ..Form::default()
    };
    let v = f.to_settings();
    assert_eq!(v["device_name"], "书房");
    assert_eq!(
        Form::from_settings(&json!({ "settings": v })).device_name,
        "书房"
    );
}

#[test]
fn failure_texts_split_notice_from_error() {
    let (t, notice) = failure_text("立即同步", "正在同步，请稍后再试");
    assert!(notice);
    assert_eq!(t, "正在同步，请稍后再试");
    let (t, notice) = failure_text("保存", "拒绝：调用方权限不足");
    assert!(!notice);
    assert!(t.contains("拒绝：调用方权限不足") && t.contains("请从清风输入法设置程序操作"));
    assert!(outcome("sync_now", &Err("正在同步，请稍后再试".into())).notice);
    assert!(!outcome("sync_now", &Err("x".into())).notice);
}

#[test]
fn status_parses_group_fields_and_configured() {
    let s = StatusView::parse(&json!({
        "installed": true, "enabled": true, "joined": true, "device": "desktop-7f3k",
        "group": "g-ab", "group_name": "家里", "needs_identity": true
    }));
    assert_eq!(s.device, "desktop-7f3k");
    assert_eq!((s.group.as_str(), s.group_name.as_str()), ("g-ab", "家里"));
    assert!(s.needs_identity && s.configured());
    let none = StatusView::parse(&json!({}));
    assert!(!none.needs_identity && !none.configured());
    let not_joined = StatusView::parse(&json!({ "installed": true, "enabled": true }));
    assert!(!not_joined.configured(), "已装但没加入远端不算已配置");
    let not_installed = StatusView::parse(&json!({ "enabled": true, "joined": true }));
    assert!(!not_installed.configured());
    let disabled = StatusView::parse(&json!({ "installed": true, "joined": true }));
    assert!(disabled.configured(), "总开关关掉后仍是已配置，只是没启用");
    assert!(!disabled.enabled);
}

#[test]
fn settings_have_no_scope() {
    let v = Form::default().to_settings();
    assert!(v.get("scope").is_none());
}

#[test]
fn parse_devices_reads_group_fields() {
    let d = parse_devices(&json!({ "devices": [
        { "id": "a", "group": "g1", "group_name": "家里" },
        { "id": "b" }
    ]}));
    let a = d.iter().find(|x| x.id == "a").unwrap();
    assert_eq!((a.group.as_str(), a.group_name.as_str()), ("g1", "家里"));
    let b = d.iter().find(|x| x.id == "b").unwrap();
    assert_eq!((b.group.as_str(), b.group_name.as_str()), ("", ""));
}

#[test]
fn groups_put_mine_first_self_first_and_others_by_recent() {
    let mut me = dev_in("me", "g1", "", "windows", 100);
    me.is_self = true;
    let devs = vec![
        dev_in("old", "g2", "", "linux", 10),
        dev_in("m2", "g1", "", "android", 500),
        me,
        dev_in("new", "g3", "公司", "macos", 900),
        dev_in("old2", "g2", "旧组", "linux", 20),
    ];
    let gs = group_devices(&devs, "g1");
    let ids: Vec<&str> = gs.iter().map(|g| g.id.as_str()).collect();
    assert_eq!(ids, ["g1", "g3", "g2"], "本组在前，其余按最近活跃");
    assert!(gs[0].is_mine && !gs[1].is_mine);
    let mine: Vec<&str> = gs[0].devices.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(mine, ["me", "m2"], "本机在组内最前");
    assert_eq!(gs[0].name, "g1", "没有组名用组号");
    assert_eq!(gs[1].name, "公司");
    assert_eq!(gs[2].name, "旧组", "取组内第一个非空组名");
    assert_eq!(member_count(&gs, "g2"), 2);
    assert_eq!(member_count(&gs, "nope"), 0);
}

#[test]
fn identity_options_restore_self_when_remote_has_my_id() {
    let devs = vec![
        dev_in("me", "g1", "", "windows", 5),
        dev_in("o", "g2", "", "windows", 9),
    ];
    let (opts, def) = identity_options_for(PlatformClass::Desktop, "me", &devs, false);
    assert_eq!(
        opts,
        [
            IdentityChoice::Restore("me".into()),
            IdentityChoice::NewDevice
        ]
    );
    assert_eq!(def, IdentityChoice::Restore("me".into()));
}

#[test]
fn identity_options_otherwise_list_same_class_only() {
    let mut unreadable = dev_in("u", "g2", "", "windows", 1);
    unreadable.readable = false;
    let devs = vec![
        dev_in("w1", "g1", "家里", "windows", 5),
        dev_in("w2", "g2", "", "linux", 9),
        dev_in("ph", "g3", "", "android", 99),
        unreadable,
    ];
    let (opts, def) = identity_options_for(PlatformClass::Desktop, "mine", &devs, false);
    assert_eq!(
        opts,
        [
            IdentityChoice::Restore("w2".into()),
            IdentityChoice::Restore("w1".into()),
            IdentityChoice::Join("g2".into()),
            IdentityChoice::Join("g1".into()),
            IdentityChoice::NewGroup,
        ],
        "不列手机与不可读设备；按最近活跃"
    );
    assert_eq!(def, IdentityChoice::NewGroup);
    let (m, _) = identity_options_for(PlatformClass::Mobile, "mine", &devs, false);
    assert_eq!(
        m,
        [
            IdentityChoice::Restore("ph".into()),
            IdentityChoice::Join("g3".into()),
            IdentityChoice::NewGroup
        ]
    );
    let (empty, d) = identity_options_for(PlatformClass::Desktop, "mine", &[], false);
    assert_eq!(empty, [IdentityChoice::NewGroup]);
    assert_eq!(d, IdentityChoice::NewGroup);
}

#[test]
fn identity_options_skip_empty_group_and_unreadable_self() {
    let mut me = dev_in("me", "g1", "", "windows", 5);
    me.readable = false;
    let devs = vec![me, dev_in("w", "", "", "windows", 9)];
    let (opts, def) = identity_options_for(PlatformClass::Desktop, "me", &devs, false);
    assert_eq!(
        opts,
        [
            IdentityChoice::Restore("w".into()),
            IdentityChoice::NewGroup
        ],
        "我的号不可读时走其他设备分支；空组号不列 Join"
    );
    assert_eq!(def, IdentityChoice::NewGroup);
}

#[test]
fn identity_commands_per_choice() {
    assert_eq!(
        identity_commands(&IdentityChoice::Restore("x".into())),
        vec![("claim_device", json!({ "dev": "x" }))]
    );
    assert_eq!(
        identity_commands(&IdentityChoice::NewDevice),
        vec![("confirm_identity", json!({}))]
    );
    assert_eq!(
        identity_commands(&IdentityChoice::Join("g".into())),
        vec![("join_group", json!({ "group": "g", "mode": "theirs" }))]
    );
    assert_eq!(
        identity_commands(&IdentityChoice::NewGroup),
        vec![("confirm_identity", json!({}))]
    );
}

#[test]
fn sync_now_goes_through_core_not_command() {
    assert_eq!(sync_now_steps(), vec![("sync.now", json!({}))]);
}

#[test]
fn sync_now_success_is_left_to_core_toast() {
    let o = outcome("sync_now", &Ok(json!({ "outcome": "requested" })));
    assert!(o.ok && o.toast.is_empty(), "结果由 core 弹，页内不另报");
    assert!(!outcome("sync_now", &Err("连不上".into())).toast.is_empty());
}

fn webdav_form() -> Form {
    Form {
        enabled: true,
        wd_url: "https://dav.example.com/dav/".into(),
        wd_user: "me".into(),
        ..Form::default()
    }
}

#[test]
fn master_switch_off_keeps_backend_and_on_resumes() {
    let off = master_switch_steps(&webdav_form(), false);
    assert_eq!(off.len(), 1, "不删远端，不发其他命令");
    assert_eq!(
        off[0].1["settings"]["backend"]["url"],
        "https://dav.example.com/dav/"
    );
    assert_eq!(off[0].0, "sync.setSettings");
    assert_eq!(off[0].1["settings"]["enabled"], false);
    let on = master_switch_steps(
        &Form {
            enabled: false,
            ..webdav_form()
        },
        true,
    );
    assert_eq!(on.len(), 1, "已加入时只开开关，不发别的命令");
    assert_eq!(on[0].1["settings"]["enabled"], true);
    assert_eq!(
        on[0].1["settings"]["backend"]["url"],
        "https://dav.example.com/dav/"
    );
}

#[test]
fn storage_detail_per_backend() {
    assert_eq!(
        storage_detail(&webdav_form()),
        "https://dav.example.com/d***/ · 用户 m***"
    );
    let s3 = Form {
        kind: StorageKind::S3,
        s3_endpoint: "https://s3.example.com".into(),
        s3_bucket: "wind".into(),
        s3_prefix: "a/".into(),
        ..Form::default()
    };
    assert_eq!(storage_detail(&s3), "https://s3.example.com · w***/a***");
    assert_eq!(storage_detail(&Form::default()), "");
}

#[test]
fn skip_cert_verify_round_trips_and_does_not_need_password() {
    let old = webdav_form();
    assert!(
        old.to_settings().get("skip_cert_verify").is_none(),
        "关着不写"
    );
    let new = Form {
        skip_cert_verify: true,
        ..old.clone()
    };
    let v = new.to_settings();
    assert_eq!(v["skip_cert_verify"], true);
    assert!(Form::from_settings(&json!({ "settings": v })).skip_cert_verify);
    assert_eq!(
        storage_detail(&new),
        "https://dav.example.com/d***/ · 用户 m*** · 跳过证书验证"
    );
    assert!(
        !backend_location_changed(&old, &new),
        "同一位置只切换证书校验，不要求重填密码"
    );
}

#[test]
fn storage_brief_shows_type_and_host() {
    assert_eq!(storage_brief(&webdav_form()), "WebDAV · dav.example.com");
    let s3 = Form {
        kind: StorageKind::S3,
        s3_endpoint: "https://s3.example.com:9000/".into(),
        s3_bucket: "wind".into(),
        s3_prefix: "a/".into(),
        ..Form::default()
    };
    assert_eq!(storage_brief(&s3), "S3 · s3.example.com:9000 · w***");
    let odd = Form {
        wd_url: "nas.local".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    assert_eq!(
        storage_brief(&odd),
        "WebDAV · nas.local",
        "不像地址的原样显示"
    );
    assert_eq!(storage_brief(&Form::default()), "未设置");
}

#[test]
fn reset_word_must_match_exactly() {
    assert!(reset_word_ok("重置远端"));
    assert!(reset_word_ok(" 重置远端 "));
    assert!(!reset_word_ok("重置"));
    assert!(!reset_word_ok(""));
}

#[test]
fn clear_config_outcome_texts() {
    let ok = outcome("clear_config", &Ok(json!({ "ok": true })));
    assert!(ok.ok);
    assert_eq!(ok.toast, "已清除同步配置");
    let err = outcome("clear_config", &Err("同步进程未运行".into()));
    assert!(err.toast.starts_with("清除同步配置"), "{}", err.toast);
}

#[test]
fn interval_saves_only_when_changed() {
    let saved = webdav_form();
    assert_eq!(interval_change(&saved, 15.0, SyncMode::Periodic), None);
    let f = interval_change(&saved, 30.4, SyncMode::Periodic).unwrap();
    assert_eq!(f.interval_min, 30);
    assert_eq!(f.wd_url, saved.wd_url, "其余设置原样");
}

#[test]
fn sync_mode_saves_when_changed_and_round_trips() {
    let saved = webdav_form();
    assert_eq!(saved.mode, SyncMode::Periodic, "缺省定时");
    let f = interval_change(&saved, 15.0, SyncMode::Manual).unwrap();
    assert_eq!((f.mode, f.interval_min), (SyncMode::Manual, 15));
    // 缺省不写出，其余两档写出；读回一致，不认识的值按定时
    assert!(saved.to_settings().get("mode").is_none());
    for m in [SyncMode::Realtime, SyncMode::Manual] {
        let out = Form {
            mode: m,
            ..saved.clone()
        }
        .to_settings();
        assert_eq!(out["mode"], m.name());
        assert_eq!(Form::from_settings(&json!({ "settings": out })).mode, m);
    }
    assert_eq!(
        Form::from_settings(&json!({ "mode": "turbo" })).mode,
        SyncMode::Periodic
    );
    // 分段控件的索引互逆，越界落回缺省
    for m in SyncMode::ALL {
        assert_eq!(SyncMode::from_index(m.index()), m);
    }
    assert_eq!(SyncMode::from_index(9), SyncMode::Periodic);
}

#[test]
fn duplicate_device_error_is_detected() {
    let s = StatusView::parse(&json!({
        "phase": "error",
        "last_error": "另一台设备在使用相同设备号（desktop-7f3k），请给本机改号"
    }));
    assert!(s.duplicate_device());
    assert!(
        !StatusView::parse(&json!({ "phase": "error", "last_error": "401" })).duplicate_device()
    );
}

#[test]
fn conflict_summary_counts_paths_too() {
    let s = StatusView::parse(&json!({ "conflicts": 0, "conflict_paths": ["a", "b"] }));
    assert_eq!(s.conflict_summary(), "2 个冲突副本");
    assert_eq!(StatusView::parse(&json!({})).conflict_summary(), "");
}

#[test]
fn group_line_names_group_and_counts_members() {
    let devs = vec![
        dev_in("a", "g1", "家里", "windows", 3),
        dev_in("b", "g1", "", "macos", 2),
        dev_in("c", "g2", "公司", "windows", 1),
    ];
    assert_eq!(group_line("g1", "家里", &devs), "家里 · 2 台设备");
    assert_eq!(
        group_line("g2", "", &devs),
        "g2 · 1 台设备",
        "没有组名用组号"
    );
    assert_eq!(group_line("g1", "家里", &[]), "家里", "名册没到不写台数");
    assert_eq!(group_line("", "", &[]), "");
}

#[test]
fn status_value_does_not_claim_up_to_date_when_blocked() {
    let idle = json!({ "installed": true, "enabled": true, "joined": true, "phase": "idle" });
    let s = StatusView::parse(&idle);
    assert_eq!(status_value(&s), "空闲，已是最新");
    assert!(can_sync_now(&s));
    let mut v = idle.clone();
    v["needs_identity"] = json!(true);
    let s = StatusView::parse(&v);
    assert_eq!(status_value(&s), "需要确认本机身份");
    assert!(!can_sync_now(&s));
    let mut v = idle.clone();
    v["last_error"] = json!("另一台设备在使用相同设备号（d1），请给本机改号");
    let s = StatusView::parse(&v);
    assert_eq!(status_value(&s), "需要给本机改号");
    assert!(!can_sync_now(&s));
    let s =
        StatusView::parse(&json!({ "phase": "error", "last_error": "a 正在被编辑，本轮暂不同步" }));
    assert_eq!(status_value(&s), "稍后自动重试");
}

#[test]
fn interval_waits_while_another_write_is_in_flight() {
    let saved = Form::default();
    let p = SyncMode::Periodic;
    assert_eq!(interval_step(&saved, 15.0, p, false), IntervalStep::Nothing);
    assert_eq!(interval_step(&saved, 15.0, p, true), IntervalStep::Nothing);
    assert_eq!(interval_step(&saved, 30.0, p, true), IntervalStep::Defer);
    match interval_step(&saved, 30.0, p, false) {
        IntervalStep::Send(f) => assert_eq!(f.interval_min, 30),
        other => panic!("应发送：{other:?}"),
    }
}

#[test]
fn device_id_rules() {
    assert_eq!(check_device_id(" desk-1 ").unwrap(), "desk-1");
    assert!(check_device_id("a").is_ok());
    assert!(check_device_id(&"a".repeat(24)).is_ok());
    assert!(check_device_id(&"a".repeat(25)).is_err(), "最长 24");
    assert!(check_device_id("").is_err());
    assert!(check_device_id("-a").is_err());
    assert!(check_device_id("a-").is_err());
    assert!(check_device_id("Desk").is_err(), "不收大写");
    assert!(check_device_id("a_b").is_err());
    assert!(check_device_id("书房").is_err());
    assert!(check_device_id("a b").is_err());
}

fn saved_named(n: &str) -> Form {
    Form {
        enabled: true,
        device_name: n.into(),
        ..Form::default()
    }
}

#[test]
fn rename_steps_cover_four_combinations() {
    let f = saved_named("旧名");
    assert_eq!(rename_steps("d1", "d1", &f, "旧名").unwrap(), vec![]);
    assert_eq!(
        rename_steps("d1", "d2", &f, "旧名").unwrap(),
        vec![(
            "sync.command",
            json!({ "op": "rename_device", "args": { "id": "d2" } })
        )]
    );
    let only_name = rename_steps("d1", "d1", &f, " 新名 ").unwrap();
    assert_eq!(only_name.len(), 1);
    assert_eq!(only_name[0].0, "sync.setSettings");
    assert_eq!(only_name[0].1["settings"]["device_name"], "新名");
    assert_eq!(only_name[0].1["settings"]["enabled"], true, "其余设置原样");
    let both = rename_steps("d1", "d2", &f, "新名").unwrap();
    assert_eq!(both.len(), 2);
    assert_eq!(both[0].1["op"], "rename_device", "先改号再改名");
    assert_eq!(both[1].0, "sync.setSettings");
}

#[test]
fn rename_steps_reject_bad_input_without_steps() {
    let f = saved_named("");
    assert!(rename_steps("d1", "Bad_", &f, "").is_err());
    assert!(rename_steps("d1", "d1", &f, &"字".repeat(65)).is_err());
}

#[test]
fn group_name_rules() {
    assert_eq!(check_group_name(" 家里 ", true).unwrap(), "家里");
    assert!(check_group_name("  ", true).is_err());
    assert_eq!(check_group_name("", false).unwrap(), "");
    assert!(check_group_name(&"字".repeat(64), true).is_ok());
    assert!(check_group_name(&"字".repeat(65), false).is_err());
}

#[test]
fn group_change_commands_per_kind() {
    assert_eq!(
        group_change_commands(&GroupChange::Join {
            group: "g2".into(),
            theirs: true
        }),
        vec![("join_group", json!({ "group": "g2", "mode": "theirs" }))]
    );
    assert_eq!(
        group_change_commands(&GroupChange::Join {
            group: "g2".into(),
            theirs: false
        }),
        vec![("join_group", json!({ "group": "g2", "mode": "mine" }))]
    );
    assert_eq!(
        group_change_commands(&GroupChange::NewGroup { name: "".into() }),
        vec![("leave_group", json!({}))],
        "没填组名就不带 name"
    );
    assert_eq!(
        group_change_commands(&GroupChange::NewGroup {
            name: "公司".into()
        }),
        vec![("leave_group", json!({ "name": "公司" }))]
    );
    assert_eq!(
        group_change_commands(&GroupChange::Rename {
            name: "新名".into()
        }),
        vec![("set_group_name", json!({ "name": "新名" }))]
    );
}

#[test]
fn join_confirm_text_follows_mode() {
    assert_eq!(
        join_confirm_text(true),
        "本机设置将被组内设置替换（已备份）"
    );
    assert_eq!(join_confirm_text(false), "组内其他设备的设置将被本机替换");
}

#[test]
fn joinable_groups_are_other_same_class_groups() {
    let mut unreadable = dev_in("u", "g4", "", "windows", 1);
    unreadable.readable = false;
    let devs = vec![
        dev_in("me", "g1", "家里", "windows", 9),
        dev_in("w2", "g2", "公司", "linux", 8),
        dev_in("w3", "g2", "公司", "windows", 7),
        dev_in("ph", "g3", "", "android", 99),
        dev_in("old", "", "", "windows", 5),
        unreadable,
    ];
    let g = joinable_groups(PlatformClass::Desktop, "g1", &devs);
    assert_eq!(g.len(), 1, "不含本组、手机组、无组号、不可读");
    assert_eq!(
        (g[0].id.as_str(), g[0].name.as_str(), g[0].devices.len()),
        ("g2", "公司", 2)
    );
    let m = joinable_groups(PlatformClass::Mobile, "g1", &devs);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].id, "g3");
}

#[test]
fn rename_partial_failure_says_id_already_changed() {
    assert_eq!(
        step_failure_for("rename", 1, None, "太长"),
        "设备号已改，显示名称未保存（太长）"
    );
    assert_eq!(step_failure_for("rename", 0, None, "撞号"), "撞号");
    assert_eq!(step_failure_for("group", 1, None, "x"), "x");
}

#[test]
fn key_is_shown_in_two_lines_of_groups() {
    let k = "rvzs-5yal-4xrm-gn2s-q42g-dxzq-g4da-2sqx-qq22-zhsg-xxd4-5tob-m73a";
    assert_eq!(
        key_lines(k),
        "rvzs-5yal-4xrm-gn2s-q42g-dxzq-g4da\n2sqx-qq22-zhsg-xxd4-5tob-m73a"
    );
    assert_eq!(key_lines("abcd-efgh"), "abcd-efgh", "短的不拆");
    assert_eq!(key_lines(""), "");
}

#[test]
fn content_defaults_on_and_is_omitted_when_all_on() {
    let f = Form::from_settings(&json!({ "settings": {} }));
    assert_eq!(f.content, Content::default());
    assert!(f.to_settings().get("content").is_none(), "全开不写");
    let off = Form {
        content: Content {
            stats: false,
            ..Content::default()
        },
        ..Form::default()
    };
    let v = off.to_settings();
    assert_eq!(v["content"]["stats"], false);
    assert_eq!(v["content"]["learned"], true);
    assert_eq!(Form::from_settings(&json!({ "settings": v })), off);
}

#[test]
fn content_switch_keeps_other_settings() {
    let steps = content_switch_steps(
        &webdav_form(),
        Content {
            learned: false,
            ..Content::default()
        },
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].0, "sync.setSettings");
    assert_eq!(steps[0].1["settings"]["content"]["learned"], false);
    assert_eq!(
        steps[0].1["settings"]["backend"]["url"],
        "https://dav.example.com/dav/"
    );
}

#[test]
fn purge_commands_one_per_device() {
    let cmds = purge_commands(&["a".to_string(), "b".to_string()]);
    assert_eq!(cmds.len(), 2);
    assert_eq!(cmds[1], ("purge_device", json!({ "device": "b" })));
    assert_eq!(purge_summary(&[]), "");
}

#[test]
fn purge_partial_failure_names_done_count_and_device() {
    assert_eq!(
        step_failure_for("purge_devices", 1, Some("old-b"), "网络错误"),
        "已清除 1 台，old-b 失败：网络错误"
    );
    assert_eq!(
        step_failure_for("purge_devices", 0, Some("old-a"), "x"),
        "已清除 0 台，old-a 失败：x"
    );
    assert_eq!(step_failure_for("group", 1, None, "x"), "x");
}

// ───────────────────────────── 空间占用 ─────────────────────────────

fn usage_json() -> Value {
    json!({
        "computed_at": 1_795_000_000, "total": 12_897_485, "blobs": 10 * 1024 * 1024,
        "blobs_unreferenced": 512 * 1024,
        "devices": [
            { "id": "desktop-7f3k", "learned": 1_200_000, "stats": 3_000 },
            { "id": "old-pc", "learned": 900, "stats": 0 }
        ],
        "other": 20 * 1024,
        "provider": { "used": 3 * 1024 * 1024 * 1024u64, "available": 2 * 1024 * 1024 * 1024u64 }
    })
}

#[test]
fn usage_size_uses_1024_and_one_decimal() {
    assert_eq!(usage_size(0), "0 B");
    assert_eq!(usage_size(1023), "1023 B");
    assert_eq!(usage_size(1536), "1.5 KB");
    assert_eq!(usage_size(12_897_485), "12.3 MB");
    assert_eq!(usage_size(3 * 1024 * 1024 * 1024), "3.0 GB");
}

#[test]
fn usage_parses_from_status() {
    let s = StatusView::parse(&json!({ "usage": usage_json(), "usage_busy": true }));
    let u = s.usage.clone().unwrap();
    assert_eq!(u.total, 12_897_485);
    assert_eq!(u.devices.len(), 2);
    assert_eq!(u.devices[0].stats, 3_000);
    assert_eq!(
        u.provider,
        Some(ProviderView {
            used: 3 * 1024 * 1024 * 1024,
            available: Some(2 * 1024 * 1024 * 1024),
            quota: None,
        })
    );
    assert_eq!(u.blobs_unreferenced, Some(512 * 1024));
    assert!(s.usage_busy);
    assert_eq!(
        StatusView::parse(&json!({})).usage,
        None,
        "旧版 core 没有该字段"
    );
}

#[test]
fn usage_line_states() {
    let mut s = StatusView::parse(&json!({ "usage": usage_json() }));
    assert_eq!(usage_line(&s), "已用 12.3 MB · 网盘剩余 2.0 GB");
    s.usage.as_mut().unwrap().provider = Some(ProviderView {
        used: 10,
        ..Default::default()
    });
    assert_eq!(usage_line(&s), "已用 12.3 MB", "没有剩余与总容量不报剩余");
    s.usage.as_mut().unwrap().provider = Some(ProviderView {
        used: 1024,
        available: None,
        quota: Some(3072),
    });
    assert_eq!(
        usage_line(&s),
        "已用 12.3 MB · 网盘剩余 2.0 KB",
        "官方服务：总容量减已用"
    );
    s.usage_busy = true;
    assert_eq!(usage_line(&s), "统计中…");
    let never = StatusView::default();
    assert_eq!(usage_line(&never), "未统计");
}

#[test]
fn usage_desc_has_time_and_error() {
    let today = chrono::DateTime::from_timestamp(1_795_000_000, 0)
        .unwrap()
        .with_timezone(&chrono::Local)
        .date_naive();
    let mut s = StatusView::parse(&json!({ "usage": usage_json() }));
    assert!(
        usage_desc(&s, today).starts_with("统计于今天 "),
        "{}",
        usage_desc(&s, today)
    );
    s.usage_error = Some("网络不可达".into());
    assert!(usage_desc(&s, today).ends_with("上次统计失败：网络不可达"));
    assert_eq!(usage_desc(&StatusView::default(), today), "");
}

#[test]
fn device_usage_label_uses_roster() {
    let roster = vec![DeviceView {
        id: "desktop-7f3k".into(),
        name: "书房台式机".into(),
        readable: true,
        ..Default::default()
    }];
    assert_eq!(device_usage_label("desktop-7f3k", &roster), "书房台式机");
    assert_eq!(
        device_usage_label("old-pc", &roster),
        "已移除的设备（old-pc）"
    );
    assert_eq!(
        device_usage_label("old-pc", &[]),
        "old-pc",
        "名册没取到显示设备号"
    );
    let blank = vec![DeviceView {
        id: "x".into(),
        readable: false,
        ..Default::default()
    }];
    assert_eq!(device_usage_label("x", &blank), "x");
}

#[test]
fn usage_rows_list_categories_devices_and_provider() {
    let s = StatusView::parse(&json!({ "usage": usage_json() }));
    let roster = vec![DeviceView {
        id: "desktop-7f3k".into(),
        name: "书房台式机".into(),
        readable: true,
        ..Default::default()
    }];
    let rows = usage_rows(s.usage.as_ref().unwrap(), &roster);
    let labels: Vec<&str> = rows.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(
        labels,
        [
            "合计",
            "文件数据",
            "其中等待回收的旧版本",
            "书房台式机",
            "已移除的设备（old-pc）",
            "其他",
            "此目录已用",
            "网盘剩余",
        ],
        "WebDAV 不给总容量就不列"
    );
    assert_eq!(rows[0].1, "12.3 MB");
    assert_eq!(rows[3].1, "学习数据 1.1 MB · 打字统计 2.9 KB");
    assert_eq!(rows[7].1, "2.0 GB");

    let mut u = s.usage.clone().unwrap();
    u.provider = Some(ProviderView {
        used: 1,
        available: None,
        quota: Some(1024),
    });
    u.blobs_unreferenced = None;
    let rows = usage_rows(&u, &roster);
    assert_eq!(rows[2].1, "暂时无法统计");
    assert_eq!(rows.last().unwrap().0, "总容量");
}

#[test]
fn refresh_usage_outcome_is_silent_on_success() {
    let o = outcome("refresh_usage", &Ok(json!({ "queued": true })));
    assert!(o.ok && o.toast.is_empty());
    let o = outcome("refresh_usage", &Err("正在同步，请稍后再试".into()));
    assert!(!o.ok && o.notice, "{o:?}");
}

#[test]
fn display_name_prefers_status_then_settings() {
    assert_eq!(display_name("Pixel 8", "书房"), "Pixel 8");
    assert_eq!(display_name("  ", "书房"), "书房", "状态没有就退回设置");
    assert_eq!(display_name("", ""), "未设置");
}

#[test]
fn status_parses_device_name() {
    let s = StatusView::parse(&json!({ "device_name": "desktop" }));
    assert_eq!(s.device_name, "desktop");
}

#[test]
fn export_link_outcome_needs_link() {
    let o = outcome(
        "export_link",
        &Ok(json!({ "link": "windinput-sync#e1.x", "encrypted": true })),
    );
    assert!(o.ok);
    assert_eq!(o.toast, "已复制配置文本（已加口令），粘贴后请清空剪贴板");
    let o = outcome(
        "export_link",
        &Ok(json!({ "link": "windinput-sync#x", "encrypted": false })),
    );
    assert_eq!(
        o.toast,
        "已复制配置文本（未加口令），粘贴后请立即清空剪贴板"
    );
    let o = outcome("export_link", &Ok(json!({})));
    assert!(!o.ok);
    assert_eq!(o.toast, "同步进程没有返回配置文本");
    let o = outcome("export_link", &Err("尚未保存存储凭据".into()));
    assert_eq!(o.toast, "导出配置文本失败：尚未保存存储凭据");
    assert_eq!(
        export_link_cmd(""),
        Ok(("export_link", json!({ "passphrase": "" })))
    );
}

#[test]
fn export_passphrase_needs_eight_chars_unless_blank() {
    assert!(export_link_cmd("   ").is_ok(), "全空白同不加口令");
    assert_eq!(
        export_link_cmd(" 1234567 "),
        Err("口令至少 8 个字符，或留空不加密".to_string()),
        "同 core：去掉首尾空白后计数"
    );
    assert!(
        export_link_cmd("一二三四五六七八").is_ok(),
        "按字符而非字节计"
    );
}

#[test]
fn link_preview_shows_location_account_and_cert() {
    let rows = link_preview_rows(&json!({
        "encrypted": true,
        "backend": { "type": "webdav", "url": "https://dav.example.com/dav/", "user": "me" },
        "skip_cert_verify": true
    }));
    let row = |k: &str, v: &str| (k.to_string(), v.to_string());
    assert_eq!(
        rows,
        vec![
            row("存储类型", "WebDAV"),
            row("地址", "https://dav.example.com/dav/"),
            row("用户名", "me"),
            row("证书验证", "跳过（自签名证书的自建服务）"),
        ]
    );
    let rows = link_preview_rows(&json!({
        "backend": { "type": "s3", "endpoint": "https://s3.example.com", "region": "auto",
                     "bucket": "b", "prefix": "windinput/", "access_key_id": "AK", "path_style": false }
    }));
    assert_eq!(
        rows,
        vec![
            row("存储类型", "S3 兼容存储"),
            row("Endpoint", "https://s3.example.com"),
            row("Bucket", "b/windinput/"),
            row("Access Key ID", "AK"),
            row("证书验证", "正常验证"),
        ]
    );
}

#[test]
fn import_timeout_is_unknown_not_failure() {
    assert!(link_result_unknown(
        "导入仍在进行，结果未知，请稍后刷新同步状态"
    ));
    assert!(link_result_unknown("core 无响应(超过 200s)"));
    assert!(!link_result_unknown("口令不对"));
    assert!(
        !link_result_unknown("导入失败：结果未知以外的错误"),
        "整串比对，不靠关键字"
    );
    assert_eq!(
        wind_sync_ipc::LINK_IMPORT_UNKNOWN,
        "导入仍在进行，结果未知，请稍后刷新同步状态"
    );
}

#[test]
fn link_steps_send_passphrase_only_once_core_asked() {
    assert_eq!(import_link_steps("  ", "", false), Err("请粘贴配置文本"));
    assert_eq!(
        inspect_link_steps("windinput-sync#e1.x", "", true),
        Err("这段配置文本设了口令，请输入口令")
    );
    let steps = inspect_link_steps("windinput-sync#e1.x", "", false).unwrap();
    assert_eq!(
        steps,
        vec![(
            "sync.command",
            json!({ "op": "inspect_link", "args": { "link": "windinput-sync#e1.x" } })
        )],
        "第一次不带口令，由 core 判断"
    );
    let steps = import_link_steps("windinput-sync#e1.x", "12345678", true).unwrap();
    assert_eq!(steps[0].1["op"], "import_link");
    assert_eq!(steps[0].1["args"]["passphrase"], "12345678");
    assert_eq!(steps[1].0, "sync.status");
}

#[test]
fn inspect_reply_is_classified_by_error_code() {
    let e = |code: &str, text: &str| json!({ "error_code": code, "error": text });
    assert_eq!(
        parse_inspect(&e("need_passphrase", "这段配置文本设了口令，请输入口令")),
        LinkInspect::NeedPassphrase("这段配置文本设了口令，请输入口令".into())
    );
    assert_eq!(
        parse_inspect(&e("bad_passphrase", "口令不对")),
        LinkInspect::NeedPassphrase("口令不对".into())
    );
    assert_eq!(
        parse_inspect(&e(
            "too_new",
            "配置文本来自更新版本的清风输入法，请先升级本机"
        )),
        LinkInspect::Invalid("配置文本来自更新版本的清风输入法，请先升级本机".into())
    );
    assert_eq!(
        parse_inspect(&json!({ "error_code": "broken" })),
        LinkInspect::Invalid("配置文本不完整或已损坏，请重新复制完整内容".into()),
        "没带文案时用 core 的原文常量"
    );
    assert!(matches!(
        parse_inspect(&json!({ "encrypted": false, "backend": { "type": "webdav" } })),
        LinkInspect::Preview(_)
    ));
}

#[test]
fn link_errors_shown_verbatim_others_labelled() {
    for e in [
        "配置文本不完整或已损坏，请重新复制完整内容",
        "这段配置文本设了口令，请输入口令",
        "口令不对",
        "配置文本来自更新版本的清风输入法，请先升级本机",
    ] {
        assert_eq!(link_error_text(e), e);
    }
    assert!(link_error_needs_passphrase("口令不对"));
    assert!(link_error_needs_passphrase(
        "这段配置文本设了口令，请输入口令"
    ));
    assert!(!link_error_needs_passphrase(
        "配置文本不完整或已损坏，请重新复制完整内容"
    ));
    assert_eq!(link_error_text("同步密钥不对"), "同步密钥不对");
    assert_eq!(
        link_error_text("认证失败：401"),
        "导入配置文本失败：认证失败：401"
    );
}

#[test]
fn same_id_default_decides_restore_or_new_device() {
    let devs = vec![dev_in("pixel-8", "g1", "", "android", 5)];
    let (opts, def) = identity_options_for(PlatformClass::Mobile, "pixel-8", &devs, true);
    assert_eq!(
        opts,
        [
            IdentityChoice::Restore("pixel-8".into()),
            IdentityChoice::NewDevice
        ],
        "恢复仍列出，供主动选"
    );
    assert_eq!(
        def,
        IdentityChoice::NewDevice,
        "同型号另一台：默认作为新设备"
    );
    let (_, def) = identity_options_for(PlatformClass::Mobile, "pixel-8", &devs, false);
    assert_eq!(def, IdentityChoice::Restore("pixel-8".into()));
    assert_eq!(
        identity_commands(&IdentityChoice::NewDevice),
        vec![("confirm_identity", json!({}))]
    );
}

#[test]
fn status_reads_same_id_default() {
    let p = |v: Value| StatusView::parse(&v).same_id_new_device;
    assert!(!p(json!({ "same_id_default": "restore" })));
    assert!(p(json!({ "same_id_default": "new_device" })));
    assert!(p(json!({})), "缺字段按新设备，宁可多一台也不顶替");
}

#[test]
fn link_target_matches_saved_storage() {
    let target = link_target(&json!({
        "backend": { "type": "webdav", "url": "https://dav.example.com/dav/", "user": "me" }
    }));
    let saved = Form {
        wd_url: "https://dav.example.com/dav/".into(),
        wd_user: "me".into(),
        ..Form::default()
    };
    assert!(storage_is(&saved, &target));
    assert!(!storage_is(&Form::default(), &target), "还没存储设置");
    let other = Form {
        wd_url: "https://old.example.com/".into(),
        ..saved
    };
    assert!(!storage_is(&other, &target));
}

#[test]
fn import_busy_is_a_notice() {
    assert_eq!(
        failure_text("保存同步间隔", "正在导入配置文本，请稍后"),
        ("正在导入配置文本，请稍后".to_string(), true)
    );
    let o = outcome("interval", &Err(wind_sync_ipc::LINK_IMPORT_BUSY.into()));
    assert!(o.notice && !o.ok, "提示而非失败弹框");
}

#[test]
fn invalid_settings_lists_storage_with_reason() {
    let v = json!({
        "encrypted": false, "error_code": "invalid_settings",
        "error": "WebDAV 明文 http 只允许内网地址",
        "backend": { "type": "webdav", "url": "http://***@dav.example.com/", "user": "me" },
        "skip_cert_verify": false
    });
    match parse_inspect(&v) {
        LinkInspect::Rejected(rows, why) => {
            assert_eq!(why, "WebDAV 明文 http 只允许内网地址");
            assert!(
                rows.contains(&("地址".into(), "http://***@dav.example.com/".into())),
                "遮过的地址原样显示"
            );
        }
        other => panic!("{other:?}"),
    }
    let too_new = json!({ "encrypted": true, "error_code": "too_new", "error": "配置文本来自更新版本的清风输入法，请先升级本机" });
    assert_eq!(
        parse_inspect(&too_new),
        LinkInspect::Invalid("配置文本来自更新版本的清风输入法，请先升级本机".into()),
        "too_new 带 encrypted 也只报原因，不要口令"
    );
}

#[test]
fn adopt_failure_text_has_no_failure_prefix() {
    let e = "配置已导入，但读取同步设置失败：拒绝访问";
    assert!(link_adopt_failed(e));
    assert_eq!(link_error_text(e), e);
    assert!(!link_adopt_failed("认证失败：401"));
}

#[test]
fn clear_unknown_is_a_notice_not_a_failure() {
    assert!(clear_result_unknown(wind_sync_ipc::CLEAR_UNKNOWN));
    assert!(clear_result_unknown("core 无响应（超时）"));
    assert!(!clear_result_unknown("同步进程未运行"));
    let o = outcome("clear_config", &Err(wind_sync_ipc::CLEAR_UNKNOWN.into()));
    assert!(!o.ok && o.notice);
    assert_eq!(o.toast, CLEAR_UNKNOWN_TOAST);
    let o = outcome("import_link", &Err(wind_sync_ipc::CLEAR_UNKNOWN.into()));
    assert!(!o.notice, "只有清除本身的超时按结果未知处理");
}

#[test]
fn clear_busy_is_shown_as_is_for_any_command() {
    for op in ["sync_now", "interval", "export_key"] {
        let o = outcome(op, &Err(wind_sync_ipc::CLEAR_BUSY.into()));
        assert_eq!(o.toast, "正在清除同步配置，请稍后", "{op}");
        assert!(o.notice);
    }
    assert_eq!(
        key_error_text("加入同步库", wind_sync_ipc::CLEAR_BUSY),
        "正在清除同步配置，请稍后"
    );
}

#[test]
fn unknown_storage_kind_is_kept_and_summarized() {
    let f = Form::from_settings(&json!({ "backend": { "type": "future_kind", "x": 1 } }));
    assert_eq!(f.kind, StorageKind::Unknown);
    assert!(!f.backend_blank(), "未知类型算已配置，可清除");
    assert_eq!(storage_brief(&f), STORAGE_UNKNOWN);
    assert_eq!(storage_detail(&f), STORAGE_UNKNOWN);
    assert!(has_residue(false, &f));
    assert!(secret_commands(f.kind, "pw", "sk").is_empty());
    // 交回核心时类型仍是未知，由核心拒绝，不会被当成空 WebDAV 抹掉
    assert_eq!(f.to_settings()["backend"], json!({ "type": "unknown" }));
    let webdav = Form {
        wd_url: "https://dav.example.com".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    assert!(backend_location_changed(&f, &webdav), "重新配置要填密码");
    // 没有 type 仍是未设置
    let blank = Form::from_settings(&json!({ "backend": {} }));
    assert_eq!(blank.kind, StorageKind::Webdav);
    assert!(blank.backend_blank());
}

#[test]
fn storage_choices_map_to_kinds() {
    let kinds: Vec<StorageKind> = STORAGE_CHOICES.iter().map(|c| c.0).collect();
    assert_eq!(
        kinds,
        [StorageKind::Official, StorageKind::Webdav, StorageKind::S3]
    );
    for (i, k) in kinds.iter().enumerate() {
        assert_eq!(k.choice_index(), i);
        assert_eq!(StorageKind::from_choice(i), *k);
    }
    assert_eq!(StorageKind::Unknown.choice_index(), 0);
    assert_eq!(StorageKind::from_choice(9), StorageKind::Webdav);
}

#[test]
fn link_preview_of_unknown_storage() {
    let rows = link_preview_rows(&json!({ "backend": { "type": "unknown" } }));
    assert_eq!(
        rows[0],
        ("存储类型".to_string(), STORAGE_UNKNOWN.to_string())
    );
}

fn official_form() -> Form {
    Form {
        kind: StorageKind::Official,
        official_account_id: "u42".into(),
        official_account: "a***@example.com".into(),
        ..Form::default()
    }
}

fn official_view(state: &str) -> OfficialView {
    OfficialView {
        state: state.into(),
        used: 12_900_000,
        quota: 50_000_000,
        ..OfficialView::default()
    }
}

fn day(y: i32, m: u32, d: u32) -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// 本地时区正午对应的 Unix 秒，避开时区换日。
fn noon_ts(y: i32, m: u32, d: u32) -> i64 {
    use chrono::TimeZone;
    chrono::Local
        .with_ymd_and_hms(y, m, d, 12, 0, 0)
        .unwrap()
        .timestamp()
}

#[test]
fn official_form_roundtrip() {
    let f = Form {
        enabled: true,
        ..official_form()
    };
    let v = f.to_settings();
    assert_eq!(
        v["backend"],
        json!({ "type": "official", "account_id": "u42", "account": "a***@example.com" })
    );
    let back = Form::from_settings(&v);
    assert_eq!(back, f);
    assert!(Form::default().to_settings().get("backend").is_none());
}

#[test]
fn storage_detail_official() {
    assert_eq!(storage_detail(&official_form()), "账号 a***@example.com");
    assert_eq!(
        storage_brief(&official_form()),
        "官方同步 · a***@example.com"
    );
    let none = Form {
        kind: StorageKind::Official,
        ..Form::default()
    };
    assert_eq!(storage_detail(&none), "");
    let no_account = Form {
        official_account: String::new(),
        ..official_form()
    };
    assert_eq!(storage_detail(&no_account), "");
    assert_eq!(storage_brief(&no_account), "官方同步");
}

#[test]
fn official_status_parses_and_is_optional() {
    let st = StatusView::parse(&json!({}));
    assert!(st.official.is_none() && st.login.is_none());
    let st = StatusView::parse(&json!({
        "official": { "account": "a***@example.com", "used": 5, "quota": 10, "state": "active",
                      "expires_at": 100, "manage_url": "https://x/" },
        "login": { "state": "waiting", "method": "device", "user_code": "ABCD", "verification_uri": "https://v/" },
    }));
    let o = st.official.unwrap();
    assert_eq!(
        (o.used, o.quota, o.expires_at, o.purge_at),
        (5, 10, Some(100), None)
    );
    assert_eq!(o.manage_url, "https://x/");
    let l = st.login.unwrap();
    assert_eq!(
        (l.state.as_str(), l.user_code.as_str()),
        ("waiting", "ABCD")
    );
}

#[test]
fn official_usage_line_formats_bytes() {
    let o = OfficialView {
        used: 12_900_000,
        quota: 50_000_000,
        ..OfficialView::default()
    };
    assert_eq!(official_usage_line(&o), "12.3 MB / 47.7 MB");
}

#[test]
fn official_usage_desc_states() {
    let today = day(2026, 11, 28);
    let none = official_view("none");
    assert_eq!(
        official_usage_desc(&none, today),
        "尚未开通官方同步，请到账号中心查看"
    );
    let active = OfficialView {
        expires_at: Some(noon_ts(2027, 1, 5)),
        ..official_view("active")
    };
    assert_eq!(official_usage_desc(&active, today), "到期日 2027-01-05");
    let full = OfficialView {
        used: active.quota,
        ..active.clone()
    };
    assert_eq!(
        official_usage_desc(&full, today),
        "云端空间已满，新改动暂不上传"
    );
    let ro = OfficialView {
        purge_at: Some(noon_ts(2027, 2, 1)),
        ..official_view("read_only")
    };
    assert_eq!(
        official_usage_desc(&ro, today),
        "官方同步已到期，云端数据只读，2027-02-01 删除"
    );
}

#[test]
fn needs_login_cases() {
    let off = official_form();
    let ok = StatusView {
        has_secret: true,
        phase: "idle".into(),
        ..StatusView::default()
    };
    assert!(!needs_login(&off, &ok));
    let no_token = StatusView {
        phase: "needs_setup".into(),
        ..StatusView::default()
    };
    assert!(needs_login(&off, &no_token), "没有令牌");
    let expired = StatusView {
        last_error: Some(wind_sync_ipc::RELOGIN.into()),
        ..ok.clone()
    };
    assert!(needs_login(&off, &expired));
    let other = StatusView {
        last_error: Some("别的错误".into()),
        ..ok.clone()
    };
    assert!(!needs_login(&off, &other));
    assert!(!needs_login(&webdav_form(), &no_token));
}

#[test]
fn official_link_preview_and_fingerprint() {
    let rows = link_preview_rows(
        &json!({ "backend": { "type": "official", "account_id": "u1", "account": "a***@e.com" } }),
    );
    assert_eq!(rows[0], ("存储类型".to_string(), "官方同步".to_string()));
    assert_eq!(rows[1], ("账号".to_string(), "a***@e.com".to_string()));
    let other = Form {
        official_account_id: "u43".into(),
        ..official_form()
    };
    assert!(backend_location_changed(&official_form(), &other));
    assert!(!backend_location_changed(
        &official_form(),
        &official_form()
    ));
}

#[test]
fn wizard_defaults_to_official_when_unconfigured_or_unknown() {
    assert_eq!(wizard_default_kind(&Form::default()), StorageKind::Official);
    let unknown = Form::from_settings(&json!({ "backend": { "type": "unknown" } }));
    assert_eq!(wizard_default_kind(&unknown), StorageKind::Official);
    let dav = Form {
        wd_url: "https://a/dav/".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    assert_eq!(wizard_default_kind(&dav), StorageKind::Webdav);
}

/// 官方同步不用「跳过证书验证」：摘要与配置文本确认页都不提它。
#[test]
fn official_ignores_skip_cert_in_summary_and_preview() {
    let f = Form::from_settings(&json!({
        "skip_cert_verify": true,
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***" },
    }));
    assert!(!storage_detail(&f).contains("跳过证书验证"));
    let rows = link_preview_rows(&json!({
        "backend": { "type": "official", "account_id": "acc-1", "account": "a***" },
        "skip_cert_verify": true,
    }));
    assert!(rows.iter().all(|(k, _)| k != "证书验证"), "{rows:?}");
}

#[test]
fn login_view_parses_id_and_deadline() {
    let st = StatusView::parse(&json!({
        "login": { "id": 7, "state": "waiting", "expires_at": 1_900_000_000 }
    }));
    let l = st.login.unwrap();
    assert_eq!((l.id, l.expires_at), (7, 1_900_000_000));
}

#[test]
fn resource_switches_round_trip_and_default_on() {
    let off = Form {
        content: Content {
            themes: false,
            schemas: false,
            ..Content::default()
        },
        ..Form::default()
    };
    let v = off.to_settings();
    assert_eq!(v["content"]["themes"], false);
    assert_eq!(v["content"]["extensions"], true);
    assert_eq!(v["content"]["schemas"], false);
    assert_eq!(Form::from_settings(&json!({ "settings": v })), off);
    let old = Form::from_settings(&json!({ "settings": { "content": { "stats": false } } }));
    assert!(old.content.themes && old.content.extensions && old.content.schemas);
}

#[test]
fn local_sizes_sum_each_resource_dir_recursively() {
    let root = std::env::temp_dir().join(format!("wind-setting-sizes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let w = |p: &str, n: usize| {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![b'x'; n]).unwrap();
    };
    w("themes/a/theme.toml", 100);
    w("themes/a/img/bg.png", 400);
    w("extensions/k/ext.exe", 1000);
    w("data/wubi/user.dict.yaml", 9999);
    assert_eq!(
        local_sizes(&root),
        LocalSizes {
            themes: 500,
            extensions: 1000,
            schemas: 0
        }
    );
    assert_eq!(local_sizes(&root.join("missing")), LocalSizes::default());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resource_desc_warns_only_when_large() {
    assert_eq!(resource_desc("说明", 2048), "说明 · 本机 2.0 KB");
    assert!(resource_desc("说明", LARGE_LOCAL_BYTES).ends_with("，较大"));
}

#[test]
fn usage_rows_list_resource_breakdown_when_known() {
    let mut u = UsageView {
        total: 10,
        blobs: 8,
        ..Default::default()
    };
    let labels = |u: &UsageView| {
        usage_rows(u, &[])
            .into_iter()
            .map(|(k, _)| k)
            .collect::<Vec<_>>()
    };
    assert!(!labels(&u).iter().any(|k| k == "其中主题"));
    u.resources = Some(ResourceUsageView {
        themes: 5,
        extensions: 0,
        schemas: 1,
    });
    let l = labels(&u);
    assert!(l.contains(&"其中主题".to_string()) && l.contains(&"其中方案".to_string()));
}

#[test]
fn base_missing_extracts_address() {
    assert_eq!(
        base_missing("存储目录不存在：https://dav.jianguoyun.com/dav/WindInput"),
        Some("https://dav.jianguoyun.com/dav/WindInput".to_string())
    );
    assert_eq!(
        base_missing("测试连接失败：存储目录不存在：https://a/b\n其它"),
        Some("https://a/b".to_string()),
        "只取地址所在行"
    );
    assert_eq!(base_missing("存储目录不存在"), Some(String::new()));
    assert_eq!(base_missing("401"), None);
    assert_eq!(base_missing("连接超时"), None);
}

#[test]
fn base_create_prompt_with_and_without_address() {
    assert_eq!(
        base_create_prompt("https://a/b"),
        "「https://a/b」在存储里还不存在。要现在创建吗？"
    );
    assert!(!base_create_prompt("").contains('「'));
}

#[test]
fn cloud_content_line_covers_waiting_empty_and_known() {
    assert!(cloud_content_line(None, false).contains("正在统计"));
    let mut u = UsageView::default();
    assert!(cloud_content_line(Some(&u), true).contains("正在统计"));
    assert!(cloud_content_line(Some(&u), false).contains("还没有数据"));
    u.total = 4096;
    assert!(cloud_content_line(Some(&u), false).contains("4.0 KB"));
    u.resources = Some(ResourceUsageView {
        themes: 2048,
        extensions: 0,
        schemas: 1,
    });
    let l = cloud_content_line(Some(&u), false);
    assert!(l.contains("主题 2.0 KB") && l.contains("扩展 0 B"), "{l}");
}

#[test]
fn resource_off_hint_says_cloud_space_needs_other_devices() {
    assert!(RESOURCE_OFF_HINT.contains("其他设备"));
}

#[test]
fn mask_keeps_the_shape_but_hides_names() {
    assert_eq!(mask_word("me"), "m***");
    assert_eq!(mask_word("alice@example.com"), "a***@example.com");
    assert_eq!(mask_word(""), "");
    assert_eq!(
        mask_url("https://dav.jianguoyun.com/dav/WindInput"),
        "https://dav.jianguoyun.com/d***/W***"
    );
    assert_eq!(
        mask_url("https://nas.local:5006/dav/"),
        "https://nas.local:5006/d***/"
    );
    assert_eq!(
        mask_url("http://192.168.5.51:8080"),
        "http://192.168.5.51:8080"
    );
    assert_eq!(
        mask_url("https://u:pw@host.example.com/x?token=1"),
        "https://host.example.com/x***".replace("x***", "x***")
    );
    assert_eq!(mask_url("s3.example.com"), "s3.example.com");
    assert!(!mask_url("https://u:pw@host.example.com/x?token=1").contains("pw"));
}

#[test]
fn status_text_combines_upload_queue_and_local_changes() {
    let st = |v: Value| StatusView::parse(&v);
    assert_eq!(st(json!({})).pending_text(), "没有待上传的改动");
    assert_eq!(st(json!({ "pending": 2 })).pending_text(), "2 项改动待上传");
    assert_eq!(
        st(json!({ "local_changes": 3 })).pending_text(),
        "本机有 3 项改动还没同步"
    );
    assert_eq!(
        st(json!({ "pending": 2, "local_changes": 3 })).pending_text(),
        "2 项改动待上传；本机有 3 项改动还没同步"
    );
}

#[test]
fn stale_gap_hint_only_in_manual_mode_after_a_week() {
    const DAY: i64 = 86_400;
    let now = 100 * DAY;
    // 手动：超过 7 天才提示，带天数
    assert_eq!(
        stale_gap_text(SyncMode::Manual, Some(now - 3 * DAY), now),
        ""
    );
    assert_eq!(
        stale_gap_text(SyncMode::Manual, Some(now - 9 * DAY), now),
        "已 9 天没有同步，建议点「立即同步」"
    );
    // 从没成功过：不催（可能刚配好）
    assert_eq!(stale_gap_text(SyncMode::Manual, None, now), "");
    // 定时与实时会自己同步，不提醒
    for m in [SyncMode::Periodic, SyncMode::Realtime] {
        assert_eq!(stale_gap_text(m, Some(now - 30 * DAY), now), "");
    }
}

// ───────────────────────────── 剪贴板同步开关 ─────────────────────────────

fn clip_form(enabled: bool) -> Form {
    Form {
        clip: ClipForm {
            enabled,
            ..ClipForm::default()
        },
        ..Form::default()
    }
}

#[test]
fn resolve_conflict_commands_name_the_action() {
    let keep = resolve_conflict_cmd("themes/a.conflict-d-2026-11-24.toml", false);
    assert_eq!(keep.0, "resolve_conflict");
    assert_eq!(keep.1["action"], "keep_current");
    assert_eq!(keep.1["path"], "themes/a.conflict-d-2026-11-24.toml");
    assert_eq!(resolve_conflict_cmd("p", true).1["action"], "use_copy");
    let ok = outcome(
        "resolve_conflict",
        &Ok(json!({ "ok": true, "conflicts": 0 })),
    );
    assert!(ok.ok && ok.toast == "已处理这份冲突副本", "{ok:?}");
    let err = outcome("resolve_conflict", &Err("这份冲突副本已经不在了".into()));
    assert!(!err.ok && err.toast.contains("处理冲突副本"), "{err:?}");
}

#[test]
fn device_list_refreshes_after_the_first_sync_when_it_looks_incomplete() {
    // 打开页面以来第一次成功同步、名册里只有本机或还没读到：重读
    assert!(should_refresh_devices(None, Some(100), 0));
    assert!(should_refresh_devices(None, Some(100), 1));
    // 名册还是空的，之后任何一轮成功都重读
    assert!(should_refresh_devices(Some(50), Some(100), 0));
    // 单设备用户之后的每一轮同步不再自动读（白费请求），要看就点「刷新」
    assert!(!should_refresh_devices(Some(50), Some(100), 1));
    // 已经有多台设备：不动
    assert!(!should_refresh_devices(None, Some(100), 2));
    assert!(!should_refresh_devices(Some(50), Some(100), 3));
    // 没有新的同步完成：不动
    assert!(!should_refresh_devices(Some(100), Some(100), 0));
    assert!(!should_refresh_devices(Some(100), None, 0));
    assert!(!should_refresh_devices(None, None, 0));
}

/// 同步进程还没连上核心（阶段「启动中」）时，状态里的 has_secret 只是默认值，不能据此判成未登录：
/// 升级后服务刚重启那几秒打开同步页，已登录的用户会被误判成「没有登录」。
#[test]
fn needs_login_ignores_the_status_while_the_sync_process_is_starting() {
    let off = Form {
        kind: StorageKind::Official,
        ..Form::default()
    };
    let starting = StatusView::parse(&json!({ "phase": "starting", "has_secret": false }));
    assert!(!needs_login(&off, &starting), "启动中不下结论");
    let empty_phase = StatusView::parse(&json!({ "has_secret": false }));
    assert!(!needs_login(&off, &empty_phase), "还没有阶段：同样不下结论");
    // 同步进程报了阶段、确实没有令牌：照常要求登录
    let idle = StatusView::parse(&json!({ "phase": "needs_setup", "has_secret": false }));
    assert!(needs_login(&off, &idle));
}

#[test]
fn update_notice_is_its_own_kind_and_wins_over_errors() {
    let v = json!({
        "installed": true, "phase": "error",
        "last_error": "远端同步库已被新版本升级，请把清风输入法更新到最新版本后继续同步",
        "update_notice": "远端同步库已被新版本升级，请把清风输入法更新到最新版本后继续同步",
    });
    let s = StatusView::parse(&v);
    assert_eq!(s.error_kind(), ErrorKind::Update);
    assert_eq!(status_value(&s), "需要更新清风输入法");
    // 只拉取：本轮成功（没有错误），仍提示更新
    let v = json!({
        "installed": true, "phase": "idle",
        "update_notice": "只能接收其他设备的改动；把清风输入法更新到最新版本后才能上传本机改动",
    });
    let s = StatusView::parse(&v);
    assert_eq!(s.error_kind(), ErrorKind::Update);
    assert!(s.error_text().starts_with("只能接收"));
    // 旧版 core 没有这个字段
    let s = StatusView::parse(&json!({"installed": true, "phase": "idle"}));
    assert_eq!(s.update_notice, None);
    assert_eq!(s.error_kind(), ErrorKind::None);
}

#[test]
fn outdated_device_is_marked_in_detail() {
    let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
    let v = json!({"devices": [
        {"id": "a", "name": "旧电脑", "platform": "windows", "app_version": "0.135.0",
         "last_seen": local_ts(2026, 11, 24, 9), "readable": true, "outdated": true},
        {"id": "b", "name": "新电脑", "platform": "windows", "app_version": "0.136.0",
         "last_seen": local_ts(2026, 11, 24, 9), "readable": true},
    ]});
    let devs = parse_devices(&v);
    let get = |id: &str| devs.iter().find(|d| d.id == id).unwrap();
    assert_eq!(
        get("a").detail(today),
        "Windows · v0.135.0 · 需要更新 · 今天 09:30"
    );
    assert!(!get("b").detail(today).contains("需要更新"));
}

#[test]
fn official_usage_rows_match_the_account_line() {
    let o = OfficialView {
        used: 3 * 1024 * 1024,
        quota: 500 * 1024 * 1024,
        ..Default::default()
    };
    assert_eq!(official_usage_line(&o), "3.0 MB / 500.0 MB");
    assert_eq!(
        official_usage_rows(&o),
        [
            ("已用".to_string(), "3.0 MB".to_string()),
            ("剩余".to_string(), "497.0 MB".to_string()),
            ("总容量".to_string(), "500.0 MB".to_string()),
        ]
    );
}

/// 鸿蒙（含电脑形态 harmonyos_pc）与安卓同属移动端：电脑上恢复 / 加入时不列出它们。
#[test]
fn harmonyos_platforms_are_mobile_class() {
    for p in ["android", "ios", "harmonyos", "harmonyos_pc"] {
        assert_eq!(platform_class(p), PlatformClass::Mobile, "{p}");
    }
    for p in ["windows", "macos", "linux"] {
        assert_eq!(platform_class(p), PlatformClass::Desktop, "{p}");
    }
}

#[test]
fn clip_settings_roundtrip_and_default_is_omitted() {
    assert!(
        Form::default().to_settings().get("clip").is_none(),
        "全关是缺省，不写"
    );
    let f = Form::from_settings(&json!({
        "settings": { "enabled": false, "clip": { "enabled": true, "auto_write": true } }
    }));
    assert!(f.clip.enabled && f.clip.auto_write && !f.clip.images);
    let back = f.to_settings();
    assert_eq!(back["clip"]["enabled"], true);
    assert_eq!(back["clip"]["auto_write"], true);
    assert!(back["clip"].get("notify").is_none(), "完整提示是缺省，不写");
    assert!(
        back["clip"].get("image_max_mb").is_none(),
        "50 MB 是缺省，不写"
    );
}

/// 接收提示与单张上限：读进来、写回去；越界的上限夹到 1..=200，不认识的提示方式按完整。
#[test]
fn clip_notify_and_image_limit_roundtrip() {
    let f = Form::from_settings(&json!({
        "settings": { "clip": { "enabled": true, "notify": "off", "image_max_mb": 120 } }
    }));
    assert_eq!(f.clip.notify, ClipNotify::Off);
    assert_eq!(f.clip.image_max_mb, 120);
    let back = f.to_settings();
    assert_eq!(back["clip"]["notify"], "off");
    assert_eq!(back["clip"]["image_max_mb"], 120);
    let b = Form::from_settings(&json!({ "settings": { "clip": { "notify": "brief" } } }));
    assert_eq!(b.clip.notify, ClipNotify::Brief);
    assert_eq!(b.to_settings()["clip"]["notify"], "brief");
    let odd = Form::from_settings(&json!({
        "settings": { "clip": { "notify": "loud", "image_max_mb": 999 } }
    }));
    assert_eq!(odd.clip.notify, ClipNotify::Full);
    assert_eq!(odd.clip.image_max_mb, 200);
    assert_eq!(clamp_clip_image_mb(0.0), 1);
    assert_eq!(clamp_clip_image_mb(f64::NAN), 50);
    assert_eq!(clamp_clip_image_mb(7.4), 7);
    for i in 0..3 {
        assert_eq!(clip_notify_index(clip_notify_from_index(i)), i);
    }
    // 只改了提示方式（开关全关）也要写出，不能当成缺省丢掉
    let only = Form {
        clip: ClipForm {
            notify: ClipNotify::Brief,
            ..ClipForm::default()
        },
        ..Form::default()
    };
    assert_eq!(only.to_settings()["clip"]["notify"], "brief");
}

#[test]
fn other_settings_writes_keep_the_clip_switches() {
    // setSettings 是整份覆盖：改同步间隔 / 内容开关 / 总开关都不能把剪贴板开关冲掉
    let saved = clip_form(true);
    let steps = content_switch_steps(&saved, Content::default());
    assert_eq!(steps[0].1["settings"]["clip"]["enabled"], true);
    let steps = master_switch_steps(&saved, false);
    assert_eq!(steps[0].1["settings"]["clip"]["enabled"], true);
    // 新加的两项同样随整份设置带上
    let mut saved = clip_form(true);
    saved.clip.notify = ClipNotify::Brief;
    saved.clip.image_max_mb = 8;
    for steps in [
        content_switch_steps(&saved, Content::default()),
        master_switch_steps(&saved, false),
        clip_option_steps(&saved, |c| c.auto_write = true),
    ] {
        let clip = &steps[0].1["settings"]["clip"];
        assert_eq!(
            (clip["notify"].as_str(), clip["image_max_mb"].as_u64()),
            (Some("brief"), Some(8))
        );
    }
}

#[test]
fn first_enable_needs_confirmation_and_sends_nothing() {
    assert!(matches!(
        clip_switch_request(&clip_form(false), true),
        ClipSwitchAct::Confirm
    ));
}

#[test]
fn confirmed_enable_without_key_writes_settings_then_creates_local_key() {
    // 同步进程只在「同步剪贴板」开着时才会被拉起：先写设置，再生成本地密钥
    let steps = clip_enable_steps(&clip_form(false), false);
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].0, "sync.setSettings");
    assert_eq!(steps[0].1["settings"]["clip"]["enabled"], true);
    assert_eq!(steps[1].0, "sync.command");
    assert_eq!(steps[1].1["op"], "create_key_local");
}

#[test]
fn confirmed_enable_with_key_only_writes_settings() {
    let steps = clip_enable_steps(&clip_form(false), true);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].1["settings"]["clip"]["enabled"], true);
}

#[test]
fn disabling_writes_false_without_confirmation() {
    match clip_switch_request(&clip_form(true), false) {
        ClipSwitchAct::Send(steps) => {
            assert_eq!(steps.len(), 1);
            // 全关是缺省、不写出：core 读到缺省即关
            assert!(steps[0].1["settings"].get("clip").is_none());
        }
        _ => panic!("关闭应直接写设置"),
    }
}

#[test]
fn switch_to_the_state_it_already_has_does_nothing() {
    assert!(matches!(
        clip_switch_request(&clip_form(true), true),
        ClipSwitchAct::Nothing
    ));
    assert!(matches!(
        clip_switch_request(&clip_form(false), false),
        ClipSwitchAct::Nothing
    ));
}

#[test]
fn clip_option_write_keeps_enabled_and_other_settings() {
    let saved = Form {
        enabled: true,
        wd_url: "https://a/dav".into(),
        wd_user: "u".into(),
        ..clip_form(true)
    };
    let steps = clip_option_steps(&saved, |c| c.auto_write = true);
    let s = &steps[0].1["settings"];
    assert_eq!(s["clip"]["enabled"], true);
    assert_eq!(s["clip"]["auto_write"], true);
    assert_eq!(s["backend"]["url"], "https://a/dav", "存储设置原样带回");
}

#[test]
fn status_parses_key_state_and_circle() {
    for (raw, want) in [
        ("none", KeyState::None),
        ("free", KeyState::Free),
        ("circle", KeyState::Circle),
        ("locked", KeyState::Locked),
        ("", KeyState::None),
    ] {
        let s = StatusView::parse(&json!({ "key_state": raw, "circle": "ab12cd" }));
        assert_eq!(s.key_state, want, "{raw}");
        assert_eq!(s.circle, "ab12cd");
    }
    assert_eq!(StatusView::parse(&json!({})).key_state, KeyState::None);
}

#[test]
fn status_parses_has_key_separately_from_joined() {
    let s = StatusView::parse(&json!({ "installed": true, "joined": false, "has_key": true }));
    assert!(s.has_key && !s.joined);
    assert!(!StatusView::parse(&json!({})).has_key);
}

#[test]
fn clip_images_option_write_keeps_other_clip_flags() {
    let saved = Form {
        clip: ClipForm {
            enabled: true,
            auto_write: true,
            images: false,
            ..ClipForm::default()
        },
        ..Form::default()
    };
    let steps = clip_option_steps(&saved, |c| c.images = true);
    let s = &steps[0].1["settings"];
    assert_eq!(s["clip"]["images"], true);
    assert_eq!(s["clip"]["auto_write"], true);
    assert_eq!(s["clip"]["enabled"], true);
}
