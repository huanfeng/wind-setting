//! 同步页的「传输」卡与互传确认小窗共用的状态（设计见 WindInput `docs/design/sync-transfer.md` §4、§6）。
//!
//! 只在 [`ANY_FILE`] 开启时出现：关闭时卡片不建、状态里的 `transfers` 不读、`--transfer` 不认。
//!
//! - 实时列表：`sync.status` 的 `transfers`（服务拼出的当前与最近项目，带进度、作废时刻、可执行类标记）；
//! - 历史：`transfer_list`（同步进程的传输记录，带开始时间与落盘路径）；两者按 id 合并，实时为准；
//! - 接受 / 拒绝 / 取消 / 发送：`sync.command` 的 `transfer_*`，各自在后台线程等回执，不占同步页的 busy；
//! - 接收设置（目录、两个上限）属于剪贴板设置，走与剪贴板卡同一条 setSettings 路（整份覆盖，不能另起一份）。
//!
//! 「清理记录」走 `transfer_clear`：同步进程删掉已结束的记录，待确认与进行中的保留。

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use super::set_changed;
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeZone};
use serde::Deserialize;
use serde_json::{Value, json};
use wind_sync_ipc::{ANY_FILE, Direction, TransferState, transfer_size_text};
use windui::core::EventCtx;
use windui::prelude::*;

use super::clip::PeerCaps;
use super::dialogs::{btn, btn2, dialog_frame_w, muted, tone};
use super::{SyncMsg, SyncUi, model::*};
use crate::rpc;
use crate::widgets::{CardItem, card_pad, list_row, setting_row, setting_row_desc_signal};

/// 搜索锚点（`search::index` 的 `sync:transfer` 条目指向这里）。
pub(super) const ANCHOR: &str = "sync:transfer";
/// 小窗里找不到这一项（已结束超过一小时、服务重启过）时的说明。
pub(crate) const GONE_TEXT: &str = "已处理或已过期";
/// 服务的状态里没有传输列表（服务没开这个功能）时的说明。
pub(crate) const UNSUPPORTED_TEXT: &str = "输入法服务未开启互传文件功能";
const LOADING_TEXT: &str = "正在读取…";
pub(crate) const RISKY_WARN: &str = "可能是可执行文件，请确认来源后再接受；收到后不会自动打开";
const EMPTY_HINT: &str = "还没有传输记录";
/// 设备互联卡里的小标题。
pub(super) const FILES_TITLE: &str = "文件互传";
pub(super) const ROW_ENABLE: &str = "启用";
pub(super) const FILES_DESC: &str = "收发文件，存到下载目录";
pub(super) const ROW_RECORDS: &str = "传输记录";
pub(super) const BTN_RECORDS: &str = "查看…";
pub(super) const BTN_REFRESH: &str = "刷新";
/// 发送框里设备列表下的提示。
pub(crate) const PHONE_FOREGROUND_HINT: &str = "手机需保持清风输入法在前台，否则可能收不到";
pub(super) const ROW_RECV: &str = "接收设置";
pub(super) const ROW_SEND: &str = "发送文件";
const SEND_DESC: &str = "发给互通圈里在线的设备";
pub(super) const BTN_SEND: &str = "选择文件发送…";
pub(super) const BTN_OPEN_DIR: &str = "打开接收目录";
pub(super) const BTN_CLEAR: &str = "清理记录…";
const CLEAR_DESC: &str =
    "删除已结束（完成、拒绝、取消、失败）的传输记录；待确认与进行中的保留。收到的文件不受影响。";
pub(super) const ROW_DIR: &str = "接收目录";
pub(super) const ROW_AUTO: &str = "自动接收上限";
const AUTO_DESC: &str = "不超过它的文件直接接收，超过的要你确认；可执行文件总要确认";
pub(super) const ROW_MAX: &str = "单文件上限";
const MAX_DESC: &str = "超过它的文件不接收";
/// 记录框里最多列这么多条（记录最多 200 条，全列太长）。
const LIST_MAX: usize = 100;
/// 记录框的宽度。
const RECORDS_W: i32 = 600;
/// 记录框里列表区的固定高度：记录多少都不变，超出内部滚动、不足留白。
const LIST_HEIGHT: i32 = 360;
/// 记录框里没有记录时的提示。
const RECORDS_EMPTY: &str = "暂无传输记录";
/// 源文件已被移走或删除时，记录行上的说明。
const SRC_GONE_NOTE: &str = "源文件已不在";
/// 点「再次发送」时源文件已不在的提示。
const SRC_GONE_TOAST: &str = "源文件已不存在";
/// 默认接收目录在下载目录下的子目录名（同 core `transfer::dir::RECEIVE_SUBDIR`）。
const RECEIVE_SUBDIR: &str = "清风接收";

// ───────────────────────────── 纯逻辑 ─────────────────────────────

/// `sync.status` 的 `transfers` 里的一项（服务的 `TransferItem`）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Live {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// 对端设备名。
    #[serde(default)]
    pub peer: String,
    pub dir: Direction,
    pub state: TransferState,
    #[serde(default)]
    pub reason: Option<String>,
    /// 已收发的字节数。
    #[serde(default)]
    pub done: u64,
    /// 待确认的作废时刻（毫秒时间戳）。
    #[serde(default)]
    pub expires_at_ms: Option<u64>,
    /// 可执行类文件。
    #[serde(default)]
    pub risky: bool,
}

/// `transfer_list` 的一条记录（同步进程的 `TransferRecord`）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Record {
    pub id: String,
    pub dir: Direction,
    #[serde(default)]
    pub peer: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// 开始时间（毫秒时间戳）。
    #[serde(rename = "ts")]
    pub ts_ms: u64,
    pub state: TransferState,
    /// 落盘路径；未落盘为空。
    #[serde(default)]
    pub path: String,
}

/// 列表里的一行：记录与实时项按 id 合并后的样子。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub peer: String,
    pub dir: Direction,
    pub state: TransferState,
    pub reason: Option<String>,
    pub done: u64,
    pub expires_at_ms: Option<u64>,
    pub risky: bool,
    /// 记录里的开始时间；只在实时列表里的为空。
    pub ts_ms: Option<u64>,
    pub path: String,
}

impl Row {
    fn from_record(r: &Record) -> Row {
        Row {
            id: r.id.clone(),
            name: r.name.clone(),
            size: r.size,
            peer: r.peer.clone(),
            dir: r.dir,
            state: r.state,
            reason: None,
            done: if r.state == TransferState::Done {
                r.size
            } else {
                0
            },
            expires_at_ms: None,
            risky: false,
            ts_ms: Some(r.ts_ms),
            path: r.path.clone(),
        }
    }

    fn from_live(l: &Live) -> Row {
        let mut r = Row {
            id: l.id.clone(),
            name: String::new(),
            size: 0,
            peer: String::new(),
            dir: l.dir,
            state: l.state,
            reason: None,
            done: 0,
            expires_at_ms: None,
            risky: false,
            ts_ms: None,
            path: String::new(),
        };
        r.overlay(l);
        r
    }

    /// 实时项盖到记录上（实时的更新）；名字与对端为空时留记录的。
    fn overlay(&mut self, l: &Live) {
        if !l.name.is_empty() {
            self.name = l.name.clone();
        }
        if !l.peer.is_empty() {
            self.peer = l.peer.clone();
        }
        if l.size > 0 {
            self.size = l.size;
        }
        self.dir = l.dir;
        self.state = l.state;
        self.reason = l.reason.clone();
        self.done = l.done;
        self.expires_at_ms = l.expires_at_ms;
        self.risky = l.risky;
    }

    fn expired(&self, now_ms: u64) -> bool {
        self.state == TransferState::Pending && self.expires_at_ms.is_some_and(|t| t <= now_ms)
    }
}

