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
    assert_eq!(
        v.peers.iter().map(|p| p.dev.as_str()).collect::<Vec<_>>(),
        ["laptop-2x9k"]
    );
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

/// 同圈里有同号设备：解析出撞号并给出能照做的提示；关着不提示。
#[test]
fn status_note_flags_id_conflict() {
    let mut v = reply(Value::Null);
    assert!(!parse_peers(&v).id_conflict);
    v["id_conflict"] = json!(true);
    assert!(parse_peers(&v).id_conflict);
    let c = status_note(true, true).unwrap();
    assert!(c.contains("设备号") && c.contains("加入设备"), "{c}");
    assert_eq!(status_note(false, true), None, "关着不提示");
    assert_eq!(status_note(true, false), None);
}

/// 标题角标：局域网说明常驻，Windows 加防火墙；配对说明有才出现，排在前面。
#[test]
fn hub_tip_text_combines_pair_note_and_lan_hint() {
    let plain = hub_tip_text("", false);
    assert!(
        plain.contains("不同网段") && !plain.contains("防火墙"),
        "{plain}"
    );
    assert!(!plain.contains('\n'));
    let win = hub_tip_text("", true);
    assert!(win.contains("不同网段") && win.contains("防火墙") && win.contains("专用网络"));
    let both = hub_tip_text(SHARED_KEY_NOTE, true);
    let (first, rest) = both.split_once('\n').unwrap();
    assert_eq!(first, SHARED_KEY_NOTE);
    assert!(rest.contains("不同网段"));
}

/// 角标随配对说明与附近设备更新。
#[test]
fn hub_tip_follows_pair_note() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.apply_status(&status_in("free"));
    ui.on_clip_peers(0, Ok(json!({ "peers": [], "pairing": [] })));
    assert!(!ui.clip.hub_tip.get().contains(NEARBY_SAME_CIRCLE_NOTE));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert!(ui.clip.hub_tip.get().starts_with(NEARBY_SAME_CIRCLE_NOTE));
    assert!(ui.clip.hub_tip.get().contains("不同网段"), "常驻");
}

/// 说明行只剩撞号；附近没设备不再出说明行；状态行始终一行。
#[test]
fn note_row_shows_only_id_conflict() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.on_clip_peers(0, Ok(json!({ "peers": [], "pairing": [] })));
    assert!(ui.clip.note.get().is_empty());
    assert!(!ui.clip.status.get().contains('\n'));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert!(ui.clip.note.get().is_empty());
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

fn status_in(state: &str) -> Value {
    let has_key = state != "none";
    json!({ "installed": true, "joined": state == "locked", "has_key": has_key,
            "key_state": state, "circle": if has_key { "ab12cd" } else { "" } })
}

/// 开着剪贴板、处在 `state`（core 的 key_state）、附近有一台同圈设备、加入框已打开的界面。
fn joining(state: &str) -> SyncUi {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.apply_status(&status_in(state));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    ui.open_pair_join();
    ui
}

const STATES: [KeyState; 4] = [
    KeyState::None,
    KeyState::Free,
    KeyState::Circle,
    KeyState::Locked,
];

#[test]
fn join_plan_rejects_bad_input_before_any_rpc() {
    let f = KeyState::Free;
    assert!(matches!(join_plan(f, None, "123456"), JoinPlan::Reject(m) if m.contains("选择")));
    assert!(matches!(join_plan(f, Some("p"), "12345"), JoinPlan::Reject(m) if m.contains("6 位")));
    assert!(matches!(
        join_plan(f, Some("p"), "12345a"),
        JoinPlan::Reject(_)
    ));
    assert!(matches!(
        join_plan(f, Some("p"), " 123456 "),
        JoinPlan::Send
    ));
}

