//! 同步页的纯逻辑（可测）：状态快照、表单、设备与分组、同步密钥与身份选项、命令回执。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};
use wind_sync_ipc::{
    CLEAR_BUSY, CLEAR_UNKNOWN, CLIP_AUTO_ACCEPT_DEFAULT_MB, CLIP_FILE_MAX_DEFAULT_MB,
    CLIP_IMAGE_DEFAULT_MB, CLIP_IMAGE_MAX_MB, ClipNotify, LINK_ERR_BAD_PASSPHRASE, LINK_ERR_BROKEN,
    LINK_ERR_NEED_PASSPHRASE, LINK_ERR_OTHER_ACCOUNT, LINK_ERR_TOO_NEW, LINK_IMPORT_BUSY,
    LINK_NEED_LOGIN, RELOGIN,
};

// ───────────────────────────── 纯逻辑（可测） ─────────────────────────────

/// 阶段的中文说明。阶段名由 core（`not_installed` / `disabled` / `starting` / `error`）与同步进程
/// （`not_configured` / `needs_setup` / `idle` / `syncing` / `error` / `halted`）定义；
/// 不认识的原样带出，别吞掉。
pub(crate) fn phase_text(phase: &str) -> String {
    match phase {
        "not_installed" => "未安装同步组件".to_string(),
        "disabled" => "未启用".to_string(),
        "not_configured" => "未配置存储后端".to_string(),
        "starting" => "同步进程启动中…".to_string(),
        "needs_setup" => "需要生成或粘贴同步密钥".to_string(),
        "idle" => "空闲，已是最新".to_string(),
        "syncing" => "同步中…".to_string(),
        "resetting" => "正在清空远端…".to_string(),
        "creating" => "正在创建同步库…".to_string(),
        "checking" => "正在连接并核对…".to_string(),
        "error" => "出错".to_string(),
        "halted" => "已停止，需要处理".to_string(),
        "" => "状态未知".to_string(),
        other => format!("状态：{other}"),
    }
}

/// 本机所处的互通圈状态（core `key_state`，设计 `WindInput/docs/design/sync-clipboard.md` §3.1）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum KeyState {
    /// 还没有同步密钥。
    #[default]
    None,
    /// A：本机生成、从没给过别的设备。
    Free,
    /// B：密钥已与别的设备共用，文件同步没开。
    Circle,
    /// C：文件同步开着，密钥属于同步库，不能被配对换掉。
    Locked,
}

impl KeyState {
    pub fn parse(s: &str) -> Self {
        match s {
            "free" => KeyState::Free,
            "circle" => KeyState::Circle,
            "locked" => KeyState::Locked,
            _ => KeyState::None,
        }
    }
}

/// 状态快照（`sync.status` 的应答 / `sync.statusChanged` 的载荷）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StatusView {
    pub installed: bool,
    pub enabled: bool,
    pub phase: String,
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
    /// 远端同步库已被新版本升级：需要更新程序（停下或只能接收）；旧版 core 没有这个字段。
    pub update_notice: Option<String>,
    pub pending: u64,
    pub conflicts: u64,
    /// 冲突副本路径（相对用户目录，新到旧，core 最多给 50 条）；旧版 core 没有这个字段。
    pub conflict_paths: Vec<String>,
    /// 本机相对上次同步有变化的文件数（定时 / 手动模式下才有，实时恒为 0）；旧版 core 没有这个字段。
    pub local_changes: u64,
    pub has_secret: bool,
    /// 官方同步的账号与用量；还没取到（重启后首轮之前）或不是官方同步时为空。
    pub official: Option<OfficialView>,
    /// 进行中或刚结束的登录。
    pub login: Option<LoginView>,
    /// 本机已加入同步库（持有同步密钥）。
    pub joined: bool,
    /// 本机持有同步密钥（无存储时 `joined` 恒假，要看这个）。
    pub has_key: bool,
    /// 互通圈状态：决定「加入设备」可不可用、要不要先确认。
    pub key_state: KeyState,
    /// 互通圈号（6 位 hex，由密钥单向派生）；没有密钥为空。
    pub circle: String,
    /// 本机设备号。
    pub device: String,
    /// 本机在名册里的显示名（设置里没填时是同步进程取的默认名；从没跑过同步时为空）。
    pub device_name: String,
    /// 本机所在组号与组名（组名可空）。
    pub group: String,
    pub group_name: String,
    /// 需要用户确认本机身份（首次加入远端后）。
    pub needs_identity: bool,
    /// 名册里有与本机同号的设备时默认「作为新设备」（core `same_id_default`：型号或随机码派生的号，
    /// 同号多半是另一台）；为假（`restore`，由主机名或自起的名字派生）才默认恢复。
    pub same_id_new_device: bool,
    /// 已移除（不在名册里）但远端仍有学习数据的设备号；旧版 core 没有这个字段。
    pub removed_with_data: Vec<String>,
    /// 远端空间占用的缓存；从未统计过（或旧版 core）为 None。
    pub usage: Option<UsageView>,
    /// 正在统计空间占用。
    pub usage_busy: bool,
    /// 上次统计失败的原因。
    pub usage_error: Option<String>,
}

/// 远端空间占用（core `sync.status` 的 `usage`），单位字节。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UsageView {
    pub computed_at: i64,
    pub total: u64,
    /// 文件数据：各设备共用、按内容去重。
    pub blobs: u64,
    /// 其中等待回收的旧版本；有设备清单解不开时无法确定（None）。
    pub blobs_unreferenced: Option<u64>,
    pub devices: Vec<DeviceUsageView>,
    /// 设备清单等小项。
    pub other: u64,
    /// 文件数据里仅由某资源类别引用的部分；远端清单解不开时没有。
    pub resources: Option<ResourceUsageView>,
    /// 存储服务给出的用量。
    pub provider: Option<ProviderView>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ResourceUsageView {
    pub themes: u64,
    pub extensions: u64,
    pub schemas: u64,
}

/// 存储服务口径：WebDAV 只有此目录已用与剩余，总容量只有官方服务给。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProviderView {
    pub used: u64,
    pub available: Option<u64>,
    pub quota: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeviceUsageView {
    pub id: String,
    pub learned: u64,
    pub stats: u64,
}

impl UsageView {
    fn parse(v: &Value) -> Option<Self> {
        let o = v.as_object()?;
        let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(UsageView {
            computed_at: v.get("computed_at").and_then(Value::as_i64).unwrap_or(0),
            total: n(v, "total"),
            blobs: n(v, "blobs"),
            blobs_unreferenced: v.get("blobs_unreferenced").and_then(Value::as_u64),
            devices: o
                .get("devices")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|d| DeviceUsageView {
                            id: d
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            learned: n(d, "learned"),
                            stats: n(d, "stats"),
                        })
                        .filter(|d| !d.id.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            other: n(v, "other"),
            resources: o
                .get("resources")
                .filter(|r| r.is_object())
                .map(|r| ResourceUsageView {
                    themes: n(r, "themes"),
                    extensions: n(r, "extensions"),
                    schemas: n(r, "schemas"),
                }),
            provider: o
                .get("provider")
                .filter(|p| p.is_object())
                .map(|p| ProviderView {
                    used: n(p, "used"),
                    available: p.get("available").and_then(Value::as_u64),
                    quota: p.get("quota").and_then(Value::as_u64),
                }),
        })
    }

    /// 存储服务的剩余空间；没有总容量为 None。
    fn provider_free(&self) -> Option<u64> {
        let p = self.provider?;
        p.available
            .or_else(|| p.quota.map(|q| q.saturating_sub(p.used)))
    }
}

/// 等待回收量无法确定时的显示。
pub(crate) const UNREFERENCED_UNKNOWN: &str = "暂时无法统计";

/// 明细对话框底部的说明。
pub(crate) const USAGE_NOTE: &str = "按加密后的大小统计。旧版本保留 7 天后自动清理。";