/// 状态里的传输列表；没有这个字段（服务没开这个功能）为 `None`。认不出的条目跳过。
pub(crate) fn parse_live(status: &Value) -> Option<Vec<Live>> {
    let a = status.get("transfers")?.as_array()?;
    Some(
        a.iter()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect(),
    )
}

/// `transfer_list` 的回执；认不出的记录跳过。
pub(crate) fn parse_records(v: &Value) -> Vec<Record> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| serde_json::from_value(r.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// 发送框里的一台设备：`(发送用的标识, 设备号, 能力)`。标识取实例号（撞号时只有它能区分），
/// 没有实例号的（旧服务）用设备号。
pub(crate) fn parse_send_peers(v: &Value) -> Vec<(String, String, PeerCaps)> {
    super::clip::parse_peers(v)
        .peers
        .into_iter()
        .map(|p| (p.key, p.dev, p.caps))
        .collect()
}

/// 能收文件：版本兼容且开着文件互传。
pub(crate) fn can_send_to(caps: PeerCaps) -> bool {
    caps.compat && caps.files
}

/// 发送框里设备名后的标注；能发的没有。
pub(crate) fn send_peer_mark(caps: PeerCaps) -> Option<&'static str> {
    if !caps.compat {
        Some("需升级")
    } else if !caps.files {
        Some("未开文件互传")
    } else {
        None
    }
}

/// 没有一台能发时说明原因（有能发的、或根本没设备时为空）。
pub(crate) fn send_none_hint(caps: &[PeerCaps]) -> Option<&'static str> {
    if caps.is_empty() || caps.iter().any(|c| can_send_to(*c)) {
        return None;
    }
    let off = caps.iter().any(|c| c.compat && !c.files);
    let old = caps.iter().any(|c| !c.compat);
    Some(match (off, old) {
        (true, true) => "附近的设备没有开启文件互传，或版本需要升级",
        (true, false) => "附近的设备都没有开启文件互传",
        _ => "附近的设备版本需要升级",
    })
}

/// 刷新附近设备后的选中项：原选中的设备还在且能发就跟着它走（下标可能变了），
/// 不在了或不能发了就清除选中（越界值）；原本没选中则选第一台能发的。
pub(crate) fn refreshed_pick(
    selected: Option<&str>,
    peers: &[(String, String, PeerCaps)],
) -> usize {
    match selected {
        Some(key) => peers
            .iter()
            .position(|p| p.0 == key && can_send_to(p.2))
            .unwrap_or(usize::MAX),
        None => first_sendable(&peers.iter().map(|p| p.2).collect::<Vec<_>>()),
    }
}

/// 文件互传这一块里各部分此刻显不显示：总开关关着整块不显示，子开关关着只剩开关一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockVis {
    /// 小标题与开关行。
    pub head: bool,
    /// 开关行以下的内容。
    pub body: bool,
}

pub(crate) fn block_vis(hub_on: bool, sub_on: bool) -> BlockVis {
    BlockVis {
        head: hub_on,
        body: hub_on && sub_on,
    }
}

/// 传输记录行里的摘要：条数与最近一条。
pub(crate) fn records_summary(rows: &[Row], now_ms: u64) -> String {
    match rows.first() {
        None => EMPTY_HINT.to_string(),
        Some(r) => format!(
            "共 {} 条 · 最近：{} {}",
            rows.len(),
            r.name,
            state_text(r, now_ms)
        ),
    }
}

/// 记录多于框里能列的条数时的说明。
pub(crate) fn list_more_text(total: usize) -> Option<String> {
    (total > LIST_MAX).then(|| format!("仅显示最近 {LIST_MAX} 条"))
}

/// 第一台能发的设备的下标；没有则返回一个越界值（单选框不选中任何项）。
pub(crate) fn first_sendable(caps: &[PeerCaps]) -> usize {
    caps.iter()
        .position(|c| can_send_to(*c))
        .unwrap_or(usize::MAX)
}

/// 核心回的明确失败原因，本身就是完整一句话，原样展示、不再加「失败：」前缀。
const SELF_EXPLAINING: [&str; 5] = [
    "对方未开启文件互传",
    "对方未开启同步剪贴板",
    "对方版本不兼容，请升级清风输入法",
    "对方版本不支持，请升级清风输入法",
    "文件互传已关闭",
];

/// 失败文案：明确原因原样给，其余加上前缀（如「发送失败：…」）。
pub(crate) fn fail_text(prefix: &str, reason: &str) -> String {
    let r = reason.trim();
    if SELF_EXPLAINING.contains(&r) {
        r.to_string()
    } else {
        format!("{prefix}：{reason}")
    }
}

/// 一次最多发送的文件数。
pub(crate) const MAX_SEND_FILES: usize = 50;

/// 选了太多文件时的提示。
pub(crate) const SEND_LIMIT_HINT: &str = "一次最多发送 50 个文件";

/// 路径去重（保留首次出现的顺序）并按上限截断；返回 (结果, 是否有被截掉的)。
pub(crate) fn limit_paths(paths: Vec<String>) -> (Vec<String>, bool) {
    let mut seen = HashSet::new();
    let mut out: Vec<String> = paths
        .into_iter()
        .filter(|p| !p.is_empty() && seen.insert(p.clone()))
        .collect();
    let over = out.len() > MAX_SEND_FILES;
    out.truncate(MAX_SEND_FILES);
    (out, over)
}

/// 发送框「文件」栏文案：无→未选择；1 个→完整路径；多个→已选 N 个及前两个文件名。
pub(crate) fn send_files_text(paths: &[String]) -> String {
    let name = |p: &String| {
        std::path::Path::new(p)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.clone())
    };
    match paths {
        [] => "未选择".to_string(),
        [one] => one.clone(),
        _ => {
            let head: Vec<String> = paths.iter().take(2).map(name).collect();
            let more = if paths.len() > 2 { " 等" } else { "" };
            format!("已选 {} 个文件：{}{more}", paths.len(), head.join("、"))
        }
    }
}

/// 一批文件依次发送的结果。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SendOutcome {
    pub ok: usize,
    /// 仍留在列表里的文件：发失败的，以及因设备级拒收而没试的。
    pub left: Vec<String>,
    /// 首个失败原因（原文）。
    pub first_err: Option<String>,
    /// 因设备级拒收提前终止。
    pub fatal: bool,
}

/// 依次发送每个文件，单个失败不阻断后面的；遇到设备级拒收（[`SELF_EXPLAINING`]）立即停止。
pub(crate) fn send_all(
    paths: &[String],
    mut send: impl FnMut(&str) -> Result<(), String>,
) -> SendOutcome {
    let mut o = SendOutcome {
        ok: 0,
        left: Vec::new(),
        first_err: None,
        fatal: false,
    };
    for (i, p) in paths.iter().enumerate() {
        match send(p) {
            Ok(()) => o.ok += 1,
            Err(e) => {
                let fatal = SELF_EXPLAINING.contains(&e.trim());
                o.first_err.get_or_insert(e);
                if fatal {
                    o.fatal = true;
                    o.left.extend(paths[i..].iter().cloned());
                    break;
                }
                o.left.push(p.clone());
            }
        }
    }
    o
}

/// 发送有失败时错误区的文案；全成功返回 None。单文件沿用「发送失败：…」。
pub(crate) fn send_outcome_text(total: usize, o: &SendOutcome) -> Option<String> {
    let reason = o.first_err.as_deref()?;
    if o.fatal || total == 1 {
        return Some(fail_text("发送失败", reason));
    }
    Some(format!(
        "{} 个成功，{} 个失败：{}",
        o.ok,
        o.left.len(),
        reason.trim()
    ))
}

