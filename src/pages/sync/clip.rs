//! 同步页的「剪贴板」卡：局域网剪贴板同步的开关、附近设备与配对入口
//! （设计见 `WindInput/docs/design/sync-clipboard.md` §3.1、§6、§8）。
//!
//! - 开关打开前先弹说明框；确认后先写设置、再按需生成本地密钥（见 [`clip_enable_steps`]）。
//! - 附近设备与配对窗口状态都来自 `clip_peers`：开着时由一条后台线程轮询（平时 8 秒，配对框开着 1 秒），
//!   结果经 [`SyncMsg::ClipPeers`] 回 UI 线程。
//! - 配对码只出现在「添加设备」框里（发码端）与「加入设备」框的输入里；框关即清，不进日志、不进提示。
//! - 互通圈三态（core `key_state`，设计 §3.1–3.2）：「添加设备」任何状态都给；「加入设备」在 A（自由）直接加入，
//!   B（在圈里）先确认会离开当前互通圈，C（文件同步锁定）灰掉并在行说明里写原因与办法。
//!   C 态或附近已有同圈设备时另加一行说明（不替换按钮）；状态行尾显示圈号（与状态值同一行）。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use super::dialogs::{btn, btn2, dialog_frame_w, muted, tone};
use super::transfer::block_vis;
use super::{SyncMsg, SyncUi, model::*, page::NAV, set_changed};
use crate::rpc;
use crate::widgets::{
    CardItem, card_pad, list_row, section_items, setting_row, setting_row_desc_signal,
    setting_row_with_tip,
};
use wind_sync_ipc::{CLIP_IMAGE_DEFAULT_MB, CLIP_IMAGE_MAX_MB};

/// 总开关：设备互联（同步剪贴板与文件互传都挂在它下面，以后还会加云端中转）。
pub(super) const HUB_TITLE: &str = "设备互联";
pub(super) const HUB_DESC: &str = "同步剪贴板、互传文件";
/// 子功能：同步剪贴板。
pub(super) const CLIP_TITLE: &str = "同步剪贴板";
pub(super) const ROW_CLIP_ENABLE: &str = "启用";
pub(super) const CLIP_DESC: &str = "同步复制的文字与图片";
pub(super) const ROW_AUTO_WRITE: &str = "自动写入剪贴板";
pub(super) const AUTO_WRITE_DESC: &str = "收到后写入剪贴板；关闭则输入 cojt 取用";
pub(super) const ROW_IMAGES: &str = "同步图片";
pub(super) const IMAGES_DESC: &str = "仅同一局域网内；上限见「更多选项」";
pub(super) const ROW_NOTIFY: &str = "接收提示";
pub(super) const NOTIFY_DESC: &str =
    "收到时弹出提示：完整（说明怎么取用）、简短（只说来源）或不提示";
pub(super) const ROW_ADVANCED: &str = "更多选项";
pub(super) const ADVANCED_DESC: &str = "接收提示、单张图片上限";
pub(super) const BTN_ADVANCED: &str = "更多选项…";
pub(super) const ROW_IMAGE_MAX: &str = "单张图片上限";
pub(super) const IMAGE_MAX_HINT: &str = "仅同一局域网内同步；大图传输较慢";
pub(super) const ROW_PAIR: &str = "设备配对";
pub(super) const PAIR_DESC: &str = "给新设备配对，或加入另一台的互通圈";
/// C 态「加入设备」灰掉时，行说明换成这句（原因 + 办法）。
pub(crate) const JOIN_LOCKED_REASON: &str = "已在用同步库：到同步密钥或重置远端指定同一把";
pub(super) const BTN_PAIR_ADD: &str = "添加设备…";
pub(super) const BTN_PAIR_JOIN: &str = "加入设备…";
/// 设备互联标题角标里的局域网说明。
pub(super) const CLIP_SUBNET_HINT: &str = "只在同一局域网内同步，不同网段互相看不到";

/// 首次打开的说明（设计稿 §8，加上取用方式）。
pub(super) const CLIP_INTRO: &str = "复制的文字会端到端加密后，只发给同一局域网内、持有同一把同步密钥的设备，不经过服务器。\n\
被密码管理器标记的内容不会发送。\n\
其他设备收到的内容默认不写进剪贴板，在输入框里输入 cojt 取用；打开「自动写入剪贴板」后可直接粘贴。收到时的提示可在「接收提示」里改为简短或关闭。\n\
Windows 首次使用时可能弹出防火墙提示，请选择「专用网络」；当前网络为公用网络时其他设备连不进来，本机只能发送。";

/// 同圈里另有一台设备号与本机相同的设备（同型号手机常见）。
const ID_CONFLICT_HINT: &str = "局域网里另有一台设备与本机设备号相同，会互相收不全。请在其中一台上点「加入设备」加入另一台，加入时会自动换号";
/// Windows 上的防火墙说明（角标里）。
const FIREWALL_HINT: &str = "若曾弹出 Windows 防火墙提示，请允许「专用网络」";

/// B 态加入前的确认（A 态不问：本机密钥没给过别人，换掉不影响任何设备）。
pub(super) const REPLACE_WARN: &str = "加入后本机会离开当前互通圈，与原来圈里的设备不再互通。";
/// 发码框里的说明：加入方只拿到密钥。
pub(crate) const HOST_NO_CREDENTIALS: &str = "对方只会拿到同步密钥，不会拿到本机的存储设置与密码。";

/// 同一个码最多输错几次（与发码端一致）。
const MAX_TRIES: u32 = 3;
pub(crate) const ROLLBACK_OP: &str = "clip_rollback";
const EXHAUSTED_TEXT: &str =
    "这个配对码已作废（输错次数过多）。请在原设备上重新打开「添加设备」，再输入新的码。";
const CLOSED_TEXT: &str =
    "对方的配对窗口已关闭（超时、已作废或被取消）。请在原设备上重新打开「添加设备」。";

const FILES_ON_ADVICE: &str = "这台设备的文件同步正在使用另一把同步密钥，不能被配对码换掉。要让两台设备互通，可在「添加设备」的那台设备上导入本机的配置文本（它的存储设置也会一并换成本机的）；或先在本机关闭文件同步再加入（本机会离开原来的同步库）。";
/// C 态的说明行：同库设备不用配对。
pub(crate) const SHARED_KEY_NOTE: &str = "同库设备开启「设备互联」后，局域网内自动互通。";
/// A / B 态、附近已有同圈设备时的说明行（它们不一定是经文件同步共用的密钥，不能沿用上一句）。
pub(crate) const NEARBY_SAME_CIRCLE_NOTE: &str = "附近设备已在同一互通圈，无需配对。";
/// 加入时发现两台本就是同一把密钥。
pub(crate) const ALREADY_SHARED_TEXT: &str = "已在同一个互通圈，无需配对";

// ───────────────────────────── 纯逻辑 ─────────────────────────────

/// 配对窗口状态（`clip_peers.window.state`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WinState {
    Open,
    Paired,
    Exhausted,
    Expired,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowView {
    pub state: WinState,
    pub attempts_left: u32,
    pub expires_in: u64,
}

/// `clip_peers` 的回执。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PeersView {
    /// 同圈在线设备。
    pub peers: Vec<PeerInfo>,
    /// 正开着配对窗口的设备号。
    pub pairing: Vec<String>,
    pub window: Option<WindowView>,
    /// 同圈里有设备号与本机相同的设备。
    pub id_conflict: bool,
}

/// 对端当前能做什么。回复里缺这几个字段（旧版同步进程）按「都开着、版本兼容」处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PeerCaps {
    /// 对方开着「同步剪贴板」。
    pub text: bool,
    /// 对方开着「文件互传」。
    pub files: bool,
    /// false = 与本机版本硬不兼容，需升级；此时 text / files 视为都不可用。
    pub compat: bool,
}