/// 空间大小：1024 进制，B 取整，KB 起一位小数。
pub(crate) fn usage_size(n: u64) -> String {
    const UNITS: [&str; 3] = ["KB", "MB", "GB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

/// 存储卡「已用空间」行的值。
pub(crate) fn usage_line(s: &StatusView) -> String {
    if s.usage_busy {
        return "统计中…".to_string();
    }
    let Some(u) = &s.usage else {
        return "未统计".to_string();
    };
    let mut out = format!("已用 {}", usage_size(u.total));
    if let Some(free) = u.provider_free() {
        out.push_str(&format!(" · 网盘剩余 {}", usage_size(free)));
    }
    out
}

/// 「已用空间」行的说明：统计时间与上次失败原因。
pub(crate) fn usage_desc(s: &StatusView, today: chrono::NaiveDate) -> String {
    let mut parts = Vec::new();
    if let Some(u) = &s.usage {
        parts.push(format!("统计于{}", last_seen_text(u.computed_at, today)));
    }
    if let Some(e) = &s.usage_error {
        parts.push(format!("上次统计失败：{e}"));
    }
    parts.join("；")
}

/// 明细里的设备名：名册显示名；名册没取到显示设备号；取到但没有它的标为已移除。
pub(crate) fn device_usage_label(id: &str, roster: &[DeviceView]) -> String {
    if roster.is_empty() {
        return id.to_string();
    }
    match roster.iter().find(|d| d.id == id) {
        Some(d) if d.readable && !d.name.trim().is_empty() => d.name.clone(),
        Some(_) => id.to_string(),
        None => format!("已移除的设备（{id}）"),
    }
}

/// 明细对话框的各行 `(名称, 值)`。
pub(crate) fn usage_rows(u: &UsageView, roster: &[DeviceView]) -> Vec<(String, String)> {
    let mut rows = vec![
        ("合计".to_string(), usage_size(u.total)),
        ("文件数据".to_string(), usage_size(u.blobs)),
        (
            "其中等待回收的旧版本".to_string(),
            u.blobs_unreferenced
                .map_or_else(|| UNREFERENCED_UNKNOWN.to_string(), usage_size),
        ),
    ];
    if let Some(r) = u.resources {
        for (name, n) in [
            ("方案", r.schemas),
            ("主题", r.themes),
            ("扩展", r.extensions),
        ] {
            rows.push((format!("其中{name}"), usage_size(n)));
        }
    }
    for d in &u.devices {
        rows.push((
            device_usage_label(&d.id, roster),
            format!(
                "学习数据 {} · 打字统计 {}",
                usage_size(d.learned),
                usage_size(d.stats)
            ),
        ));
    }
    rows.push(("其他".to_string(), usage_size(u.other)));
    if let Some(p) = u.provider {
        rows.push(("此目录已用".to_string(), usage_size(p.used)));
        if let Some(free) = u.provider_free() {
            rows.push(("网盘剩余".to_string(), usage_size(free)));
        }
        if let Some(q) = p.quota {
            rows.push(("总容量".to_string(), usage_size(q)));
        }
    }
    rows
}

/// 官方同步的明细各行：与存储卡「已用 / 总量」同一份账号用量。服务端不给分项，不列文件数据等分类。
pub(crate) fn official_usage_rows(o: &OfficialView) -> Vec<(String, String)> {
    vec![
        ("已用".to_string(), usage_size(o.used)),
        (
            "剩余".to_string(),
            usage_size(o.quota.saturating_sub(o.used)),
        ),
        ("总容量".to_string(), usage_size(o.quota)),
    ]
}

/// 内容步顶上一行：云端已有什么。统计中或还没统计过时提示等待。
pub(crate) fn cloud_content_line(u: Option<&UsageView>, busy: bool) -> String {
    let Some(u) = u else {
        return "正在统计云端内容…".to_string();
    };
    if busy {
        return "正在统计云端内容…".to_string();
    }
    if u.total == 0 {
        return "云端还没有数据。".to_string();
    }
    match u.resources {
        Some(r) => format!(
            "云端已有：方案 {} · 主题 {} · 扩展 {}（共 {}）",
            usage_size(r.schemas),
            usage_size(r.themes),
            usage_size(r.extensions),
            usage_size(u.total)
        ),
        None => format!("云端已占用 {}。", usage_size(u.total)),
    }
}

/// 本机用户目录里三类资源的体量（字节），只读元数据，不读文件内容。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LocalSizes {
    pub themes: u64,
    pub extensions: u64,
    pub schemas: u64,
}

fn dir_size(dir: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

pub(crate) fn local_sizes(user_dir: &std::path::Path) -> LocalSizes {
    LocalSizes {
        themes: dir_size(&user_dir.join("themes")),
        extensions: dir_size(&user_dir.join("extensions")),
        schemas: dir_size(&user_dir.join("schemas")),
    }
}

pub(crate) const SCHEMAS_DESC: &str = "输入方案";
pub(crate) const THEMES_DESC: &str = "主题文件";
pub(crate) const EXTENSIONS_DESC: &str = "扩展程序及其选项";

/// 关掉资源类开关后的提醒：本机不再引用，但云端空间要所有设备都关了才会释放。
pub(crate) const RESOURCE_OFF_HINT: &str = "已关闭的类别不再同步。云端空间要等其他设备也关闭、并过一段时间后才会释放，各类占用见存储卡的「明细」。";

/// 本机体量达到它就在说明里标「较大」。
pub(crate) const LARGE_LOCAL_BYTES: u64 = 50 << 20;

/// 资源类开关的说明：基础说明加本机现有体量，较大时提醒。
pub(crate) fn resource_desc(base: &str, bytes: u64) -> String {
    let mut s = format!("{base} · 本机 {}", usage_size(bytes));
    if bytes >= LARGE_LOCAL_BYTES {
        s.push_str("，较大");
    }
    s
}

/// 取对象里的字符串字段，缺省为空串。
fn str_field(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 官方同步的账号状态；时间为 Unix 秒。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OfficialView {
    pub account: String,
    pub used: u64,
    pub quota: u64,
    /// `active` / `read_only` / `purged` / `none`。
    pub state: String,
    pub expires_at: Option<i64>,
    pub purge_at: Option<i64>,
    pub manage_url: String,
}

impl OfficialView {
    fn parse(v: &Value) -> Option<Self> {
        v.is_object().then(|| {
            let s = |k: &str| str_field(v, k);
            let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
            OfficialView {
                account: s("account"),
                used: n("used"),
                quota: n("quota"),
                state: s("state"),
                expires_at: v.get("expires_at").and_then(Value::as_i64),
                purge_at: v.get("purge_at").and_then(Value::as_i64),
                manage_url: s("manage_url"),
            }
        })
    }
}

/// 进行中或刚结束的登录。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LoginView {
    /// 这次登录的编号，与 `login_start` 回执的 `id` 相同。
    pub id: u64,
    /// `waiting` / `ok` / `error`。
    pub state: String,
    /// `browser` / `device` / `app`。
    pub method: String,
    pub url: String,
    pub user_code: String,
    pub verification_uri: String,
    /// 本次登录的截止时间（Unix 秒）；0 = 未知。
    pub expires_at: i64,
    pub account_id: String,
    pub account: String,
    pub error: String,
}

impl LoginView {
    fn parse(v: &Value) -> Option<Self> {
        v.is_object().then(|| {
            let s = |k: &str| str_field(v, k);
            LoginView {
                id: v.get("id").and_then(Value::as_u64).unwrap_or(0),
                state: s("state"),
                method: s("method"),
                url: s("url"),
                user_code: s("user_code"),
                verification_uri: s("verification_uri"),
                expires_at: v.get("expires_at").and_then(Value::as_i64).unwrap_or(0),
                account_id: s("account_id"),
                account: s("account"),
                error: s("error"),
            }
        })
    }
}

/// 官方同步「已用空间」行的值：`已用 / 总量`。
pub(crate) fn official_usage_line(o: &OfficialView) -> String {
    format!("{} / {}", usage_size(o.used), usage_size(o.quota))
}

/// 官方同步还没取到账号状态（重启或改过设置后到下一轮同步之前）时，用空间占用统计里存储服务给的
/// 用量顶上：有 `已用 / 总量` 就照账号口径显示，没有返回 None 才落到「暂无」。
pub(crate) fn official_usage_fallback(s: &StatusView) -> Option<String> {
    let p = s.usage.as_ref()?.provider?;
    let quota = p.quota.filter(|q| *q > 0)?;
    Some(format!("{} / {}", usage_size(p.used), usage_size(quota)))
}

/// 官方同步「已用空间」行的说明：按账号状态给出到期、已满或只读提示；日期按本地时区。
pub(crate) fn official_usage_desc(o: &OfficialView, _today: chrono::NaiveDate) -> String {
    let date = |ts: Option<i64>| {
        ts.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d")
                    .to_string()
            })
    };
    match o.state.as_str() {
        "none" => "尚未开通官方同步，请到账号中心查看".to_string(),
        "read_only" => match date(o.purge_at) {
            Some(d) => format!("官方同步已到期，云端数据只读，{d} 删除"),
            None => "官方同步已到期，云端数据只读".to_string(),
        },
        "active" if o.quota > 0 && o.used >= o.quota => "云端空间已满，新改动暂不上传".to_string(),
        "active" => date(o.expires_at).map_or_else(String::new, |d| format!("到期日 {d}")),
        _ => String::new(),
    }
}

/// 向导第 1 步选官方同步时的说明（没有地址与密码要填）。
pub(crate) const OFFICIAL_LEAD: &str =
    "点「下一步」会在浏览器打开清风账号的授权页，登录后回到这里继续。";
/// 官方同步只读期「重置远端」置灰的原因。
pub(crate) const RESET_READ_ONLY: &str = "云端数据只读，暂不能重置远端";

/// 官方同步还没取到账号状态时「已用空间」的值。
pub(crate) const OFFICIAL_USAGE_NONE: &str = "暂无";

/// 「已用空间」的说明要用警示色：云端只读，或空间已满。
pub(crate) fn official_usage_warns(o: &OfficialView) -> bool {
    o.state == "read_only" || (o.state == "active" && o.quota > 0 && o.used >= o.quota)
}

/// 云端能写（重置远端等）：只读、已删除、未开通时不能。
pub(crate) fn official_writable(o: &OfficialView) -> bool {
    !matches!(o.state.as_str(), "read_only" | "purged" | "none")
}

/// 官方同步需要（重新）登录：从没登录过（没有令牌），或同步进程报令牌失效。
///
/// 同步进程还没连上核心时（阶段为空或「启动中」），状态里的 `has_secret` 只是默认值：升级或重启服务后
/// 马上打开同步页，已登录的用户会被误判成没有登录，所以那段时间不下结论。
pub(crate) fn needs_login(saved: &Form, st: &StatusView) -> bool {
    let settled = !st.phase.is_empty() && st.phase != "starting";
    saved.kind == StorageKind::Official
        && settled
        && (!st.has_secret || st.last_error.as_deref() == Some(RELOGIN))
}

impl StatusView {
    /// 已装且已加入远端：显示全部卡片，否则只有向导卡。
    /// 总开关关掉（`enabled` 为假）仍算已配置，配置都保留。
    pub fn configured(&self) -> bool {
        self.installed && self.joined
    }

    /// 撞号：另一台设备在用本机的设备号，需要给本机改号。
    pub fn duplicate_device(&self) -> bool {
        self.last_error
            .as_deref()
            .is_some_and(|e| e.contains(DUPLICATE_MARK))
    }

    /// 状态卡「冲突」行的值；没有冲突返回空串。
    pub fn conflict_summary(&self) -> String {
        let n = self.conflicts.max(self.conflict_paths.len() as u64);
        if n == 0 {
            String::new()
        } else {
            format!("{n} 个冲突副本")
        }
    }

    pub fn parse(v: &Value) -> Self {
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        let s = |k: &str| str_field(v, k);
        StatusView {
            installed: b("installed"),
            enabled: b("enabled"),
            phase: v
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            last_ok: v.get("last_ok").and_then(Value::as_i64),
            last_error: v
                .get("last_error")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from),
            update_notice: v
                .get("update_notice")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from),
            pending: n("pending"),
            conflicts: n("conflicts"),
            local_changes: n("local_changes"),
            conflict_paths: v
                .get("conflict_paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            has_secret: b("has_secret"),
            official: v.get("official").and_then(OfficialView::parse),
            login: v.get("login").and_then(LoginView::parse),
            joined: b("joined"),
            has_key: b("has_key"),
            key_state: KeyState::parse(&s("key_state")),
            circle: s("circle"),
            device: s("device"),
            device_name: s("device_name"),
            group: s("group"),
            group_name: s("group_name"),
            needs_identity: b("needs_identity"),
            same_id_new_device: v.get("same_id_default").and_then(Value::as_str) != Some("restore"),
            removed_with_data: v
                .get("removed_with_data")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            usage: v.get("usage").and_then(UsageView::parse),
            usage_busy: b("usage_busy"),
            usage_error: v
                .get("usage_error")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from),
        }
    }

    /// 「上次成功」行的副标题。
    pub fn last_ok_text(&self) -> String {
        match self
            .last_ok
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        {
            Some(t) => t
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            None => "尚未同步过".to_string(),
        }
    }

    /// 状态行的说明：上传队列里的待传项，加上本机还没同步出去的改动。
    pub fn pending_text(&self) -> String {
        let mut parts = Vec::new();
        if self.pending > 0 {
            parts.push(format!("{} 项改动待上传", self.pending));
        }
        if self.local_changes > 0 {
            parts.push(format!("本机有 {} 项改动还没同步", self.local_changes));
        }
        if parts.is_empty() {
            "没有待上传的改动".to_string()
        } else {
            parts.join("；")
        }
    }

    /// 冲突副本提示；没有冲突返回空串。冲突副本是同名文件旁的 `*.conflict-<设备>-<日期>.*`，
    /// 同步进程不替用户挑，要用户自己比对后删掉不要的那份。
    pub fn conflict_text(&self) -> String {
        if self.conflicts == 0 && self.conflict_paths.is_empty() {
            return String::new();
        }
        let n = self.conflicts.max(self.conflict_paths.len() as u64);
        let mut out = format!(
            "有 {n} 个冲突副本：两台设备改了同一个文件，另一份已另存为文件名含 .conflict- 的副本，点「查看…」逐个选择保留哪一份"
        );
        for p in self.conflict_paths.iter().take(CONFLICT_SHOWN) {
            out.push_str("\n  ");
            out.push_str(p);
        }
        let rest = (n as usize).saturating_sub(CONFLICT_SHOWN.min(self.conflict_paths.len()));
        if !self.conflict_paths.is_empty() && rest > 0 {
            out.push_str(&format!("\n  …另有 {rest} 个"));
        }
        out
    }

    pub fn error_text(&self) -> String {
        self.update_notice
            .clone()
            .or_else(|| self.last_error.clone())
            .unwrap_or_default()
    }

    pub fn error_kind(&self) -> ErrorKind {
        if self.update_notice.is_some() {
            return ErrorKind::Update;
        }
        match &self.last_error {
            Some(e) => classify_error(&self.phase, e),
            None => ErrorKind::None,
        }
    }
}