/// 加入的去向按互通圈三态：无密钥 / A 直接发，B 先确认，C 拒绝（按钮本该已灰掉）。
#[test]
fn join_plan_follows_key_state() {
    let plan = |s| join_plan(s, Some("p"), "123456");
    assert_eq!(plan(KeyState::None), JoinPlan::Send);
    assert_eq!(plan(KeyState::Free), JoinPlan::Send, "A 不问");
    assert_eq!(plan(KeyState::Circle), JoinPlan::Confirm, "B 先确认");
    assert_eq!(
        plan(KeyState::Locked),
        JoinPlan::Reject(JOIN_LOCKED_REASON.into())
    );
}

/// 按钮矩阵：「添加设备」所有状态都可用（含 C）；「加入设备」只在 C 灰掉，此时行说明换成原因与办法。
#[test]
fn pair_buttons_matrix_per_state() {
    for s in STATES {
        let b = pair_buttons(s);
        assert!(b.add, "{s:?} 也能添加设备");
        assert_eq!(b.join, s != KeyState::Locked, "{s:?}");
        assert_eq!(pair_desc(s) == JOIN_LOCKED_REASON, s == KeyState::Locked);
    }
    assert!(
        JOIN_LOCKED_REASON.contains("同步密钥") && JOIN_LOCKED_REASON.contains("重置远端"),
        "要指向同步密钥区块与重置远端这两条出路"
    );
    assert!(!JOIN_LOCKED_REASON.contains('\n'), "一行");

    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.apply_status(&status_in("locked"));
    assert_eq!(ui.clip.key_state.get(), KeyState::Locked);
    assert_eq!(ui.clip.pair_desc.get(), JOIN_LOCKED_REASON);
    ui.apply_status(&status_in("circle"));
    assert_eq!(ui.clip.pair_desc.get(), PAIR_DESC);
}

/// 确认框只在 B 出现；A 与无密钥直接发，C 不发也不确认。
#[test]
fn replace_confirm_only_in_circle_state() {
    for (state, confirm, err) in [
        ("none", false, ""),
        ("free", false, ""),
        ("circle", true, ""),
        ("locked", false, JOIN_LOCKED_REASON),
    ] {
        let ui = joining(state);
        ui.clip.join_code.set("123456".into());
        ui.request_join();
        assert_eq!(ui.clip.replace_dialog.get(), confirm, "{state}");
        assert_eq!(ui.clip.join_err.get(), err, "{state}");
        assert!(!ui.busy.get(), "{state}：测试里没有通道，什么都不发");
    }
    assert_eq!(
        REPLACE_WARN,
        "加入后本机会离开当前互通圈，与原来圈里的设备不再互通。"
    );
}

/// 说明行：C 态说同库设备自动互通；A / B 附近已有同圈设备时说不用再配对；都不是就不出。按钮不因它隐藏。
#[test]
fn pair_note_conditions() {
    assert_eq!(pair_note(KeyState::Locked, 0), SHARED_KEY_NOTE);
    assert_eq!(pair_note(KeyState::Locked, 2), SHARED_KEY_NOTE);
    assert_eq!(pair_note(KeyState::Free, 1), NEARBY_SAME_CIRCLE_NOTE);
    assert_eq!(pair_note(KeyState::Circle, 1), NEARBY_SAME_CIRCLE_NOTE);
    assert_eq!(pair_note(KeyState::Free, 0), "");
    assert_eq!(pair_note(KeyState::Circle, 0), "");
    assert_eq!(
        SHARED_KEY_NOTE,
        "同库设备开启「设备互联」后，局域网内自动互通。"
    );

    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.apply_status(&status_in("free"));
    ui.on_clip_peers(0, Ok(json!({ "peers": [], "pairing": [] })));
    assert_eq!(ui.clip.pair_note.get(), "");
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert_eq!(
        ui.clip.pair_note.get(),
        NEARBY_SAME_CIRCLE_NOTE,
        "附近有同圈设备"
    );
    ui.apply_status(&status_in("locked"));
    assert_eq!(ui.clip.pair_note.get(), SHARED_KEY_NOTE);
}

