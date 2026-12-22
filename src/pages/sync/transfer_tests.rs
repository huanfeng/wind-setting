use super::*;
use chrono::{Datelike, NaiveDate};
use serde_json::json;
use wind_sync_ipc::{Direction, TransferState};

fn live(id: &str, state: TransferState, dir: Direction) -> Live {
    Live {
        id: id.into(),
        name: "说明.pdf".into(),
        size: 10 * 1024 * 1024,
        peer: "书房台式机".into(),
        dir,
        state,
        reason: None,
        done: 0,
        expires_at_ms: None,
        risky: false,
    }
}

fn record(id: &str, ts_ms: u64, state: TransferState) -> Record {
    Record {
        id: id.into(),
        dir: Direction::In,
        peer: "手机".into(),
        name: format!("{id}.zip"),
        size: 2048,
        ts_ms,
        state,
        path: String::new(),
    }
}

fn row_of(l: &Live) -> Row {
    merge_rows(&[], std::slice::from_ref(l)).remove(0)
}

const NOW: u64 = 1_800_000_000_000;

// ───────────────────────────── 解析 ─────────────────────────────

#[test]
fn live_list_comes_from_status_transfers_and_absent_means_unsupported() {
    let st = json!({ "phase": "idle", "transfers": [
        { "id": "a-1", "name": "a.exe", "size": 1024, "peer": "手机", "dir": "in",
          "state": "pending", "done": 0, "expires_at_ms": NOW + 60_000, "risky": true },
        { "id": "b-2", "name": "b.zip", "size": 4096, "peer": "笔记本", "dir": "out",
          "state": "failed", "reason": "对方未响应", "done": 0 },
        // 认不出的条目跳过，不连累整份
        { "id": "c-3", "state": "weird" }
    ]});
    let v = parse_live(&st).expect("有 transfers 字段");
    assert_eq!(v.len(), 2);
    assert!(v[0].risky && v[0].expires_at_ms == Some(NOW + 60_000));
    assert_eq!(v[1].reason.as_deref(), Some("对方未响应"));
    assert!(!v[1].risky, "缺省不是可执行类");
    assert!(
        parse_live(&json!({ "phase": "idle" })).is_none(),
        "没有字段 = 服务没开这功能"
    );
}

#[test]
fn records_parse_from_transfer_list_and_skip_broken_rows() {
    let v = json!([
        { "id": "r1", "dir": "out", "peer": "手机", "name": "x.txt", "size": 3, "ts": 5,
          "state": "done", "path": "" },
        { "id": "r2" }
    ]);
    let r = parse_records(&v);
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].ts_ms, r[0].dir), (5, Direction::Out));
    assert!(parse_records(&json!({})).is_empty());
}

#[test]
fn send_peers_carry_instance_key_and_fall_back_to_device() {
    let v = json!({ "peers": [{ "dev": "desk-1", "key": "k-1" }, { "dev": "phone-2" }, { "key": "x" }] });
    assert_eq!(
        parse_send_peers(&v),
        vec![
            ("k-1".to_string(), "desk-1".to_string(), PeerCaps::default()),
            (
                "phone-2".to_string(),
                "phone-2".to_string(),
                PeerCaps::default()
            )
        ]
    );
}

// ───────────────────────────── 列表与排序 ─────────────────────────────

/// 新的在前；进行中但记录里还没有的（只在服务的实时列表里）排最前；实时状态盖过记录。
#[test]
fn rows_are_newest_first_and_live_overrides_records() {
    let records = vec![
        record("old", 1_000, TransferState::Done),
        record("mid", 2_000, TransferState::Active),
        record("new", 3_000, TransferState::Done),
    ];
    let mut m = live("mid", TransferState::Done, Direction::In);
    m.done = m.size;
    let fresh = live("fresh", TransferState::Pending, Direction::In);
    let rows = merge_rows(&records, &[fresh, m]);
    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["fresh", "new", "mid", "old"]);
    assert_eq!(rows[2].state, TransferState::Done, "实时状态为准");
    assert_eq!(rows[2].ts_ms, Some(2_000), "时间仍取记录的");
    assert_eq!(rows[2].name, "说明.pdf", "名字以实时为准");
    assert_eq!(rows[0].ts_ms, None);
}

