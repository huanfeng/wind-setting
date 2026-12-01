use super::*;
use serde_json::json;
use wind_sync_ipc::ClipNotify;

fn window(state: &str, left: u32, expires: u64) -> Value {
    json!({ "state": state, "attempts_left": left, "expires_in": expires })
}

fn reply(window: Value) -> Value {
    json!({ "peers": [{ "dev": "laptop-2x9k" }], "pairing": [{ "dev": "phone-81ab" }], "window": window })
}

/// 打开了「添加设备」框、码已回来的界面。
fn hosting() -> SyncUi {
    let ui = SyncUi::new();
    ui.open_pair_host();
    ui.on_pair_opened(Ok(json!({ "code": "482916", "expires_in": 300 })));
    ui
}

// ───────────────────────────── 附近设备与状态行 ─────────────────────────────

#[test]
fn peers_reply_parses_same_circle_and_pairing_lists() {
    let v = parse_peers(&reply(Value::Null));
    assert_eq!(v.peers, ["laptop-2x9k"]);
    assert_eq!(v.pairing, ["phone-81ab"]);
    assert!(v.window.is_none(), "没开过窗口为 null");
    let v = parse_peers(&reply(window("open", 2, 120)));
    let w = v.window.expect("有窗口");
    assert_eq!(
        (w.state, w.attempts_left, w.expires_in),
        (WinState::Open, 2, 120)
    );
    assert!(parse_peers(&json!({})).peers.is_empty(), "缺字段按空");
}

#[test]
fn status_line_distinguishes_off_alone_and_with_peers() {
    assert!(status_line(true, 0, "").contains("仅局域网"));
    assert!(status_line(true, 0, "").contains("附近没有其他设备"));
    assert!(status_line(true, 2, "").contains("2 台"));
    assert!(status_line(true, 2, "").contains("仅局域网"));
    assert!(status_line(true, 0, "同步进程未运行").contains("同步进程未运行"));
    assert!(CLIP_SUBNET_HINT.contains("不同网段"), "跨网段不同步要写明");
}

/// 状态行只占一行：不带换行，长说明都挪到卡底的说明行。
#[test]
fn status_line_is_a_single_short_line() {
    for (peers, err) in [(0, ""), (3, ""), (0, "同步进程未运行")] {
        let l = status_line(true, peers, err);
        assert!(!l.contains('\n'), "{l}");
        assert!(l.starts_with("已启用 · 仅局域网"), "{l}");
    }
    assert_eq!(
        status_line(true, 3, ""),
        "已启用 · 仅局域网 · 附近 3 台设备"
    );
    assert_eq!(status_line(false, 3, ""), "未启用");
}

/// 同圈里有同号设备：解析出撞号并给出能照做的提示；Windows 上附近没设备时提示防火墙。
#[test]
fn status_note_flags_id_conflict_and_windows_firewall() {
    let mut v = reply(Value::Null);
    assert!(!parse_peers(&v).id_conflict);
    v["id_conflict"] = json!(true);
    assert!(parse_peers(&v).id_conflict);
    let c = status_note(true, 1, true, false).unwrap();
    assert!(c.contains("设备号") && c.contains("加入设备"), "{c}");
    assert_eq!(status_note(false, 0, true, true), None, "关着不提示");
    let fw = status_note(true, 0, false, true).unwrap();
    assert!(fw.contains("防火墙") && fw.contains("专用网络"), "{fw}");
    assert!(
        fw.contains("不同网段"),
        "附近没设备时说明跨网段不同步: {fw}"
    );
    let other = status_note(true, 0, false, false).unwrap();
    assert!(!other.contains("防火墙"), "非 Windows 不提防火墙: {other}");
    assert!(other.contains("不同网段"), "{other}");
    assert_eq!(status_note(true, 2, false, true), None, "看得到设备就不提");
}

/// 说明行与状态行分开：附近没设备时出说明行，有设备就收起；状态行始终一行。
#[test]
fn note_row_shows_only_when_relevant() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.on_clip_peers(0, Ok(json!({ "peers": [], "pairing": [] })));
    assert!(ui.clip.note.get().contains("不同网段"));
    assert!(!ui.clip.status.get().contains('\n'));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert!(ui.clip.note.get().is_empty(), "看得到设备就不出说明行");
    let mut v = reply(Value::Null);
    v["id_conflict"] = json!(true);
    ui.on_clip_peers(0, Ok(v));
    assert!(ui.clip.note.get().contains("设备号"));
    assert!(!ui.clip.status.get().contains("设备号"), "撞号不进状态行");
}