/// core 同步进程里大批量删除护栏的标记（`runner.rs` 的 `MASS_MARK`）。
const MASS_MARK: &str = "为防误删已暂停";
/// 本地文件正被编辑时本轮跳过的提示后缀（`local.rs`）。
const EDITING_MARK: &str = "正在被编辑，本轮暂不同步";
/// 撞号错误里的标记（`wind-sync` 的 `error.rs`）。
const DUPLICATE_MARK: &str = "相同设备号";
/// 同步进程正忙时对命令的回绝（`runner.rs` 的 `BUSY_MSG`）。
const BUSY_MSG: &str = "正在同步，请稍后再试";
/// core 对非受信调用方的回绝（`wind-rpc` 的 `DENY_UNTRUSTED`）。
const DENY_MSG: &str = "拒绝：调用方权限不足";

/// `last_error` 在界面上的归类：故障（红）/ 自动重试的提示 / 等用户确认的大批量删除。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    None,
    Danger,
    Notice,
    MassDelete,
    /// 需要更新程序才能继续（远端同步库由新版本升级过）。
    Update,
}

pub(crate) fn classify_error(phase: &str, err: &str) -> ErrorKind {
    if err.is_empty() {
        ErrorKind::None
    } else if phase == "halted" && err.contains(MASS_MARK) {
        ErrorKind::MassDelete
    } else if phase == "error" && err.contains(EDITING_MARK) {
        ErrorKind::Notice
    } else {
        ErrorKind::Danger
    }
}

/// 命令 / 保存失败的文案与是否只是提示（非故障，不用红色）。
pub(crate) fn failure_text(label: &str, e: &str) -> (String, bool) {
    if e.contains(BUSY_MSG) || e.contains(CLEAR_BUSY) || e.trim() == LINK_IMPORT_BUSY {
        (e.to_string(), true)
    } else if e.contains(DENY_MSG) {
        (
            format!("{label}失败：{e}。请从清风输入法设置程序操作"),
            false,
        )
    } else {
        (format!("{label}失败：{e}"), false)
    }
}

/// 存储位置是否变了，与 core `runner.rs` 的 `backend_fingerprint` 同一规则：比类型、地址（去首尾空白与
/// 末尾 `/`）与账号（WebDAV 用户名；S3 桶与 Access Key ID），区域、前缀、寻址方式不算。
/// core 在位置变化时会清掉已存的密码。旧位置全空（首次配置）不算：本来就没有已存密码。
pub(crate) fn backend_location_changed(old: &Form, new: &Form) -> bool {
    !old.backend_blank() && backend_fingerprint(old) != backend_fingerprint(new)
}

fn backend_fingerprint(f: &Form) -> String {
    let url = |u: &str| u.trim().trim_end_matches('/').to_string();
    match f.kind {
        StorageKind::S3 => format!(
            "s3\n{}\n{}\n{}",
            url(&f.s3_endpoint),
            f.s3_bucket.trim(),
            f.s3_access_key_id.trim()
        ),
        StorageKind::Webdav => format!("webdav\n{}\n{}", url(&f.wd_url), f.wd_user.trim()),
        StorageKind::Official => format!("official\n{}", f.official_account_id.trim()),
        StorageKind::Unknown => "unknown".to_string(),
    }
}

/// 向导里改了存储位置时，密码框旁的提示。
pub(crate) const RELOCATED_HINT: &str = "已更换存储位置，需重新填写密码";
/// 同上时密码框的占位。
pub(crate) const RELOCATED_PLACEHOLDER: &str = "新位置的密码";

/// 改了已保存的存储位置、密码框还空着：显示 [`RELOCATED_HINT`]。
pub(crate) fn relocated_without_secret(saved: &Form, new: &Form, secret: &str) -> bool {
    secret.is_empty() && backend_location_changed(saved, new)
}

/// 存储目录不存在的错误文本前缀；与核心 `wind_sync::backend::BASE_MISSING` 对齐。
pub(crate) const BASE_MISSING: &str = "存储目录不存在";

/// `test_connection` 的错误是「存储目录不存在」时返回 `Some(地址)`（取不到地址为空串），否则 `None`。
/// 文本形如 `存储目录不存在：https://…`，地址取「：」之后的第一行。
pub(crate) fn base_missing(err: &str) -> Option<String> {
    let rest = &err[err.find(BASE_MISSING)? + BASE_MISSING.len()..];
    let addr = rest
        .strip_prefix('：')
        .or_else(|| rest.strip_prefix(':'))
        .and_then(|a| a.lines().next())
        .unwrap_or("");
    Some(addr.trim().to_string())
}

/// 询问创建存储目录的确认框文案。
pub(crate) fn base_create_prompt(addr: &str) -> String {
    if addr.is_empty() {
        "该目录在存储里还不存在。要现在创建吗？".to_string()
    } else {
        format!("「{addr}」在存储里还不存在。要现在创建吗？")
    }
}

/// 用户没创建存储目录时的提示。
pub(crate) const BASE_DECLINED: &str = "未创建存储目录，同步暂不可用";

/// 一步 RPC：方法名 + 参数。
pub(crate) type Step = (&'static str, Value);

/// 保存的执行序列：**先 `sync.setSettings`，再 `set_secret` / `test_connection`**。
/// core 在存储位置变化时会清掉已存密码，顺序反了新密码会被清掉。
pub(crate) fn save_steps(settings: Value, cmds: Vec<(&'static str, Value)>) -> Vec<Step> {
    let mut steps: Vec<Step> = vec![("sync.setSettings", json!({ "settings": settings }))];
    steps.extend(
        cmds.into_iter()
            .map(|(op, args)| ("sync.command", json!({ "op": op, "args": args }))),
    );
    steps
}

/// 设备卡在名册到达前后的占位说明：空卡片只剩标题下那条通栏线，贴着卡片底边划过圆角。
pub(crate) const DEVICES_LOADING: &str = "正在读取设备列表…";
pub(crate) const DEVICES_EMPTY: &str = "还没有读到任何设备";
pub(crate) const DEVICES_SUM_LOADING: &str = "读取中…";
pub(crate) const DEVICES_SUM_FAILED: &str = "读取失败，点查看";
pub(crate) const DEVICES_SUM_NONE: &str = "还没有其他设备";

/// 设备卡「设备」行的摘要：读取失败优先；没有名册时读取中显示「读取中…」；
/// 只有本机显示「还没有其他设备」；一个组「共 3 台」，多个组「2 个组 · 5 台」。
pub(crate) fn devices_summary(
    devs: &[DeviceView],
    group: &str,
    loading: bool,
    failed: bool,
) -> String {
    if failed {
        return DEVICES_SUM_FAILED.to_string();
    }
    if devs.is_empty() && loading {
        return DEVICES_SUM_LOADING.to_string();
    }
    if devs.iter().all(|d| d.is_self) {
        return DEVICES_SUM_NONE.to_string();
    }
    match group_devices(devs, group).len() {
        1 => format!("共 {} 台", devs.len()),
        g => format!("{g} 个组 · {} 台", devs.len()),
    }
}

/// 冲突对话框顶部的说明。
pub(crate) const CONFLICT_HELP: &str = "两台设备改了同一个文件：当前文件是同步进程选定的一份，另一份存成了下面的副本。「保留当前版本」删掉副本；「采用此副本」用副本内容覆盖当前文件，再删掉副本。想先比对，可以打开用户目录自己看。";
pub(crate) const CONFLICT_USE_COPY_WARN: &str = "会用这份副本的内容覆盖当前文件，当前文件原有内容不会保留。覆盖后的内容作为本机改动，下次同步时传给其他设备。";

/// 刚完成一轮同步时，名册该不该重读：
/// - 名册还没读到（0 台）：重读；
/// - 这是打开设置页以来的**第一次**成功同步、而名册里只有本机：重读——别的设备往往正是这一轮才出现，
///   不重读用户会以为没有别的设备。
///
/// 之后的每一轮不再自动读：只有一台设备的用户每轮同步（实时模式下每次文件变化）都读一遍名册，是白费请求；
/// 想看最新名册点「刷新」。
pub(crate) fn should_refresh_devices(
    seen_last_ok: Option<i64>,
    last_ok: Option<i64>,
    device_count: usize,
) -> bool {
    last_ok.is_some()
        && last_ok != seen_last_ok
        && (device_count == 0 || (seen_last_ok.is_none() && device_count <= 1))
}

/// 手动模式下多久没同步就提醒（秒）。
pub(crate) const STALE_GAP_SECS: i64 = 7 * 86_400;

/// 手动模式下很久没同步的提醒，附在状态行说明后面；其余模式会自己同步，不提醒。
/// 从没成功过（可能刚配好）也不催。
pub(crate) fn stale_gap_text(mode: SyncMode, last_ok: Option<i64>, now: i64) -> String {
    match (mode, last_ok) {
        (SyncMode::Manual, Some(t)) if now - t > STALE_GAP_SECS => {
            format!("已 {} 天没有同步，建议点「立即同步」", (now - t) / 86_400)
        }
        _ => String::new(),
    }
}

/// 处理一份冲突副本：保留当前文件（删副本）或用副本覆盖当前文件。
pub(crate) fn resolve_conflict_cmd(path: &str, use_copy: bool) -> (&'static str, Value) {
    (
        "resolve_conflict",
        json!({ "path": path, "action": if use_copy { "use_copy" } else { "keep_current" } }),
    )
}

/// 「立即同步」走 core 的 `sync.now`：结果由 core 弹提示并经状态事件回到界面。
pub(crate) fn sync_now_steps() -> Vec<Step> {
    vec![("sync.now", json!({}))]
}

/// 状态卡的「数据同步」总开关：只改启用开关，存储设置、密钥与远端数据都保留；
/// 开回去时已加入的设备直接恢复同步。
pub(crate) fn master_switch_steps(saved: &Form, on: bool) -> Vec<Step> {
    let f = Form {
        enabled: on,
        ..saved.clone()
    };
    vec![("sync.setSettings", json!({ "settings": f.to_settings() }))]
}

/// 同步内容开关改动：只改 `content`，其余设置原样（setSettings 是整份覆盖）。
pub(crate) fn content_switch_steps(saved: &Form, content: Content) -> Vec<Step> {
    let f = Form {
        content,
        ..saved.clone()
    };
    vec![("sync.setSettings", json!({ "settings": f.to_settings() }))]
}

/// 「同步剪贴板」开关这次该怎么办。
pub(crate) enum ClipSwitchAct {
    /// 要打开：先弹说明框，确认前什么都不发。
    Confirm,
    /// 直接发这些步（关闭）。
    Send(Vec<Step>),
    Nothing,
}

pub(crate) fn clip_switch_request(saved: &Form, on: bool) -> ClipSwitchAct {
    match (on, saved.clip.enabled) {
        (true, false) => ClipSwitchAct::Confirm,
        (false, true) => ClipSwitchAct::Send(clip_option_steps(saved, |c| c.enabled = false)),
        _ => ClipSwitchAct::Nothing,
    }
}

/// 剪贴板选项改动：只改 `clip`，其余设置原样（setSettings 是整份覆盖）。
pub(crate) fn clip_option_steps(saved: &Form, change: impl FnOnce(&mut ClipForm)) -> Vec<Step> {
    let mut clip = saved.clip.clone();
    change(&mut clip);
    let f = Form {
        clip,
        ..saved.clone()
    };
    vec![("sync.setSettings", json!({ "settings": f.to_settings() }))]
}

/// 确认说明后打开剪贴板同步：**先写设置，再生成本地密钥**。同步进程只在「同步剪贴板」或文件同步
/// 开着时才会被拉起，没有它 `create_key_local` 无处可发；引擎在有密钥前不会启动，中间态无害。
/// 已有密钥（开过文件同步或配对过）不重复生成。
pub(crate) fn clip_enable_steps(saved: &Form, has_key: bool) -> Vec<Step> {
    let mut steps = clip_option_steps(saved, |c| c.enabled = true);
    if !has_key {
        steps.push((
            "sync.command",
            json!({ "op": "create_key_local", "args": {} }),
        ));
    }
    steps
}

/// 内容开关这次该怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentDispatch {
    Send,
    /// 有写入在途：等它结束再按当前开关值重发。
    Defer,
    /// 没接通道，发不出去：开关退回。
    Revert,
}

pub(crate) fn content_dispatch(busy: bool, has_tx: bool) -> ContentDispatch {
    match (has_tx, busy) {
        (false, _) => ContentDispatch::Revert,
        (true, true) => ContentDispatch::Defer,
        (true, false) => ContentDispatch::Send,
    }
}

/// 设备卡末行的值；没有已移除设备的数据返回空串（行隐藏）。
pub(crate) fn purge_summary(devs: &[String]) -> String {
    if devs.is_empty() {
        String::new()
    } else {
        format!("已移除设备的数据：{} 台", devs.len())
    }
}

/// 清除确认框的说明。
pub(crate) const PURGE_WARN: &str = "清除后其他设备的次数会减去它们的部分，无法恢复";

/// 逐个清除：每台设备一条 `purge_device`。
pub(crate) fn purge_commands(devs: &[String]) -> Vec<(&'static str, Value)> {
    devs.iter()
        .map(|d| ("purge_device", json!({ "device": d })))
        .collect()
}

/// 勾选「跳过证书验证」后的提示。
pub(crate) const SKIP_CERT_WARN: &str = "跳过后无法确认连到的是不是你的服务器，存储密码可能被冒充者截获；同步内容仍在本机加密。只在自建服务用自签名证书时打开。";

/// 遮蔽一段名字或账号：保留首字符，邮箱保留域名（与官方同步的 `a***@example.com` 一致）。
pub(crate) fn mask_word(s: &str) -> String {
    let s = s.trim();
    let mask = |w: &str| match w.chars().next() {
        Some(c) => format!("{c}***"),
        None => String::new(),
    };
    match s.split_once('@') {
        Some((local, domain)) if !local.is_empty() => format!("{}@{domain}", mask(local)),
        _ => mask(s),
    }
}

/// 遮蔽地址：协议与主机原样显示（认得出是哪家服务），路径各段只留首字符，去掉账号密码与查询串。
pub(crate) fn mask_url(url: &str) -> String {
    let u = url.trim();
    let (scheme, rest) = u.split_once("://").map_or(("", u), |(s, r)| (s, r));
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let mut out = String::new();
    if !scheme.is_empty() {
        out.push_str(scheme);
        out.push_str("://");
    }
    out.push_str(host);
    if !path.is_empty() {
        for seg in path.split('/') {
            out.push('/');
            out.push_str(&mask_word(seg));
        }
    }
    out
}

/// 服务器卡标题行的副标题：账号或服务器信息（不含类型，类型在标题里）；跳过证书验证时标出来。
pub(crate) fn storage_detail(f: &Form) -> String {
    if f.backend_blank() {
        return String::new();
    }
    let base = match f.kind {
        StorageKind::S3 => format!(
            "{} · {}{}",
            mask_url(&f.s3_endpoint),
            mask_word(&f.s3_bucket),
            match f.s3_prefix.trim().trim_matches('/') {
                "" => String::new(),
                p => mask_url(&format!("/{p}")),
            }
        ),
        StorageKind::Webdav => format!("{} · 用户 {}", mask_url(&f.wd_url), mask_word(&f.wd_user)),
        StorageKind::Official => match f.official_account.trim() {
            "" => String::new(),
            a => format!("账号 {a}"),
        },
        StorageKind::Unknown => return STORAGE_UNKNOWN.to_string(),
    };
    // 官方同步不用这个开关
    if f.skip_cert_verify && f.kind != StorageKind::Official {
        format!("{base} · 跳过证书验证")
    } else {
        base
    }
}

/// 官方同步的摘要：账号为空时不带分隔符。
fn official_label(f: &Form) -> String {
    match f.official_account.trim() {
        "" => "官方同步".to_string(),
        a => format!("官方同步 · {a}"),
    }
}

/// 存储的简短摘要：类型与主机（S3 另带桶名），不含路径与用户名；用于「未完成配置」的说明。
pub(crate) fn storage_brief(f: &Form) -> String {
    if f.backend_blank() {
        return "未设置".to_string();
    }
    match f.kind {
        StorageKind::S3 => format!(
            "S3 · {} · {}",
            url_host(&f.s3_endpoint),
            mask_word(&f.s3_bucket)
        ),
        StorageKind::Webdav => format!("WebDAV · {}", url_host(&f.wd_url)),
        StorageKind::Official => official_label(f),
        StorageKind::Unknown => STORAGE_UNKNOWN.to_string(),
    }
}

/// 地址里的主机（含端口）；不像地址的原样返回。
fn url_host(url: &str) -> String {
    let u = url.trim();
    let rest = u.split_once("://").map_or(u, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit_once('@').map_or(host, |(_, h)| h).to_string()
}

/// 生成同步密钥并建库。单发：后面再带一步的话，那一步失败会连同回执里的密钥一起丢掉；状态由回执后的刷新带来。
pub(crate) fn create_key_steps() -> Vec<Step> {
    vec![("sync.command", json!({ "op": "create_key", "args": {} }))]
}

/// 对话框里后台命令在途时的一句话（转圈旁的小字）；没有值得说的命令返回空串。
pub(crate) fn cmd_busy_text(op: &str) -> &'static str {
    match op {
        "reset_remote" => "正在清空远端，可能较慢，请稍候…",
        "set_key" => "正在设置同步密钥…",
        "create_key_local" => "正在生成同步密钥…",
        "export_link" => "正在生成配置文本…",
        _ => "",
    }
}

/// 用用户已有的密钥建库：`create_key {key}`，格式与弱密钥由核心校验。单发，理由同 [`create_key_steps`]。
pub(crate) fn create_key_with_steps(key: &str) -> Result<Vec<Step>, &'static str> {
    if key.trim().is_empty() {
        return Err("请粘贴同步密钥");
    }
    Ok(vec![(
        "sync.command",
        json!({ "op": "create_key", "args": { "key": key.trim() } }),
    )])
}