#[test]
fn live_only_rows_keep_service_order() {
    let a = live("a", TransferState::Active, Direction::Out);
    let b = live("b", TransferState::Pending, Direction::In);
    let ids: Vec<_> = merge_rows(&[], &[a, b]).into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["a", "b"]);
}

// ───────────────────────────── 文案 ─────────────────────────────

#[test]
fn size_and_remaining_time_text() {
    assert_eq!(size_text(512), "512 B");
    assert_eq!(size_text(10 * 1024 * 1024), "10.0 MB");
    assert_eq!(
        remaining_text(NOW + 299_400, NOW),
        "5:00",
        "不足一秒按一秒算"
    );
    assert_eq!(remaining_text(NOW + 61_000, NOW), "1:01");
    assert_eq!(remaining_text(NOW, NOW), "已过期");
    assert_eq!(remaining_text(NOW - 5, NOW), "已过期");
}

#[test]
fn time_text_is_short_for_today_and_dated_otherwise() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
    let at = |d: u32, h: u32, m: u32| today.with_day(d).unwrap().and_hms_opt(h, m, 0).unwrap();
    assert_eq!(time_text(at(6, 9, 5), today), "09:05");
    assert_eq!(time_text(at(1, 23, 59), today), "12月1日 23:59");
    let last_year = NaiveDate::from_ymd_opt(2025, 3, 2)
        .unwrap()
        .and_hms_opt(8, 0, 0)
        .unwrap();
    assert_eq!(time_text(last_year, today), "2025-03-02");
}

#[test]
fn state_text_per_state_and_direction() {
    let s = |st, dir| state_text(&row_of(&live("x", st, dir)), NOW);
    assert_eq!(s(TransferState::Pending, Direction::Out), "等待对方确认");
    assert_eq!(s(TransferState::Done, Direction::In), "已接收");
    assert_eq!(s(TransferState::Done, Direction::Out), "已发送");
    assert_eq!(s(TransferState::Rejected, Direction::In), "已拒绝");
    assert_eq!(s(TransferState::Cancelled, Direction::In), "已取消");
    assert_eq!(s(TransferState::Failed, Direction::In), "失败");

    let mut p = live("p", TransferState::Pending, Direction::In);
    p.expires_at_ms = Some(NOW + 1);
    assert_eq!(state_text(&row_of(&p), NOW), "待确认");
    p.expires_at_ms = Some(NOW);
    assert_eq!(state_text(&row_of(&p), NOW), "已过期", "到点就不再算待确认");

    let mut a = live("a", TransferState::Active, Direction::In);
    a.done = a.size * 37 / 100;
    assert_eq!(state_text(&row_of(&a), NOW), "传输中 37%");

    let mut f = live("f", TransferState::Failed, Direction::Out);
    f.reason = Some("对方磁盘空间不足".into());
    assert_eq!(state_text(&row_of(&f), NOW), "失败：对方磁盘空间不足");
    let mut r = live("r", TransferState::Rejected, Direction::Out);
    r.reason = Some("对方未响应".into());
    assert_eq!(
        state_text(&row_of(&r), NOW),
        "对方未响应",
        "原因比通用文案具体"
    );
}