#[test]
fn intro_mentions_windows_firewall() {
    assert!(CLIP_INTRO.contains("防火墙") && CLIP_INTRO.contains("专用网络"));
    assert!(CLIP_INTRO.contains("公用网络"));
}

/// 加入时与对方同号：本机已自动换号，提示里说清新号。
#[test]
fn joined_text_reports_renamed_device() {
    assert_eq!(
        joined_text(&json!({ "ok": true, "already_shared": true })),
        ALREADY_SHARED_TEXT
    );
    assert!(joined_text(&json!({ "ok": true, "renamed": false })).starts_with("已加入"));
    let t = joined_text(&json!({ "ok": true, "renamed": true, "device": "pixel-37" }));
    assert!(t.contains("pixel-37"), "{t}");
}

#[test]
fn peer_title_prefers_roster_name_and_falls_back_to_device_id() {
    let named = vec![DeviceView {
        id: "laptop-2x9k".into(),
        name: "书房笔记本".into(),
        platform: "windows".into(),
        app_version: String::new(),
        last_seen: 0,
        is_self: false,
        can_remove: true,
        readable: true,
        outdated: false,
        group: String::new(),
        group_name: String::new(),
    }];
    assert_eq!(peer_title("laptop-2x9k", &named), "书房笔记本");
    assert_eq!(peer_title("phone-81ab", &named), "phone-81ab");
}

#[test]
fn polling_fills_the_lists_and_status() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert_eq!(ui.clip.peers.get().len(), 1);
    assert_eq!(
        ui.clip.pairing.get(),
        vec![("phone-81ab".to_string(), "phone-81ab".to_string())]
    );
    assert!(ui.clip.status.get().contains("1 台"));
    ui.on_clip_peers(0, Err("同步进程未运行".into()));
    assert!(ui.clip.status.get().contains("同步进程未运行"));
}

// ───────────────────────────── 添加设备（发码端） ─────────────────────────────

#[test]
fn host_dialog_shows_code_and_countdown() {
    let ui = hosting();
    assert!(ui.clip.host_dialog.get());
    assert_eq!(ui.clip.host_code.get(), "482916");
    assert_eq!(ui.clip.host_left.get(), "5:00");
    assert_eq!(countdown_text(300), "5:00");
    assert_eq!(countdown_text(272), "4:32");
    assert_eq!(countdown_text(0), "0:00");
    ui.on_clip_peers(ui.clip.epoch_now(), Ok(reply(window("open", 3, 272))));
    assert_eq!(ui.clip.host_left.get(), "4:32");
    assert!(ui.clip.host_dialog.get());
}

#[test]
fn host_dialog_reports_remaining_attempts_after_a_wrong_code() {
    let ui = hosting();
    let note = |ui: &SyncUi| ui.clip.host_note.get();
    ui.on_clip_peers(ui.clip.epoch_now(), Ok(reply(window("open", 3, 250))));
    assert_eq!(note(&ui), "", "没输错过不提示");
    ui.on_clip_peers(ui.clip.epoch_now(), Ok(reply(window("open", 2, 240))));
    assert!(note(&ui).contains("还剩 2 次"), "{}", note(&ui));
}

#[test]
fn host_dialog_closes_by_itself_when_the_window_ends() {
    for (state, toast) in [
        ("paired", Some("已添加")),
        ("exhausted", Some("已作废")),
        ("expired", Some("已过期")),
        ("closed", None),
    ] {
        let ui = hosting();
        ui.on_clip_peers(ui.clip.epoch_now(), Ok(reply(window(state, 0, 0))));
        assert!(!ui.clip.host_dialog.get(), "{state}：窗口结束框要关");
        assert_eq!(ui.clip.host_code.get(), "", "{state}：码不留在界面上");
        match (ui.clip.take_toast(), toast) {
            (Some(t), Some(want)) => assert!(t.1.contains(want), "{state}：{}", t.1),
            (None, None) => {}
            (got, want) => panic!("{state}：提示 {got:?} 与预期 {want:?} 不符"),
        }
    }
}