impl Default for PeerCaps {
    fn default() -> Self {
        Self {
            text: true,
            files: true,
            compat: true,
        }
    }
}

/// 同圈在线的一台设备。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PeerInfo {
    pub dev: String,
    /// 实例号（撞号时只有它能区分）；旧服务没有就用设备号。
    pub key: String,
    pub caps: PeerCaps,
}

/// 「附近设备」第二行：兼容时「在线 / 设备号 xxx」后按对方的开关补一小段；不兼容时只提示升级。
pub(crate) fn peer_detail(dev: &str, title: &str, caps: PeerCaps) -> String {
    if !caps.compat {
        return PEER_INCOMPAT.to_string();
    }
    let mut s = if dev == title {
        "在线".to_string()
    } else {
        format!("设备号 {dev}")
    };
    match (caps.text, caps.files) {
        (true, true) => {}
        (false, true) => s.push_str(" · 未开同步剪贴板"),
        (true, false) => s.push_str(" · 未开文件互传"),
        (false, false) => s.push_str(" · 未开同步剪贴板与文件互传"),
    }
    s
}

pub(crate) const PEERS_NONE: &str = "没有附近设备";
pub(super) const BTN_VIEW: &str = "查看…";
pub(crate) const ROW_PEERS: &str = "附近设备";
const PEERS_W: i32 = 600;
const PEERS_LIST_H: i32 = 360;

/// 「附近设备」行的摘要：「3 台在线」，有版本不兼容的再附「，1 台需升级」。
pub(crate) fn peers_summary(ps: &[(String, String, PeerCaps)]) -> String {
    if ps.is_empty() {
        return PEERS_NONE.to_string();
    }
    let old = ps.iter().filter(|p| !p.2.compat).count();
    let mut s = format!("{} 台在线", ps.len());
    if old > 0 {
        s.push_str(&format!("，{old} 台需升级"));
    }
    s
}

pub(crate) const PEER_INCOMPAT: &str = "版本不兼容，请升级清风输入法";