#[test]
fn row_actions_follow_state_and_direction() {
    let acts = |l: &Live| row_actions(&row_of(l), NOW);
    let mut p = live("p", TransferState::Pending, Direction::In);
    p.expires_at_ms = Some(NOW + 1000);
    assert_eq!(
        acts(&p),
        RowActions {
            accept: true,
            reject: true,
            cancel: false
        }
    );
    p.expires_at_ms = Some(NOW - 1);
    assert_eq!(acts(&p), RowActions::default(), "过期的不给接受");
    let o = live("o", TransferState::Pending, Direction::Out);
    assert_eq!(
        acts(&o),
        RowActions {
            cancel: true,
            ..Default::default()
        }
    );
    let a = live("a", TransferState::Active, Direction::In);
    assert_eq!(
        acts(&a),
        RowActions {
            cancel: true,
            ..Default::default()
        }
    );
    let d = live("d", TransferState::Done, Direction::In);
    assert_eq!(acts(&d), RowActions::default());
}

#[test]
fn progress_is_clamped_and_zero_size_safe() {
    assert_eq!(progress(0, 0), 0.0);
    assert_eq!(progress(50, 100), 0.5);
    assert_eq!(progress(200, 100), 1.0);
}

// ───────────────────────────── 清理记录 ─────────────────────────────

#[test]
fn clear_text_reports_removed_count() {
    assert_eq!(clear_done_text(&json!({ "removed": 3 })), "已清理 3 条记录");
    assert_eq!(
        clear_done_text(&json!({ "removed": 0 })),
        "没有可清理的记录"
    );
    assert_eq!(clear_done_text(&json!({})), "没有可清理的记录");
}

/// 服务的实时列表不随记录一起清：清理时已结束的不再显示，待确认与进行中的照旧。
#[test]
fn cleared_ended_items_stay_hidden_but_live_ones_show() {
    let done = live("d", TransferState::Done, Direction::In);
    let act = live("a", TransferState::Active, Direction::In);
    let pend = live("p", TransferState::Pending, Direction::In);
    let all = vec![done, act, pend];
    let cleared = ended_ids(&all);
    assert_eq!(cleared.len(), 1);
    let ids: Vec<_> = visible_live(&all, &cleared)
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert_eq!(ids, ["a", "p"]);
    // 同 id 又进行起来（不会发生，但别吞掉进行中的）
    let mut again = live("d", TransferState::Active, Direction::In);
    again.done = 1;
    assert_eq!(visible_live(&[again], &cleared).len(), 1);
}

#[cfg(feature = "any-file")]
#[test]
fn clear_result_hides_ended_and_keeps_error_in_dialog() {
    // 清理成功会重取记录，它按 WIND_RPC_MOCK 判断走不走假数据：与打开 mock 的测试互斥
    let _env = crate::rpc::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "transfers": [
        { "id": "d", "name": "d.bin", "size": 1, "peer": "p", "dir": "in", "state": "done", "done": 1 },
        { "id": "a", "name": "a.bin", "size": 1, "peer": "p", "dir": "in", "state": "active", "done": 0 }
    ]}));
    assert_eq!(ui.xfer.rows.get().len(), 2);
    *ui.xfer.pending_clear.borrow_mut() = ended_ids(&ui.xfer.live.get());
    assert_eq!(ui.on_clear_result(&Err("同步进程未运行".into())), None);
    assert_eq!(ui.xfer.clear_err.get(), "清理失败：同步进程未运行");
    assert_eq!(ui.xfer.rows.get().len(), 2, "失败不动列表");
    *ui.xfer.pending_clear.borrow_mut() = ended_ids(&ui.xfer.live.get());
    assert_eq!(
        ui.on_clear_result(&Ok(json!({ "removed": 5 }))).as_deref(),
        Some("已清理 5 条记录")
    );
    let ids: Vec<_> = ui.xfer.rows.get().into_iter().map(|r| r.id).collect();
    assert_eq!(ids, ["a"]);
}

// ───────────────────────────── 小窗 ─────────────────────────────

fn link_ok() -> LinkView {
    LinkView {
        seen: true,
        err: String::new(),
        supported: true,
    }
}