#[test]
fn stale_poll_from_before_the_new_window_cannot_close_it() {
    let ui = hosting();
    // 上一个窗口的收尾状态在新码回来之后才送到
    ui.on_clip_peers(
        ui.clip.epoch_now().wrapping_sub(1),
        Ok(reply(window("paired", 0, 0))),
    );
    assert!(ui.clip.host_dialog.get(), "旧轮询的窗口状态要忽略");
    assert_eq!(ui.clip.host_code.get(), "482916");
}

#[test]
fn cancel_closes_the_window_and_forgets_the_code() {
    let ui = hosting();
    ui.close_pair_host();
    assert!(!ui.clip.host_dialog.get());
    assert_eq!(ui.clip.host_code.get(), "");
}

#[test]
fn failed_open_closes_the_dialog_without_showing_a_code() {
    let ui = SyncUi::new();
    ui.open_pair_host();
    ui.on_pair_opened(Err("本机还没有同步密钥".into()));
    assert!(!ui.clip.host_dialog.get());
    assert_eq!(ui.clip.host_code.get(), "");
    assert!(
        ui.clip
            .take_toast()
            .is_some_and(|t| t.1.contains("本机还没有同步密钥"))
    );
}

// ───────────────────────────── 加入设备（输码端） ─────────────────────────────

fn joining(has_key: bool) -> SyncUi {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    // 后端真实会产生的状态：没配存储时 joined 恒假，有没有本地密钥看 has_key
    ui.apply_status(&json!({ "installed": true, "joined": false, "has_key": has_key }));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    ui.open_pair_join();
    ui
}

#[test]
fn join_plan_rejects_bad_input_before_any_rpc() {
    let f = Form::default();
    assert!(
        matches!(join_plan(&f, false, None, "123456"), JoinPlan::Reject(m) if m.contains("选择"))
    );
    assert!(
        matches!(join_plan(&f, false, Some("p"), "12345"), JoinPlan::Reject(m) if m.contains("6 位"))
    );
    assert!(matches!(
        join_plan(&f, false, Some("p"), "12345a"),
        JoinPlan::Reject(_)
    ));
    assert!(matches!(
        join_plan(&f, false, Some("p"), " 123456 "),
        JoinPlan::Send
    ));
}

#[test]
fn join_with_an_existing_key_asks_before_replacing_it() {
    let f = Form::default();
    assert!(matches!(
        join_plan(&f, true, Some("p"), "123456"),
        JoinPlan::Confirm
    ));
    let ui = joining(true);
    ui.clip.join_code.set("123456".into());
    ui.request_join();
    assert!(ui.clip.replace_dialog.get(), "已有密钥：先确认");
    assert!(!ui.busy.get(), "确认前不发命令");
    assert!(REPLACE_WARN.contains("此设备已有同步密钥") && REPLACE_WARN.contains("不再与它互通"));
    assert!(
        !REPLACE_WARN.contains("离开现在所在的同步圈"),
        "软化文案：不断言一定有圈"
    );
}