/// 粘贴同步密钥加入，之后读一次状态（看是否待确认身份）。格式整理交给 core，原样转发。
pub(crate) fn import_key_steps(key: &str) -> Result<Vec<Step>, &'static str> {
    if key.trim().is_empty() {
        return Err("请粘贴同步密钥");
    }
    Ok(vec![
        (
            "sync.command",
            json!({ "op": "import_key", "args": { "key": key } }),
        ),
        ("sync.status", json!({})),
    ])
}

/// 回执里的同步密钥；空串当作没有。
pub(crate) fn key_from_reply(v: &Value) -> Option<String> {
    v.get("key")
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty())
        .map(String::from)
}

/// 同步密钥相关的失败文案：密钥不对原样显示，其余带上动作名。
pub(crate) fn key_error_text(label: &str, e: &str) -> String {
    if e.trim() == WRONG_KEY {
        WRONG_KEY.to_string()
    } else {
        failure_text(label, e).0
    }
}

/// 本机卡「显示名称」：状态里的显示名优先（含默认名），没有就用设置里的。
pub(crate) fn display_name(status_name: &str, settings_name: &str) -> String {
    [status_name, settings_name]
        .iter()
        .map(|n| n.trim())
        .find(|n| !n.is_empty())
        .unwrap_or("未设置")
        .to_string()
}

// ───────────────────────────── 配置文本 ─────────────────────────────

/// 导出口令的最短字符数（与 core `link::MIN_PASSPHRASE_CHARS` 对齐）。
pub(crate) const MIN_PASSPHRASE_CHARS: usize = 8;

/// 导出配置文本；口令留空（含全空白）即不加密，非空时至少 8 个字符（同 core，按去掉首尾空白后计）。
pub(crate) fn export_link_cmd(passphrase: &str) -> Result<(&'static str, Value), String> {
    let n = passphrase.trim().chars().count();
    if n > 0 && n < MIN_PASSPHRASE_CHARS {
        return Err(format!(
            "口令至少 {MIN_PASSPHRASE_CHARS} 个字符，或留空不加密"
        ));
    }
    Ok(("export_link", json!({ "passphrase": passphrase })))
}

/// `import_link` / `inspect_link` 的参数。`need_pass` 是 core 说过这段文本设了口令（口令框已露出）：
/// 这时口令必填并随参数带上；否则不带，由 core 判断要不要。
fn link_args(link: &str, passphrase: &str, need_pass: bool) -> Result<Value, &'static str> {
    if link.trim().is_empty() {
        return Err("请粘贴配置文本");
    }
    let mut args = json!({ "link": link });
    if need_pass {
        if passphrase.is_empty() {
            return Err(LINK_ERR_NEED_PASSPHRASE);
        }
        args["passphrase"] = json!(passphrase);
    }
    Ok(args)
}

/// 导入前先解析（不连接），给用户看存储位置再确认。
pub(crate) fn inspect_link_steps(
    link: &str,
    passphrase: &str,
    need_pass: bool,
) -> Result<Vec<Step>, &'static str> {
    let mut args = link_args(link, passphrase, need_pass)?;
    // 要带回存储密码与同步密钥，预填到向导的各步里
    args["reveal"] = json!(true);
    Ok(vec![(
        "sync.command",
        json!({ "op": "inspect_link", "args": args }),
    )])
}

/// 解析配置文本得到的、用来预填向导各步的内容：存储设置、存储密码（可空）与同步密钥（可空）。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LinkPrefill {
    pub form: Form,
    pub secret: String,
    pub key: String,
}

/// `inspect_link { reveal: true }` 回执里的 `secret` 与 `key`；没带（或为空）就是空串。
pub(crate) fn link_prefill(v: &Value) -> LinkPrefill {
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    LinkPrefill {
        form: link_target(v),
        secret: s("secret"),
        key: s("key"),
    }
}

/// `inspect_link` 回执里的存储设置（不含机密）：导入结果未知时据它判断本机是否已换过去。
pub(crate) fn link_target(v: &Value) -> Form {
    Form::from_settings(&json!({
        "backend": v.get("backend").cloned().unwrap_or(Value::Null),
        "skip_cert_verify": v.get("skip_cert_verify").cloned().unwrap_or(Value::Null),
    }))
}

/// `inspect_link` 回执 → 确认页的各行 `(名称, 值)`。不含密码与密钥（回执里本就没有）。
pub(crate) fn link_preview_rows(v: &Value) -> Vec<(String, String)> {
    let f = link_target(v);
    let row = |k: &str, v: &str| (k.to_string(), v.to_string());
    let mut rows = if f.kind == StorageKind::Unknown {
        vec![row("存储类型", STORAGE_UNKNOWN)]
    } else if f.kind == StorageKind::Official {
        vec![
            row("存储类型", "官方同步"),
            row("账号", &f.official_account),
        ]
    } else if f.kind == StorageKind::S3 {
        let mut bucket = f.s3_bucket.clone();
        if !f.s3_prefix.is_empty() {
            bucket = format!("{bucket}/{}", f.s3_prefix.trim_start_matches('/'));
        }
        vec![
            row("存储类型", "S3 兼容存储"),
            row("Endpoint", &f.s3_endpoint),
            row("Bucket", &bucket),
            row("Access Key ID", &f.s3_access_key_id),
        ]
    } else {
        vec![
            row("存储类型", "WebDAV"),
            row("地址", &f.wd_url),
            row("用户名", &f.wd_user),
        ]
    };
    if f.kind == StorageKind::Official {
        return rows;
    }
    rows.push(row(
        "证书验证",
        if f.skip_cert_verify {
            "跳过（自签名证书的自建服务）"
        } else {
            "正常验证"
        },
    ));
    rows
}