/// 合并记录与实时列表：最近在前。只在实时列表里的（还没写进记录）排最前、保持服务给的先后；
/// 其余按记录的开始时间从新到旧。同一 id 以实时为准。
pub(crate) fn merge_rows(records: &[Record], live: &[Live]) -> Vec<Row> {
    let mut rows: Vec<Row> = records.iter().map(Row::from_record).collect();
    for l in live {
        match rows.iter_mut().find(|r| r.id == l.id) {
            Some(r) => r.overlay(l),
            None => rows.push(Row::from_live(l)),
        }
    }
    // 稳定排序：没有时间的按插入顺序（即服务给的顺序）排最前
    rows.sort_by_key(|r| std::cmp::Reverse(r.ts_ms.unwrap_or(u64::MAX)));
    rows
}

pub(crate) fn size_text(n: u64) -> String {
    transfer_size_text(n)
}

/// 待确认还剩多久（`m:ss`，不足一秒按一秒）；到点为「已过期」。
pub(crate) fn remaining_text(expires_at_ms: u64, now_ms: u64) -> String {
    if expires_at_ms <= now_ms {
        return "已过期".to_string();
    }
    let secs = (expires_at_ms - now_ms).div_ceil(1000);
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// 列表里的时间：今天只写时分，今年写月日，更早写日期。
pub(crate) fn time_text(at: NaiveDateTime, today: NaiveDate) -> String {
    if at.date() == today {
        at.format("%H:%M").to_string()
    } else if at.year() == today.year() {
        format!("{}月{}日 {}", at.month(), at.day(), at.format("%H:%M"))
    } else {
        at.format("%Y-%m-%d").to_string()
    }
}

fn local_time(ts_ms: u64) -> Option<NaiveDateTime> {
    chrono::Local
        .timestamp_millis_opt(ts_ms as i64)
        .single()
        .map(|t| t.naive_local())
}

/// 进度（0..=1）；大小为 0 时为 0。
pub(crate) fn progress(done: u64, size: u64) -> f32 {
    if size == 0 {
        return 0.0;
    }
    (done.min(size) as f64 / size as f64) as f32
}

/// 进行中的百分比：四舍五入，但没完成前不显示 100。
fn active_percent(done: u64, size: u64) -> u32 {
    ((progress(done, size) as f64 * 100.0).round() as u32).min(99)
}

/// 状态文案。原因（如「对方未响应」）比通用文案具体，有就用原因。
pub(crate) fn state_text(row: &Row, now_ms: u64) -> String {
    let reason = row.reason.as_deref().filter(|r| !r.is_empty());
    match row.state {
        TransferState::Pending if row.dir == Direction::Out => "等待对方确认".into(),
        TransferState::Pending if row.expired(now_ms) => "已过期".into(),
        TransferState::Pending => "待确认".into(),
        TransferState::Active => format!("传输中 {}%", active_percent(row.done, row.size)),
        TransferState::Done if row.dir == Direction::In => "已接收".into(),
        TransferState::Done => "已发送".into(),
        TransferState::Rejected => reason.unwrap_or("已拒绝").into(),
        TransferState::Cancelled => reason.unwrap_or("已取消").into(),
        TransferState::Failed => reason.map_or_else(|| "失败".into(), |r| fail_text("失败", r)),
    }
}

/// 一行能做的操作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RowActions {
    pub accept: bool,
    pub reject: bool,
    pub cancel: bool,
}

pub(crate) fn row_actions(row: &Row, now_ms: u64) -> RowActions {
    match (row.state, row.dir) {
        (TransferState::Pending, Direction::In) if !row.expired(now_ms) => RowActions {
            accept: true,
            reject: true,
            cancel: false,
        },
        (TransferState::Pending, Direction::Out) | (TransferState::Active, _) => RowActions {
            cancel: true,
            ..Default::default()
        },
        _ => RowActions::default(),
    }
}

/// 「再次发送」按钮的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resend {
    /// 不显示（接收的、没结束的、没有源路径的）。
    Hidden,
    /// 显示但置灰：源文件已不在。
    Gone,
    Ready,
}

/// 只有已结束的发送记录、且记着源文件路径的才能再次发送；`src_exists` 是源文件现在还在不在。
pub(crate) fn resend_state(row: &Row, src_exists: bool) -> Resend {
    let ended = !matches!(row.state, TransferState::Pending | TransferState::Active);
    if row.dir != Direction::Out || !ended || row.path.is_empty() {
        Resend::Hidden
    } else if src_exists {
        Resend::Ready
    } else {
        Resend::Gone
    }
}

/// 到服务的连接情况。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkView {
    /// 读到过状态。
    pub seen: bool,
    /// 最近一次读状态失败的原因；空 = 正常。
    pub err: String,
    /// 服务给了传输列表。
    pub supported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WinKind {
    Loading,
    Unavailable,
    /// 列表里没有这一项。
    Gone,
    Pending,
    /// 传输中（含自己发出、等对方确认的）。
    Active,
    Done,
    /// 其余已结束的（拒绝、取消、失败、过期）。
    Ended,
}

/// 确认小窗该显示什么。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WinView {
    pub kind: WinKind,
    pub from: String,
    pub name: String,
    pub size: String,
    /// 「剩余有效时间 m:ss」；不在待确认时为空。
    pub left: String,
    /// 状态文字（待确认时为空）。
    pub status: String,
    pub risky: bool,
    pub frac: f32,
    /// 最近一次命令的失败原因。
    pub note: String,
    pub busy: bool,
    /// 收到的（「打开所在文件夹」只对它有意义）。
    pub dir_in: bool,
}

impl WinView {
    fn bare(kind: WinKind, status: impl Into<String>) -> WinView {
        WinView {
            kind,
            from: String::new(),
            name: String::new(),
            size: String::new(),
            left: String::new(),
            status: status.into(),
            risky: false,
            frac: 0.0,
            note: String::new(),
            busy: false,
            dir_in: false,
        }
    }

    pub fn accept_enabled(&self) -> bool {
        self.kind == WinKind::Pending && !self.busy
    }

    pub fn cancel_enabled(&self) -> bool {
        self.kind == WinKind::Active && !self.busy
    }

    /// 有文件信息可显示。
    pub fn has_file(&self) -> bool {
        !self.name.is_empty()
    }
}

pub(crate) fn window_view(
    link: &LinkView,
    item: Option<&Live>,
    now_ms: u64,
    busy: bool,
    note: &str,
) -> WinView {
    if !link.err.is_empty() {
        return WinView::bare(
            WinKind::Unavailable,
            format!("无法连接输入法服务：{}", link.err),
        );
    }
    if !link.seen {
        return WinView::bare(WinKind::Loading, LOADING_TEXT);
    }
    if !link.supported {
        return WinView::bare(WinKind::Unavailable, UNSUPPORTED_TEXT);
    }
    let Some(l) = item else {
        return WinView::bare(WinKind::Gone, GONE_TEXT);
    };
    let row = Row::from_live(l);
    let kind = match (l.state, l.dir) {
        (TransferState::Pending, Direction::In) if row.expired(now_ms) => WinKind::Ended,
        (TransferState::Pending, Direction::In) => WinKind::Pending,
        (TransferState::Pending, Direction::Out) | (TransferState::Active, _) => WinKind::Active,
        (TransferState::Done, _) => WinKind::Done,
        _ => WinKind::Ended,
    };
    WinView {
        kind,
        from: l.peer.clone(),
        name: l.name.clone(),
        size: size_text(l.size),
        left: match (kind, l.expires_at_ms) {
            (WinKind::Pending, Some(t)) => format!("剩余有效时间 {}", remaining_text(t, now_ms)),
            _ => String::new(),
        },
        status: if kind == WinKind::Pending {
            String::new()
        } else {
            state_text(&row, now_ms)
        },
        risky: l.risky,
        frac: progress(l.done, l.size),
        note: note.to_string(),
        busy,
        dir_in: l.dir == Direction::In,
    }
}