fn files_on() -> Form {
    Form {
        enabled: true,
        wd_url: "https://a/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    }
}

/// 文件同步开着时密钥不会被换掉（后端判：同一把回「无需配对」、不同的拒绝），不弹「替换密钥」确认，直接发。
#[test]
fn join_with_file_sync_on_is_sent_without_replace_confirm() {
    assert!(matches!(
        join_plan(&files_on(), true, Some("p"), "123456"),
        JoinPlan::Send
    ));
}

/// 已有密钥且已加入文件同步：同一把密钥的设备自动互通，配对按钮换成说明；任一条件不满足都照常给按钮。
#[test]
fn shared_key_hides_pairing_buttons() {
    assert!(key_shared_by_files(&files_on(), true, true));
    assert!(!key_shared_by_files(&files_on(), false, true));
    assert!(!key_shared_by_files(&files_on(), true, false));
    assert!(!key_shared_by_files(&Form::default(), true, true));
    assert!(SHARED_KEY_NOTE.contains("无需配对") && SHARED_KEY_NOTE.contains("同步剪贴板"));

    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    *ui.saved.borrow_mut() = files_on();
    ui.apply_status(&json!({ "installed": true, "joined": true, "has_key": true }));
    assert!(ui.clip.shared.get(), "共用密钥：显示说明");
    ui.apply_status(&json!({ "installed": true, "joined": false, "has_key": true }));
    assert!(!ui.clip.shared.get(), "没加入同步库：照常给配对按钮");
}

#[test]
fn join_step_carries_code_and_peer_only() {
    let (m, p) = join_step("phone-81ab", "123456");
    assert_eq!(m, "sync.command");
    assert_eq!(p["op"], "pair_join");
    assert_eq!(p["args"], json!({ "code": "123456", "peer": "phone-81ab" }));
}

#[test]
fn join_errors_map_to_actionable_text() {
    let (k, t) = join_error("配对码不对，或对方的配对窗口已关闭");
    assert_eq!(k, JoinFail::WrongCode);
    assert!(t.contains("核对"), "{t}");
    // 连不上：宿主作废后已撤下公告，再点一次拿到的是连接失败
    let (k, t) = join_error("连接配对设备失败: Connection refused (os error 111)");
    assert_eq!(k, JoinFail::Closed);
    assert!(t.contains("窗口已关闭") && t.contains("重新打开"), "{t}");
    assert!(
        !t.contains("Connection refused"),
        "不把系统错误原样露给用户"
    );
    let (k, t) = join_error("配对失败: 配对窗口已关闭");
    assert_eq!(k, JoinFail::Closed);
    assert!(t.contains("重新打开"), "{t}");
    let (k, _) = join_error("没找到该设备，请确认对方已打开配对窗口");
    assert_eq!(k, JoinFail::NotFound);
    // 文件同步开着、对方是另一把密钥：说清楚可在对方导入本机配置文本，重置不是唯一办法
    let (k, t) = join_error("这台设备的文件同步正在使用另一把同步密钥，不能被配对码换掉。");
    assert_eq!(k, JoinFail::FilesOn);
    assert!(
        t.contains("配置文本") && t.contains("存储设置") && t.contains("或在本机重置同步"),
        "{t}"
    );
    let (k, t) = join_error("配对失败: 配对消息格式错误");
    assert_eq!(k, JoinFail::Other);
    assert!(t.contains("格式错误"));
}

#[test]
fn wrong_code_keeps_the_dialog_and_clears_the_input() {
    let ui = joining(false);
    ui.clip.join_code.set("000000".into());
    ui.on_pair_joined(Err("配对码不对，或对方的配对窗口已关闭".into()));
    assert!(ui.clip.join_dialog.get(), "错码可以再试");
    assert_eq!(ui.clip.join_code.get(), "", "码不留在输入框");
    assert!(ui.clip.join_err.get().contains("核对"));
}

const BAD: &str = "配对码不对，或对方的配对窗口已关闭";

fn bad_try(ui: &SyncUi) {
    ui.clip.join_code.set("000000".into());
    ui.on_pair_joined(Err(BAD.into()));
}

#[test]
fn third_wrong_code_says_discarded_and_asks_to_reopen_on_the_host() {
    // 后端加入端只会收到 BadCode，作废要靠连续错码次数推断
    let ui = joining(false);
    bad_try(&ui);
    assert!(!ui.clip.join_err.get().contains("已作废"));
    bad_try(&ui);
    assert!(!ui.clip.join_err.get().contains("已作废"));
    bad_try(&ui);
    let e = ui.clip.join_err.get();
    assert!(e.contains("已作废") && e.contains("原设备"), "{e}");
    assert_eq!(ui.clip.join_code.get(), "");
}

#[test]
fn wrong_code_reports_remaining_tries() {
    let ui = joining(false);
    bad_try(&ui);
    assert!(
        ui.clip.join_err.get().contains("2 次"),
        "{}",
        ui.clip.join_err.get()
    );
}

#[test]
fn device_vanishing_after_a_wrong_code_says_window_closed_not_too_many_tries() {
    // 没到 3 次就消失：可能是对方取消、超时或被别人配走，不能说「输错次数过多」
    let ui = joining(false);
    bad_try(&ui);
    ui.on_clip_peers(0, Ok(json!({ "peers": [], "pairing": [], "window": null })));
    let e = ui.clip.join_err.get();
    assert!(e.contains("窗口已关闭") && e.contains("原设备"), "{e}");
    assert!(!e.contains("输错次数过多"), "{e}");
}

#[test]
fn retry_after_the_window_is_gone_shows_closed_not_a_raw_error() {
    let ui = joining(false);
    ui.clip.join_code.set("123456".into());
    ui.on_pair_joined(Err("连接配对设备失败: Connection refused".into()));
    let e = ui.clip.join_err.get();
    assert!(e.contains("窗口已关闭") && !e.contains("加入失败"), "{e}");
}

#[test]
fn successful_join_forgets_the_wrong_code_count() {
    let ui = joining(false);
    bad_try(&ui);
    bad_try(&ui);
    ui.on_pair_joined(Ok(json!({ "ok": true, "host_device": "d" })));
    ui.open_pair_join();
    bad_try(&ui);
    assert!(ui.clip.join_err.get().contains("2 次"), "重新开始计数");
}

#[test]
fn pick_follows_the_device_not_the_list_position() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    let two = |a: &str, b: &str| json!({ "peers": [], "pairing": [{ "dev": a }, { "dev": b }], "window": null });
    ui.on_clip_peers(0, Ok(two("aaa", "bbb")));
    ui.open_pair_join();
    ui.pick_join_device(1);
    assert_eq!(ui.join_peer().as_deref(), Some("bbb"));
    // 轮询把顺序换了：仍是 bbb，下标跟着走
    ui.on_clip_peers(0, Ok(two("bbb", "aaa")));
    assert_eq!(ui.join_peer().as_deref(), Some("bbb"));
    assert_eq!(ui.clip.join_pick.get(), 0);
    // 选中的设备消失：不能把码发给别的设备
    ui.on_clip_peers(0, Ok(two("aaa", "ccc")));
    assert_eq!(ui.join_peer(), None);
    ui.clip.join_code.set("123456".into());
    ui.request_join();
    assert!(!ui.clip.replace_dialog.get() && !ui.clip.join_err.get().is_empty());
}