/// `inspect_link` 回执的归类。解析失败走正常回执，带 `error_code`（见 core `wind_sync_ipc`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkInspect {
    /// 解析成功：确认页的各行。
    Preview(Vec<(String, String)>),
    /// 设了口令：露出口令框（口令不对也是这一类，要重输）。
    NeedPassphrase(String),
    /// 能解析但设置过不了校验：确认页列出存储并给原因，不许导入。
    Rejected(Vec<(String, String)>, String),
    /// 不完整、版本过新等：改了文本才有用。
    Invalid(String),
}

pub(crate) fn parse_inspect(v: &Value) -> LinkInspect {
    let text = || {
        v.get("error")
            .and_then(Value::as_str)
            .unwrap_or(LINK_ERR_BROKEN)
            .to_string()
    };
    match v.get("error_code").and_then(Value::as_str) {
        None => LinkInspect::Preview(link_preview_rows(v)),
        Some("need_passphrase" | "bad_passphrase") => LinkInspect::NeedPassphrase(text()),
        Some("invalid_settings") => LinkInspect::Rejected(link_preview_rows(v), text()),
        Some(_) => LinkInspect::Invalid(text()),
    }
}

/// 导入失败的文案：配置文本的解析错误（core 原文，整串比对）原样显示；其余同加入同步库，带上动作名。
pub(crate) fn link_error_text(e: &str) -> String {
    let e = e.trim();
    if [
        LINK_ERR_BROKEN,
        LINK_ERR_NEED_PASSPHRASE,
        LINK_ERR_BAD_PASSPHRASE,
        LINK_ERR_TOO_NEW,
        LINK_NEED_LOGIN,
        LINK_ERR_OTHER_ACCOUNT,
    ]
    .contains(&e)
    {
        return e.to_string();
    }
    key_error_text("导入配置文本", e)
}

/// 导出回执里的配置文本；空串当作没有。
pub(crate) fn link_from_reply(v: &Value) -> Option<String> {
    v.get("link")
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty())
        .map(String::from)
}

/// 清除超过 core 的等待时长（整串比对 `CLEAR_UNKNOWN`）或设置端先等超时：不当失败，稍后刷新状态看结果。
pub(crate) fn clear_result_unknown(e: &str) -> bool {
    let e = e.trim();
    e == CLEAR_UNKNOWN || e.starts_with("core 无响应")
}

/// 清除结果未知时的提示与自动刷新前的等待。
pub(crate) const CLEAR_UNKNOWN_TEXT: &str = "清除仍在进行，结果未知。稍后会自动刷新状态，也可点「刷新状态」查看；清除完成后同步页回到未配置。";
pub(crate) const CLEAR_UNKNOWN_TOAST: &str = "清除仍在进行，结果未知，稍后会自动刷新状态";
/// 刷新后本机仍留有配置。
pub(crate) const CLEAR_PENDING_TEXT: &str =
    "本机仍留有同步配置：清除可能仍在进行，也可能已失败。可以稍后再刷新，或再点「清除」重试。";
pub(crate) const CLEAR_RECHECK_SECS: u64 = 15;
/// 导入确认页的提示（全部设备）。
pub(crate) const LINK_TRUST_HINT: &str =
    "只导入你自己导出的配置文本。导入后本机的词库与设置会上传到这个存储。";
/// 已配置的设备另加的提示。
pub(crate) const LINK_REPLACE_HINT: &str =
    "本机已配置同步：导入将替换当前存储与同步密钥，冲突副本与其他设备的统计不会清理。";
/// 配置文本的风险提示（导出处与导入处共用）。
pub(crate) const LINK_WARN: &str = "配置文本含同步密钥（WebDAV、S3 另含存储密码），只在自己的设备间使用；不设口令时不要发给他人或发到公开场合。";
/// 已配置的设备导入时的确认项。
pub(crate) const LINK_REPLACE_ACK: &str = "将替换当前存储与同步密钥，并重新确认本机身份";

/// core 在建库时远端已有同步库的报错（片段与整句）。
pub(crate) const REMOTE_TAKEN: &str = "远端已有同步库";
pub(crate) const REMOTE_TAKEN_MSG: &str = "远端已有同步库，请粘贴同步密钥加入";
/// core 在加入时远端还没有同步库的报错。
pub(crate) const REMOTE_EMPTY: &str = "远端还没有同步库";
/// core 对密钥不对的报错。
const WRONG_KEY: &str = "同步密钥不对";
/// 生成（或重置后）显示同步密钥时的提示。
pub(crate) const KEY_SAVED_HINT: &str =
    "请保存好同步密钥，其他设备加入时要用；丢失后无法解开已同步的数据";
/// 生成后必须勾选的确认项。
pub(crate) const KEY_ACK: &str = "我已保存同步密钥";
/// 加入时输入框的占位。
pub(crate) const KEY_PLACEHOLDER: &str = "粘贴同步密钥";
/// 安全卡「重置远端」行的说明。
pub(crate) const RESET_DESC: &str =
    "清空远端全部同步数据并生成新的同步密钥，其他设备需要用新密钥重新加入";
/// 「重置远端」确认框里要照打的文字。
pub(crate) const RESET_CONFIRM_WORD: &str = "重置远端";

/// 照打的文字对上了才放行重置（忽略首尾空白）。
pub(crate) fn reset_word_ok(typed: &str) -> bool {
    typed.trim() == RESET_CONFIRM_WORD
}

/// 本机是否留有可清除的同步配置：机密或已存的存储设置。设备号不算：同步进程一运行就会上报派生的设备号。
pub(crate) fn has_residue(has_secret: bool, saved: &Form) -> bool {
    has_secret || !saved.backend_blank()
}

/// 未加入但留有配置时，向导卡首行的说明。
pub(crate) fn residue_text(saved: &Form) -> String {
    if saved.kind == StorageKind::Unknown {
        "此版本不认识已保存的存储类型，可升级，或重新配置、清除".to_string()
    } else if saved.backend_blank() {
        "本机留有部分同步配置，可重新配置或清除".to_string()
    } else {
        format!("{} · 未加入同步", storage_brief(saved))
    }
}

/// 「清除同步配置」确认框：清掉什么、不动什么。
pub(crate) const CLEAR_WHAT: &str =
    "将清除本机的同步设置、存储密码、同步密钥、设备号与同步状态，恢复到未配置。";
pub(crate) const CLEAR_KEEP: &str =
    "本机词库与学习数据、远端存储里的数据都不会动；之后可重新配置或从配置文本导入。";

/// 同步间隔或同步方式改了才要保存：返回带新值的设置，其余原样。
pub(crate) fn interval_change(saved: &Form, v: f64, mode: SyncMode) -> Option<Form> {
    let n = clamp_interval(v);
    (n != saved.interval_min || mode != saved.mode).then(|| Form {
        interval_min: n,
        mode,
        ..saved.clone()
    })
}

/// 状态行的值：等确认身份或撞号时 core 不同步，不能照阶段写「已是最新」。
pub(crate) fn status_value(s: &StatusView) -> String {
    if s.needs_identity {
        "需要确认本机身份".to_string()
    } else if s.duplicate_device() {
        "需要给本机改号".to_string()
    } else if s.error_kind() == ErrorKind::Notice {
        "稍后自动重试".to_string()
    } else if s.error_kind() == ErrorKind::Update {
        "需要更新清风输入法".to_string()
    } else {
        phase_text(&s.phase)
    }
}

/// 「立即同步」可点：确认身份前与撞号时 core 会拒绝。
pub(crate) fn can_sync_now(s: &StatusView) -> bool {
    !s.needs_identity && !s.duplicate_device()
}

/// 同步间隔这次该怎么办。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IntervalStep {
    Nothing,
    /// 有写入在途：等它结束再发，免得两次 setSettings 乱序、或带着旧存储设置盖掉新的。
    Defer,
    Send(Form),
}

pub(crate) fn interval_step(saved: &Form, v: f64, mode: SyncMode, busy: bool) -> IntervalStep {
    match interval_change(saved, v, mode) {
        None => IntervalStep::Nothing,
        Some(_) if busy => IntervalStep::Defer,
        Some(f) => IntervalStep::Send(f),
    }
}

/// 「确认大批量删除」的二次确认闸：先 arm（点按钮弹确认框），确认框里 take 才放行；取过即收回。
#[derive(Clone, Default)]
pub(crate) struct MassDeleteGuard(Rc<Cell<bool>>);

impl MassDeleteGuard {
    pub fn arm(&self) {
        self.0.set(true);
    }
    pub fn disarm(&self) {
        self.0.set(false);
    }
    pub fn take(&self) -> bool {
        self.0.replace(false)
    }
}

/// 存储类型。`Unknown` 是更新版本写下的类型：只读，只能重新配置或清除。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageKind {
    Webdav,
    S3,
    /// 官方同步：用清风账号登录，令牌放在机密里，这里只有账号。
    Official,
    Unknown,
}

/// 向导里可选的存储类型（单选列表的顺序）：`(类型, 名称, 说明)`。
pub(crate) const STORAGE_CHOICES: [(StorageKind, &str, &str); 3] = [
    (
        StorageKind::Official,
        "官方同步",
        "用清风账号登录，空间由清风托管",
    ),
    (
        StorageKind::Webdav,
        "WebDAV",
        "坚果云、群晖、Nextcloud 等网盘或自建服务",
    ),
    (
        StorageKind::S3,
        "S3 兼容存储",
        "Cloudflare R2、阿里云 OSS、腾讯云 COS、MinIO 等对象存储",
    ),
];

/// 未知存储类型的摘要。
pub(crate) const STORAGE_UNKNOWN: &str = "未知存储类型（需要更新版本）";

impl StorageKind {
    /// 单选列表里的位置；未知类型不在列表里，落到第一项（重新配置时从头选）。
    pub fn choice_index(self) -> usize {
        STORAGE_CHOICES
            .iter()
            .position(|c| c.0 == self)
            .unwrap_or(0)
    }

    pub fn from_choice(i: usize) -> StorageKind {
        STORAGE_CHOICES.get(i).map_or(StorageKind::Webdav, |c| c.0)
    }
}

/// 向导打开时选中的存储类型：未配置或类型未知时默认官方同步，否则沿用已保存的。
pub(crate) fn wizard_default_kind(saved: &Form) -> StorageKind {
    if saved.kind == StorageKind::Unknown || saved.backend_blank() {
        StorageKind::Official
    } else {
        saved.kind
    }
}

/// 设置表单的纯数据形态（与信号互转），对应 `wind_sync_ipc::SyncSettings`。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Form {
    pub enabled: bool,
    pub kind: StorageKind,
    pub wd_url: String,
    pub wd_user: String,
    pub s3_endpoint: String,
    pub s3_region: String,
    pub s3_bucket: String,
    pub s3_prefix: String,
    pub s3_access_key_id: String,
    pub s3_path_style: bool,
    /// 官方同步的账号号与打码邮箱（登录后由同步进程写入，设置页不编辑）。
    pub official_account_id: String,
    pub official_account: String,
    /// 不校验存储服务的 HTTPS 证书（自签名证书的自建服务）。不算换位置，不要求重填密码。
    pub skip_cert_verify: bool,
    pub interval_min: u32,
    pub mode: SyncMode,
    /// 本机在「我的设备」里显示的名称；空 = 用计算机名。设备本地，不随同步传播。
    pub device_name: String,
    /// 各类内容是否参与同步（本机设置，不随同步传播）。
    pub content: Content,
    /// 剪贴板同步（局域网）。
    pub clip: ClipForm,
}