/// 实际接收目录：配置（去首尾空白）是绝对路径就用配置，否则用默认（同 core `transfer::dir::resolve`）。
pub(crate) fn effective_recv_dir(configured: &str, default: Option<PathBuf>) -> Option<PathBuf> {
    let c = PathBuf::from(configured.trim());
    if c.is_absolute() { Some(c) } else { default }
}

/// 平台默认接收目录：下载目录下的「清风接收」。
pub(crate) fn default_recv_dir() -> Option<PathBuf> {
    // Linux 上 core 先认环境变量，再读 user-dirs
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(p) = std::env::var_os("XDG_DOWNLOAD_DIR").map(PathBuf::from)
        && p.is_absolute()
    {
        return Some(p.join(RECEIVE_SUBDIR));
    }
    let dl = dirs::download_dir();
    // 没配 user-dirs 时 core 退到 ~/Downloads
    #[cfg(all(unix, not(target_os = "macos")))]
    let dl = dl.or_else(|| dirs::home_dir().map(|h| h.join("Downloads")));
    dl.map(|d| d.join(RECEIVE_SUBDIR))
}

/// 接收设置框保存：目录去首尾空白、两个上限夹到 1..=2048；与已保存的相同为 `None`。
pub(crate) fn recv_plan(
    saved: &Form,
    dir: &str,
    auto_mb: f64,
    max_mb: f64,
) -> Option<(ClipForm, Vec<Step>)> {
    let clip = ClipForm {
        recv_dir: dir.trim().to_string(),
        auto_accept_mb: clamp_file_mb(auto_mb, saved.clip.auto_accept_mb),
        file_max_mb: clamp_file_mb(max_mb, saved.clip.file_max_mb),
        ..saved.clip.clone()
    };
    (clip != saved.clip).then(|| {
        let c = clip.clone();
        (clip, clip_option_steps(saved, move |x| *x = c))
    })
}

/// 「接收设置」行的说明。
fn recv_summary(clip: &ClipForm) -> String {
    let dir = match clip.recv_dir.trim() {
        "" => "默认目录".to_string(),
        d => d.to_string(),
    };
    format!(
        "{dir}；{} MB 内自动接收，单文件上限 {} MB",
        clip.auto_accept_mb, clip.file_max_mb
    )
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 清理记录成功后的提示（回执 `{removed}`）。
pub(crate) fn clear_done_text(v: &Value) -> String {
    match v.get("removed").and_then(Value::as_u64).unwrap_or(0) {
        0 => "没有可清理的记录".to_string(),
        n => format!("已清理 {n} 条记录"),
    }
}

/// 实时列表去掉清理时已结束的项：服务那份内存列表不随记录一起清，不滤掉它们会马上又冒出来。
pub(crate) fn visible_live(live: &[Live], cleared: &HashSet<String>) -> Vec<Live> {
    live.iter()
        .filter(|l| {
            matches!(l.state, TransferState::Pending | TransferState::Active)
                || !cleared.contains(&l.id)
        })
        .cloned()
        .collect()
}

/// 实时列表里已结束的 id（清理时记下，之后不再显示）。
pub(crate) fn ended_ids(live: &[Live]) -> HashSet<String> {
    live.iter()
        .filter(|l| !matches!(l.state, TransferState::Pending | TransferState::Active))
        .map(|l| l.id.clone())
        .collect()
}

fn op_label(op: &str) -> &'static str {
    match op {
        "transfer_accept" => "接受",
        "transfer_reject" => "拒绝",
        "transfer_cancel" => "取消",
        "transfer_send" => "发送",
        "transfer_clear" => "清理记录",
        _ => "操作",
    }
}

// ───────────────────────────── 界面状态 ─────────────────────────────

#[derive(Clone)]
pub(crate) struct XferUi {
    live: Signal<Vec<Live>>,
    seen: Signal<bool>,
    supported: Signal<bool>,
    link_err: Signal<String>,
    /// 当前时刻（毫秒）：小窗每秒推一次，倒计时跟着走。
    pub now: Signal<u64>,
    /// 有命令在途的 id。
    busy: Signal<Vec<String>>,
    /// 各 id 最近一次命令的失败原因。
    notes: Signal<Vec<(String, String)>>,
    records: Rc<RefCell<Vec<Record>>>,
    pub rows: Signal<Vec<Row>>,
    /// 列表每变一次 +1（`Row` 不能当 switcher 的键）。
    rows_rev: Signal<u64>,
    list_loading: Signal<bool>,
    /// 「传输记录」行的摘要。
    records_summary: Signal<String>,
    records_dialog: Signal<bool>,
    /// 见过的已结束 id：新结束的一项要重取记录（拿开始时间与落盘路径）。
    ended_seen: Rc<RefCell<HashSet<String>>>,
    /// 等记录回来后要在文件管理器里选中的 id。
    reveal_wanted: Rc<RefCell<Option<String>>>,
    summary: Signal<String>,
    recv_dialog: Signal<bool>,
    recv_dir: Signal<String>,
    /// 目录框里显示的文字（空 = 默认时写出默认路径）。
    recv_dir_text: Signal<String>,
    recv_auto: Signal<f64>,
    recv_max: Signal<f64>,
    recv_err: Signal<String>,
    send_dialog: Signal<bool>,
    send_peers: Signal<Vec<(String, String, PeerCaps)>>,
    send_pick: Signal<usize>,
    send_paths: Signal<Vec<String>>,
    send_err: Signal<String>,
    send_busy: Signal<bool>,
    /// 读附近设备在途。
    send_loading: Signal<bool>,
    clear_dialog: Signal<bool>,
    clear_busy: Signal<bool>,
    clear_err: Signal<String>,
    /// 清理时已结束的 id：服务的实时列表里还留着，不再显示。
    cleared: Rc<RefCell<HashSet<String>>>,
    /// 清理在途时记下的已结束 id，成功后并入 `cleared`。
    pending_clear: Rc<RefCell<HashSet<String>>>,
}

impl Default for XferUi {
    fn default() -> Self {
        Self::new()
    }
}

impl XferUi {
    pub fn new() -> Self {
        let f = ClipForm::default();
        XferUi {
            live: signal(Vec::new()),
            seen: signal(false),
            supported: signal(false),
            link_err: signal(String::new()),
            now: signal(now_ms()),
            busy: signal(Vec::new()),
            notes: signal(Vec::new()),
            records: Rc::new(RefCell::new(Vec::new())),
            rows: signal(Vec::new()),
            rows_rev: signal(0),
            list_loading: signal(false),
            records_summary: signal(EMPTY_HINT.to_string()),
            records_dialog: signal(false),
            ended_seen: Rc::new(RefCell::new(HashSet::new())),
            reveal_wanted: Rc::new(RefCell::new(None)),
            summary: signal(recv_summary(&f)),
            recv_dialog: signal(false),
            recv_dir: signal(String::new()),
            recv_dir_text: signal(String::new()),
            recv_auto: signal(f.auto_accept_mb as f64),
            recv_max: signal(f.file_max_mb as f64),
            recv_err: signal(String::new()),
            send_dialog: signal(false),
            send_peers: signal(Vec::new()),
            send_pick: signal(0),
            send_paths: signal(Vec::new()),
            send_err: signal(String::new()),
            send_busy: signal(false),
            send_loading: signal(false),
            clear_dialog: signal(false),
            clear_busy: signal(false),
            clear_err: signal(String::new()),
            cleared: Rc::new(RefCell::new(HashSet::new())),
            pending_clear: Rc::new(RefCell::new(HashSet::new())),
        }
    }

    pub fn link(&self) -> LinkView {
        LinkView {
            seen: self.seen.get(),
            err: self.link_err.get(),
            supported: self.supported.get(),
        }
    }