#[test]
fn closed_window_error_is_shown_in_the_dialog() {
    let ui = joining(false);
    ui.on_pair_joined(Err("配对失败: 配对窗口已关闭".into()));
    assert!(ui.clip.join_dialog.get());
    assert!(ui.clip.join_err.get().contains("窗口"));
}

#[test]
fn successful_join_closes_dialogs_and_refreshes_without_keeping_the_code() {
    let ui = joining(true);
    ui.clip.join_code.set("123456".into());
    ui.clip.replace_dialog.set(true);
    ui.on_pair_joined(Ok(
        json!({ "ok": true, "host_device": "desk-1", "key_check": "x" }),
    ));
    assert!(!ui.clip.join_dialog.get() && !ui.clip.replace_dialog.get());
    assert_eq!(ui.clip.join_code.get(), "");
    assert!(ui.clip.take_toast().is_some_and(|t| t.1.contains("已加入")));
}

#[test]
fn closing_the_join_dialog_forgets_code_and_error() {
    let ui = joining(false);
    ui.clip.join_code.set("123456".into());
    ui.clip.join_err.set("x".into());
    ui.close_pair_join();
    assert_eq!(ui.clip.join_code.get(), "");
    assert_eq!(ui.clip.join_err.get(), "");
    assert!(!ui.clip.join_dialog.get());
}

// ───────────────────────────── 开关与说明框 ─────────────────────────────

#[test]
fn turning_on_opens_the_explanation_and_leaves_the_switch_off() {
    let ui = SyncUi::new();
    ui.set_clip_switch(true);
    assert!(ui.clip.intro_dialog.get());
    assert!(!ui.clip.enabled.get(), "确认前开关不亮");
    assert!(!ui.busy.get(), "确认前不发任何命令");
}

#[test]
fn cancelling_the_explanation_changes_nothing() {
    let ui = SyncUi::new();
    ui.set_clip_switch(true);
    ui.cancel_clip_intro();
    assert!(!ui.clip.intro_dialog.get() && !ui.clip.enabled.get() && !ui.busy.get());
}

#[test]
fn explanation_text_follows_the_design() {
    assert!(CLIP_INTRO.contains("端到端加密"));
    assert!(CLIP_INTRO.contains("同一局域网"));
    assert!(CLIP_INTRO.contains("密码管理器"));
    assert!(CLIP_INTRO.contains("cojt"), "取用方式要写在说明里");
    assert!(
        CLIP_INTRO.contains("自动写入"),
        "自动写入后可直接粘贴，不只 cojt 一条路"
    );
    assert!(CLIP_INTRO.contains("接收提示"), "提示可以调");
}