#[test]
fn window_shows_pending_with_countdown_and_risky_flag() {
    let mut p = live("p", TransferState::Pending, Direction::In);
    p.expires_at_ms = Some(NOW + 90_000);
    p.risky = true;
    let v = window_view(&link_ok(), Some(&p), NOW, false, "");
    assert_eq!(v.kind, WinKind::Pending);
    assert_eq!(v.from, "书房台式机");
    assert_eq!(v.name, "说明.pdf");
    assert_eq!(v.size, "10.0 MB");
    assert_eq!(v.left, "剩余有效时间 1:30");
    assert!(v.risky);
    assert!(v.accept_enabled());
    let busy = window_view(&link_ok(), Some(&p), NOW, true, "");
    assert!(!busy.accept_enabled(), "命令在途时不能再点");
}

/// 已过期 / 已处理 / 找不到：显示状态而不是接受按钮。
#[test]
fn window_without_actionable_request_shows_status_only() {
    let mut p = live("p", TransferState::Pending, Direction::In);
    p.expires_at_ms = Some(NOW - 1);
    let v = window_view(&link_ok(), Some(&p), NOW, false, "");
    assert_eq!((v.kind, v.status.as_str()), (WinKind::Ended, "已过期"));
    assert!(!v.accept_enabled());

    let v = window_view(&link_ok(), None, NOW, false, "");
    assert_eq!((v.kind, v.status.as_str()), (WinKind::Gone, GONE_TEXT));
    assert_eq!(GONE_TEXT, "已处理或已过期");

    let r = live("r", TransferState::Rejected, Direction::In);
    let v = window_view(&link_ok(), Some(&r), NOW, false, "");
    assert_eq!((v.kind, v.status.as_str()), (WinKind::Ended, "已拒绝"));
}

#[test]
fn window_tracks_progress_and_completion() {
    let mut a = live("a", TransferState::Active, Direction::In);
    a.done = a.size / 4;
    let v = window_view(&link_ok(), Some(&a), NOW, false, "");
    assert_eq!(v.kind, WinKind::Active);
    assert_eq!(v.frac, 0.25);
    assert_eq!(v.status, "传输中 25%");

    let d = live("d", TransferState::Done, Direction::In);
    let v = window_view(&link_ok(), Some(&d), NOW, false, "");
    assert_eq!((v.kind, v.status.as_str()), (WinKind::Done, "已接收"));
    assert!(v.dir_in, "收到的才给「打开所在文件夹」");
}

/// 服务不通、还没读到、服务没开这个功能：给说明，不崩、不给按钮。
#[test]
fn window_degrades_when_service_is_unavailable() {
    let p = live("p", TransferState::Pending, Direction::In);
    let err = LinkView {
        err: "连接被拒绝".into(),
        ..link_ok()
    };
    let v = window_view(&err, Some(&p), NOW, false, "");
    assert_eq!(v.kind, WinKind::Unavailable);
    assert!(v.status.contains("连接被拒绝"), "{}", v.status);
    assert!(!v.accept_enabled());

    let loading = LinkView {
        seen: false,
        ..link_ok()
    };
    assert_eq!(
        window_view(&loading, None, NOW, false, "").kind,
        WinKind::Loading
    );
    let off = LinkView {
        supported: false,
        ..link_ok()
    };
    let v = window_view(&off, None, NOW, false, "");
    assert_eq!(v.kind, WinKind::Unavailable);
    assert_eq!(v.status, UNSUPPORTED_TEXT);
}

#[test]
fn window_shows_last_command_error() {
    let mut p = live("p", TransferState::Pending, Direction::In);
    p.expires_at_ms = Some(NOW + 1000);
    let v = window_view(
        &link_ok(),
        Some(&p),
        NOW,
        false,
        "已有文件在传输，请稍后再接受",
    );
    assert_eq!(v.note, "已有文件在传输，请稍后再接受");
    assert!(v.accept_enabled(), "失败后可以再点");
}

// ───────────────────────────── 设置 ─────────────────────────────

