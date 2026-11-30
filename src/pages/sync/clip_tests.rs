use super::*;
use serde_json::json;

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
    ui.apply_status(&json!({ "installed": true, "joined": has_key }));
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
    assert!(REPLACE_WARN.contains("不再") && REPLACE_WARN.contains("离开"));
}

#[test]
fn join_with_file_sync_on_is_rejected_with_the_right_advice() {
    let f = Form {
        enabled: true,
        wd_url: "https://a/dav".into(),
        wd_user: "u".into(),
        ..Form::default()
    };
    match join_plan(&f, true, Some("p"), "123456") {
        JoinPlan::Reject(m) => {
            assert!(m.contains("添加设备") && m.contains("另一台"), "{m}");
            assert!(!m.contains("同步密钥或配置文本"), "不能再说让用密钥加入");
        }
        _ => panic!("文件同步开着不能用配对码换密钥"),
    }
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
    let (k, t) = join_error("配对失败: 配对码已作废");
    assert_eq!(k, JoinFail::Exhausted);
    assert!(t.contains("已作废") && t.contains("重新打开"), "{t}");
    let (k, t) = join_error("配对失败: 配对窗口已关闭");
    assert_eq!(k, JoinFail::Closed);
    assert!(t.contains("重新打开"), "{t}");
    let (k, _) = join_error("没找到该设备，请确认对方已打开配对窗口");
    assert_eq!(k, JoinFail::NotFound);
    let (k, t) = join_error("本机已开启文件同步，请用同步密钥或配置文本加入");
    assert_eq!(k, JoinFail::FilesOn);
    assert!(t.contains("添加设备") && !t.contains("配置文本"), "{t}");
    let (k, t) = join_error("连接配对设备失败: timed out");
    assert_eq!(k, JoinFail::Other);
    assert!(t.contains("timed out"));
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

#[test]
fn exhausted_code_says_discarded_and_asks_to_reopen_on_the_host() {
    let ui = joining(false);
    ui.clip.join_code.set("000000".into());
    ui.on_pair_joined(Err("配对失败: 配对码已作废".into()));
    assert!(ui.clip.join_err.get().contains("已作废"));
    assert!(ui.clip.join_err.get().contains("原设备"));
    assert_eq!(ui.clip.join_code.get(), "");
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
}

#[test]
fn clip_options_are_loaded_from_saved_settings() {
    let ui = SyncUi::new();
    ui.apply_form(&Form {
        clip: ClipForm {
            enabled: true,
            auto_write: true,
            images: false,
        },
        ..Form::default()
    });
    assert!(ui.clip.enabled.get() && ui.clip.auto_write.get());
    ui.apply_form(&Form::default());
    assert!(!ui.clip.enabled.get() && !ui.clip.auto_write.get());
}