#[test]
fn clip_options_are_loaded_from_saved_settings() {
    let ui = SyncUi::new();
    ui.apply_form(&Form {
        clip: ClipForm {
            enabled: true,
            auto_write: true,
            images: false,
            notify: ClipNotify::Brief,
            ..ClipForm::default()
        },
        ..Form::default()
    });
    assert_eq!(ui.clip.notify.get(), 1, "简短");
    assert!(ui.clip.enabled.get() && ui.clip.auto_write.get());
    assert!(!ui.clip.images.get(), "图片默认关");
    ui.apply_form(&Form {
        clip: ClipForm {
            enabled: true,
            auto_write: false,
            images: true,
            ..ClipForm::default()
        },
        ..Form::default()
    });
    assert!(ui.clip.images.get());
    ui.apply_form(&Form::default());
    assert!(!ui.clip.enabled.get() && !ui.clip.auto_write.get() && !ui.clip.images.get());
}

#[test]
fn images_hint_names_lan_only_and_points_to_advanced() {
    assert!(IMAGES_DESC.contains("局域网") && IMAGES_DESC.contains("高级选项"));
    assert!(!ROW_IMAGES.is_empty());
    assert!(IMAGE_MAX_HINT.contains("同一局域网") && IMAGE_MAX_HINT.contains("大图"));
    assert!(!IMAGE_MAX_HINT.contains("帧"), "不再说受传输帧限制");
}

// ───────────────────────────── 接收提示 ─────────────────────────────

fn saved_on() -> Form {
    Form {
        clip: ClipForm {
            enabled: true,
            auto_write: true,
            ..ClipForm::default()
        },
        ..Form::default()
    }
}

/// 换档只改 `notify`，其余剪贴板字段原样随整份设置写出；同档不写。
#[test]
fn notify_choice_is_saved_with_the_other_clip_fields() {
    let (clip, steps) = notify_plan(&saved_on(), 2).expect("换档要写");
    assert_eq!(clip.notify, ClipNotify::Off);
    let c = &steps[0].1["settings"]["clip"];
    assert_eq!(c["notify"], "off");
    assert_eq!(c["enabled"], true);
    assert_eq!(c["auto_write"], true);
    assert!(notify_plan(&saved_on(), 0).is_none(), "同档不写");
}

/// 没接通道（或忙）时分段退回已保存的档位。
#[test]
fn notify_choice_reverts_when_it_cannot_be_sent() {
    let ui = SyncUi::new();
    ui.apply_form(&saved_on());
    *ui.saved.borrow_mut() = saved_on();
    ui.clip.notify.set(1);
    ui.set_clip_notify(1);
    assert_eq!(ui.clip.notify.get(), 0);
    assert!(!ui.busy.get());
}

// ───────────────────────────── 高级选项 ─────────────────────────────

#[test]
fn advanced_plan_clamps_and_skips_unchanged() {
    let saved = saved_on();
    let (clip, steps) = advanced_plan(&saved, 500.0).unwrap();
    assert_eq!(clip.image_max_mb, 200);
    assert_eq!(steps[0].1["settings"]["clip"]["image_max_mb"], 200);
    assert_eq!(steps[0].1["settings"]["clip"]["auto_write"], true);
    assert_eq!(advanced_plan(&saved, 0.0).unwrap().0.image_max_mb, 1);
    assert!(advanced_plan(&saved, 50.2).is_none(), "取整后没变不写");
    // 改回缺省值：写出时省略该项
    let mut big = saved.clone();
    big.clip.image_max_mb = 120;
    let (_, steps) = advanced_plan(&big, 50.0).unwrap();
    assert!(steps[0].1["settings"]["clip"].get("image_max_mb").is_none());
}

#[test]
fn advanced_dialog_edits_a_draft_and_cancel_keeps_nothing() {
    let ui = SyncUi::new();
    let mut f = saved_on();
    f.clip.image_max_mb = 12;
    *ui.saved.borrow_mut() = f.clone();
    ui.apply_form(&f);
    ui.open_clip_advanced();
    assert!(ui.clip.adv_dialog.get());
    assert_eq!(ui.clip.adv_image_mb.get(), 12.0, "草稿取已保存的值");
    ui.clip.adv_image_mb.set(80.0);
    ui.close_clip_advanced();
    assert!(!ui.clip.adv_dialog.get() && !ui.busy.get());
    ui.open_clip_advanced();
    assert_eq!(ui.clip.adv_image_mb.get(), 12.0, "取消后草稿不留");
    // 没改：只关框
    ui.save_clip_advanced();
    assert!(!ui.clip.adv_dialog.get() && !ui.busy.get());
    // 改了但发不出去：框留着、提示稍后
    ui.open_clip_advanced();
    ui.clip.adv_image_mb.set(80.0);
    ui.save_clip_advanced();
    assert!(ui.clip.adv_dialog.get() && !ui.busy.get());
    assert!(ui.clip.take_toast().is_some_and(|(ok, _)| !ok));
}