    pub fn find(&self, id: &str) -> Option<Live> {
        self.live.with(|v| v.iter().find(|l| l.id == id).cloned())
    }

    pub fn mark_busy(&self, id: &str, on: bool) {
        let mut b = self.busy.get();
        let had = b.iter().any(|x| x == id);
        if on && !had {
            b.push(id.to_string());
        } else if !on && had {
            b.retain(|x| x != id);
        } else {
            return;
        }
        self.busy.set(b);
    }

    pub fn is_busy(&self, id: &str) -> bool {
        self.busy.with(|b| b.iter().any(|x| x == id))
    }

    pub fn note(&self, id: &str) -> String {
        self.notes.with(|n| {
            n.iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        })
    }

    fn set_note(&self, id: &str, text: &str) {
        let mut n = self.notes.get();
        n.retain(|(k, _)| k != id);
        if !text.is_empty() {
            n.push((id.to_string(), text.to_string()));
        }
        set_changed(self.notes, n);
    }

    /// 读状态失败：小窗据此显示「无法连接」。
    pub fn on_status_error(&self, e: &str) {
        set_changed(self.link_err, e.to_string());
    }

    /// 小窗要的几个信号的版本和：任一变了就重算 [`WinView`]。
    pub fn version(&self) -> u64 {
        [
            self.live.version(),
            self.seen.version(),
            self.supported.version(),
            self.link_err.version(),
            self.now.version(),
            self.busy.version(),
            self.notes.version(),
        ]
        .iter()
        .fold(0u64, |h, v| h.wrapping_mul(31).wrapping_add(*v))
    }

    pub fn view_of(&self, id: &str) -> WinView {
        window_view(
            &self.link(),
            self.find(id).as_ref(),
            self.now.get(),
            self.is_busy(id),
            &self.note(id),
        )
    }

    fn rebuild_rows(&self) {
        let live = self.live.with(|l| visible_live(l, &self.cleared.borrow()));
        let rows = merge_rows(&self.records.borrow(), &live);
        set_changed(self.records_summary, records_summary(&rows, now_ms()));
        if self.rows.get() != rows {
            self.rows.set(rows);
            self.rows_rev.update(|n| *n += 1);
        }
    }

    fn record_path(&self, id: &str) -> Option<String> {
        self.records
            .borrow()
            .iter()
            .find(|r| r.id == id && !r.path.is_empty())
            .map(|r| r.path.clone())
    }
}

impl SyncUi {
    /// 状态里的传输列表；有新结束的项就重取记录。开关关着什么都不做。
    pub(super) fn apply_transfers(&self, status: &Value) {
        if !ANY_FILE {
            return;
        }
        let x = &self.xfer;
        set_changed(x.link_err, String::new());
        set_changed(x.seen, true);
        let live = parse_live(status);
        set_changed(x.supported, live.is_some());
        let live = live.unwrap_or_default();
        let ended_new = {
            let mut seen = x.ended_seen.borrow_mut();
            live.iter()
                .filter(|l| !matches!(l.state, TransferState::Pending | TransferState::Active))
                // 不能用 any：短路后剩下的就没记进去
                .filter(|l| seen.insert(l.id.clone()))
                .count()
                > 0
        };
        set_changed(x.live, live);
        x.now.set(now_ms());
        x.rebuild_rows();
        if ended_new && self.loaded.get() {
            self.refresh_transfer_list();
        }
    }

    /// 读状态失败（服务不在、重启中）。
    pub(super) fn xfer_status_error(&self, e: &str) {
        if ANY_FILE {
            self.xfer.on_status_error(e);
        }
    }

    /// 已保存的剪贴板设置变了：刷新「接收设置」行的说明。
    pub(super) fn apply_xfer_form(&self, f: &Form) {
        if ANY_FILE {
            set_changed(self.xfer.summary, recv_summary(&f.clip));
        }
    }

    /// 小窗与传输卡打开时：确保读过一次设置与状态（之后靠 `sync.statusChanged`）。
    pub(crate) fn ensure_transfer_status(&self) {
        self.load_once();
    }