/// 圈号显示在状态行标题下，状态值本身仍是一行；没有密钥不显示。
#[test]
fn circle_label_is_shown_beside_the_single_line_status() {
    assert_eq!(circle_label("ab12cd"), "互通圈 ab12cd");
    assert_eq!(circle_label(""), "");
    let ui = SyncUi::new();
    ui.apply_clip_form(&saved_on());
    ui.apply_status(&status_in("free"));
    assert_eq!(ui.clip.circle.get(), "互通圈 ab12cd");
    assert!(!ui.clip.status.get().contains("互通圈"), "不进状态值");
    assert!(!ui.clip.status.get().contains('\n'));
    ui.apply_status(&status_in("none"));
    assert_eq!(ui.clip.circle.get(), "");
}

/// 发码框写明对方只拿到密钥（C 态也能发码的前提）。
#[test]
fn host_dialog_says_joiner_gets_no_credentials() {
    assert!(HOST_NO_CREDENTIALS.contains("同步密钥") && HOST_NO_CREDENTIALS.contains("存储"));
}

/// 同步状态每几秒到一次：同值不写信号（`Signal::set` 不判等，写了就会让依赖它的行重排）。
#[test]
fn repeated_status_does_not_touch_circle_signals() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    ui.apply_status(&status_in("circle"));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    let vs = |ui: &SyncUi| {
        (
            ui.clip.key_state.version(),
            ui.clip.circle.version(),
            ui.clip.pair_desc.version(),
            ui.clip.pair_note.version(),
        )
    };
    let before = vs(&ui);
    for _ in 0..3 {
        ui.apply_status(&status_in("circle"));
        ui.on_clip_peers(0, Ok(reply(Value::Null)));
    }
    assert_eq!(vs(&ui), before);
}

/// 模拟依赖圈状态的 effect：任一信号版本变了就当一帧重排再跑一遍状态与轮询，`n` 帧后还在变几次。
fn circle_frames(ui: &SyncUi, last: &mut (u64, u64, u64, u64), n: usize) -> usize {
    let mut fired = 0;
    for _ in 0..n {
        let v = (
            ui.clip.key_state.version(),
            ui.clip.circle.version(),
            ui.clip.pair_desc.version(),
            ui.clip.pair_note.version(),
        );
        if v != *last {
            *last = v;
            fired += 1;
            ui.update_clip_circle();
        }
    }
    fired
}

#[test]
fn circle_signals_settle_after_state_changes() {
    let ui = SyncUi::new();
    ui.clip.enabled.set(true);
    let mut last = (0, 0, 0, 0);
    let mut total = 0;
    for st in ["free", "circle", "locked", "locked", "circle"] {
        ui.apply_status(&status_in(st));
        ui.on_clip_peers(0, Ok(reply(Value::Null)));
        total += circle_frames(&ui, &mut last, 3);
    }
    assert!(total <= 5, "每次状态变化至多触发一次: {total}");
    assert_eq!(circle_frames(&ui, &mut last, 10), 0, "静止后不再变");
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
    // 文件同步开着、对方是另一把密钥：先给「在对方导入本机配置文本」，其次关闭文件同步，不提重置
    let (k, t) = join_error("这台设备的文件同步正在使用另一把同步密钥，不能被配对码换掉。");
    assert_eq!(k, JoinFail::FilesOn);
    assert!(t.contains("配置文本") && t.contains("存储设置"), "{t}");
    assert!(
        t.find("关闭文件同步") > t.find("配置文本") && !t.contains("重置同步"),
        "{t}"
    );
    let (k, t) = join_error("配对失败: 配对消息格式错误");
    assert_eq!(k, JoinFail::Other);
    assert!(t.contains("格式错误"));
}

