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
            ("k-1".to_string(), "desk-1".to_string()),
            ("phone-2".to_string(), "phone-2".to_string())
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