    /// 只重读状态（小窗定时兜底：服务重启后事件通道要重连，期间漏掉的变化靠它补上）。
    pub(crate) fn refresh_status(&self) {
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::Status(rpc::call_core("sync.status", &json!({}))));
        });
    }

    /// 重取传输记录。
    pub(crate) fn refresh_transfer_list(&self) {
        if !ANY_FILE || self.xfer.list_loading.get() {
            return;
        }
        if self.inline_rpc.get() || rpc::is_mock() {
            self.on_transfer_list(rpc::call_core("sync.command", &list_params()));
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        self.xfer.list_loading.set(true);
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::TransferList(rpc::call_core(
                "sync.command",
                &list_params(),
            )));
        });
    }

    pub(super) fn on_transfer_list(&self, r: Result<Value, String>) {
        let x = &self.xfer;
        x.list_loading.set(false);
        let Ok(v) = r else {
            return;
        };
        *x.records.borrow_mut() = parse_records(&v);
        x.rebuild_rows();
        if let Some(id) = x.reveal_wanted.borrow_mut().take() {
            let res = match x.record_path(&id) {
                Some(p) => crate::log_tools::reveal(std::path::Path::new(&p)),
                None => self.open_recv_dir(),
            };
            if let Err(e) = res {
                x.set_note(&id, &e);
            }
        }
    }

    /// 接受 / 拒绝 / 取消：后台发命令，回执经 [`SyncMsg::Transfer`] 回来。同一项命令在途时不重复发。
    pub(crate) fn transfer_op(&self, op: &'static str, id: &str) {
        if !ANY_FILE || self.xfer.is_busy(id) {
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        self.xfer.mark_busy(id, true);
        self.xfer.set_note(id, "");
        let id = id.to_string();
        std::thread::spawn(move || {
            let result = rpc::call_core("sync.command", &json!({ "op": op, "args": { "id": id } }));
            let _ = tx.send(SyncMsg::Transfer { op, id, result });
        });
    }

    /// 一条传输命令的回执：清在途、记下失败原因，再读一次状态兜底（事件之外）。
    pub(crate) fn on_transfer_reply(&self, id: &str, r: &Result<Value, String>) {
        self.xfer.mark_busy(id, false);
        match r {
            Ok(_) => self.xfer.set_note(id, ""),
            Err(e) => self.xfer.set_note(id, e),
        }
        self.refresh_status();
    }

    pub(super) fn on_transfer_msg(
        &self,
        ctx: &mut EventCtx,
        op: &str,
        id: &str,
        r: Result<Value, String>,
    ) {
        if op == "transfer_send" {
            self.on_send_reply(ctx, r);
            return;
        }
        if op == "transfer_clear" {
            self.on_clear_reply(ctx, r);
            return;
        }
        if let Err(e) = &r {
            ctx.toast_err(fail_text(&format!("{}失败", op_label(op)), e));
        }
        self.on_transfer_reply(id, &r);
    }

    /// 在文件管理器里打开接收目录（不存在先建）。
    pub(crate) fn open_recv_dir(&self) -> Result<(), String> {
        let dir = effective_recv_dir(&self.saved.borrow().clip.recv_dir, default_recv_dir())
            .ok_or("无法确定接收目录")?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建接收目录：{e}"))?;
        crate::open_external::open_with_default_app(&dir)
    }

    /// 「打开所在文件夹」：在文件管理器里选中收到的文件（不打开它）；记录里还没有路径就先取记录。
    pub(crate) fn reveal_transfer(&self, id: &str) {
        match self.xfer.record_path(id) {
            Some(p) => {
                if let Err(e) = crate::log_tools::reveal(std::path::Path::new(&p)) {
                    self.xfer.set_note(id, &e);
                }
            }
            None => {
                *self.xfer.reveal_wanted.borrow_mut() = Some(id.to_string());
                self.xfer.list_loading.set(false);
                self.refresh_transfer_list();
            }
        }
    }

    // ── 清理记录 ──

    fn open_records_dialog(&self) {
        self.xfer.records_dialog.set(true);
        self.refresh_transfer_list();
    }

    fn open_xfer_clear_dialog(&self) {
        self.xfer.clear_err.set(String::new());
        self.xfer.clear_dialog.set(true);
    }

    fn clear_xfer_records(&self) {
        let x = &self.xfer;
        if x.clear_busy.get() {
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        x.clear_busy.set(true);
        x.clear_err.set(String::new());
        // 回执前先记下此刻已结束的项，成功后才生效
        let ended = x.live.with(|l| ended_ids(l));
        *x.pending_clear.borrow_mut() = ended;
        std::thread::spawn(move || {
            let result = rpc::call_core(
                "sync.command",
                &json!({ "op": "transfer_clear", "args": {} }),
            );
            let _ = tx.send(SyncMsg::Transfer {
                op: "transfer_clear",
                id: String::new(),
                result,
            });
        });
    }

    /// 清理回执：成功关框、提示条数、重取记录；失败把原因留在框里。
    pub(crate) fn on_clear_result(&self, r: &Result<Value, String>) -> Option<String> {
        let x = &self.xfer;
        x.clear_busy.set(false);
        let ended = std::mem::take(&mut *x.pending_clear.borrow_mut());
        match r {
            Ok(v) => {
                x.cleared.borrow_mut().extend(ended);
                x.clear_dialog.set(false);
                x.rebuild_rows();
                self.refresh_transfer_list();
                self.refresh_status();
                Some(clear_done_text(v))
            }
            Err(e) => {
                x.clear_err.set(format!("清理失败：{e}"));
                None
            }
        }
    }

    fn on_clear_reply(&self, ctx: &mut EventCtx, r: Result<Value, String>) {
        if let Some(t) = self.on_clear_result(&r) {
            ctx.toast_ok(t);
        }
    }

    // ── 接收设置 ──

    fn open_recv_dialog(&self) {
        let c = self.saved.borrow().clip.clone();
        let x = &self.xfer;
        x.recv_dir.set(c.recv_dir.clone());
        self.update_recv_dir_text();
        x.recv_auto.set(c.auto_accept_mb as f64);
        x.recv_max.set(c.file_max_mb as f64);
        x.recv_err.set(String::new());
        x.recv_dialog.set(true);
    }

    fn update_recv_dir_text(&self) {
        let dir = self.xfer.recv_dir.get();
        let text = if dir.trim().is_empty() {
            match default_recv_dir() {
                Some(d) => format!("默认：{}", d.display()),
                None => "默认".to_string(),
            }
        } else {
            dir
        };
        self.xfer.recv_dir_text.set(text);
    }

    fn pick_recv_dir(&self, ctx: &mut EventCtx) {
        let u = self.clone();
        ctx.request_pick_folder(PickDialog::new().title("选择接收目录"), move |p| match p {
            Some(p) => {
                u.xfer.recv_dir.set(p.to_string_lossy().into_owned());
                u.update_recv_dir_text();
            }
            None => crate::file_pick::report_failure(|m| u.xfer.recv_err.set(m.to_string())),
        });
    }

    fn reset_recv_dir(&self) {
        self.xfer.recv_dir.set(String::new());
        self.update_recv_dir_text();
    }

    /// 保存：没变只关框；忙时提示稍后、框留着。成功后由剪贴板命令的回执写进已保存的设置。
    fn save_recv_settings(&self) {
        let x = &self.xfer;
        let saved = self.saved.borrow().clone();
        let Some((clip, steps)) = recv_plan(
            &saved,
            &x.recv_dir.get(),
            x.recv_auto.get(),
            x.recv_max.get(),
        ) else {
            x.recv_dialog.set(false);
            return;
        };
        if !self.clip_can_send() {
            x.recv_err.set("有操作正在进行，请稍后再保存".to_string());
            return;
        }
        x.recv_dialog.set(false);
        self.clip_send_option(clip, steps);
    }

    // ── 发送 ──

    fn open_send_dialog(&self) {
        let x = &self.xfer;
        x.send_err.set(String::new());
        x.send_paths.set(Vec::new());
        x.send_pick.set(0);
        // 清空旧列表：重开不沿用上次的选中设备
        x.send_peers.set(Vec::new());
        x.send_dialog.set(true);
        self.request_send_peers();
    }

    /// 记录里的「再次发送」：关掉记录框，打开发送框并预填文件，设备由用户选。
    fn resend_file(&self, ctx: &mut EventCtx, path: &str) {
        if !std::path::Path::new(path).exists() {
            ctx.toast_err(SRC_GONE_TOAST);
            return;
        }
        self.xfer.records_dialog.set(false);
        self.open_send_dialog();
        self.xfer.send_paths.set(vec![path.to_string()]);
    }

    /// 发送框里的「刷新」：重取附近设备，选中项按 [`refreshed_pick`] 处理。
    fn refresh_send_peers(&self) {
        if self.xfer.send_loading.get() {
            return;
        }
        self.xfer.send_err.set(String::new());
        self.request_send_peers();
    }

    fn request_send_peers(&self) {
        let x = &self.xfer;
        x.send_loading.set(true);
        if self.inline_rpc.get() || rpc::is_mock() {
            self.on_send_peers(rpc::call_core("sync.command", &peers_params()));
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::TransferPeers(rpc::call_core(
                "sync.command",
                &peers_params(),
            )));
        });
    }

    pub(super) fn on_send_peers(&self, r: Result<Value, String>) {
        let x = &self.xfer;
        x.send_loading.set(false);
        match r {
            Ok(v) => {
                let roster = self.devices.get();
                let peers = parse_send_peers(&v)
                    .into_iter()
                    .map(|(key, dev, caps)| {
                        let title = super::clip::peer_title(&dev, &roster);
                        let label = if title == dev {
                            dev
                        } else {
                            format!("{title}（{dev}）")
                        };
                        (key, label, caps)
                    })
                    .collect::<Vec<_>>();
                let selected = x.send_peers.with(|old| {
                    old.get(x.send_pick.get())
                        .filter(|(_, _, c)| can_send_to(*c))
                        .map(|(k, _, _)| k.clone())
                });
                x.send_pick.set(refreshed_pick(selected.as_deref(), &peers));
                x.send_peers.set(peers);
            }
            Err(e) => {
                x.send_peers.set(Vec::new());
                x.send_err.set(format!("读取附近设备失败：{e}"));
            }
        }
    }

    fn pick_send_file(&self, ctx: &mut EventCtx) {
        let u = self.clone();
        ctx.request_pick_files(
            PickDialog::new().title("选择要发送的文件"),
            move |p| match p {
                Some(ps) => {
                    let all = ps
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    let (paths, over) = limit_paths(all);
                    u.xfer.send_err.set(if over {
                        SEND_LIMIT_HINT.into()
                    } else {
                        String::new()
                    });
                    u.xfer.send_paths.set(paths);
                }
                None => crate::file_pick::report_failure(|m| u.xfer.send_err.set(m.to_string())),
            },
        );
    }

    fn send_file(&self) {
        let x = &self.xfer;
        let peer = x.send_peers.with(|p| {
            p.get(x.send_pick.get())
                .filter(|(_, _, c)| can_send_to(*c))
                .map(|(k, _, _)| k.clone())
        });
        let paths = x.send_paths.get();
        let (Some(peer), false) = (peer, paths.is_empty()) else {
            x.send_err.set("请选择设备与文件".to_string());
            return;
        };
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        x.send_busy.set(true);
        x.send_err.set(String::new());
        std::thread::spawn(move || {
            let o = send_all(&paths, |path| {
                rpc::call_core(
                    "sync.command",
                    &json!({ "op": "transfer_send", "args": { "peer": peer, "path": path } }),
                )
                .map(|_| ())
            });
            let text = send_outcome_text(paths.len(), &o);
            let _ = tx.send(SyncMsg::Transfer {
                op: "transfer_send",
                id: String::new(),
                result: Ok(json!({ "ok": o.ok, "left": o.left, "err": text })),
            });
        });
    }

    fn on_send_reply(&self, ctx: &mut EventCtx, r: Result<Value, String>) {
        let x = &self.xfer;
        x.send_busy.set(false);
        let r = match r {
            Ok(v) => v,
            Err(e) => {
                x.send_err.set(fail_text("发送失败", &e));
                return;
            }
        };
        let ok = r["ok"].as_u64().unwrap_or(0);
        if ok > 0 {
            self.refresh_status();
            self.refresh_transfer_list();
        }
        match r["err"].as_str() {
            None => {
                x.send_dialog.set(false);
                ctx.toast_ok("已发出，等待对方接收");
            }
            Some(text) => {
                let left: Vec<String> = r["left"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                x.send_paths.set(left);
                x.send_err.set(text.to_string());
            }
        }
    }

    /// mock 截图钩子：`WIND_RPC_MOCK_SYNC_XFER=send|recv|clear` 直接打开对应对话框。
    pub(super) fn mock_transfer_jump(&self, to: &str) {
        match to {
            "send" => {
                self.open_send_dialog();
                let n = std::env::var("WIND_RPC_MOCK_SEND_FILES")
                    .ok()
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1);
                let all = ["季度报告.pdf", "会议纪要.docx", "现场照片.zip", "预算.xlsx"];
                self.xfer.send_paths.set(
                    (0..n)
                        .map(|i| format!("/home/me/文档/{}", all[i % all.len()]))
                        .collect(),
                );
            }
            "recv" => self.open_recv_dialog(),
            "records" => self.open_records_dialog(),
            "clear" => self.open_xfer_clear_dialog(),
            _ => {}
        }
    }
}