pub(crate) fn parse_peers(v: &Value) -> PeersView {
    let peers = v
        .get("peers")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let dev = p.get("dev").and_then(Value::as_str)?;
                    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(true);
                    Some(PeerInfo {
                        dev: dev.to_string(),
                        key: p
                            .get("key")
                            .and_then(Value::as_str)
                            .unwrap_or(dev)
                            .to_string(),
                        caps: PeerCaps {
                            text: flag("text"),
                            files: flag("files"),
                            compat: flag("compat"),
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let devs = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|p| p.get("dev").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let window = v.get("window").filter(|w| w.is_object()).map(|w| {
        let n = |k: &str| w.get(k).and_then(Value::as_u64).unwrap_or(0);
        WindowView {
            state: match w.get("state").and_then(Value::as_str) {
                Some("open") => WinState::Open,
                Some("paired") => WinState::Paired,
                Some("exhausted") => WinState::Exhausted,
                Some("expired") => WinState::Expired,
                // 不认识的状态按已关处理：框跟着关，比一直开着一个失效的码稳妥
                _ => WinState::Closed,
            },
            attempts_left: n("attempts_left").min(u32::MAX as u64) as u32,
            expires_in: n("expires_in"),
        }
    });
    PeersView {
        peers,
        pairing: devs("pairing"),
        window,
        id_conflict: v
            .get("id_conflict")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// 卡底的补充说明（只在需要时出现）：目前只有同圈撞号；局域网与防火墙说明已收进标题角标（[`hub_tip_text`]）。
pub(crate) fn status_note(enabled: bool, id_conflict: bool) -> Option<String> {
    (enabled && id_conflict).then(|| ID_CONFLICT_HINT.to_string())
}

/// 「设备互联」标题角标的悬浮内容：随状态变化的配对说明（空则略）+ 常驻的局域网说明，Windows 再加防火墙。
pub(crate) fn hub_tip_text(pair_note: &str, windows: bool) -> String {
    let mut lines = Vec::new();
    if !pair_note.is_empty() {
        lines.push(pair_note.to_string());
    }
    lines.push(if windows {
        format!("{CLIP_SUBNET_HINT}。{FIREWALL_HINT}")
    } else {
        format!("{CLIP_SUBNET_HINT}。")
    });
    lines.join("\n")
}

/// 更多选项框保存：接收提示档与单张上限（取整夹到 1..=200）一并与已保存的比；都没变为 `None`。
pub(crate) fn advanced_plan(
    saved: &Form,
    draft_mb: f64,
    notify_idx: usize,
) -> Option<(ClipForm, Vec<Step>)> {
    let mb = clamp_clip_image_mb(draft_mb);
    let n = clip_notify_from_index(notify_idx);
    (saved.clip.image_max_mb != mb || saved.clip.notify != n).then(|| {
        let clip = ClipForm {
            image_max_mb: mb,
            notify: n,
            ..saved.clip.clone()
        };
        (
            clip,
            clip_option_steps(saved, |c| {
                c.image_max_mb = mb;
                c.notify = n;
            }),
        )
    })
}

/// 加入成功的提示；与对方同号时本机已自动换号，说清新号。
pub(crate) fn joined_text(v: &Value) -> String {
    if v.get("already_shared").and_then(Value::as_bool) == Some(true) {
        return ALREADY_SHARED_TEXT.to_string();
    }
    let base = "已加入对方的互通圈，本机现在与它互联";
    match v.get("device").and_then(Value::as_str) {
        Some(dev) if v.get("renamed").and_then(Value::as_bool) == Some(true) => {
            format!("{base}；本机设备号与对方相同，已改为 {dev}")
        }
        _ => base.to_string(),
    }
}

/// 配对两个按钮各自可不可用（不含「忙」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PairButtons {
    pub add: bool,
    pub join: bool,
}

/// 总开关能不能拨：只看有没有装同步组件。忙不忙不进来——命令在途时控件不变灰（变灰再恢复会闪），
/// 由各处理函数自己挡下并让开关回弹。
pub(crate) fn hub_switch_enabled(installed: bool) -> bool {
    installed
}

/// 「添加设备」任何状态都可用（C 态发码，对方只拿到密钥）；「加入设备」只有 C 态不可用。
pub(crate) fn pair_buttons(state: KeyState) -> PairButtons {
    PairButtons {
        add: true,
        join: state != KeyState::Locked,
    }
}

/// 配对行的说明：C 态换成「为什么不能加入、该怎么办」。
pub(crate) fn pair_desc(state: KeyState) -> &'static str {
    if pair_buttons(state).join {
        PAIR_DESC
    } else {
        JOIN_LOCKED_REASON
    }
}

/// 配对行下的附加说明（不替换按钮）：C 态说同库设备自动互通；否则附近已有同圈设备时说明不用再配对。
pub(crate) fn pair_note(state: KeyState, peers: usize) -> &'static str {
    if state == KeyState::Locked {
        SHARED_KEY_NOTE
    } else if peers > 0 {
        NEARBY_SAME_CIRCLE_NOTE
    } else {
        ""
    }
}

/// 状态行尾的圈号；没有密钥时为空。
pub(crate) fn circle_label(circle: &str) -> String {
    if circle.is_empty() {
        String::new()
    } else {
        format!("互通圈 {circle}")
    }
}

/// 设备显示名：名册里有就用名册的名字，没有（没开文件同步时没有名册）用设备号。
pub(crate) fn peer_title(dev: &str, roster: &[DeviceView]) -> String {
    roster
        .iter()
        .find(|d| d.id == dev && !d.name.trim().is_empty())
        .map(|d| d.name.clone())
        .unwrap_or_else(|| dev.to_string())
}

/// 卡里的状态行（单行；较长的说明另见 [`status_note`]）。`err` 是最近一次读附近设备失败的原因。
pub(crate) fn status_line(enabled: bool, peers: usize, err: &str) -> String {
    if !enabled {
        return "未启用".to_string();
    }
    let head = "已启用 · 仅局域网";
    if !err.is_empty() {
        format!("{head} · {err}")
    } else if peers == 0 {
        format!("{head} · 附近没有其他设备")
    } else {
        format!("{head} · 附近 {peers} 台设备")
    }
}

pub(crate) fn countdown_text(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// 配对窗口结束时的提示；`None` = 用户自己取消，不提示。
fn end_toast(s: WinState) -> Option<(bool, String)> {
    match s {
        WinState::Paired => Some((true, "已添加设备".to_string())),
        WinState::Exhausted => Some((false, "配对码输错次数过多，已作废".to_string())),
        WinState::Expired => Some((false, "配对码已过期".to_string())),
        WinState::Open | WinState::Closed => None,
    }
}

/// 该不该轮询：剪贴板同步开着、且设置端停在同步页。
pub(crate) fn poll_wanted(enabled: bool, on_sync_page: bool) -> bool {
    enabled && on_sync_page
}

/// 两轮之间等多久（毫秒）：只有配对框开着才 1 秒一轮；出错一律退避到 8 秒。
pub(crate) fn poll_every_ms(pairing_dialog_open: bool, failed: bool) -> u64 {
    if pairing_dialog_open && !failed {
        1000
    } else {
        8000
    }
}

/// 「加入设备」点下后的去向。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JoinPlan {
    Reject(String),
    /// 本机在别的互通圈里（B）：先让用户确认会离开它。
    Confirm,
    Send,
}

fn code_ok(code: &str) -> bool {
    let c = code.trim();
    c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn join_plan(state: KeyState, peer: Option<&str>, code: &str) -> JoinPlan {
    // 按钮在 C 态已灰掉；状态在框开着时变了也不发
    if !pair_buttons(state).join {
        return JoinPlan::Reject(JOIN_LOCKED_REASON.to_string());
    }
    if peer.is_none() {
        return JoinPlan::Reject("请先在列表里选择要加入的设备".to_string());
    }
    if !code_ok(code) {
        return JoinPlan::Reject("请输入对方设备上显示的 6 位数字".to_string());
    }
    // 只有 B 要确认：A 的密钥没给过别人，换掉不影响任何设备；对方若本就同圈，后端回「无需配对」
    if state == KeyState::Circle {
        JoinPlan::Confirm
    } else {
        JoinPlan::Send
    }
}

pub(crate) fn join_step(peer: &str, code: &str) -> Step {
    (
        "sync.command",
        json!({ "op": "pair_join", "args": { "code": code.trim(), "peer": peer } }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinFail {
    WrongCode,
    Closed,
    NotFound,
    FilesOn,
    Other,
}

/// 把同步进程的失败原因（见 `apps/sync` 的 `runner/lan.rs`、`clip/pairing.rs`）翻成可操作的话。
pub(crate) fn join_error(e: &str) -> (JoinFail, String) {
    // 次序有讲究：「配对码不对，或对方的配对窗口已关闭」里也含「窗口已关闭」。
    // 加入端永远收不到「已作废」：宿主作废后撤下公告，再连就是连接失败；作废靠连续错码次数推断。
    if e.contains("配对码不对") {
        (
            JoinFail::WrongCode,
            "配对码不对，请核对对方设备上显示的 6 位数字后重输。".into(),
        )
    } else if e.contains("窗口已关闭") || e.contains("连接配对设备失败") {
        (JoinFail::Closed, CLOSED_TEXT.into())
    } else if e.contains("没找到该设备") {
        (
            JoinFail::NotFound,
            "没找到该设备，请确认对方正开着「添加设备」窗口，且两台设备在同一局域网。".into(),
        )
    } else if e.contains("另一把同步密钥") || e.contains("本机已开启文件同步") {
        (JoinFail::FilesOn, FILES_ON_ADVICE.into())
    } else if e.contains("同步进程未运行") {
        (
            JoinFail::Other,
            "同步进程未运行，请先打开上方的「设备互联」开关".into(),
        )
    } else {
        (JoinFail::Other, format!("加入失败：{e}"))
    }
}

// ───────────────────────────── 界面状态 ─────────────────────────────

/// 轮询线程的开关（线程里不能碰 `Rc`/`Signal`，用原子量传话）。
#[derive(Default)]
struct Poll {
    /// 线程在跑。
    alive: AtomicBool,
    /// 该轮询：剪贴板同步开着、且设置端正停在同步页。
    want: AtomicBool,
    /// 剪贴板同步开着。
    enabled: AtomicBool,
    /// 设置端停在同步页。
    page: AtomicBool,
    /// 配对框开着：1 秒一轮。
    fast: AtomicBool,
    /// 立刻再取一次。
    kick: AtomicBool,
}

#[derive(Clone)]
pub(super) struct ClipUi {
    pub enabled: Signal<bool>,
    pub auto_write: Signal<bool>,
    pub images: Signal<bool>,
    /// 同步剪贴板子开关、文件互传子开关（只在总开关开着时生效）。
    pub text: Signal<bool>,
    pub files: Signal<bool>,
    pub status: Signal<String>,
    /// 卡底的补充说明；空则不显示。
    pub note: Signal<String>,
    /// 互通圈状态（来自同步状态）。
    pub key_state: Signal<KeyState>,
    /// 状态行尾的「互通圈 ab12cd」（[`circle_label`]）。
    pub circle: Signal<String>,
    /// 配对行的说明（[`pair_desc`]）。
    pub pair_desc: Signal<String>,
    /// 配对行下的附加说明（[`pair_note`]）；空则不显示。
    pub pair_note: Signal<String>,
    /// 「设备互联」标题角标的悬浮内容（[`hub_tip_text`]）。
    pub hub_tip: Signal<String>,
    pub adv_dialog: Signal<bool>,
    /// 高级选项框里的单张图片上限（MB）草稿；保存时才写。
    pub adv_image_mb: Signal<f64>,
    /// 更多选项框里的接收提示档（[`CLIP_NOTIFY_LABELS`] 的顺序）草稿；保存时才写。
    pub adv_notify: Signal<usize>,
    /// `(设备号, 显示名)`。
    pub peers: Signal<Vec<(String, String, PeerCaps)>>,
    /// 「附近设备」行的摘要（[`peers_summary`]）。
    pub peers_line: Signal<String>,
    pub peers_dialog: Signal<bool>,
    pub pairing: Signal<Vec<(String, String)>>,
    pub intro_dialog: Signal<bool>,
    pub host_dialog: Signal<bool>,
    pub host_code: Signal<String>,
    pub host_left: Signal<String>,
    pub host_note: Signal<String>,
    pub join_dialog: Signal<bool>,
    /// 选中设备在 `pairing` 里的下标（给单选组用）；以 `join_dev` 为准，列表重排时跟着走。
    pub join_pick: Signal<usize>,
    join_dev: Rc<RefCell<String>>,
    /// 连续错码：`(设备号, 次数)`。
    bad: Rc<RefCell<(String, u32)>>,
    pub join_code: Signal<String>,
    pub join_err: Signal<String>,
    pub replace_dialog: Signal<bool>,
    raw: Rc<RefCell<PeersView>>,
    err: Rc<RefCell<String>>,
    /// 在途的剪贴板设置写入，成功后成为已保存值。
    sent: Rc<Cell<Option<ClipForm>>>,
    toast: Rc<RefCell<Option<(bool, String)>>>,
    /// 每次新码回来 +1；轮询带着发起时的值，旧轮询的窗口状态不算数。
    epoch: Arc<AtomicU64>,
    poll: Arc<Poll>,
}

impl ClipUi {
    pub fn new() -> Self {
        ClipUi {
            enabled: signal(false),
            auto_write: signal(false),
            images: signal(false),
            text: signal(true),
            files: signal(true),
            status: signal(status_line(false, 0, "")),
            note: signal(String::new()),
            key_state: signal(KeyState::None),
            circle: signal(String::new()),
            pair_desc: signal(PAIR_DESC.to_string()),
            pair_note: signal(String::new()),
            hub_tip: signal(hub_tip_text("", cfg!(windows))),
            adv_dialog: signal(false),
            adv_image_mb: signal(CLIP_IMAGE_DEFAULT_MB as f64),
            adv_notify: signal(0),
            peers: signal(Vec::new()),
            peers_line: signal(peers_summary(&[])),
            peers_dialog: signal(false),
            pairing: signal(Vec::new()),
            intro_dialog: signal(false),
            host_dialog: signal(false),
            host_code: signal(String::new()),
            host_left: signal(String::new()),
            host_note: signal(String::new()),
            join_dialog: signal(false),
            join_pick: signal(0),
            join_dev: Rc::new(RefCell::new(String::new())),
            bad: Rc::new(RefCell::new((String::new(), 0))),
            join_code: signal(String::new()),
            join_err: signal(String::new()),
            replace_dialog: signal(false),
            raw: Rc::new(RefCell::new(PeersView::default())),
            err: Rc::new(RefCell::new(String::new())),
            sent: Rc::new(Cell::new(None)),
            toast: Rc::new(RefCell::new(None)),
            epoch: Arc::new(AtomicU64::new(0)),
            poll: Arc::new(Poll::default()),
        }
    }

    pub fn epoch_now(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// 取走待弹的提示 `(成功?, 文案)`；纯逻辑里没有 ctx，由 `on_msg` 取走弹出。
    pub fn take_toast(&self) -> Option<(bool, String)> {
        self.toast.borrow_mut().take()
    }

    fn say(&self, ok: bool, text: impl Into<String>) {
        *self.toast.borrow_mut() = Some((ok, text.into()));
    }
}

impl SyncUi {
    /// 已保存的设置落到剪贴板卡；开着就保证轮询线程在跑。
    pub(super) fn apply_clip_form(&self, f: &Form) {
        self.apply_xfer_form(f);
        set_changed(self.clip.enabled, f.clip.enabled);
        set_changed(self.clip.auto_write, f.clip.auto_write);
        set_changed(self.clip.images, f.clip.images);
        set_changed(self.clip.text, f.clip.text);
        set_changed(self.clip.files, f.clip.files);
        self.clip
            .poll
            .enabled
            .store(f.clip.enabled, Ordering::SeqCst);
        self.refresh_poll_want();
        if !f.clip.enabled {
            set_changed(self.clip.peers, Vec::new());
            set_changed(self.clip.pairing, Vec::new());
            *self.clip.err.borrow_mut() = String::new();
        }
        self.update_clip_status();
        self.ensure_clip_poll();
    }

    fn refresh_poll_want(&self) {
        let p = &self.clip.poll;
        p.want.store(
            poll_wanted(
                p.enabled.load(Ordering::SeqCst),
                p.page.load(Ordering::SeqCst),
            ),
            Ordering::SeqCst,
        );
    }

    /// 设置端切页：只在同步页上轮询；离开后停，附近设备的浏览也随之 5 分钟无人问津而被后端回收。
    pub(super) fn on_clip_tab(&self, on_sync_page: bool) {
        self.clip.poll.page.store(on_sync_page, Ordering::SeqCst);
        self.refresh_poll_want();
        if on_sync_page {
            self.clip.poll.kick.store(true, Ordering::SeqCst);
            self.ensure_clip_poll();
        }
    }

    /// 互通圈状态、圈号与配对行的说明：随同步状态与附近设备更新。都只在值变了才写——
    /// 状态每几秒到一次，`Signal::set` 不判等，同值也会让依赖它的行重排。
    pub(super) fn update_clip_circle(&self) {
        let (state, circle) = {
            let st = self.last_status.borrow();
            (st.key_state, circle_label(&st.circle))
        };
        let peers = self.clip.raw.borrow().peers.len();
        set_changed(self.clip.key_state, state);
        set_changed(self.clip.circle, circle);
        set_changed(self.clip.pair_desc, pair_desc(state).to_string());
        let note = pair_note(state, peers);
        set_changed(self.clip.pair_note, note.to_string());
        set_changed(self.clip.hub_tip, hub_tip_text(note, cfg!(windows)));
        self.update_key_card();
    }

    fn update_clip_status(&self) {
        self.update_clip_circle();
        let enabled = self.clip.enabled.get();
        let (peers, conflict) = {
            let raw = self.clip.raw.borrow();
            (raw.peers.len(), raw.id_conflict)
        };
        let status = status_line(enabled, peers, &self.clip.err.borrow());
        set_changed(self.clip.status, status);
        let note = status_note(enabled, conflict).unwrap_or_default();
        set_changed(self.clip.note, note);
    }

    /// 剪贴板设置这会儿能不能写（传输卡的接收设置也走这条路）。
    pub(super) fn clip_can_send(&self) -> bool {
        self.can_send_now()
    }

    /// 写一份剪贴板设置；回执成功后它成为已保存值（见 [`Self::on_clip_command`]）。
    pub(super) fn clip_send_option(&self, clip: ClipForm, steps: Vec<Step>) {
        self.clip.sent.set(Some(clip));
        self.run_steps("clip", steps);
    }

    fn can_send_now(&self) -> bool {
        !self.busy.get() && self.has_channel() && !self.login_waiting()
    }

    /// 有没有通道可发命令（测试里开了发送记录也算有）。
    fn has_channel(&self) -> bool {
        #[cfg(test)]
        if super::SENT.with(|s| s.borrow().is_some()) {
            return true;
        }
        self.tx.borrow().is_some()
    }

    /// 开关被忙挡下时给一句提示（开关本身不再变灰，靠回弹加这句让人知道为什么没生效）。
    fn say_if_busy(&self) {
        if self.busy.get() {
            self.clip.say(false, "有操作正在进行，请稍后再试");
        }
    }

    // ── 开关 ──

    /// 开关被拨动。打开要先看说明，确认前开关保持关、什么都不发；关闭直接写。
    pub(super) fn set_clip_switch(&self, on: bool) {
        let saved = self.saved.borrow().clone();
        match clip_switch_request(&saved, on) {
            ClipSwitchAct::Confirm => {
                self.clip.enabled.set(false);
                self.clip.intro_dialog.set(true);
            }
            ClipSwitchAct::Send(steps) if self.can_send_now() => {
                self.clip.sent.set(Some(ClipForm {
                    enabled: false,
                    ..saved.clip.clone()
                }));
                self.clip.enabled.set(false);
                self.run_steps("clip_disable", steps);
            }
            // 忙或没接通道：开关退回已保存的状态
            ClipSwitchAct::Send(_) | ClipSwitchAct::Nothing => {
                self.say_if_busy();
                self.clip.enabled.set(saved.clip.enabled)
            }
        }
    }

    pub(super) fn cancel_clip_intro(&self) {
        self.clip.intro_dialog.set(false);
        self.clip.enabled.set(self.saved.borrow().clip.enabled);
    }

    pub(super) fn confirm_clip_intro(&self) {
        self.clip.intro_dialog.set(false);
        if !self.can_send_now() {
            self.clip.say(false, "有操作正在进行，请稍后再打开");
            return;
        }
        let saved = self.saved.borrow().clone();
        let has_key = self.last_status.borrow().has_key;
        self.clip.sent.set(Some(ClipForm {
            enabled: true,
            ..saved.clip.clone()
        }));
        self.clip.enabled.set(true);
        self.run_steps("clip_enable", clip_enable_steps(&saved, has_key));
    }

    /// 自动写入开关（即点即存）。
    pub(super) fn set_clip_auto_write(&self, on: bool) {
        let saved = self.saved.borrow().clone();
        if !self.can_send_now() || saved.clip.auto_write == on {
            self.say_if_busy();
            self.clip.auto_write.set(saved.clip.auto_write);
            return;
        }
        self.clip.sent.set(Some(ClipForm {
            auto_write: on,
            ..saved.clip.clone()
        }));
        self.run_steps("clip", clip_option_steps(&saved, |c| c.auto_write = on));
    }

    /// 图片开关（即点即存）。
    pub(super) fn set_clip_images(&self, on: bool) {
        let saved = self.saved.borrow().clone();
        if !self.can_send_now() || saved.clip.images == on {
            self.say_if_busy();
            self.clip.images.set(saved.clip.images);
            return;
        }
        self.clip.sent.set(Some(ClipForm {
            images: on,
            ..saved.clip.clone()
        }));
        self.run_steps("clip", clip_option_steps(&saved, |c| c.images = on));
    }

    /// 同步剪贴板子开关（即点即存）。
    pub(super) fn set_clip_text(&self, on: bool) {
        let saved = self.saved.borrow().clone();
        if !self.can_send_now() || saved.clip.text == on {
            self.say_if_busy();
            self.clip.text.set(saved.clip.text);
            return;
        }
        self.clip.sent.set(Some(ClipForm {
            text: on,
            ..saved.clip.clone()
        }));
        self.run_steps("clip", clip_option_steps(&saved, |c| c.text = on));
    }

    /// 文件互传子开关（即点即存）。
    pub(super) fn set_clip_files(&self, on: bool) {
        let saved = self.saved.borrow().clone();
        if !self.can_send_now() || saved.clip.files == on {
            self.say_if_busy();
            self.clip.files.set(saved.clip.files);
            return;
        }
        self.clip.sent.set(Some(ClipForm {
            files: on,
            ..saved.clip.clone()
        }));
        self.run_steps("clip", clip_option_steps(&saved, |c| c.files = on));
    }

    /// 打开更多选项框：草稿取已保存的值。
    pub(super) fn open_clip_advanced(&self) {
        let (mb, notify) = {
            let saved = self.saved.borrow();
            (saved.clip.image_max_mb, saved.clip.notify)
        };
        self.clip.adv_image_mb.set(mb as f64);
        self.clip.adv_notify.set(clip_notify_index(notify));
        self.clip.adv_dialog.set(true);
    }

    pub(super) fn close_clip_advanced(&self) {
        self.clip.adv_dialog.set(false);
    }

    /// 保存更多选项：值没变只关框；忙时提示稍后再存、框留着。
    pub(super) fn save_clip_advanced(&self) {
        let saved = self.saved.borrow().clone();
        let Some((clip, steps)) = advanced_plan(
            &saved,
            self.clip.adv_image_mb.get(),
            self.clip.adv_notify.get(),
        ) else {
            self.clip.adv_dialog.set(false);
            return;
        };
        if !self.can_send_now() {
            self.clip.say(false, "有操作正在进行，请稍后再保存");
            return;
        }
        self.clip.adv_dialog.set(false);
        self.clip.sent.set(Some(clip));
        self.run_steps("clip", steps);
    }

    /// 剪贴板设置命令（开、关、选项）的回执。
    pub(super) fn on_clip_command(&self, op: &str, ok: bool) {
        let sent = self.clip.sent.take();
        if ok {
            if let Some(c) = sent {
                self.saved.borrow_mut().clip = c;
                self.apply_clip_form(&self.saved.borrow().clone());
                self.clip.poll.kick.store(true, Ordering::SeqCst);
            }
            return;
        }
        let saved = self.saved.borrow().clone();
        self.apply_clip_form(&saved);
        if op == "clip_enable" {
            // 设置可能已写下而密钥没生成：静默收回（只留「开启剪贴板同步失败」一条提示）
            self.clip.sent.set(Some(ClipForm {
                enabled: false,
                ..saved.clip.clone()
            }));
            self.run_steps(
                ROLLBACK_OP,
                clip_option_steps(&saved, |c| c.enabled = false),
            );
        }
    }

    // ── 附近设备 ──

    /// 一轮 `clip_peers` 的结果。`epoch` 是发起这一轮时的新码代次。
    pub(super) fn on_clip_peers(&self, epoch: u64, r: Result<Value, String>) {
        match r {
            Err(e) => *self.clip.err.borrow_mut() = e,
            Ok(v) => {
                *self.clip.err.borrow_mut() = String::new();
                *self.clip.raw.borrow_mut() = parse_peers(&v);
                self.render_clip_peers();
                self.track_join_device();
                if epoch == self.clip.epoch_now() {
                    let w = self.clip.raw.borrow().window;
                    if let Some(w) = w {
                        self.apply_host_window(w);
                    }
                }
            }
        }
        self.update_clip_status();
    }

    pub(super) fn open_peers_dialog(&self) {
        self.clip.peers_dialog.set(true);
        self.refresh_clip_peers();
    }

    /// 让轮询线程立刻再取一轮附近设备。
    pub(super) fn refresh_clip_peers(&self) {
        self.clip.poll.kick.store(true, Ordering::SeqCst);
        self.ensure_clip_poll();
    }

    /// 设备号 → 显示名（名册到了会重排）。
    pub(super) fn render_clip_peers(&self) {
        let roster = self.devices.get();
        let pair = |ids: &[String]| -> Vec<(String, String)> {
            ids.iter()
                .map(|d| (d.clone(), peer_title(d, &roster)))
                .collect()
        };
        let raw = self.clip.raw.borrow();
        let peers: Vec<(String, String, PeerCaps)> = raw
            .peers
            .iter()
            .map(|p| (p.dev.clone(), peer_title(&p.dev, &roster), p.caps))
            .collect();
        set_changed(self.clip.peers_line, peers_summary(&peers));
        set_changed(self.clip.peers, peers);
        set_changed(self.clip.pairing, pair(&raw.pairing));
    }

    fn ensure_clip_poll(&self) {
        let p = &self.clip.poll;
        if !p.want.load(Ordering::SeqCst) || rpc::is_mock() {
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        if p.alive.swap(true, Ordering::SeqCst) {
            return;
        }
        let (p, epoch) = (p.clone(), self.clip.epoch.clone());
        std::thread::spawn(move || {
            loop {
                if !p.want.load(Ordering::SeqCst) {
                    p.alive.store(false, Ordering::SeqCst);
                    // 退出的瞬间又被打开：接着跑，不另起线程
                    if p.want.load(Ordering::SeqCst) && !p.alive.swap(true, Ordering::SeqCst) {
                        continue;
                    }
                    return;
                }
                let e = epoch.load(Ordering::SeqCst);
                let r = rpc::call_core("sync.command", &json!({ "op": "clip_peers", "args": {} }));
                let failed = r.is_err();
                if tx
                    .send(SyncMsg::ClipPeers {
                        epoch: e,
                        result: r,
                    })
                    .is_err()
                {
                    p.alive.store(false, Ordering::SeqCst);
                    return;
                }
                let every = poll_every_ms(p.fast.load(Ordering::SeqCst), failed);
                let mut waited = 0;
                while waited < every
                    && p.want.load(Ordering::SeqCst)
                    && !p.kick.swap(false, Ordering::SeqCst)
                {
                    std::thread::sleep(Duration::from_millis(250));
                    waited += 250;
                }
            }
        });
    }

    fn set_clip_fast(&self) {
        let open = self.clip.host_dialog.get() || self.clip.join_dialog.get();
        self.clip.poll.fast.store(open, Ordering::SeqCst);
        if open {
            self.clip.poll.kick.store(true, Ordering::SeqCst);
        }
    }

    // ── 添加设备（发码端） ──

    pub(super) fn open_pair_host(&self) {
        if self.busy.get() {
            self.clip.say(false, "有操作正在进行，请稍后再试");
            return;
        }
        self.clip.host_code.set(String::new());
        self.clip.host_left.set("正在生成配对码…".to_string());
        self.clip.host_note.set(String::new());
        self.clip.host_dialog.set(true);
        self.set_clip_fast();
        self.run_steps(
            "pair_open",
            vec![("sync.command", json!({ "op": "pair_open", "args": {} }))],
        );
    }

    /// `pair_open` 的回执：码只放进框里。
    pub(super) fn on_pair_opened(&self, r: Result<Value, String>) {
        let code = r
            .as_ref()
            .ok()
            .and_then(|v| v.get("code"))
            .and_then(Value::as_str)
            .map(str::to_string);
        match (r, code) {
            (Ok(v), Some(code)) => {
                if !self.clip.host_dialog.get() {
                    // 等回执期间用户已取消：窗口还开着，收掉
                    self.send_pair_close();
                    return;
                }
                let secs = v.get("expires_in").and_then(Value::as_u64).unwrap_or(300);
                self.clip.epoch.fetch_add(1, Ordering::SeqCst);
                self.clip.host_code.set(code);
                self.clip.host_left.set(countdown_text(secs));
                self.clip.host_note.set(String::new());
            }
            (r, _) => {
                self.clip.host_dialog.set(false);
                self.set_clip_fast();
                let e = r.err().unwrap_or_else(|| "同步进程没有返回配对码".into());
                self.clip.say(false, failure_text("打开配对窗口", &e).0);
            }
        }
    }

    /// 窗口状态落到发码框：还开着就更新倒计时与剩余次数，结束了就自己关。
    fn apply_host_window(&self, w: WindowView) {
        if !self.clip.host_dialog.get() || self.clip.host_code.get().is_empty() {
            return;
        }
        if w.state == WinState::Open {
            self.clip.host_left.set(countdown_text(w.expires_in));
            self.clip.host_note.set(if w.attempts_left < 3 {
                format!("刚才有人输错了配对码，还剩 {} 次机会", w.attempts_left)
            } else {
                String::new()
            });
            return;
        }
        self.clip.host_dialog.set(false);
        self.clip.host_code.set(String::new());
        self.set_clip_fast();
        if let Some((ok, t)) = end_toast(w.state) {
            self.clip.say(ok, t);
        }
    }

    /// 「取消」：关窗口，码不留。
    pub(super) fn close_pair_host(&self) {
        let was_open = !self.clip.host_code.get().is_empty();
        self.clip.host_dialog.set(false);
        self.clip.host_code.set(String::new());
        self.set_clip_fast();
        if was_open {
            self.send_pair_close();
        }
    }

    /// 关配对窗口：不占 busy（取消不该被别的命令挡住），不等回执。
    fn send_pair_close(&self) {
        if self.tx.borrow().is_none() {
            return;
        }
        std::thread::spawn(|| {
            let _ = rpc::call_core("sync.command", &json!({ "op": "pair_close", "args": {} }));
        });
    }

    // ── 加入设备（输码端） ──

    pub(super) fn open_pair_join(&self) {
        self.clip.join_code.set(String::new());
        self.clip.join_err.set(String::new());
        *self.clip.bad.borrow_mut() = (String::new(), 0);
        self.clip.join_dev.borrow_mut().clear();
        self.set_join_pick(0);
        self.track_join_device();
        self.clip.join_dialog.set(true);
        self.set_clip_fast();
    }

    pub(super) fn close_pair_join(&self) {
        self.clip.join_dialog.set(false);
        self.clip.replace_dialog.set(false);
        self.clip.join_code.set(String::new());
        self.clip.join_err.set(String::new());
        *self.clip.bad.borrow_mut() = (String::new(), 0);
        self.set_clip_fast();
    }

    fn set_join_pick(&self, idx: usize) {
        if self.clip.join_pick.get() != idx {
            self.clip.join_pick.set(idx);
        }
    }

    /// 用户点了列表第 `idx` 项：记下设备号（之后列表怎么重排都认它）。
    pub(super) fn pick_join_device(&self, idx: usize) {
        if let Some((dev, _)) = self.clip.pairing.get().get(idx) {
            *self.clip.join_dev.borrow_mut() = dev.clone();
            // Signal::set 不判等，写同值也会让 pick_watch 再触发：必须守卫，否则永远重绘
            self.set_join_pick(idx);
        }
    }

    /// 每轮列表更新后：没选过就默认第一项；选中的设备还在就让下标跟过去；
    /// 错过码的设备从列表消失 = 宿主已作废并撤下公告。
    pub(super) fn track_join_device(&self) {
        let list = self.clip.pairing.get();
        let cur = self.clip.join_dev.borrow().clone();
        if cur.is_empty() {
            if let Some((dev, _)) = list.first() {
                *self.clip.join_dev.borrow_mut() = dev.clone();
                self.set_join_pick(0);
            }
        } else if let Some(i) = list.iter().position(|(d, _)| *d == cur)
            && self.clip.join_pick.get() != i
        {
            self.set_join_pick(i);
        }
        let (bad_dev, n) = self.clip.bad.borrow().clone();
        if n > 0 && !bad_dev.is_empty() && !list.iter().any(|(d, _)| *d == bad_dev) {
            *self.clip.bad.borrow_mut() = (String::new(), 0);
            if self.clip.join_dialog.get() {
                // 没到 3 次就消失：对方取消、超时或被别人配走都有可能，不能说输错过多
                self.clip.join_err.set(CLOSED_TEXT.into());
            }
        }
    }

    /// 选中且仍在列表里的设备；已消失返回 `None`（码不能发给别的设备）。
    pub(super) fn join_peer(&self) -> Option<String> {
        let cur = self.clip.join_dev.borrow().clone();
        self.clip
            .pairing
            .get()
            .iter()
            .any(|(d, _)| *d == cur)
            .then_some(cur)
    }

    pub(super) fn request_join(&self) {
        let peer = self.join_peer();
        if peer.is_none() && !self.clip.join_dev.borrow().is_empty() {
            self.clip.join_err.set(CLOSED_TEXT.into());
            return;
        }
        let plan = join_plan(
            self.last_status.borrow().key_state,
            peer.as_deref(),
            &self.clip.join_code.get(),
        );
        match plan {
            JoinPlan::Reject(m) => self.clip.join_err.set(m),
            JoinPlan::Confirm => {
                self.clip.join_err.set(String::new());
                self.clip.replace_dialog.set(true);
            }
            JoinPlan::Send => self.send_join(),
        }
    }

    pub(super) fn confirm_replace(&self) {
        self.clip.replace_dialog.set(false);
        self.send_join();
    }

    fn send_join(&self) {
        let Some(peer) = self.join_peer() else {
            return;
        };
        if self.busy.get() {
            self.clip.join_err.set("有操作正在进行，请稍后再试".into());
            return;
        }
        self.clip.join_err.set(String::new());
        self.run_steps(
            "pair_join",
            vec![join_step(&peer, &self.clip.join_code.get())],
        );
    }

    /// `pair_join` 的回执：成功关框；失败留在框里，码清掉（错码要重输，作废的码没有用）。
    pub(super) fn on_pair_joined(&self, r: Result<Value, String>) {
        self.clip.replace_dialog.set(false);
        match r {
            Ok(v) => {
                self.close_pair_join();
                self.clip.say(true, joined_text(&v));
            }
            Err(e) => {
                self.clip.join_code.set(String::new());
                let (kind, mut text) = join_error(&e);
                if kind == JoinFail::WrongCode {
                    let dev = self.clip.join_dev.borrow().clone();
                    let mut bad = self.clip.bad.borrow_mut();
                    if bad.0 != dev {
                        *bad = (dev, 0);
                    }
                    bad.1 += 1;
                    if bad.1 >= MAX_TRIES {
                        *bad = (String::new(), 0);
                        text = EXHAUSTED_TEXT.into();
                    } else {
                        text = format!("{text}还可再试 {} 次，之后码会作废。", MAX_TRIES - bad.1);
                    }
                }
                self.clip.join_err.set(text);
            }
        }
    }

    /// 弹出积压的提示。
    pub(super) fn flush_clip_toast(&self, ctx: &mut EventCtx) {
        match self.clip.take_toast() {
            Some((true, t)) => ctx.toast_ok(t),
            Some((false, t)) => ctx.toast_err(t),
            None => {}
        }
    }
}

// ───────────────────────────── 界面 ─────────────────────────────

/// 卡在 `NAV` 里的位置：紧跟服务器卡，且没配存储时也显示（剪贴板同步不需要存储）。
pub(super) const NAV_IDX: usize = 1;

fn vis(f: impl Fn() -> bool + 'static) -> crate::widgets::Vis {
    Rc::new(f)
}

/// 「设备互联」卡：总开关、状态、附近设备与配对；下面是「同步剪贴板」「文件互传」两个子分类（小标题分隔，
/// 总开关开着才出现）。
pub(super) fn hub_card(ui: &SyncUi, tab: Signal<usize>) -> Element {
    let c = ui.clip.clone();
    // 切页即告诉轮询线程：只在同步页上轮询
    let sync_tab = crate::cli::page_to_index("sync");
    ui.on_clip_tab(Some(tab.get()) == sync_tab);
    let u_tab = ui.clone();
    let tab_watch = crate::pages::dict::reactive::reactive_effect(
        move || tab.version(),
        move || u_tab.on_clip_tab(Some(tab.get()) == sync_tab),
    );
    let (enabled, installed) = (c.enabled, ui.installed);
    let (u_sw, u_add, u_join) = (ui.clone(), ui.clone(), ui.clone());
    let (note, key_state) = (c.note, c.key_state);
    let (u_peers, peers_line) = (ui.clone(), c.peers_line);
    let on = move || enabled.get();
    let mut items = vec![
        CardItem::Row(setting_row_with_tip(
            HUB_TITLE,
            Some(HUB_DESC),
            c.hub_tip,
            Element::row()
                .cross(Align::Center)
                .child(
                    Element::switch(enabled)
                        .enabled_when(move || hub_switch_enabled(installed.get()))
                        .on_switch_change(move |_ctx, on| u_sw.set_clip_switch(on)),
                )
                .child(tab_watch),
        )),
        CardItem::RowWhen(status_row(&c), vis(on)),
        CardItem::RowWhen(
            setting_row(
                ROW_PEERS,
                None,
                Element::row()
                    .cross(Align::Center)
                    .spacing(12)
                    .child(
                        Element::label_signal(peers_line)
                            .font_size(13.0)
                            .fg_role(Role::TextMuted)
                            .max_lines(1),
                    )
                    .child(btn2(BTN_VIEW).on_click(move |_| u_peers.open_peers_dialog())),
            ),
            vis(on),
        ),
        CardItem::RowWhen(
            setting_row_desc_signal(
                ROW_PAIR,
                c.pair_desc,
                Element::row()
                    .cross(Align::Center)
                    .spacing(8)
                    .child(
                        btn2(BTN_PAIR_ADD)
                            .enabled_when(move || pair_buttons(key_state.get()).add)
                            .on_click(move |_| u_add.open_pair_host()),
                    )
                    .child(
                        btn(BTN_PAIR_JOIN)
                            .enabled_when(move || pair_buttons(key_state.get()).join)
                            .on_click(move |_| u_join.open_pair_join()),
                    ),
            ),
            vis(on),
        ),
        CardItem::RowWhen(
            Element::label_signal(note)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(3)
                .padding_xy(0, 10),
            vis(move || enabled.get() && !note.get().is_empty()),
        ),
    ];
    items.extend(clip_items(ui));
    if wind_sync_ipc::ANY_FILE {
        items.extend(super::transfer::transfer_items(ui));
    }
    section_items(NAV[NAV_IDX], items)
}

/// 「同步剪贴板」这一块：小标题、子开关与它的两个常用开关，其余收进「更多选项」框。
/// 总开关关着时整块不显示；子开关关着时只剩开关一行。
fn clip_items(ui: &SyncUi) -> Vec<CardItem> {
    let c = ui.clip.clone();
    let (text, hub_on) = (c.text, c.enabled);
    let (u_text, u_aw, u_img, u_adv) = (ui.clone(), ui.clone(), ui.clone(), ui.clone());
    let head = move || block_vis(hub_on.get(), text.get()).head;
    let body = move || block_vis(hub_on.get(), text.get()).body;
    vec![
        CardItem::HeadingWhen(CLIP_TITLE.into(), vis(head)),
        CardItem::RowWhen(
            setting_row(
                ROW_CLIP_ENABLE,
                Some(CLIP_DESC),
                Element::switch(text).on_switch_change(move |_ctx, on| u_text.set_clip_text(on)),
            ),
            vis(head),
        ),
        CardItem::RowWhen(
            setting_row(
                ROW_AUTO_WRITE,
                Some(AUTO_WRITE_DESC),
                Element::switch(c.auto_write)
                    .on_switch_change(move |_ctx, on| u_aw.set_clip_auto_write(on)),
            ),
            vis(body),
        ),
        CardItem::RowWhen(
            setting_row(
                ROW_IMAGES,
                Some(IMAGES_DESC),
                Element::switch(c.images)
                    .on_switch_change(move |_ctx, on| u_img.set_clip_images(on)),
            ),
            vis(body),
        ),
        CardItem::RowWhen(
            setting_row(
                ROW_ADVANCED,
                Some(ADVANCED_DESC),
                btn2(BTN_ADVANCED).on_click(move |_| u_adv.open_clip_advanced()),
            ),
            vis(body),
        ),
    ]
}

/// 圈号标签的字号。
pub(super) const CIRCLE_FONT: f32 = 12.0;

/// 「状态」行：状态值与圈号并排在行尾，整行仍是一行。不用说明位：行内说明模式下会在标题下多出一行，
/// 图标提示模式下又会被收进 ⓘ 里看不见。
pub(super) fn status_row(c: &ClipUi) -> Element {
    let circle = c.circle;
    setting_row(
        "状态",
        None,
        Element::row()
            .cross(Align::Center)
            .spacing(12)
            .child(
                Element::label_signal(c.status)
                    .font_size(13.0)
                    .fg_role(Role::TextMuted)
                    .max_lines(1),
            )
            .child(
                Element::label_signal(circle)
                    .font_size(CIRCLE_FONT)
                    .fg_role(Role::TextSubtle)
                    .max_lines(1)
                    .visible_when(move || !circle.get().is_empty()),
            ),
    )
}

/// 本卡的五个对话框。
pub(super) fn clip_dialogs(ui: &SyncUi) -> Vec<Element> {
    vec![
        intro_dialog(ui),
        advanced_dialog(ui),
        host_dialog(ui),
        join_dialog(ui),
        replace_dialog(ui),
        peers_dialog(ui),
    ]
}

/// 「附近设备」对话框：固定宽高，列表区内部滚动；刷新沿用轮询线程的立即再取。
fn peers_dialog(ui: &SyncUi) -> Element {
    let visible = ui.clip.peers_dialog;
    let peers = ui.clip.peers;
    let list = Element::switcher(peers, move |ps: Vec<(String, String, PeerCaps)>| {
        if ps.is_empty() {
            return Element::col()
                .width_match()
                .height(PEERS_LIST_H)
                .cross(Align::Center)
                .child(Element::leaf().weight(1.0))
                .child(
                    Element::label(PEERS_NONE)
                        .font_size(12.5)
                        .fg_role(Role::TextMuted),
                )
                .child(Element::leaf().weight(1.0));
        }
        let mut col = Element::col().width_match();
        for (i, (dev, title, caps)) in ps.into_iter().enumerate() {
            let detail = peer_detail(&dev, &title, caps);
            let detail_role = if caps.compat {
                Role::TextMuted
            } else {
                Role::Warning
            };
            let row = Element::col()
                .width_match()
                .spacing(3)
                .padding_xy(0, 8)
                .child(Element::label(title).font_size(13.5).fg_role(Role::Text))
                .child(Element::label(detail).font_size(12.0).fg_role(detail_role));
            col = col.child(if i == 0 { card_pad(row) } else { list_row(row) });
        }
        col
    });
    let b = Element::scroll()
        .width_match()
        .height(PEERS_LIST_H)
        .child(list);
    let u_refresh = ui.clone();
    let footer = Element::row()
        .spacing(8)
        .child(btn2("刷新").on_click(move |_| u_refresh.refresh_clip_peers()))
        .child(btn("关闭").on_click(move |_| visible.set(false)));
    Element::dialog_closable(
        visible,
        dialog_frame_w(PEERS_W, ROW_PEERS, b, footer),
        move |_| visible.set(false),
    )
}

fn body() -> Element {
    Element::col().width_match().padding_xy(18, 14).spacing(10)
}

fn intro_dialog(ui: &SyncUi) -> Element {
    let visible = ui.clip.intro_dialog;
    let (u_ok, u_no) = (ui.clone(), ui.clone());
    let mut b = body();
    for line in CLIP_INTRO.split('\n') {
        b = b.child(
            Element::label(line)
                .font_size(13.0)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(6),
        );
    }
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click({
            let u = u_no.clone();
            move |_| u.cancel_clip_intro()
        }))
        .child(btn("打开设备互联").on_click(move |_| u_ok.confirm_clip_intro()));
    Element::dialog_closable(
        visible,
        dialog_frame_w(460, HUB_TITLE, b, footer),
        move |_| u_no.cancel_clip_intro(),
    )
}

fn advanced_dialog(ui: &SyncUi) -> Element {
    let visible = ui.clip.adv_dialog;
    let (u_x, u_c, u_s, busy) = (ui.clone(), ui.clone(), ui.clone(), ui.busy);
    let b = body()
        .child(super::dialogs::field(
            ROW_NOTIFY,
            Element::segmented(CLIP_NOTIFY_LABELS.to_vec(), ui.clip.adv_notify),
        ))
        .child(muted(NOTIFY_DESC))
        .child(super::dialogs::field(
            ROW_IMAGE_MAX,
            Element::number_input(ui.clip.adv_image_mb, 1.0, CLIP_IMAGE_MAX_MB as f64, 1.0)
                .unit("MB"),
        ))
        .child(muted(IMAGE_MAX_HINT));
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| u_c.close_clip_advanced()))
        .child(
            btn("保存")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_s.save_clip_advanced()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame_w(420, "同步剪贴板 · 更多选项", b, footer),
        move |_| u_x.close_clip_advanced(),
    )
}

/// 配对码分组显示（`482 916`），便于口头念给对方。
fn spaced(code: &str) -> String {
    match code.len() {
        6 => format!("{} {}", &code[..3], &code[3..]),
        _ => code.to_string(),
    }
}

fn host_dialog(ui: &SyncUi) -> Element {
    let visible = ui.clip.host_dialog;
    let (code, left, note) = (ui.clip.host_code, ui.clip.host_left, ui.clip.host_note);
    let (u_x, u_c) = (ui.clone(), ui.clone());
    let b = body()
        .child(muted(
            "在另一台设备上打开「加入设备」，选择本机并输入下面的 6 位数字。码只能用一次，输错 3 次即作废。",
        ))
        .child(muted(HOST_NO_CREDENTIALS))
        .child(
            Element::label_signal(code.map(|c| spaced(c)))
                .font_family("Consolas")
                .font_size(34.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .bg_role(Role::InputBg)
                .border_role(Role::InputBorder, 1)
                .corner(8.0)
                .padding_xy(16, 12)
                .width_match()
                .max_lines(1),
        )
        .child(
            Element::label_signal(left.map(|l| {
                if l.contains(':') {
                    format!("剩余有效时间 {l}")
                } else {
                    l.clone()
                }
            }))
            .font_size(12.5)
            .fg_role(Role::TextMuted)
            .width_match(),
        )
        .child(
            Element::label_signal(note)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(2)
                .visible_when(move || !note.get().is_empty()),
        );
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| u_c.close_pair_host()));
    Element::dialog_closable(
        visible,
        dialog_frame_w(460, "添加设备", b, footer),
        move |_| u_x.close_pair_host(),
    )
}

fn join_dialog(ui: &SyncUi) -> Element {
    let visible = ui.clip.join_dialog;
    let (pairing, pick, code, err) = (
        ui.clip.pairing,
        ui.clip.join_pick,
        ui.clip.join_code,
        ui.clip.join_err,
    );
    let (u_x, u_c, u_j, busy) = (ui.clone(), ui.clone(), ui.clone(), ui.busy);
    let u_pick = ui.clone();
    let pick_watch = crate::pages::dict::reactive::reactive_effect(
        move || pick.version(),
        move || u_pick.pick_join_device(pick.get()),
    );
    let list = Element::switcher(pairing, move |ps: Vec<(String, String)>| {
        if ps.is_empty() {
            return muted(
                "没有找到正在等待配对的设备。请先在另一台设备上点「添加设备…」，几秒后这里会出现它。",
            );
        }
        let mut col = Element::col().width_match().spacing(6);
        for (i, (dev, title)) in ps.iter().enumerate() {
            let label = if dev == title {
                title.clone()
            } else {
                format!("{title}（{dev}）")
            };
            col = col.child(Element::radio(label.as_str(), pick, i));
        }
        col
    });
    let b = body()
        .child(
            Element::label("选择要加入的设备")
                .font_size(12.5)
                .fg_role(Role::Text),
        )
        .child(list)
        .child(pick_watch)
        .child(Element::label("配对码").font_size(12.5).fg_role(Role::Text))
        .child(
            Element::text_input(code, "对方设备上显示的 6 位数字")
                .font_family("Consolas")
                .width_match(),
        )
        .child(
            Element::label_signal(err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(5)
                .visible_when(move || !err.get().is_empty()),
        );
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| u_c.close_pair_join()))
        .child(
            btn("加入")
                .enabled_when(move || !busy.get() && !pairing.get().is_empty())
                .on_click(move |_| u_j.request_join()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame_w(460, "加入设备", b, footer),
        move |_| u_x.close_pair_join(),
    )
}

fn replace_dialog(ui: &SyncUi) -> Element {
    let visible = ui.clip.replace_dialog;
    let (u_ok, busy) = (ui.clone(), ui.busy);
    let b = body().child(tone(REPLACE_WARN, Role::Warning));
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            Element::button("加入")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_ok.confirm_replace()),
        );
    Element::dialog_closable(
        visible,
        dialog_frame_w(460, "离开当前互通圈", b, footer),
        move |_| visible.set(false),
    )
}

#[cfg(test)]
#[path = "clip_tests.rs"]
mod tests;