// ───────────────────────────── 已有密钥的判断 ─────────────────────────────

#[test]
fn pure_clip_device_with_local_key_still_asks_before_replacing() {
    // 无存储：joined 恒假，has_key 为真 —— 这才是后端会产生的状态
    let ui = joining(true);
    assert!(!ui.last_status.borrow().joined && ui.last_status.borrow().has_key);
    ui.clip.join_code.set("123456".into());
    ui.request_join();
    assert!(ui.clip.replace_dialog.get());
}

#[test]
fn device_without_any_key_joins_without_asking() {
    let ui = joining(false);
    ui.clip.join_code.set("123456".into());
    ui.request_join();
    assert!(!ui.clip.replace_dialog.get());
}

// ───────────────────────────── 轮询与回收 ─────────────────────────────

#[test]
fn polls_only_while_enabled_and_on_the_sync_page() {
    assert!(poll_wanted(true, true));
    assert!(!poll_wanted(true, false), "离开同步页就停");
    assert!(!poll_wanted(false, true));
    let ui = SyncUi::new();
    ui.apply_clip_form(&Form {
        clip: ClipForm {
            enabled: true,
            ..ClipForm::default()
        },
        ..Form::default()
    });
    ui.on_clip_tab(true);
    assert!(ui.clip.poll.want.load(std::sync::atomic::Ordering::SeqCst));
    ui.on_clip_tab(false);
    assert!(!ui.clip.poll.want.load(std::sync::atomic::Ordering::SeqCst));
    ui.on_clip_tab(true);
    assert!(
        ui.clip.poll.want.load(std::sync::atomic::Ordering::SeqCst),
        "回到同步页恢复"
    );
}

#[test]
fn poll_interval_is_fast_only_with_a_pairing_dialog_and_never_on_errors() {
    assert_eq!(poll_every_ms(true, false), 1000);
    assert_eq!(poll_every_ms(false, false), 8000);
    assert!(poll_every_ms(false, true) >= 8000);
    assert!(
        poll_every_ms(true, true) >= 8000,
        "出错退避，配对框开着也一样"
    );
}

// ───────────────────────────── 开启失败的回收 ─────────────────────────────

#[test]
fn failed_enable_rolls_back_through_a_silent_op() {
    let ui = SyncUi::new();
    ui.clip.sent.set(Some(ClipForm {
        enabled: true,
        ..ClipForm::default()
    }));
    ui.on_clip_command("clip_enable", false);
    // 回收用的 op 成功不提示（只留「开启剪贴板同步失败」一条）
    let o = outcome(ROLLBACK_OP, &Ok(Value::Null));
    assert!(o.ok && o.toast.is_empty());
    assert_eq!(
        ui.clip.sent.take(),
        Some(ClipForm::default()),
        "回收写的是关"
    );
}

// ───────────────────────────── 选中设备不引发重绘循环 ─────────────────────────────

/// 模拟 `pick_watch` 的帧驱动：版本变了就以当前值调一次 `pick_join_device`，返回 `n` 帧后还变了几次。
fn frames_until_stable(ui: &SyncUi, last: &mut u64, n: usize) -> usize {
    let mut fired = 0;
    for _ in 0..n {
        let v = ui.clip.join_pick.version();
        if v != *last {
            *last = v;
            fired += 1;
            ui.pick_join_device(ui.clip.join_pick.get());
        }
    }
    fired
}

#[test]
fn repicking_the_same_device_does_not_touch_the_signal() {
    let ui = joining(false);
    let v = ui.clip.join_pick.version();
    ui.pick_join_device(0);
    ui.pick_join_device(0);
    assert_eq!(
        ui.clip.join_pick.version(),
        v,
        "signal 的 set 不判等，重复写会让 effect 永远触发"
    );
    ui.track_join_device();
    assert_eq!(ui.clip.join_pick.version(), v);
}