#[test]
fn file_limits_clamp_to_1_through_2048() {
    assert_eq!(clamp_file_mb(0.0, 20), 1);
    assert_eq!(clamp_file_mb(5000.0, 20), 2048);
    assert_eq!(clamp_file_mb(30.4, 20), 30);
    assert_eq!(clamp_file_mb(f64::NAN, 20), 20);
}

#[test]
fn receive_dir_uses_configured_absolute_path_else_default() {
    let def = Some(std::path::PathBuf::from("/home/me/Downloads/清风接收"));
    let abs = if cfg!(windows) {
        "D:\\收件"
    } else {
        "/data/收件"
    };
    assert_eq!(
        effective_recv_dir(&format!("  {abs} "), def.clone()),
        Some(std::path::PathBuf::from(abs))
    );
    assert_eq!(effective_recv_dir("", def.clone()), def);
    assert_eq!(
        effective_recv_dir("相对/路径", def.clone()),
        def,
        "相对路径同引擎一样不认"
    );
}

fn saved_clip() -> Form {
    Form {
        clip: ClipForm {
            enabled: true,
            recv_dir: "/data/收件".into(),
            auto_accept_mb: 50,
            ..ClipForm::default()
        },
        ..Form::default()
    }
}

#[test]
fn receive_settings_plan_writes_changes_and_skips_unchanged() {
    let saved = saved_clip();
    assert!(
        recv_plan(&saved, " /data/收件 ", 50.0, 2048.0).is_none(),
        "没变不写"
    );
    let (clip, steps) = recv_plan(&saved, "", 100.0, 9999.0).expect("改了要写");
    assert_eq!(
        (
            clip.recv_dir.as_str(),
            clip.auto_accept_mb,
            clip.file_max_mb
        ),
        ("", 100, 2048)
    );
    let c = &steps[0].1["settings"]["clip"];
    assert!(c.get("recv_dir").is_none(), "空 = 默认，不写出");
    assert_eq!(c["auto_accept_mb"], 100);
    assert!(c.get("file_max_mb").is_none(), "默认值不写出");
    assert_eq!(c["enabled"], true, "其余剪贴板设置原样");
}

/// 设置端写设置是整份覆盖：接收目录与两个上限必须原样带回去，不然改别的剪贴板选项会把它们冲掉。
#[test]
fn clip_settings_keep_receive_fields_through_round_trip() {
    let f = Form::from_settings(&json!({ "clip": {
        "enabled": true, "recv_dir": "/data/收件", "auto_accept_mb": 0, "file_max_mb": 4096
    }}));
    assert_eq!(f.clip.recv_dir, "/data/收件");
    assert_eq!(
        (f.clip.auto_accept_mb, f.clip.file_max_mb),
        (1, 2048),
        "越界夹住"
    );
    let d = Form::from_settings(&json!({ "clip": { "enabled": true } }));
    assert_eq!(
        (d.clip.auto_accept_mb, d.clip.file_max_mb),
        (20, 2048),
        "缺省同 core"
    );
    let steps = clip_option_steps(&f, |c| c.auto_write = true);
    let c = &steps[0].1["settings"]["clip"];
    assert_eq!(c["recv_dir"], "/data/收件");
    assert_eq!(c["auto_accept_mb"], 1);
    assert!(c.get("file_max_mb").is_none(), "默认值不写出");
    assert_eq!(c["auto_write"], true);
}

// ───────────────────────────── 界面状态 ─────────────────────────────

#[cfg(feature = "any-file")]
#[test]
fn status_transfers_land_in_live_list_and_errors_mark_link() {
    let ui = SyncUi::new();
    assert!(!ui.xfer.link().seen);
    ui.apply_status(&json!({ "transfers": [
        { "id": "a-1", "name": "a.bin", "size": 1, "peer": "p", "dir": "in", "state": "active", "done": 0 }
    ]}));
    assert!(ui.xfer.link().seen && ui.xfer.link().supported);
    assert_eq!(
        ui.xfer.find("a-1").map(|l| l.state),
        Some(TransferState::Active)
    );
    assert!(ui.xfer.find("zz").is_none());
    ui.xfer.on_status_error("连接被拒绝");
    assert_eq!(ui.xfer.link().err, "连接被拒绝");
    ui.apply_status(&json!({ "phase": "idle" }));
    assert!(ui.xfer.link().err.is_empty(), "再读到状态就清掉错误");
    assert!(!ui.xfer.link().supported, "服务没给列表");
}