fn list_params() -> Value {
    json!({ "op": "transfer_list", "args": {} })
}

fn peers_params() -> Value {
    json!({ "op": "clip_peers", "args": {} })
}

// ───────────────────────────── 界面 ─────────────────────────────

fn vis(f: impl Fn() -> bool + 'static) -> crate::widgets::Vis {
    Rc::new(f)
}

/// 设备互联卡里「文件互传」这一块：小标题、子开关、接收设置、发送入口与传输记录入口。
/// 总开关关着时整块不显示；子开关关着时只剩开关一行。记录列表在对话框里（见 [`records_dialog`]）。
pub(super) fn transfer_items(ui: &SyncUi) -> Vec<CardItem> {
    let x = ui.xfer.clone();
    let (files_on, hub_on) = (ui.clip.files, ui.clip.enabled);
    let u_files = ui.clone();
    let (u_open, u_recv, u_send, u_rec) = (ui.clone(), ui.clone(), ui.clone(), ui.clone());
    let head = move || block_vis(hub_on.get(), files_on.get()).head;
    let body = move || block_vis(hub_on.get(), files_on.get()).body;
    vec![
        CardItem::HeadingWhen(FILES_TITLE.into(), vis(head)),
        CardItem::RowWhen(
            setting_row(
                ROW_ENABLE,
                Some(FILES_DESC),
                Element::switch(files_on)
                    .on_switch_change(move |_ctx, on| u_files.set_clip_files(on)),
            ),
            vis(head),
        ),
        CardItem::RowWhen(
            setting_row_desc_signal(
                ROW_RECV,
                x.summary,
                Element::row()
                    .cross(Align::Center)
                    .spacing(8)
                    .child(btn2(BTN_OPEN_DIR).on_click(move |ctx| {
                        if let Err(e) = u_open.open_recv_dir() {
                            ctx.toast_err(e);
                        }
                    }))
                    .child(btn2("修改…").on_click(move |_| u_recv.open_recv_dialog())),
            ),
            vis(body),
        ),
        CardItem::RowWhen(
            setting_row(
                ROW_SEND,
                Some(SEND_DESC),
                btn(BTN_SEND).on_click(move |_| u_send.open_send_dialog()),
            ),
            vis(body),
        ),
        CardItem::RowWhen(
            setting_row_desc_signal(
                ROW_RECORDS,
                x.records_summary,
                btn2(BTN_RECORDS).on_click(move |_| u_rec.open_records_dialog()),
            ),
            vis(body),
        ),
    ]
}

/// 传输记录对话框：固定宽高（列表区内部滚动）；清理、刷新放在底栏。
fn records_dialog(ui: &SyncUi) -> Element {
    let x = ui.xfer.clone();
    let visible = x.records_dialog;
    let (rows, rev, busy) = (x.rows, x.rows_rev, x.busy);
    let u_list = ui.clone();
    let list = Element::switcher(rev, move |_| {
        let rows = rows.get();
        if rows.is_empty() {
            return Element::col()
                .width_match()
                .height(LIST_HEIGHT)
                .cross(Align::Center)
                .child(Element::leaf().weight(1.0))
                .child(
                    Element::label(RECORDS_EMPTY)
                        .font_size(12.5)
                        .fg_role(Role::TextMuted),
                )
                .child(Element::leaf().weight(1.0));
        }
        let now = now_ms();
        let today = chrono::Local::now().date_naive();
        let mut col = Element::col().width_match();
        for (i, r) in rows.iter().take(LIST_MAX).enumerate() {
            let row = list_row_el(&u_list, r, now, today, busy);
            col = col.child(if i == 0 { card_pad(row) } else { list_row(row) });
        }
        if let Some(t) = list_more_text(rows.len()) {
            col = col.child(muted(&t).padding_xy(16, 8));
        }
        col
    });
    let b = Element::scroll()
        .width_match()
        .height(LIST_HEIGHT)
        .child(list);
    let (u_clear, u_refresh) = (ui.clone(), ui.clone());
    let footer = Element::row()
        .spacing(8)
        .child(btn2(BTN_CLEAR).on_click(move |_| u_clear.open_xfer_clear_dialog()))
        .child(btn2(BTN_REFRESH).on_click(move |_| {
            u_refresh.refresh_status();
            u_refresh.refresh_transfer_list();
        }))
        .child(btn("关闭").on_click(move |_| visible.set(false)));
    Element::dialog_closable(
        visible,
        dialog_frame_w(RECORDS_W, ROW_RECORDS, b, footer),
        move |_| visible.set(false),
    )
}