#[test]
fn pick_effect_settles_after_opening_the_join_dialog() {
    let ui = joining(false);
    let mut last = 0;
    // 打开框、列表轮询若干轮，期间 effect 随帧触发：必须很快静止
    let mut total = frames_until_stable(&ui, &mut last, 3);
    for _ in 0..3 {
        ui.on_clip_peers(0, Ok(reply(Value::Null)));
        total += frames_until_stable(&ui, &mut last, 3);
    }
    assert!(total <= 2, "effect 触发了 {total} 次，应在一两帧内静止");
    assert_eq!(
        frames_until_stable(&ui, &mut last, 10),
        0,
        "之后不再有版本变化"
    );
}

/// 模拟 `notify_watch`：版本变了就以当前值调一次 `set_clip_notify`，回 `n` 帧里触发了几次。
fn notify_frames(ui: &SyncUi, last: &mut u64, n: usize) -> usize {
    let mut fired = 0;
    for _ in 0..n {
        let v = ui.clip.notify.version();
        if v != *last {
            *last = v;
            fired += 1;
            ui.set_clip_notify(ui.clip.notify.get());
        }
    }
    fired
}

/// 载入设置、保存成功回填、发不出去退回：「接收提示」的 effect 都要在一两帧内静止，不能自己喂自己。
#[test]
fn notify_effect_settles_after_loading_and_saving() {
    let ui = SyncUi::new();
    let mut f = saved_on();
    f.clip.notify = ClipNotify::Brief;
    *ui.saved.borrow_mut() = f.clone();
    let mut last = ui.clip.notify.version();
    ui.apply_form(&f);
    let mut total = notify_frames(&ui, &mut last, 5);
    // 选项保存成功后的回填（apply_clip_form 再写一遍同值）
    ui.clip.sent.set(Some(f.clip));
    ui.on_clip_command("clip", true);
    total += notify_frames(&ui, &mut last, 5);
    // 用户换档但发不出去（没接通道）：退回已保存的档位
    ui.clip.notify.set(2);
    total += notify_frames(&ui, &mut last, 5);
    assert!(total <= 3, "effect 触发了 {total} 次，应很快静止");
    assert_eq!(notify_frames(&ui, &mut last, 10), 0, "静止后不再触发");
    assert_eq!(ui.clip.notify.get(), 1, "退回已保存的简短");
}

// ───────────────────────────── 后台回执要整窗重画 ─────────────────────────────

/// 跑一条后台回执（与 `App::channel` 回调同一入口），返回它请求的重绘范围。
fn reply_damage(ui: &SyncUi, msg: SyncMsg) -> windui::core::DamageReq {
    windui::testing::run_with_ctx(|ctx| ui.on_msg(ctx, msg)).damage
}

/// 通道回调里写信号，windui 不会把这一帧升成整窗：帧里若恰有别处的小脏区（悬停补间、光标闪烁），
/// 只改了文字的行（配对码、倒计时、状态行）就停在旧值。每条回执都要自己要整窗。
#[test]
fn every_sync_reply_repaints_the_whole_window() {
    use windui::core::DamageReq;
    let ui = hosting();
    let e = ui.clip.epoch_now();
    let countdown = SyncMsg::ClipPeers {
        epoch: e,
        result: Ok(reply(window("open", 2, 271))),
    };
    assert_eq!(reply_damage(&ui, countdown), DamageReq::Full, "倒计时");
    assert_eq!(
        ui.clip.host_left.get(),
        "4:31",
        "前提：倒计时确实写进了信号"
    );
    let cases = [
        (
            "读附近设备失败",
            SyncMsg::ClipPeers {
                epoch: e,
                result: Err("同步进程未运行".into()),
            },
        ),
        (
            "配对码",
            SyncMsg::Command {
                op: "pair_open".into(),
                result: Ok(json!({ "code": "123456", "expires_in": 300 })),
            },
        ),
        (
            "加入失败",
            SyncMsg::Command {
                op: "pair_join".into(),
                result: Err("配对码不对".into()),
            },
        ),
        ("状态", SyncMsg::Status(Ok(json!({ "installed": true })))),
        ("名册", SyncMsg::Devices(Ok(json!({ "devices": [] })))),
    ];
    for (name, msg) in cases {
        assert_eq!(reply_damage(&ui, msg), DamageReq::Full, "{name}");
    }
}