/// 开关关着：状态里即便有列表也不理（与以前完全一样）。
#[cfg(not(feature = "any-file"))]
#[test]
fn status_transfers_are_ignored_without_feature() {
    let ui = SyncUi::new();
    ui.apply_status(&json!({ "transfers": [
        { "id": "a-1", "name": "a.bin", "size": 1, "peer": "p", "dir": "in", "state": "active", "done": 0 }
    ]}));
    assert!(!ui.xfer.link().seen);
    assert!(ui.xfer.find("a-1").is_none());
}

#[cfg(feature = "any-file")]
#[test]
fn command_result_clears_busy_and_keeps_error_note() {
    let ui = SyncUi::new();
    ui.xfer.mark_busy("a-1", true);
    assert!(ui.xfer.is_busy("a-1"));
    ui.on_transfer_reply("a-1", &Err("已过期".into()));
    assert!(!ui.xfer.is_busy("a-1"));
    assert_eq!(ui.xfer.note("a-1"), "已过期");
    ui.xfer.mark_busy("a-1", true);
    ui.on_transfer_reply("a-1", &Ok(json!({ "ok": true })));
    assert_eq!(ui.xfer.note("a-1"), "", "成功即清");
}

fn caps(text: bool, files: bool, compat: bool) -> PeerCaps {
    PeerCaps {
        text,
        files,
        compat,
    }
}

#[test]
fn send_peers_parse_caps_and_default_when_absent() {
    let v = json!({ "peers": [
        { "dev": "a", "text": false, "files": false, "compat": false },
        { "dev": "b", "files": false },
        { "dev": "c" }
    ] });
    let p = parse_send_peers(&v);
    assert_eq!(p[0].2, caps(false, false, false));
    assert_eq!(p[1].2, caps(true, false, true));
    assert_eq!(p[2].2, caps(true, true, true), "旧回复缺字段按都开着、兼容");
}

#[test]
fn send_selectability_and_marks() {
    assert!(can_send_to(caps(true, true, true)));
    assert!(
        can_send_to(caps(false, true, true)),
        "没开同步剪贴板不影响发文件"
    );
    assert!(!can_send_to(caps(true, false, true)));
    assert!(!can_send_to(caps(true, true, false)));
    assert_eq!(send_peer_mark(caps(true, true, true)), None);
    assert_eq!(
        send_peer_mark(caps(true, false, true)),
        Some("未开文件互传")
    );
    assert_eq!(send_peer_mark(caps(false, false, false)), Some("需升级"));
}

#[test]
fn send_none_hint_explains_why_nobody_is_selectable() {
    let ok = caps(true, true, true);
    let off = caps(true, false, true);
    let old = caps(false, false, false);
    assert_eq!(send_none_hint(&[]), None, "没设备另有提示");
    assert_eq!(send_none_hint(&[off, ok]), None);
    assert_eq!(
        send_none_hint(&[off, off]),
        Some("附近的设备都没有开启文件互传")
    );
    assert_eq!(send_none_hint(&[old]), Some("附近的设备版本需要升级"));
    assert_eq!(
        send_none_hint(&[off, old]),
        Some("附近的设备没有开启文件互传，或版本需要升级")
    );
    assert_eq!(first_sendable(&[off, old, ok, ok]), 2);
    assert_eq!(first_sendable(&[off]), usize::MAX);
}