/// 设备互联设置，同 core 的 `ClipSettings`，默认全关。setSettings 是整份覆盖，
/// 互传的三项也要原样带回（开关关着也一样），否则改别的选项会把它们冲掉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClipForm {
    /// 设备互联总开关。
    pub enabled: bool,
    /// 同步剪贴板（总开关开着才生效）；缺省开。
    pub text: bool,
    /// 文件互传（总开关开着才生效）；缺省开。
    pub files: bool,
    pub auto_write: bool,
    pub images: bool,
    /// 收到时的提示。
    pub notify: ClipNotify,
    /// 单张图片上限（MB，1..=200）。
    pub image_max_mb: u32,
    /// 互传接收目录；空 = 默认目录。
    pub recv_dir: String,
    /// 不超过它的文件自动接收（MB，1..=2048）。
    pub auto_accept_mb: u32,
    /// 单文件上限（MB，1..=2048）。
    pub file_max_mb: u32,
}

impl Default for ClipForm {
    fn default() -> Self {
        ClipForm {
            enabled: false,
            text: true,
            files: true,
            auto_write: false,
            images: false,
            notify: ClipNotify::Full,
            image_max_mb: CLIP_IMAGE_DEFAULT_MB,
            recv_dir: String::new(),
            auto_accept_mb: CLIP_AUTO_ACCEPT_DEFAULT_MB,
            file_max_mb: CLIP_FILE_MAX_DEFAULT_MB,
        }
    }
}

/// 「接收提示」三档的显示名，顺序同 [`clip_notify_index`]。
pub(crate) const CLIP_NOTIFY_LABELS: [&str; 3] = ["完整", "简短", "关闭"];

pub(crate) fn clip_notify_index(n: ClipNotify) -> usize {
    match n {
        ClipNotify::Full => 0,
        ClipNotify::Brief => 1,
        ClipNotify::Off => 2,
    }
}

pub(crate) fn clip_notify_from_index(i: usize) -> ClipNotify {
    match i {
        1 => ClipNotify::Brief,
        2 => ClipNotify::Off,
        _ => ClipNotify::Full,
    }
}

/// 单张图片上限按 1..=200 MB 取整夹住（输入框里的值、读进来的越界值都经这里）。
pub(crate) fn clamp_clip_image_mb(v: f64) -> u32 {
    if v.is_finite() {
        v.round().clamp(1.0, CLIP_IMAGE_MAX_MB as f64) as u32
    } else {
        CLIP_IMAGE_DEFAULT_MB
    }
}

impl ClipForm {
    fn from_settings(s: &Value) -> ClipForm {
        let c = s.get("clip");
        let b = |k: &str| {
            c.and_then(|c| c.get(k))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let notify = match c.and_then(|c| c.get("notify")).and_then(Value::as_str) {
            Some("brief") => ClipNotify::Brief,
            Some("off") => ClipNotify::Off,
            _ => ClipNotify::Full,
        };
        // 两个子开关缺省开：读不到（旧设置、没写）按开
        let on = |k: &str| {
            c.and_then(|c| c.get(k))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        ClipForm {
            enabled: b("enabled"),
            text: on("text"),
            files: on("files"),
            auto_write: b("auto_write"),
            images: b("images"),
            notify,
            image_max_mb: c
                .and_then(|c| c.get("image_max_mb"))
                .and_then(Value::as_f64)
                .map_or(CLIP_IMAGE_DEFAULT_MB, clamp_clip_image_mb),
            recv_dir: c
                .and_then(|c| c.get("recv_dir"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            auto_accept_mb: file_mb(c, "auto_accept_mb", CLIP_AUTO_ACCEPT_DEFAULT_MB),
            file_max_mb: file_mb(c, "file_max_mb", CLIP_FILE_MAX_DEFAULT_MB),
        }
    }

    /// 写回 `settings.clip`：缺省的提示方式与单张上限不写出（同 core）。
    fn to_json(&self) -> Value {
        let mut out = json!({
            "enabled": self.enabled,
            "auto_write": self.auto_write,
            "images": self.images,
        });
        if !self.text {
            out["text"] = json!(false);
        }
        if !self.files {
            out["files"] = json!(false);
        }
        match self.notify {
            ClipNotify::Full => {}
            ClipNotify::Brief => out["notify"] = json!("brief"),
            ClipNotify::Off => out["notify"] = json!("off"),
        }
        if self.image_max_mb != CLIP_IMAGE_DEFAULT_MB {
            out["image_max_mb"] = json!(self.image_max_mb);
        }
        if !self.recv_dir.is_empty() {
            out["recv_dir"] = json!(self.recv_dir);
        }
        if self.auto_accept_mb != CLIP_AUTO_ACCEPT_DEFAULT_MB {
            out["auto_accept_mb"] = json!(self.auto_accept_mb);
        }
        if self.file_max_mb != CLIP_FILE_MAX_DEFAULT_MB {
            out["file_max_mb"] = json!(self.file_max_mb);
        }
        out
    }
}

/// 互传的两个大小上限按 1..=2048 MB 取整夹住（单文件上限的默认值就是最大值）；读不出数为 `default`。
pub(crate) fn clamp_file_mb(v: f64, default: u32) -> u32 {
    if v.is_finite() {
        v.round().clamp(1.0, CLIP_FILE_MAX_DEFAULT_MB as f64) as u32
    } else {
        default
    }
}

fn file_mb(c: Option<&Value>, key: &str, default: u32) -> u32 {
    c.and_then(|c| c.get(key))
        .and_then(Value::as_f64)
        .map_or(default, |v| clamp_file_mb(v, default))
}

/// 同步方式（`sync.getSettings` 的 `mode`）：什么时候自动跑一轮。三档都响应「立即同步」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SyncMode {
    /// 按间隔定时（含启动后、改设置后），不因文件变化触发。core 缺省。
    #[default]
    Periodic,
    /// 在定时之外，本机文件一变就同步。
    Realtime,
    /// 只在点「立即同步」时同步。
    Manual,
}

impl SyncMode {
    /// 分段控件的顺序。
    pub const ALL: [SyncMode; 3] = [SyncMode::Periodic, SyncMode::Realtime, SyncMode::Manual];
    pub const LABELS: [&'static str; 3] = ["定时", "实时", "手动"];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> SyncMode {
        Self::ALL.get(i).copied().unwrap_or_default()
    }

    /// core 的取值名；不认识的按缺省（定时），与 core 的兜底一致。
    pub fn from_name(s: &str) -> SyncMode {
        match s {
            "realtime" => SyncMode::Realtime,
            "manual" => SyncMode::Manual,
            _ => SyncMode::Periodic,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SyncMode::Periodic => "periodic",
            SyncMode::Realtime => "realtime",
            SyncMode::Manual => "manual",
        }
    }
}

/// 同步内容开关，缺省全开。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Content {
    pub learned: bool,
    pub completion: bool,
    pub stats: bool,
    /// 体量大的资源类：关闭即整类退出同步。
    pub themes: bool,
    pub extensions: bool,
    pub schemas: bool,
}

impl Default for Content {
    fn default() -> Self {
        Content {
            learned: true,
            completion: true,
            stats: true,
            themes: true,
            extensions: true,
            schemas: true,
        }
    }
}

impl Content {
    fn from_settings(s: &Value) -> Content {
        let c = s.get("content");
        let b = |k: &str| {
            c.and_then(|c| c.get(k))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        Content {
            learned: b("learned"),
            completion: b("completion"),
            stats: b("stats"),
            themes: b("themes"),
            extensions: b("extensions"),
            schemas: b("schemas"),
        }
    }
}

impl Default for Form {
    fn default() -> Self {
        Form {
            enabled: false,
            kind: StorageKind::Webdav,
            wd_url: String::new(),
            wd_user: String::new(),
            s3_endpoint: String::new(),
            s3_region: String::new(),
            s3_bucket: String::new(),
            s3_prefix: String::new(),
            s3_access_key_id: String::new(),
            s3_path_style: false,
            official_account_id: String::new(),
            official_account: String::new(),
            skip_cert_verify: false,
            interval_min: 15,
            mode: SyncMode::default(),
            device_name: String::new(),
            content: Content::default(),
            clip: ClipForm::default(),
        }
    }
}

/// 状态区最多列出几条冲突路径（其余折成「另有 N 个」）。
const CONFLICT_SHOWN: usize = 8;

impl Form {
    /// 取 `sync.getSettings` 应答里的 `settings`。缺的字段按默认。
    pub fn from_settings(v: &Value) -> Form {
        let s = v.get("settings").unwrap_or(v);
        let mut f = Form {
            enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            interval_min: s
                .get("interval_min")
                .and_then(Value::as_u64)
                .map_or(15, |n| n.min(u32::MAX as u64) as u32),
            mode: s
                .get("mode")
                .and_then(Value::as_str)
                .map_or_else(SyncMode::default, SyncMode::from_name),
            ..Form::default()
        };
        let str_of = |o: &Value, k: &str| {
            o.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        f.device_name = str_of(s, "device_name");
        f.content = Content::from_settings(s);
        f.clip = ClipForm::from_settings(s);
        f.skip_cert_verify = s
            .get("skip_cert_verify")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(b) = s.get("backend") {
            match b.get("type").and_then(Value::as_str) {
                None => {}
                Some("webdav") => {
                    f.wd_url = str_of(b, "url");
                    f.wd_user = str_of(b, "user");
                }
                Some("s3") => {
                    f.kind = StorageKind::S3;
                    f.s3_endpoint = str_of(b, "endpoint");
                    f.s3_region = str_of(b, "region");
                    f.s3_bucket = str_of(b, "bucket");
                    f.s3_prefix = str_of(b, "prefix");
                    f.s3_access_key_id = str_of(b, "access_key_id");
                    f.s3_path_style = b
                        .get("path_style")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                }
                Some("official") => {
                    f.kind = StorageKind::Official;
                    f.official_account_id = str_of(b, "account_id");
                    f.official_account = str_of(b, "account");
                }
                // 更新版本的存储类型（核心回 `unknown`）：只读，参数不在本版本手里
                Some(_) => f.kind = StorageKind::Unknown,
            }
        }
        f
    }

    /// 选中后端的必填项是否全空：没启用时，全空的半成品不提交后端（core 校验会拒绝空地址）。
    pub(crate) fn backend_blank(&self) -> bool {
        match self.kind {
            StorageKind::S3 => [&self.s3_endpoint, &self.s3_bucket, &self.s3_access_key_id]
                .iter()
                .all(|s| s.trim().is_empty()),
            StorageKind::Webdav => self.wd_url.trim().is_empty() && self.wd_user.trim().is_empty(),
            StorageKind::Official => self.official_account_id.trim().is_empty(),
            StorageKind::Unknown => false,
        }
    }

    /// `sync.setSettings` 的 `settings`。**不含机密**。
    pub fn to_settings(&self) -> Value {
        let mut out = json!({
            "enabled": self.enabled,
            "interval_min": self.interval_min,
            "device_name": self.device_name.trim(),
        });
        if self.skip_cert_verify {
            out["skip_cert_verify"] = json!(true);
        }
        // 定时是缺省，不写；core 反序列化缺省即定时。
        if self.mode != SyncMode::default() {
            out["mode"] = json!(self.mode.name());
        }
        // 全开是缺省，不写；core 反序列化缺省即全开。
        if self.content != Content::default() {
            out["content"] = json!({
                "learned": self.content.learned,
                "completion": self.content.completion,
                "stats": self.content.stats,
                "themes": self.content.themes,
                "extensions": self.content.extensions,
                "schemas": self.content.schemas,
            });
        }
        // 全关是缺省，不写；core 反序列化缺省即全关。
        if self.clip != ClipForm::default() {
            out["clip"] = self.clip.to_json();
        }
        if self.enabled || !self.backend_blank() {
            out["backend"] = match self.kind {
                // 原样交回让核心拒绝（只读态本不该走到这里）
                StorageKind::Unknown => json!({ "type": "unknown" }),
                StorageKind::Official => json!({
                    "type": "official",
                    "account_id": self.official_account_id.trim(),
                    "account": self.official_account.trim(),
                }),
                StorageKind::S3 => json!({
                    "type": "s3",
                    "endpoint": self.s3_endpoint.trim(),
                    "region": self.s3_region.trim(),
                    "bucket": self.s3_bucket.trim(),
                    "prefix": self.s3_prefix.trim(),
                    "access_key_id": self.s3_access_key_id.trim(),
                    "path_style": self.s3_path_style,
                }),
                StorageKind::Webdav => {
                    json!({ "type": "webdav", "url": self.wd_url.trim(), "user": self.wd_user.trim() })
                }
            };
        }
        out
    }
}

/// 设备名称上限（字符数，与 core 对齐）。
pub(crate) const DEVICE_NAME_MAX: usize = 64;

/// 校验并规整本机设备名：去首尾空白，超过 [`DEVICE_NAME_MAX`] 个字拒绝（不静默截断）。
pub(crate) fn check_device_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.chars().count() > DEVICE_NAME_MAX {
        Err(format!("设备名称不能超过 {DEVICE_NAME_MAX} 个字"))
    } else {
        Ok(n.to_string())
    }
}

/// 平台的中文显示名；不认识的原样带出。
pub(crate) fn platform_text(p: &str) -> String {
    match p {
        "windows" => "Windows".to_string(),
        "macos" => "macOS".to_string(),
        "linux" => "Linux".to_string(),
        "android" => "Android".to_string(),
        "harmonyos" => "HarmonyOS".to_string(),
        "harmonyos_pc" => "HarmonyOS 电脑".to_string(),
        "ios" => "iOS".to_string(),
        "" => "未知平台".to_string(),
        other => other.to_string(),
    }
}

/// 「最后在线」文案：今天 / 昨天带时分，更早显示日期；`ts <= 0` 视为未知。
pub(crate) fn last_seen_text(ts: i64, today: chrono::NaiveDate) -> String {
    let Some(t) = chrono::DateTime::from_timestamp(ts, 0).filter(|_| ts > 0) else {
        return "最后在线未知".to_string();
    };
    let t = t.with_timezone(&chrono::Local);
    let days = (today - t.date_naive()).num_days();
    match days {
        0 => format!("今天 {}", t.format("%H:%M")),
        1 => format!("昨天 {}", t.format("%H:%M")),
        _ => t.format("%Y-%m-%d").to_string(),
    }
}

/// `sync.command{op:"list_devices"}` 的一项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct DeviceView {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub last_seen: i64,
    /// 只用来标「本机」。
    pub is_self: bool,
    /// core 给的能否移除（与本机同号的条目为 false，含未确认身份时别人的同号条目）。
    pub can_remove: bool,
    /// false = 设备信息解不开（别的密钥写的或已损坏），名称为空。
    pub readable: bool,
    /// 所在组号与组名（旧数据可空）。
    pub group: String,
    pub group_name: String,
    /// 版本比本机旧，远端同步库的新格式要等它更新后才启用。
    pub outdated: bool,
}

impl DeviceView {
    pub fn title(&self) -> String {
        if self.readable && !self.name.trim().is_empty() {
            self.name.clone()
        } else {
            "未知设备（无法解密）".to_string()
        }
    }

    /// 副标题：平台 · 版本 · 最后在线；不可读的设备没有平台与版本。
    pub fn detail(&self, today: chrono::NaiveDate) -> String {
        let mut parts = Vec::new();
        if self.readable {
            parts.push(platform_text(&self.platform));
            if !self.app_version.is_empty() {
                parts.push(format!("v{}", self.app_version.trim_start_matches('v')));
            }
            if self.outdated {
                parts.push("需要更新".to_string());
            }
        }
        parts.push(last_seen_text(self.last_seen, today));
        parts.join(" · ")
    }

    /// 「移除」按钮：按 core 的 `removable`，与 `remove_device` 的拒绝规则一致。
    pub fn removable(&self) -> bool {
        self.can_remove
    }
}

/// 解析 `list_devices` 应答；本机排最前，其余按最后在线从新到旧。
pub(crate) fn parse_devices(v: &Value) -> Vec<DeviceView> {
    let str_of = |o: &Value, k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let mut out: Vec<DeviceView> = v
        .get("devices")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|d| DeviceView {
                    id: str_of(d, "id"),
                    name: str_of(d, "name"),
                    platform: str_of(d, "platform"),
                    app_version: str_of(d, "app_version"),
                    last_seen: d.get("last_seen").and_then(Value::as_i64).unwrap_or(0),
                    is_self: d.get("is_self").and_then(Value::as_bool).unwrap_or(false),
                    can_remove: d.get("removable").and_then(Value::as_bool).unwrap_or(false),
                    readable: d.get("readable").and_then(Value::as_bool).unwrap_or(true),
                    group: str_of(d, "group"),
                    group_name: str_of(d, "group_name"),
                    outdated: d.get("outdated").and_then(Value::as_bool).unwrap_or(false),
                })
                .filter(|d| !d.id.is_empty())
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| {
        b.is_self
            .cmp(&a.is_self)
            .then(b.last_seen.cmp(&a.last_seen))
    });
    out
}