fn list_row_el(
    ui: &SyncUi,
    r: &Row,
    now: u64,
    today: NaiveDate,
    busy: Signal<Vec<String>>,
) -> Element {
    let (dir, peer) = match r.dir {
        Direction::In => ("来自", r.peer.as_str()),
        Direction::Out => ("发给", r.peer.as_str()),
    };
    let mut detail = format!("{dir} {peer} · {}", size_text(r.size));
    let resend = resend_state(r, std::path::Path::new(&r.path).exists());
    if let Some(t) = r.ts_ms.and_then(local_time) {
        detail.push_str(" · ");
        detail.push_str(&time_text(t, today));
    }
    if r.state == TransferState::Pending
        && r.dir == Direction::In
        && let Some(t) = r.expires_at_ms
        && t > now
    {
        // 卡上不走秒：写作废的时刻
        if let Some(at) = local_time(t) {
            detail.push_str(&format!(" · {} 前有效", at.format("%H:%M")));
        }
    }
    if resend == Resend::Gone {
        detail.push_str(" · ");
        detail.push_str(SRC_GONE_NOTE);
    }
    let mut title = Element::row().cross(Align::Center).spacing(8).child(
        Element::label(r.name.as_str())
            .font_size(13.5)
            .fg_role(Role::Text)
            .max_lines(1),
    );
    if r.risky {
        title = title.child(Element::badge_intent("可执行文件", Intent::Warning));
    }
    let left = Element::col().weight(1.0).spacing(3).child(title).child(
        Element::label(detail)
            .font_size(12.0)
            .fg_role(Role::TextMuted)
            .max_lines(1),
    );
    let state_role = match r.state {
        TransferState::Failed => Role::Danger,
        TransferState::Pending if r.dir == Direction::In && !r.expired(now) => Role::Warning,
        _ => Role::TextMuted,
    };
    let mut right = Element::row().cross(Align::Center).spacing(8);
    if r.state == TransferState::Active {
        right = right.child(
            Element::progress(signal(progress(r.done, r.size)))
                .width(110)
                .height(6),
        );
    }
    right = right.child(
        Element::label(state_text(r, now))
            .font_size(12.5)
            .fg_role(state_role)
            .max_lines(1),
    );
    let acts = row_actions(r, now);
    let idle = {
        let id = r.id.clone();
        move || !busy.with(|b| b.contains(&id))
    };
    let op_btn = |label: &str, primary: bool, op: &'static str| {
        let (u, id) = (ui.clone(), r.id.clone());
        let b = if primary { btn(label) } else { btn2(label) };
        b.enabled_when(idle.clone())
            .on_click(move |_| u.transfer_op(op, &id))
    };
    if acts.accept {
        right = right.child(op_btn("接受", true, "transfer_accept"));
    }
    if acts.reject {
        right = right.child(op_btn("拒绝", false, "transfer_reject"));
    }
    if acts.cancel {
        right = right.child(op_btn("取消", false, "transfer_cancel"));
    }
    if r.state == TransferState::Done && r.dir == Direction::In && !r.path.is_empty() {
        let (u, id) = (ui.clone(), r.id.clone());
        right = right.child(btn2("打开所在文件夹").on_click(move |_| u.reveal_transfer(&id)));
    }
    if resend != Resend::Hidden {
        let (u, path) = (ui.clone(), r.path.clone());
        right = right.child(
            btn2("再次发送")
                .enabled(resend == Resend::Ready)
                .on_click(move |ctx| u.resend_file(ctx, &path)),
        );
    }
    Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(12)
        .padding_xy(0, 10)
        .child(left)
        .child(right)
}

/// 本块的对话框。
pub(super) fn transfer_dialogs(ui: &SyncUi) -> Vec<Element> {
    vec![
        recv_dialog(ui),
        send_dialog(ui),
        records_dialog(ui),
        // 清理确认叠在记录框之上
        clear_dialog(ui),
    ]
}

fn clear_dialog(ui: &SyncUi) -> Element {
    let x = &ui.xfer;
    let (visible, busy, err) = (x.clear_dialog, x.clear_busy, x.clear_err);
    let u_ok = ui.clone();
    let b = body().child(muted(CLEAR_DESC)).child(
        Element::label_signal(err)
            .font_size(12.5)
            .fg_role(Role::Danger)
            .width_match()
            .max_lines(3)
            .visible_when(move || !err.get().is_empty()),
    );
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            Element::button("清理")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_ok.clear_xfer_records()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame_w(440, "清理传输记录", b, footer),
        move |_| visible.set(false),
    )
}

fn body() -> Element {
    Element::col().width_match().padding_xy(18, 14).spacing(10)
}

fn recv_dialog(ui: &SyncUi) -> Element {
    let x = &ui.xfer;
    let visible = x.recv_dialog;
    let (u_pick, u_reset, u_save, busy) = (ui.clone(), ui.clone(), ui.clone(), ui.busy);
    let (dir, recv_err) = (x.recv_dir, x.recv_err);
    let b = body()
        .child(super::dialogs::field(
            ROW_DIR,
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(
                    Element::label_signal(x.recv_dir_text)
                        .font_size(12.5)
                        .fg_role(Role::Text)
                        .max_lines(2)
                        .weight(1.0),
                )
                .child(btn2("选择…").on_click(move |ctx| u_pick.pick_recv_dir(ctx)))
                .child(
                    btn2("恢复默认")
                        .visible_when(move || !dir.get().trim().is_empty())
                        .on_click(move |_| u_reset.reset_recv_dir()),
                ),
        ))
        .child(super::dialogs::field(
            ROW_AUTO,
            Element::number_input(x.recv_auto, 1.0, 2048.0, 1.0).unit("MB"),
        ))
        .child(muted(AUTO_DESC))
        .child(super::dialogs::field(
            ROW_MAX,
            Element::number_input(x.recv_max, 1.0, 2048.0, 1.0).unit("MB"),
        ))
        .child(muted(MAX_DESC))
        .child(
            Element::label_signal(x.recv_err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(3)
                .visible_when(move || !recv_err.get().is_empty()),
        );
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            btn("保存")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_save.save_recv_settings()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame_w(480, "互传文件 · 接收设置", b, footer),
        move |_| visible.set(false),
    )
}

fn send_dialog(ui: &SyncUi) -> Element {
    let x = &ui.xfer;
    let visible = x.send_dialog;
    let (peers, pick, paths, err) = (x.send_peers, x.send_pick, x.send_paths, x.send_err);
    let (sending, loading) = (x.send_busy, x.send_loading);
    let (u_pick, u_send, u_refresh) = (ui.clone(), ui.clone(), ui.clone());
    let list = Element::switcher(peers, move |ps: Vec<(String, String, PeerCaps)>| {
        if ps.is_empty() {
            return muted("附近没有同一互通圈的在线设备。");
        }
        let mut col = Element::col().width_match().spacing(6);
        for (i, (_, label, caps)) in ps.iter().enumerate() {
            let text = match send_peer_mark(*caps) {
                Some(m) => format!("{label} · {m}"),
                None => label.clone(),
            };
            col = col.child(Element::radio(text, pick, i).enabled(can_send_to(*caps)));
        }
        let caps: Vec<PeerCaps> = ps.iter().map(|p| p.2).collect();
        if let Some(h) = send_none_hint(&caps) {
            col = col.child(tone(h, Role::Warning));
        }
        col
    });
    let b = body()
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .child(
                    Element::label("发给")
                        .font_size(12.5)
                        .fg_role(Role::Text)
                        .weight(1.0),
                )
                .child(
                    btn2(BTN_REFRESH)
                        .enabled_when(move || !loading.get())
                        .on_click(move |_| u_refresh.refresh_send_peers()),
                ),
        )
        .child(muted("正在查找附近设备…").visible_when(move || loading.get()))
        .child(list.visible_when(move || !loading.get()))
        .child(muted(PHONE_FOREGROUND_HINT))
        .child(super::dialogs::field(
            "文件",
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(
                    Element::label_signal(paths.map(|p| send_files_text(p)))
                        .font_size(12.5)
                        .fg_role(Role::Text)
                        .max_lines(2)
                        .weight(1.0),
                )
                .child(
                    btn2("清除")
                        .visible_when(move || paths.with(|p| p.len() > 1))
                        .on_click(move |_| paths.set(Vec::new())),
                )
                .child(btn2("选择…").on_click(move |ctx| u_pick.pick_send_file(ctx))),
        ))
        .child(
            Element::label_signal(err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(4)
                .visible_when(move || !err.get().is_empty()),
        );
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            btn("发送")
                .enabled_when(move || {
                    !sending.get()
                        && peers.with(|p| p.iter().any(|(_, _, c)| can_send_to(*c)))
                        && !paths.with(|p| p.is_empty())
                })
                .on_click(move |_| u_send.send_file()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame_w(480, "发送文件", b, footer),
        move |_| visible.set(false),
    )
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