#[test]
fn explicit_failure_reasons_are_shown_verbatim() {
    for r in [
        "对方未开启文件互传",
        "对方未开启同步剪贴板",
        "对方版本不兼容，请升级清风输入法",
        "对方版本不支持，请升级清风输入法",
        "文件互传已关闭",
    ] {
        assert_eq!(fail_text("发送失败", r), r);
    }
    assert_eq!(fail_text("发送失败", "超时"), "发送失败：超时");
}

fn peer(key: &str, files: bool) -> (String, String, PeerCaps) {
    (key.into(), key.into(), caps(true, files, true))
}

#[test]
fn refresh_keeps_selected_peer_following_its_new_index() {
    let peers = vec![peer("a", true), peer("b", true), peer("c", true)];
    assert_eq!(refreshed_pick(Some("c"), &peers), 2);
    let moved = vec![peer("c", true), peer("a", true)];
    assert_eq!(refreshed_pick(Some("c"), &moved), 0);
}

#[test]
fn refresh_clears_selection_when_peer_gone_or_unsendable() {
    let gone = vec![peer("a", true), peer("b", true)];
    assert_eq!(refreshed_pick(Some("c"), &gone), usize::MAX);
    let off = vec![peer("a", true), peer("c", false)];
    assert_eq!(refreshed_pick(Some("c"), &off), usize::MAX);
    assert_eq!(refreshed_pick(Some("c"), &[]), usize::MAX);
}

#[test]
fn refresh_without_prior_selection_picks_first_sendable() {
    let peers = vec![peer("a", false), peer("b", true)];
    assert_eq!(refreshed_pick(None, &peers), 1);
    assert_eq!(refreshed_pick(None, &[peer("a", false)]), usize::MAX);
}

#[test]
fn files_block_hides_with_hub_switch_and_collapses_with_own_switch() {
    assert_eq!(
        block_vis(false, true),
        BlockVis {
            head: false,
            body: false
        }
    );
    assert_eq!(
        block_vis(false, false),
        BlockVis {
            head: false,
            body: false
        }
    );
    assert_eq!(
        block_vis(true, false),
        BlockVis {
            head: true,
            body: false
        }
    );
    assert_eq!(
        block_vis(true, true),
        BlockVis {
            head: true,
            body: true
        }
    );
}

#[test]
fn records_summary_shows_count_and_latest() {
    assert_eq!(records_summary(&[], NOW), "还没有传输记录");
    let rows = merge_rows(
        &[
            record("old", NOW - 5000, TransferState::Rejected),
            record("new", NOW - 1000, TransferState::Done),
        ],
        &[],
    );
    assert_eq!(
        records_summary(&rows, NOW),
        "共 2 条 · 最近：new.zip 已接收"
    );
}

#[test]
fn records_list_notes_truncation_only_when_over_the_cap() {
    assert_eq!(list_more_text(LIST_MAX), None);
    assert_eq!(
        list_more_text(LIST_MAX + 1).as_deref(),
        Some("仅显示最近 100 条")
    );
}

#[test]
fn phone_foreground_hint_stays_one_short_line() {
    assert!(PHONE_FOREGROUND_HINT.chars().count() <= 25);
    assert!(!PHONE_FOREGROUND_HINT.contains('\n'));
}

// ───────────────────────────── 再次发送 / 记录框尺寸 ─────────────────────────────

fn out_row(state: TransferState, path: &str) -> Row {
    let mut r = row_of(&live("o-1", state, Direction::Out));
    r.path = path.into();
    r
}