#[test]
fn wrong_code_keeps_the_dialog_and_clears_the_input() {
    let ui = joining("none");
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
    let ui = joining("none");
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
    let ui = joining("none");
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
    let ui = joining("none");
    bad_try(&ui);
    ui.on_clip_peers(0, Ok(json!({ "peers": [], "pairing": [], "window": null })));
    let e = ui.clip.join_err.get();
    assert!(e.contains("窗口已关闭") && e.contains("原设备"), "{e}");
    assert!(!e.contains("输错次数过多"), "{e}");
}

#[test]
fn retry_after_the_window_is_gone_shows_closed_not_a_raw_error() {
    let ui = joining("none");
    ui.clip.join_code.set("123456".into());
    ui.on_pair_joined(Err("连接配对设备失败: Connection refused".into()));
    let e = ui.clip.join_err.get();
    assert!(e.contains("窗口已关闭") && !e.contains("加入失败"), "{e}");
}

#[test]
fn successful_join_forgets_the_wrong_code_count() {
    let ui = joining("none");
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
    let ui = joining("none");
    ui.on_pair_joined(Err("配对失败: 配对窗口已关闭".into()));
    assert!(ui.clip.join_dialog.get());
    assert!(ui.clip.join_err.get().contains("窗口"));
}

#[test]
fn successful_join_closes_dialogs_and_refreshes_without_keeping_the_code() {
    let ui = joining("circle");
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
    let ui = joining("none");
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
    assert!(ui.clip.text.get() && ui.clip.files.get(), "子开关缺省开");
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
    assert!(IMAGES_DESC.contains("局域网") && IMAGES_DESC.contains("更多选项"));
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

/// 更多选项里换接收提示档：只改 `notify`，其余剪贴板字段原样随整份设置写出；同档同上限不写。
#[test]
fn notify_choice_is_saved_with_the_other_clip_fields() {
    let (clip, steps) =
        advanced_plan(&saved_on(), CLIP_IMAGE_DEFAULT_MB as f64, 2).expect("换档要写");
    assert_eq!(clip.notify, ClipNotify::Off);
    let c = &steps[0].1["settings"]["clip"];
    assert_eq!(c["notify"], "off");
    assert_eq!(c["enabled"], true);
    assert_eq!(c["auto_write"], true);
    assert!(
        advanced_plan(&saved_on(), CLIP_IMAGE_DEFAULT_MB as f64, 0).is_none(),
        "同档同上限不写"
    );
}

/// 两个子开关即点即存：只改自己，总开关与其余字段原样；没接通道时退回已保存的值。
#[test]
fn sub_switches_save_alone_and_revert_when_unsendable() {
    let steps = clip_option_steps(&saved_on(), |c| c.text = false);
    let c = &steps[0].1["settings"]["clip"];
    assert_eq!(c["text"], false);
    assert!(c.get("files").is_none(), "文件互传仍是缺省（开），不写出");
    assert_eq!(c["enabled"], true);
    let steps = clip_option_steps(&saved_on(), |c| c.files = false);
    assert_eq!(steps[0].1["settings"]["clip"]["files"], false);

    let ui = SyncUi::new();
    ui.apply_form(&saved_on());
    *ui.saved.borrow_mut() = saved_on();
    ui.clip.text.set(false);
    ui.set_clip_text(false);
    assert!(ui.clip.text.get(), "发不出去，退回已保存的开");
    ui.clip.files.set(false);
    ui.set_clip_files(false);
    assert!(ui.clip.files.get());
    assert!(!ui.busy.get());
}

// ───────────────────────────── 高级选项 ─────────────────────────────

#[test]
fn advanced_plan_clamps_and_skips_unchanged() {
    let saved = saved_on();
    let (clip, steps) = advanced_plan(&saved, 500.0, 0).unwrap();
    assert_eq!(clip.image_max_mb, 200);
    assert_eq!(steps[0].1["settings"]["clip"]["image_max_mb"], 200);
    assert_eq!(steps[0].1["settings"]["clip"]["auto_write"], true);
    assert_eq!(advanced_plan(&saved, 0.0, 0).unwrap().0.image_max_mb, 1);
    assert!(advanced_plan(&saved, 50.2, 0).is_none(), "取整后没变不写");
    // 改回缺省值：写出时省略该项
    let mut big = saved.clone();
    big.clip.image_max_mb = 120;
    let (_, steps) = advanced_plan(&big, 50.0, 0).unwrap();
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
    let ui = joining("none");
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
    let ui = joining("none");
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

// ───────────────────────────── 状态行的版面 ─────────────────────────────

mod status_row_layout {
    use super::*;
    use crate::look::{DESC_STYLE, LookSignals, desc};
    use windui::core::{NodeId, Tree};
    use windui::geometry::Size;

    fn lay(el: Element) -> (Tree, NodeId) {
        let mut tree = Tree::new();
        // 外包一层列：行取自然高度，不被撑满整个画布
        let root = Element::col().width_match().child(el).build(&mut tree);
        tree.root = Some(root);
        tree.layout_root(Size::new(800, 600), &mut windui::text::NullTextEngine);
        (tree, root)
    }

    /// 摆出来的文字叶子（排除说明模式的 4px 占位条）的矩形。
    fn text_leaves(t: &Tree, id: NodeId, out: &mut Vec<windui::geometry::Rect>) {
        let Some(n) = t.get(id) else { return };
        if n.children.is_empty() {
            if n.bounds.w > 1 && n.bounds.h > 4 {
                out.push(t.abs_bounds(id));
            }
            return;
        }
        for c in n.children.clone() {
            text_leaves(t, c, out);
        }
    }

    /// 圈号与状态值同在一行：两种说明模式下，行里所有文字都落在同一条横带上（没有第二行），
    /// 圈号以自身宽度摆了出来（不被收进说明图标、不是铺满整列的说明行）。
    #[test]
    fn circle_stays_on_the_single_status_line_in_both_desc_modes() {
        let look = LookSignals::new(crate::look::DEFAULT);
        crate::widgets::init_look(look);
        // NullTextEngine 的宽度约定：字数 × 字号 × 0.6
        let circle_w = (10.0f32 * CIRCLE_FONT * 0.6).ceil() as i32;
        for mode in [desc::INLINE, desc::TOOLTIP] {
            look.0[DESC_STYLE].set(mode);
            let ui = SyncUi::new();
            ui.apply_clip_form(&saved_on());
            ui.apply_status(&status_in("free"));
            assert_eq!(ui.clip.circle.get(), "互通圈 ab12cd");
            let (t, r) = lay(status_row(&ui.clip));
            let mut leaves = Vec::new();
            text_leaves(&t, r, &mut leaves);
            let top = leaves.iter().map(|b| b.y).max().unwrap();
            let bottom = leaves.iter().map(|b| b.y + b.h).min().unwrap();
            assert!(top < bottom, "模式 {mode}：状态行多出了一行 {leaves:?}");
            assert!(
                leaves.iter().any(|b| b.w == circle_w),
                "模式 {mode}：圈号没有摆在行里 {leaves:?}"
            );
        }
    }
}

/// 子开关缺省开：旧设置（没有这两项）读成开；关掉才写出，读回来仍是关。
#[test]
fn sub_switches_read_default_on_and_write_only_when_off() {
    let f = Form::from_settings(&json!({"clip": {"enabled": true}}));
    assert!(f.clip.text && f.clip.files);
    assert!(f.to_settings()["clip"].get("text").is_none());
    let mut off = f.clone();
    off.clip.text = false;
    off.clip.files = false;
    let back = Form::from_settings(&off.to_settings());
    assert!(!back.clip.text && !back.clip.files);
}

// ───────────────────────────── 附近设备的状态说明 ─────────────────────────────

fn caps(text: bool, files: bool, compat: bool) -> PeerCaps {
    PeerCaps {
        text,
        files,
        compat,
    }
}

#[test]
fn peers_without_caps_fields_default_to_all_on_and_compatible() {
    let v = parse_peers(&json!({ "peers": [{ "dev": "d" }] }));
    assert_eq!(v.peers[0].caps, caps(true, true, true));
    assert_eq!(v.peers[0].key, "d");
    let v = parse_peers(
        &json!({ "peers": [{ "dev": "d", "key": "k", "text": false, "files": false, "compat": false }] }),
    );
    assert_eq!(v.peers[0].caps, caps(false, false, false));
    assert_eq!(v.peers[0].key, "k");
}

#[test]
fn peer_detail_appends_what_is_off() {
    assert_eq!(peer_detail("d", "d", caps(true, true, true)), "在线");
    assert_eq!(peer_detail("d", "书房", caps(true, true, true)), "设备号 d");
    assert_eq!(
        peer_detail("d", "d", caps(false, true, true)),
        "在线 · 未开同步剪贴板"
    );
    assert_eq!(
        peer_detail("d", "书房", caps(true, false, true)),
        "设备号 d · 未开文件互传"
    );
    assert_eq!(
        peer_detail("d", "d", caps(false, false, true)),
        "在线 · 未开同步剪贴板与文件互传"
    );
}

#[test]
fn incompatible_peer_shows_only_upgrade_hint() {
    for (t, f) in [(true, true), (false, false), (true, false)] {
        assert_eq!(
            peer_detail("d", "书房", caps(t, f, false)),
            "版本不兼容，请升级清风输入法"
        );
    }
}

// ───────────────────────────── 拨开关不闪 ─────────────────────────────
// `Signal::set` 不判等、同值也让版本加一，依赖它的行会重排。互联卡上这些信号只在值变了才写。

/// 互联卡上各信号的版本号。
fn clip_versions(ui: &SyncUi) -> Vec<u64> {
    let c = &ui.clip;
    vec![
        c.enabled.version(),
        c.auto_write.version(),
        c.images.version(),
        c.text.version(),
        c.files.version(),
        c.status.version(),
        c.note.version(),
        c.key_state.version(),
        c.circle.version(),
        c.pair_desc.version(),
        c.pair_note.version(),
        c.hub_tip.version(),
        c.peers.version(),
        c.pairing.version(),
        ui.key_circle.version(),
    ]
}

/// 已保存、附近有设备且在配对中的界面。
fn settled() -> SyncUi {
    let ui = SyncUi::new();
    ui.apply_form(&saved_on());
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    ui
}

#[test]
fn reapplying_saved_form_does_not_touch_clip_signals() {
    let ui = settled();
    let before = clip_versions(&ui);
    ui.apply_clip_form(&saved_on());
    ui.apply_form(&saved_on());
    assert_eq!(clip_versions(&ui), before);
}

#[test]
fn same_peers_reply_does_not_touch_clip_signals() {
    let ui = settled();
    let before = clip_versions(&ui);
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert_eq!(clip_versions(&ui), before);
    assert_eq!(ui.clip.peers.get().len(), 1);
}

#[test]
fn sub_switch_receipt_keeps_peers_and_pairing_untouched() {
    for files in [false, true] {
        let ui = settled();
        let (peers, pairing) = (ui.clip.peers.version(), ui.clip.pairing.version());
        let saved = ui.saved.borrow().clone();
        let mut c = saved.clip.clone();
        if files {
            c.files = !c.files;
        } else {
            c.text = !c.text;
        }
        ui.clip.sent.set(Some(c));
        ui.on_clip_command("clip", true);
        assert_eq!(ui.clip.peers.version(), peers, "files={files}");
        assert_eq!(ui.clip.pairing.version(), pairing, "files={files}");
        assert_eq!(ui.clip.peers.get().len(), 1, "附近设备不先空再回");
    }
}

// ───────────────────────────── 忙时不变灰、处理函数自己挡 ─────────────────────────────

#[test]
fn hub_controls_do_not_depend_on_busy() {
    // 这几个判定函数不收 busy：命令在途时互联卡的控件不变灰，也就不闪
    assert!(hub_switch_enabled(true) && !hub_switch_enabled(false));
    assert!(pair_buttons(KeyState::Locked).add && !pair_buttons(KeyState::Locked).join);
    assert!(pair_buttons(KeyState::Circle).add && pair_buttons(KeyState::Circle).join);
}

/// 接了通道（只记录、不真发）的界面。
fn wired_ui() -> SyncUi {
    super::super::SENT.with(|s| *s.borrow_mut() = Some(Vec::new()));
    let ui = SyncUi::new();
    ui.apply_form(&saved_on());
    *ui.saved.borrow_mut() = saved_on();
    ui
}

fn sent_ops() -> Vec<String> {
    super::super::SENT.with(|s| {
        s.borrow()
            .iter()
            .flatten()
            .map(|(op, _)| op.clone())
            .collect()
    })
}

/// 忙时拨开关：不发命令、开关回到已保存的值、给一句提示；不忙时同样的拨动会发。
#[test]
fn switches_bounce_back_and_send_nothing_while_busy() {
    let ui = wired_ui();
    ui.clip.text.set(false);
    ui.set_clip_text(false);
    assert_eq!(sent_ops(), ["clip"], "不忙时会发（对照）");

    for round in 0..2 {
        super::super::SENT.with(|s| *s.borrow_mut() = Some(Vec::new()));
        ui.busy.set(true);
        *ui.clip.toast.borrow_mut() = None;
        ui.clip.text.set(false);
        ui.set_clip_text(false);
        assert!(ui.clip.text.get(), "{round}：文本开关回弹");
        ui.clip.files.set(false);
        ui.set_clip_files(false);
        assert!(ui.clip.files.get(), "{round}：文件开关回弹");
        ui.clip.auto_write.set(false);
        ui.set_clip_auto_write(false);
        assert!(ui.clip.auto_write.get());
        ui.clip.images.set(true);
        ui.set_clip_images(true);
        assert!(!ui.clip.images.get());
        ui.clip.enabled.set(false);
        ui.set_clip_switch(false);
        assert!(ui.clip.enabled.get(), "总开关回弹");
        ui.open_pair_host();
        assert!(!ui.clip.host_dialog.get(), "忙时不开发码框");
        assert!(sent_ops().is_empty(), "忙时什么都不发");
        assert!(ui.clip.toast.borrow().is_some(), "被挡下要有一句提示");
        ui.busy.set(false);
    }
}

// ───────────────────────────── 附近设备行摘要与对话框 ─────────────────────────────

#[test]
fn peers_summary_counts_online_and_old_versions() {
    let ok = ("a".to_string(), "A".to_string(), PeerCaps::default());
    let old = (
        "b".to_string(),
        "B".to_string(),
        PeerCaps {
            compat: false,
            ..PeerCaps::default()
        },
    );
    assert_eq!(peers_summary(&[]), "没有附近设备");
    assert_eq!(peers_summary(&[ok.clone(), ok.clone()]), "2 台在线");
    assert_eq!(peers_summary(&[ok, old]), "2 台在线，1 台需升级");
}

#[test]
fn peers_line_follows_poll_and_dialog_opens() {
    let ui = SyncUi::new();
    assert_eq!(ui.clip.peers_line.get(), "没有附近设备");
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert_eq!(ui.clip.peers_line.get(), "1 台在线");
    let v = ui.clip.peers_line.version();
    ui.on_clip_peers(0, Ok(reply(Value::Null)));
    assert_eq!(ui.clip.peers_line.version(), v, "同值不重写，免得闪");
    assert!(!ui.clip.peers_dialog.get());
    ui.open_peers_dialog();
    assert!(ui.clip.peers_dialog.get());
}