/// 设备列表里的一个组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupView {
    pub id: String,
    /// 组内第一个非空组名；没有就用组号。
    pub name: String,
    pub devices: Vec<DeviceView>,
    pub is_mine: bool,
}

/// 按组归并设备：本组在前，其余组按组内最近活跃从新到旧；组内本机在前，其余同样按最近活跃。
pub(crate) fn group_devices(devs: &[DeviceView], my_group: &str) -> Vec<GroupView> {
    let mut groups: Vec<GroupView> = Vec::new();
    for d in devs {
        let i = match groups.iter().position(|g| g.id == d.group) {
            Some(i) => i,
            None => {
                groups.push(GroupView {
                    id: d.group.clone(),
                    name: String::new(),
                    devices: Vec::new(),
                    is_mine: d.group == my_group,
                });
                groups.len() - 1
            }
        };
        let g = &mut groups[i];
        if g.name.is_empty() && !d.group_name.is_empty() {
            g.name = d.group_name.clone();
        }
        g.devices.push(d.clone());
    }
    let newest = |g: &GroupView| g.devices.iter().map(|d| d.last_seen).max().unwrap_or(0);
    for g in &mut groups {
        if g.name.is_empty() {
            g.name = g.id.clone();
        }
        g.devices.sort_by(|a, b| {
            b.is_self
                .cmp(&a.is_self)
                .then(b.last_seen.cmp(&a.last_seen))
        });
    }
    groups.sort_by(|a, b| b.is_mine.cmp(&a.is_mine).then(newest(b).cmp(&newest(a))));
    groups
}

/// 某组的设备数；不存在的组为 0。
pub(crate) fn member_count(groups: &[GroupView], group: &str) -> usize {
    groups
        .iter()
        .find(|g| g.id == group)
        .map_or(0, |g| g.devices.len())
}

/// 本机卡「同步组」的值：组名（没有就用组号）· N 台设备；名册还没到时不写台数。
pub(crate) fn group_line(group: &str, group_name: &str, devs: &[DeviceView]) -> String {
    let name = if group_name.is_empty() {
        group
    } else {
        group_name
    };
    match member_count(&group_devices(devs, group), group) {
        0 => name.to_string(),
        n => format!("{name} · {n} 台设备"),
    }
}

/// 确认本机身份时可选的做法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IdentityChoice {
    /// 恢复为远端已有的某台设备（设备号）。
    Restore(String),
    NewDevice,
    /// 加入已有的组（组号）。
    Join(String),
    NewGroup,
}

/// 设备类别：桌面（windows/macos/linux）与移动（android/ios/harmonyos）分开，
/// 因为配置与主题只在同类设备间同步，恢复/加入到另一类的设备没有意义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlatformClass {
    Desktop,
    Mobile,
    Other,
}

pub(crate) fn platform_class(p: &str) -> PlatformClass {
    match p {
        "windows" | "macos" | "linux" => PlatformClass::Desktop,
        // 鸿蒙电脑形态（harmonyos_pc）跑的是手机端 App，与核心 class_of_platform 一致归移动端
        "android" | "ios" | "harmonyos" | "harmonyos_pc" => PlatformClass::Mobile,
        _ => PlatformClass::Other,
    }
}

/// 身份步骤的选项与默认项（以本机平台类别过滤）。
pub(crate) fn identity_options(
    my_id: &str,
    devs: &[DeviceView],
    same_id_new_device: bool,
) -> (Vec<IdentityChoice>, IdentityChoice) {
    identity_options_for(
        platform_class(std::env::consts::OS),
        my_id,
        devs,
        same_id_new_device,
    )
}

/// 远端已有本机设备号 → 恢复或另作新设备，默认按 `same_id_new_device`（见 [`StatusView`]）；
/// 否则列出同类设备可恢复、各组可加入、或新建组，默认新建组。
pub(crate) fn identity_options_for(
    class: PlatformClass,
    my_id: &str,
    devs: &[DeviceView],
    same_id_new_device: bool,
) -> (Vec<IdentityChoice>, IdentityChoice) {
    if devs.iter().any(|d| d.readable && d.id == my_id) {
        let restore = IdentityChoice::Restore(my_id.to_string());
        let default = if same_id_new_device {
            IdentityChoice::NewDevice
        } else {
            restore.clone()
        };
        return (vec![restore, IdentityChoice::NewDevice], default);
    }
    let mut same: Vec<DeviceView> = devs
        .iter()
        .filter(|d| d.readable && platform_class(&d.platform) == class)
        .cloned()
        .collect();
    same.sort_by_key(|d| std::cmp::Reverse(d.last_seen));
    let mut opts: Vec<IdentityChoice> = same
        .iter()
        .map(|d| IdentityChoice::Restore(d.id.clone()))
        .collect();
    opts.extend(
        group_devices(&same, "")
            .into_iter()
            .filter(|g| !g.id.is_empty())
            .map(|g| IdentityChoice::Join(g.id)),
    );
    opts.push(IdentityChoice::NewGroup);
    (opts, IdentityChoice::NewGroup)
}

/// 选项对应的 `sync.command` 序列；撞号时 core 自动加后缀。
pub(crate) fn identity_commands(c: &IdentityChoice) -> Vec<(&'static str, Value)> {
    match c {
        IdentityChoice::Restore(id) => vec![("claim_device", json!({ "dev": id }))],
        IdentityChoice::NewDevice | IdentityChoice::NewGroup => {
            vec![("confirm_identity", json!({}))]
        }
        // core 的 join_group 自己处理未确认的身份；先 confirm 会建出单人组，加入失败就卡住。
        IdentityChoice::Join(g) => vec![("join_group", json!({ "group": g, "mode": "theirs" }))],
    }
}

/// 移除设备的二次确认闸：点行内「移除」时记下目标并弹框，框里确认才放行；取过即收回。
#[derive(Clone, Default)]
pub(crate) struct RemoveGuard(Rc<RefCell<Option<String>>>);

impl RemoveGuard {
    pub fn arm(&self, dev: &str) {
        *self.0.borrow_mut() = Some(dev.to_string());
    }
    pub fn disarm(&self) {
        self.0.borrow_mut().take();
    }
    pub fn take(&self) -> Option<String> {
        self.0.borrow_mut().take()
    }
}

/// 移除前的确认文案。
pub(crate) const REMOVE_DEVICE_WARN: &str = "移除后该设备的同步记录会从存储中删除。若该设备仍在使用，下次同步时会重新出现；要彻底阻止，请重置远端（会生成新的同步密钥）。";

/// 同步间隔上限（分钟），与 core 的 `wind_sync_ipc::MAX_INTERVAL_MIN` 一致。
pub(crate) const MAX_INTERVAL_MIN: u32 = 24 * 60;
pub(crate) const INTERVAL_DESC: &str = "1 到 1440 分钟（24 小时）；学习数据最多每 30 分钟同步一次";