#[test]
fn resend_only_for_ended_outgoing_rows_with_source_path() {
    for s in [
        TransferState::Done,
        TransferState::Failed,
        TransferState::Rejected,
        TransferState::Cancelled,
    ] {
        assert_eq!(
            resend_state(&out_row(s, "/a/b.pdf"), true),
            Resend::Ready,
            "{s:?}"
        );
    }
    for s in [TransferState::Pending, TransferState::Active] {
        assert_eq!(
            resend_state(&out_row(s, "/a/b.pdf"), true),
            Resend::Hidden,
            "{s:?}"
        );
    }
    assert_eq!(
        resend_state(&out_row(TransferState::Done, ""), true),
        Resend::Hidden,
        "没记源路径（文字、图片）不显示"
    );
    let mut recv = out_row(TransferState::Done, "/a/b.pdf");
    recv.dir = Direction::In;
    assert_eq!(
        resend_state(&recv, true),
        Resend::Hidden,
        "接收的路径是落盘路径，不是源文件"
    );
}

#[test]
fn resend_is_greyed_when_source_file_is_gone() {
    assert_eq!(
        resend_state(&out_row(TransferState::Failed, "/a/b.pdf"), false),
        Resend::Gone
    );
}

#[test]
fn records_dialog_has_fixed_size() {
    assert_eq!((RECORDS_W, LIST_HEIGHT), (600, 360));
}

fn ps(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn limit_paths_dedups_keeps_order() {
    let (out, over) = limit_paths(ps(&["/a", "/b", "/a", "", "/c"]));
    assert_eq!(out, ps(&["/a", "/b", "/c"]));
    assert!(!over);
}

#[test]
fn limit_paths_truncates_at_max() {
    let many: Vec<String> = (0..MAX_SEND_FILES + 3).map(|i| format!("/f{i}")).collect();
    let (out, over) = limit_paths(many);
    assert_eq!(out.len(), MAX_SEND_FILES);
    assert!(over);
}

#[test]
fn limit_paths_exactly_max_is_not_over() {
    let many: Vec<String> = (0..MAX_SEND_FILES).map(|i| format!("/f{i}")).collect();
    assert!(!limit_paths(many).1);
}

#[test]
fn send_files_text_by_count() {
    assert_eq!(send_files_text(&[]), "未选择");
    assert_eq!(send_files_text(&ps(&["/x/a.pdf"])), "/x/a.pdf");
    assert_eq!(
        send_files_text(&ps(&["/x/a.pdf", "/y/b.zip"])),
        "已选 2 个文件：a.pdf、b.zip"
    );
    assert_eq!(
        send_files_text(&ps(&["/x/a.pdf", "/y/b.zip", "/z/c"])),
        "已选 3 个文件：a.pdf、b.zip 等"
    );
}

#[test]
fn send_all_all_ok() {
    let o = send_all(&ps(&["/a", "/b"]), |_| Ok(()));
    assert_eq!((o.ok, o.left.len(), o.fatal), (2, 0, false));
    assert_eq!(send_outcome_text(2, &o), None);
}

#[test]
fn send_all_keeps_failed_and_continues() {
    let mut calls = 0;
    let o = send_all(&ps(&["/a", "/b", "/c"]), |p| {
        calls += 1;
        if p == "/b" {
            Err("超时".into())
        } else {
            Ok(())
        }
    });
    assert_eq!(calls, 3);
    assert_eq!(o.ok, 2);
    assert_eq!(o.left, ps(&["/b"]));
    assert_eq!(
        send_outcome_text(3, &o).as_deref(),
        Some("2 个成功，1 个失败：超时")
    );
}

#[test]
fn send_all_device_level_error_stops_early() {
    let mut calls = 0;
    let o = send_all(&ps(&["/a", "/b", "/c"]), |_| {
        calls += 1;
        Err("对方未开启文件互传".into())
    });
    assert_eq!(calls, 1);
    assert!(o.fatal);
    assert_eq!(o.left, ps(&["/a", "/b", "/c"]));
    assert_eq!(
        send_outcome_text(3, &o).as_deref(),
        Some("对方未开启文件互传")
    );
}

#[test]
fn send_outcome_text_single_file_keeps_prefix() {
    let o = send_all(&ps(&["/a"]), |_| Err("超时".into()));
    assert_eq!(send_outcome_text(1, &o).as_deref(), Some("发送失败：超时"));
}