/// 「同步方式」行的说明。
pub(crate) const MODE_DESC: &str = "定时：按下面的间隔自动同步；实时：本机文件一变就同步（更耗流量）；手动：只在点「立即同步」时同步";

/// 把输入框里的间隔数收成合法整数（1 分钟到 24 小时）。
pub(crate) fn clamp_interval(v: f64) -> u32 {
    if !v.is_finite() {
        return 15;
    }
    v.round().clamp(1.0, MAX_INTERVAL_MIN as f64) as u32
}

/// 本次要提交的机密命令。**空的不发**（留空 = 不修改，不能把已保存的覆盖成空串）；
/// 同步进程同时只有一个后端，WebDAV 密码与 S3 secret 共用 `password` 字段，取当前选中后端的那个。
pub(crate) fn secret_commands(
    kind: StorageKind,
    webdav_password: &str,
    s3_secret: &str,
) -> Vec<Value> {
    let value = match kind {
        StorageKind::Webdav => webdav_password,
        StorageKind::S3 => s3_secret,
        // 官方同步的令牌由登录流程直接写入，不经表单
        StorageKind::Official | StorageKind::Unknown => "",
    };
    if value.is_empty() {
        Vec::new()
    } else {
        vec![json!({ "password": value })]
    }
}

/// 机密输入框的占位文案：只反映「本机有没有」，从不带内容。
pub(crate) fn secret_placeholder(has_secret: bool, saved_backend: bool) -> &'static str {
    if has_secret {
        "已保存（留空则不修改）"
    } else if saved_backend {
        // 只存了密码、还没同步密钥时 has_secret 也为假
        "如已保存过密码可留空"
    } else {
        "未设置"
    }
}

/// 「重置远端」的二次确认闸：只有先 [`arm`](Self::arm)（点「重置远端…」弹出确认）、
/// 再在确认框里 [`take`](Self::take)，才拿得到带 `confirm: true` 的命令参数；取过一次就收回。
#[derive(Clone, Default)]
pub(crate) struct ResetGuard(Rc<Cell<bool>>);

impl ResetGuard {
    pub fn arm(&self) {
        self.0.set(true);
    }
    pub fn disarm(&self) {
        self.0.set(false);
    }
    /// 须已 arm；取过即收回。新密钥由 core 生成并在回执里带回。
    pub fn take(&self) -> Option<Value> {
        self.0.replace(false).then(|| json!({ "confirm": true }))
    }
}

/// 测试连接回执的提示。
pub(crate) fn connection_text(v: &Value) -> String {
    let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    if !b("remote_initialized") {
        "连接成功，存储里还没有同步库，下一步生成同步密钥".to_string()
    } else if b("joined") {
        "连接成功，本机已加入".to_string()
    } else {
        "连接成功，存储里已有同步库，下一步粘贴同步密钥加入".to_string()
    }
}

/// 一条命令回执翻成界面上要做的事。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outcome {
    pub ok: bool,
    pub toast: String,
    /// `export_key` / `reset_remote` 成功时的同步密钥。
    pub key: Option<String>,
    /// 失败但只是提示（如「正在同步，请稍后再试」），不用错误样式。
    pub notice: bool,
}

pub(crate) fn outcome(op: &str, r: &Result<Value, String>) -> Outcome {
    let label = match op {
        "sync_now" => "立即同步",
        "test_connection" => "测试连接",
        "set_secret" => "保存凭据",
        "save" => "保存",
        "confirm_mass_delete" => "确认删除",
        "create_key" => "生成同步密钥",
        "import_key" => "加入同步库",
        "export_key" => "读取同步密钥",
        "set_key" => "指定同步密钥",
        "create_key_local" => "生成同步密钥",
        "reset_remote" => "重置远端",
        "remove_device" => "移除设备",
        "disable" => "停用同步",
        "enable" => "启用同步",
        "interval" => "保存同步间隔",
        "rename" => "修改设备信息",
        "group" => "修改同步组",
        "content" => "保存同步内容",
        "purge_devices" => "清除已移除设备的数据",
        "refresh_usage" => "统计空间占用",
        "export_link" => "导出配置文本",
        "clear_config" => "清除同步配置",
        "resolve_conflict" => "处理冲突副本",
        "clip_enable" => "开启设备互联",
        "clip_disable" => "关闭设备互联",
        "clip" => "保存剪贴板设置",
        "clip_rollback" => "收回剪贴板设置",
        "pair_open" => "打开配对窗口",
        "pair_close" => "关闭配对窗口",
        "pair_join" => "加入设备",
        other => other,
    };
    match r {
        Err(e) if op == "clear_config" && clear_result_unknown(e) => Outcome {
            ok: false,
            toast: CLEAR_UNKNOWN_TOAST.to_string(),
            key: None,
            notice: true,
        },
        Err(e) => {
            let (toast, notice) = failure_text(label, e);
            Outcome {
                ok: false,
                toast,
                key: None,
                notice,
            }
        }
        Ok(v) => {
            let key = matches!(op, "export_key" | "reset_remote")
                .then(|| key_from_reply(v))
                .flatten();
            let toast = match op {
                // 结果由 core 弹提示，页内不另报。
                "sync_now" | "interval" | "content" => String::new(),
                // 进度与结果都在「已用空间」行上
                "refresh_usage" => String::new(),
                "disable" => "已停用同步".to_string(),
                "enable" => "已启用同步".to_string(),
                "test_connection" => connection_text(v),
                "export_key" if key.is_none() => "同步进程没有返回同步密钥".to_string(),
                "export_key" => String::new(),
                "set_key" if v.get("same").and_then(Value::as_bool) == Some(true) => {
                    "与当前密钥相同，未做更改".to_string()
                }
                "set_key" => "已指定同步密钥".to_string(),
                "create_key_local" => "已生成同步密钥".to_string(),
                "export_link" if link_from_reply(v).is_none() => {
                    "同步进程没有返回配置文本".to_string()
                }
                "export_link" if v.get("encrypted").and_then(Value::as_bool) == Some(true) => {
                    "已复制配置文本（已加口令），粘贴后请清空剪贴板".to_string()
                }
                "export_link" => "已复制配置文本（未加口令），粘贴后请立即清空剪贴板".to_string(),
                "reset_remote" => "远端已重置，将以本机数据为准重新上传".to_string(),
                "remove_device" => "已移除该设备".to_string(),
                "purge_devices" => "已清除".to_string(),
                "clear_config" => "已清除同步配置".to_string(),
                "resolve_conflict" => "已处理这份冲突副本".to_string(),
                "clip_enable" => "已开启设备互联".to_string(),
                "clip_disable" => "已关闭设备互联".to_string(),
                // 选项即点即存；配对的结果在各自的对话框里
                "clip" | "clip_rollback" | "pair_open" | "pair_close" | "pair_join" => {
                    String::new()
                }
                "confirm_mass_delete" => "已确认，将把这些删除同步到所有设备".to_string(),
                _ => format!("{label}成功"),
            };
            Outcome {
                ok: !(op == "export_key" && key.is_none())
                    && !(op == "export_link" && link_from_reply(v).is_none()),
                toast,
                key,
                notice: false,
            }
        }
    }
}

// ───────────────────────── 改号与更换组 ─────────────────────────

/// 设备号长度上限（与 core 对齐）。
pub(crate) const DEVICE_ID_MAX: usize = 24;
/// 组名长度上限（与 core 对齐）。
pub(crate) const GROUP_NAME_MAX: usize = 64;

/// 校验设备号：`[a-z0-9-]`、1–24 个、不以 `-` 开头或结尾。
pub(crate) fn check_device_id(id: &str) -> Result<String, String> {
    let id = id.trim();
    let n = id.chars().count();
    if n == 0 || n > DEVICE_ID_MAX {
        return Err(format!("设备号要 1 到 {DEVICE_ID_MAX} 个字符"));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("设备号只能用小写字母、数字和短横线".to_string());
    }
    if id.starts_with('-') || id.ends_with('-') {
        return Err("设备号不能以短横线开头或结尾".to_string());
    }
    Ok(id.to_string())
}

/// 改号对话框保存的步骤：设备号变了先 `rename_device`，显示名称变了再 `sync.setSettings`；都没变为空。
pub(crate) fn rename_steps(
    cur_id: &str,
    new_id: &str,
    saved: &Form,
    new_name: &str,
) -> Result<Vec<Step>, String> {
    let id = check_device_id(new_id)?;
    let name = check_device_name(new_name)?;
    let mut steps: Vec<Step> = Vec::new();
    if id != cur_id {
        steps.push((
            "sync.command",
            json!({ "op": "rename_device", "args": { "id": id } }),
        ));
    }
    if name != saved.device_name.trim() {
        let f = Form {
            device_name: name,
            ..saved.clone()
        };
        steps.push(("sync.setSettings", json!({ "settings": f.to_settings() })));
    }
    Ok(steps)
}

/// 多步命令中途失败时的说明：改号已成功而显示名称没存上，要让用户知道。
/// `dev` 是失败那一步的目标设备号（清除已移除设备时用）。
pub(crate) fn step_failure_for(op: &str, index: usize, dev: Option<&str>, e: &str) -> String {
    if op == "purge_devices" {
        format!("已清除 {index} 台，{} 失败：{e}", dev.unwrap_or("?"))
    } else if op == "rename" && index > 0 {
        format!("设备号已改，显示名称未保存（{e}）")
    } else {
        e.to_string()
    }
}

/// 校验组名：去首尾空白，超过 [`GROUP_NAME_MAX`] 个字拒绝；`required` 时不能为空。
pub(crate) fn check_group_name(name: &str, required: bool) -> Result<String, String> {
    let n = name.trim();
    if required && n.is_empty() {
        Err("组名不能为空".to_string())
    } else if n.chars().count() > GROUP_NAME_MAX {
        Err(format!("组名不能超过 {GROUP_NAME_MAX} 个字"))
    } else {
        Ok(n.to_string())
    }
}

/// 更换组的三种做法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GroupChange {
    /// 加入已有组（组号）；`theirs` = 用组内设置替换本机，否则用本机替换组内。
    Join {
        group: String,
        theirs: bool,
    },
    /// 退出成新的独立组，组名可空。
    NewGroup {
        name: String,
    },
    Rename {
        name: String,
    },
}

/// 更换组对应的 `sync.command` 序列。
pub(crate) fn group_change_commands(c: &GroupChange) -> Vec<(&'static str, Value)> {
    match c {
        GroupChange::Join { group, theirs } => {
            let mode = if *theirs { "theirs" } else { "mine" };
            vec![("join_group", json!({ "group": group, "mode": mode }))]
        }
        GroupChange::NewGroup { name } if name.is_empty() => vec![("leave_group", json!({}))],
        GroupChange::NewGroup { name } => vec![("leave_group", json!({ "name": name }))],
        GroupChange::Rename { name } => vec![("set_group_name", json!({ "name": name }))],
    }
}

/// 加入已有组前的确认文案。
pub(crate) fn join_confirm_text(theirs: bool) -> &'static str {
    if theirs {
        "本机设置将被组内设置替换（已备份）"
    } else {
        "组内其他设备的设置将被本机替换"
    }
}

/// 「加入已有组」可选的组：与本机同类设备所在的其他组（不含本组、无组号的）。
pub(crate) fn joinable_groups(
    class: PlatformClass,
    my_group: &str,
    devs: &[DeviceView],
) -> Vec<GroupView> {
    let same: Vec<DeviceView> = devs
        .iter()
        .filter(|d| d.readable && platform_class(&d.platform) == class)
        .cloned()
        .collect();
    group_devices(&same, my_group)
        .into_iter()
        .filter(|g| !g.id.is_empty() && g.id != my_group)
        .collect()
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
