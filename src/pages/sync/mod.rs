//! 「同步」页（设计见 `WindInput/docs/design/sync-device-groups.md` §7、`data-sync.md` §5）。
//!
//! 同步设置是设备本地的，**不进 config.toml**，也不走底栏「应用设置」：本页的读写全部经
//! core 的 `sync.*` RPC，改动由页内按钮或对话框立即提交。
//!
//! - `sync.getSettings` / `sync.setSettings`：后端、间隔、启用开关（不含任何机密）；
//! - `sync.status` + 事件 `sync.statusChanged`：阶段、上次成功、待传数、冲突数、错误、身份；
//! - `sync.now`：立即同步，结果由 core 弹提示；
//! - `sync.command{op, args}`：`test_connection` / `set_secret` / `create_key` /
//!   `import_key` / `export_key` / `reset_remote` 等，经 core 转给同步进程，**同步等回执**。
//!
//! # 机密只写不读
//!
//! WebDAV 密码、S3 secret、粘贴的同步密钥都只存在于输入框信号里，提交后立刻清空；
//! 界面上唯一的「是否已有」来源是状态里的 `has_secret`，据此把占位符写成「已保存」。
//! 回到界面的机密只有同步密钥：刚生成（建库、重置远端）或服务器卡的同步密钥对话框读到时放在密钥框里（默认遮住）；刚生成的在框内显示，关框即清。
//!
//! # 不在 UI 线程上等
//!
//! 命令要等同步进程回执（建库、测试连接都走网络），全部在后台线程
//! 发，结果经 `App::channel`（[`SyncUi::set_tx`]，`main` 注册）回 UI 线程。
//!
//! # 命令参数约定（与同步进程对齐）
//!
//! | op | args | 回执 |
//! |---|---|---|
//! | `set_secret` | `{password}`（WebDAV 密码或 S3 secret，同时只有一个后端；null 清除） | |
//! | `test_connection` | 可选 `{password}`（未保存的临时密码） | `{ok, remote_initialized, joined}` |
//! | `create_key` | | `{ok, key}`（远端已有同步库时报错） |
//! | `import_key` | `{key}`（粘贴的同步密钥，原样转发） | |
//! | `export_key` | | `{key}` |
//! | `reset_remote` | `{confirm: true}` | `{ok, key}`（新的同步密钥） |
//! | `refresh_usage` | | `{queued}`（后台重算空间占用，结果见状态里的 `usage`） |
//! | `export_link` | `{passphrase}`（空串 = 不加口令，否则至少 8 个字符） | `{link, encrypted}`（配置文本） |
//! | `inspect_link` | `{link, passphrase?}` | `{encrypted, backend, skip_cert_verify}`（只解析不连接）；解析失败回 `{error_code, error}` |
//! | `import_link` | `{link, passphrase?}` | `{ok, settings}`（设置已由 core 写下；最长等约 3 分钟） |
//! | `clear_config` | `{confirm: true}` | `{ok}`（本机回到未配置；不动本机数据与远端） |
//! | `login_start` | `{method, expect_account?}`（官方同步登录：`browser` / `device`） | `{id, url}` 或 `{id, user_code, verification_uri}`（进度见状态里 `id` 相同的 `login`） |
//! | `login_cancel` | | `{ok}` |

mod clip;
mod dialogs;
mod key;
pub(crate) mod model;
mod page;
pub(crate) mod transfer;
mod wizard;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use crate::rpc;

pub(crate) use model::*;
pub use page::{DEVICES_ANCHOR, build_page};
pub(crate) use wizard::{IdentityView, LoginPhase, WizOp, WizStep};

/// 值不同才写。`Signal::set` 不判等、每次都让版本加一：同值重写也会让依赖它的行重排 / 重建，
/// 即点即存的开关一拨，整块互联卡就跟着闪。同步页的信号一律经它写。
pub(super) fn set_changed<T: Clone + PartialEq + 'static>(s: Signal<T>, v: T) {
    if s.get() != v {
        s.set(v);
    }
}

/// 搜索锚点（`search::index::HANDWRITTEN` 的 `sync` 条目指向这里）。
pub const ANCHOR: &str = "sync";

// ───────────────────────────── 界面状态 ─────────────────────────────

/// 后台线程送回 UI 线程的结果。
pub enum SyncMsg {
    /// `sync.getSettings` 的应答。
    Settings(Result<Value, String>),
    /// `sync.status` 的应答。
    Status(Result<Value, String>),
    /// `list_devices` 的回执。
    Devices(Result<Value, String>),
    /// 一条（或一串）命令的最终回执，`op` 供 [`outcome`] 选文案。
    Command {
        op: String,
        result: Result<Value, String>,
    },
    /// 向导与确认身份的命令：每一步的回执都带回（测试连接要看结果、建库要拿密钥）。
    Wizard {
        op: WizOp,
        result: Result<Vec<Value>, (usize, String)>,
    },
    /// 一轮 `clip_peers`（附近设备与配对窗口状态）；`epoch` 是发起时的配对码代次。
    ClipPeers {
        epoch: u64,
        result: Result<Value, String>,
    },
    /// 互传：一条 `transfer_*` 命令的回执（发送时 `id` 为空）。
    Transfer {
        op: &'static str,
        id: String,
        result: Result<Value, String>,
    },
    /// 互传：`transfer_list` 的回执。
    TransferList(Result<Value, String>),
    /// 互传：发送框要的同圈在线设备（`clip_peers`）。
    TransferPeers(Result<Value, String>),
}

/// 同步间隔的保存：与其他命令一样占 busy，保证 setSettings 一条接一条。
const OP_INTERVAL: &str = "interval";
/// 同步内容开关的保存，同样占 busy。
const OP_CONTENT: &str = "content";

/// 第 2 步发出的表单与其中 set_secret 的步号。
type SentTest = (Form, Option<usize>);

#[derive(Clone)]
pub struct SyncUi {
    installed: Signal<bool>,
    /// 已有机密（凭据 / 密钥）。
    has_secret: Signal<bool>,
    /// 存储密码框的占位文案，随 `has_secret` 与已存存储参数更新。
    secret_hint: Signal<&'static str>,
    /// 已装且已加入、存储类型认识：显示全部卡片，否则只有向导卡。
    configured: Signal<bool>,
    /// 状态里的「已装且已加入」；与已保存的存储类型合成 `configured`。
    status_configured: Rc<Cell<bool>>,
    /// 本机留有同步配置（密码 / 密钥或存储设置）：可清除，未加入时也算。
    has_residue: Signal<bool>,
    /// 已保存的是本版本不认识的存储类型：向导卡只给重新配置与清除。
    storage_unknown: Signal<bool>,
    /// 状态卡「数据同步」总开关的状态，随状态里的 `enabled`。
    enabled: Signal<bool>,
    needs_identity: Signal<bool>,
    /// 撞号：另一台设备在用本机的设备号。
    dup_device: Signal<bool>,
    /// 「立即同步」可点（确认身份前、撞号时不可）。
    can_sync: Signal<bool>,
    phase: Signal<String>,
    last_ok: Signal<String>,
    pending: Signal<String>,
    /// 冲突说明全文（含路径），冲突对话框里显示。
    conflicts: Signal<String>,
    /// 「N 个冲突副本」；空 = 无冲突。
    conflict_summary: Signal<String>,
    error: Signal<String>,
    /// 自动重试类提示（非故障）。
    notice: Signal<String>,
    /// 大批量删除护栏的说明；非空即显示确认入口。
    mass_text: Signal<String>,
    mass_dialog: Signal<bool>,
    mass_guard: MassDeleteGuard,
    /// 本机设备号、所在组号与组名。
    device: Signal<String>,
    /// 状态里的本机显示名（设置里没填时是默认名）。
    status_device_name: Signal<String>,
    /// 本机卡「显示名称」的值（见 [`display_name`]）。
    name_line: Signal<String>,
    /// 名册里有同号设备时身份页默认「作为新设备」（见 [`StatusView::same_id_new_device`]）。
    same_id_new_device: Rc<Cell<bool>>,
    /// 配置文本解析出的存储、存储密码与同步密钥（`inspect_link` reveal）：预填向导各步，之后仍留着供回退重测。
    link_target: Rc<RefCell<Option<LinkPrefill>>>,
    group: Signal<String>,
    group_name: Signal<String>,
    /// 本机卡「同步组」的值（组名 · N 台设备）。
    group_line: Signal<String>,
    /// 最近一次从 core 读到 / 成功保存的表单：存储摘要、改间隔、停用都以它为准。
    saved: Rc<RefCell<Form>>,
    /// 已保存的存储类型：服务器卡按它选标题行（「已配置 · 官方同步」等）。
    storage_kind: Signal<StorageKind>,
    /// 服务器卡标题行的副标题（账号或服务器信息，见 [`storage_detail`]）。
    storage_detail: Signal<String>,
    /// 未加入但留有配置时向导卡首行的说明（见 [`residue_text`]）。
    residue_line: Signal<String>,
    /// 间隔改了但有写入在途，等它结束再发最新值。
    interval_pending: Rc<Cell<bool>>,
    /// 内容开关在途时又拨了开关：回执后按当前开关值重发。
    content_pending: Rc<Cell<bool>>,
    /// 在途的内容开关值，成功后成为已保存值。
    content_sent: Rc<Cell<Option<Content>>>,
    /// 向导「同步内容」步选好后要去的步骤；有值表示这步开在导入配置文本之后（设置已存，只存内容开关）。
    wiz_content_then: Rc<Cell<Option<WizStep>>>,
    /// 有命令在途：按钮置灰，避免重复点。
    busy: Signal<bool>,

    // 向导第 1 步的存储表单。
    /// 存储类型在 [`STORAGE_CHOICES`] 里的位置。
    backend: Signal<usize>,
    wd_url: Signal<String>,
    wd_user: Signal<String>,
    wd_password: Signal<String>,
    s3_endpoint: Signal<String>,
    s3_region: Signal<String>,
    s3_bucket: Signal<String>,
    s3_prefix: Signal<String>,
    s3_access_key_id: Signal<String>,
    s3_secret: Signal<String>,
    s3_path_style: Signal<bool>,
    skip_cert_verify: Signal<bool>,
    interval: Signal<f64>,
    /// 同步方式的分段索引（[`SyncMode::ALL`] 的顺序）。
    mode: Signal<usize>,
    device_name: Signal<String>,
    /// 「同步内容」卡的三个开关。
    content_learned: Signal<bool>,
    content_completion: Signal<bool>,
    content_stats: Signal<bool>,
    content_themes: Signal<bool>,
    content_extensions: Signal<bool>,
    content_schemas: Signal<bool>,
    /// 三个资源类开关的说明（含本机现有体量）。
    themes_desc: Signal<String>,
    extensions_desc: Signal<String>,
    schemas_desc: Signal<String>,

    /// 粘贴的同步密钥（向导第 3 步）。
    import_key: Signal<String>,
    /// 刚生成的同步密钥（向导建库、重置远端）；关框即清。
    new_key: Signal<String>,
    /// 「我已保存同步密钥」：显示新密钥时勾上才能前进或关框。
    key_ack: Signal<bool>,
    /// 会产出新密钥的命令在途（见 [`WizOp::yields_key`]）：回执回来前不许关框，否则密钥被丢、用户从没见过。
    key_pending: Signal<bool>,
    /// 同步密钥对话框读到的密钥（原串）。
    key_card: Signal<String>,
    /// 对话框里的圈号（不带前缀）。
    key_circle: Signal<String>,
    /// 上次读密钥时的（状态、圈号）；变了才重读。
    key_fetched: Rc<RefCell<Option<(KeyState, String)>>>,
    /// 「指定密钥…」对话框：输入、本地格式提示、核心给的错误、按状态的说明；与「离开互联圈」确认框。
    key_set_dialog: Signal<bool>,
    key_set_input: Signal<String>,
    key_set_hint: Signal<String>,
    key_set_err: Signal<String>,
    key_set_note: Signal<String>,
    key_leave_dialog: Signal<bool>,
    /// 「重置远端」框里可选的指定密钥与它的本地格式提示。
    reset_key_input: Signal<String>,
    reset_key_hint: Signal<String>,
    /// 导出配置文本时填的导入口令；关框即清。
    export_pass: Signal<String>,
    /// 导出区的校验错误（口令太短）。
    export_err: Signal<String>,
    /// 向导开在「从配置文本导入」流程（向导卡「从配置文本导入…」打开，整个对话框不变）。
    link_mode: Signal<bool>,
    /// 粘贴的配置文本与口令；提交成功或关向导即清。
    link_text: Signal<String>,
    link_pass: Signal<String>,
    /// core 说过这段文本设了口令：露出口令框、口令必填。
    link_need_pass: Signal<bool>,
    /// 已配置的设备导入前勾选的确认项。
    link_ack: Signal<bool>,
    /// `inspect_link` 解析出的存储摘要；非空即处在导入确认页。
    link_rows: Signal<Vec<(String, String)>>,
    /// 解析出的设置过不了校验（`invalid_settings`）的原因；非空时确认页不给「导入」。
    link_reject: Signal<String>,
    /// 配置文本已确认并填进手动流程的各步：存储页顶上提示「已按配置文本填好」，测试通过后同步密钥框预填。
    wiz_from_link: Signal<bool>,
    /// 后台命令在途时的一句话说明（空 = 不显示转圈提示）。
    busy_text: Signal<String>,
    /// 「导出配置文本…」对话框。
    link_export_dialog: Signal<bool>,
    reset_dialog: Signal<bool>,
    /// 确认框里照打的文字，等于 [`RESET_CONFIRM_WORD`] 才能重置。
    reset_typed: Signal<String>,
    reset_guard: ResetGuard,
    /// 「清除同步配置…」确认框与它的二次确认闸。
    clear_dialog: Signal<bool>,
    clear_guard: MassDeleteGuard,
    /// 向导测试连接发现存储目录不存在：询问是否创建的确认框与里面显示的地址（空 = 不显示）。
    base_dialog: Signal<bool>,
    base_addr: Signal<String>,
    /// 已发出带 `create_base` 的测试：再遇到同样的失败不再追问，免得循环。
    base_creating: Rc<Cell<bool>>,
    /// 清除超时、结果未知：确认框改显示提示与「刷新状态」，状态显示已清除时自动关框。
    clear_unknown: Signal<bool>,
    /// 结果未知后刷新过、仍留有配置：放开「清除」重试。
    clear_refreshed: Signal<bool>,

    devices: Signal<Vec<DeviceView>>,
    /// 设备区的读取失败说明；空 = 无。
    devices_err: Signal<String>,
    remove_dialog: Signal<bool>,
    /// 确认框里显示的目标设备名。
    remove_name: Signal<String>,
    remove_guard: RemoveGuard,
    devices_loaded: Rc<Cell<bool>>,
    /// 名册读取在途：设备卡标题栏的「刷新」据此置灰，免得连点。
    devices_loading: Signal<bool>,
    /// 设备卡里没有设备可列时的占位文字；空 = 不显示。
    devices_hint: Signal<String>,
    /// 设备卡「设备」行的摘要（[`devices_summary`]）。
    devices_line: Signal<String>,
    devices_dialog: Signal<bool>,
    /// 上一次见到的「上次成功同步」时间，用来判断刚完成了一轮同步。
    last_ok_seen: Rc<Cell<Option<i64>>>,
    /// 已移除设备但远端仍留着学习数据的设备号。
    removed_with_data: Signal<Vec<String>>,
    /// 设备卡末行的值；空 = 不显示该行。
    purge_text: Signal<String>,
    purge_dialog: Signal<bool>,
    purge_guard: MassDeleteGuard,
    /// 存储卡「已用空间」行的值与说明。
    usage_line: Signal<String>,
    usage_desc: Signal<String>,
    /// 官方同步「已用空间」的警示（满额、只读）；非空时代替说明，用警示色显示。
    usage_warn: Signal<String>,
    /// 官方同步的账号中心地址；空 = 不显示「账号中心」。
    manage_url: Signal<String>,
    /// 官方同步要（重新）登录：存储卡给「重新登录」。
    needs_relogin: Signal<bool>,
    /// 云端能写；官方同步只读期为假，「重置远端」置灰。
    remote_writable: Signal<bool>,
    /// 最近一次状态；设置先到时存储卡的官方同步行据它重算。
    last_status: Rc<RefCell<StatusView>>,
    /// 已收到过状态：之前 `last_status` 是默认值，不能据此判断要不要登录。
    status_received: Rc<Cell<bool>>,
    /// 正在统计或正在同步：「刷新」置灰（同步中 core 会拒绝）。
    usage_busy: Signal<bool>,
    syncing: Signal<bool>,
    /// 有统计结果：「明细…」可点。
    usage_ready: Signal<bool>,
    /// 最近一次状态里的用量；名册到了要重排设备名。
    usage: Rc<RefCell<Option<UsageView>>>,
    /// 明细对话框的各行 `(名称, 值)`。
    usage_rows: Signal<Vec<(String, String)>>,
    usage_dialog: Signal<bool>,

    conflicts_dialog: Signal<bool>,
    /// 冲突副本路径（状态里给的，新到旧），冲突对话框逐条列出。
    conflict_paths: Signal<Vec<String>>,
    /// 「采用此副本」等用户确认的那一条路径；空 = 没有在确认的。
    conflict_confirm: Signal<String>,
    conflict_confirm_dialog: Signal<bool>,

    /// 配置向导（见 [`wizard`]）。
    wizard: Signal<bool>,
    wiz_step: Signal<WizStep>,
    /// 测试连接通过（第 2 步才能往下走）及其结果说明。
    wiz_test_ok: Signal<bool>,
    wiz_test_text: Signal<String>,
    /// 测试失败但密码已存上：第 2 步给「重试」。
    wiz_can_retry: Signal<bool>,
    /// 最近一次第 2 步发出的表单与其中 set_secret 的步号（重试用；不含机密）。
    wiz_sent: Rc<RefCell<Option<SentTest>>>,
    /// 远端已初始化（决定第 3 步是生成同步密钥还是粘贴同步密钥）。
    wiz_remote_init: Signal<bool>,
    /// 测试连接时本机已加入、尚待确认身份（重新开启同步的情形）。
    wiz_joined: Signal<bool>,
    /// 内容步排在同步密钥之前（影响标题里的步骤号）与顶上一行云端内容提示、标题行的「n / 5」。
    wiz_content_first: Signal<bool>,
    wiz_content_hint: Signal<String>,
    wiz_no: Signal<String>,
    /// 向导「同步内容」步的六个开关（与同步页的内容卡各自独立，向导打开时取当前配置）。
    wc_learned: Signal<bool>,
    wc_completion: Signal<bool>,
    wc_stats: Signal<bool>,
    wc_themes: Signal<bool>,
    wc_extensions: Signal<bool>,
    wc_schemas: Signal<bool>,
    wiz_needs_identity: Signal<bool>,
    wiz_err: Signal<String>,
    wiz_done: Signal<String>,
    /// 身份选择（向导第 4 步与独立的确认身份对话框共用）。
    id_view: Signal<IdentityView>,
    id_loaded: Signal<bool>,
    id_mode: Signal<usize>,
    id_dev_pick: Signal<usize>,
    id_group_pick: Signal<usize>,
    id_err: Signal<String>,
    /// 官方同步登录（向导登录步）：进度、方式、授权页、验证码与输入页、错误。
    login_phase: Signal<LoginPhase>,
    /// 本向导这次登录的编号（`login_start` 回执的 `id`）；只认同编号的登录状态。
    login_id: Rc<Cell<u64>>,
    login_method: Signal<String>,
    login_url: Signal<String>,
    login_code: Signal<String>,
    login_uri: Signal<String>,
    login_err: Signal<String>,
    /// 登录错误下方的提示（如换账号要先清除配置）。
    login_hint: Signal<String>,
    /// 重新登录时总开关是关的：绑定只写回设置，不开启同步。
    relogin_keep_off: Rc<Cell<bool>>,
    /// 要求登录的账号（重新登录、导入官方账号的配置文本）。
    login_expect: Rc<RefCell<Option<String>>>,
    /// 登录成功的账号 `(账号号, 打码邮箱)`；绑定失败重试时用。
    login_account: Rc<RefCell<Option<(String, String)>>>,
    /// 向导是从「重新配置…」的重新登录入口开的（要求登录当前账号，登录后沿用原去向）。
    wiz_relogin: Signal<bool>,
    /// 仅 mock 截图跳步用：命令当场执行，不走后台线程。
    inline_rpc: Rc<Cell<bool>>,
    /// 剪贴板同步卡与它的配对对话框（见 [`clip`]）。
    clip: clip::ClipUi,
    /// 互传文件的传输卡与确认小窗（见 [`transfer`]，仅 `ANY_FILE`）。
    pub(crate) xfer: transfer::XferUi,
    /// 打开钩子：改号（Task 3）、更换组（Task 3）、确认身份（Task 4）的对话框挂在这些信号上。
    rename_dialog: Signal<bool>,
    group_dialog: Signal<bool>,
    identity_dialog: Signal<bool>,
    /// 改号对话框的输入：设备号、显示名称与校验错误。
    rename_id: Signal<String>,
    rename_name: Signal<String>,
    rename_err: Signal<String>,
    /// 更换组对话框：0 加入已有组 / 1 新建独立组 / 2 重命名本组。
    group_mode: Signal<usize>,
    /// 可加入的组 `(组号, 「组名 · N 台」)` 与当前选中的下标。
    group_choices: Signal<Vec<(String, String)>>,
    group_pick: Signal<usize>,
    /// 加入时：0 用组内设置替换本机 / 1 用本机设置替换组内。
    group_mine: Signal<usize>,
    group_new_name: Signal<String>,
    group_rename: Signal<String>,
    group_err: Signal<String>,

    loaded: Rc<Cell<bool>>,
    tx: Rc<RefCell<Option<Sender<SyncMsg>>>>,
}

impl Default for SyncUi {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncUi {
    pub fn new() -> Self {
        let f = Form::default();
        let s = || signal(String::new());
        SyncUi {
            installed: signal(true),
            has_secret: signal(false),
            secret_hint: signal(secret_placeholder(false, false)),
            configured: signal(false),
            status_configured: Rc::new(Cell::new(false)),
            has_residue: signal(false),
            storage_unknown: signal(false),
            enabled: signal(false),
            needs_identity: signal(false),
            dup_device: signal(false),
            can_sync: signal(true),
            phase: signal("读取中…".to_string()),
            last_ok: s(),
            pending: s(),
            conflicts: s(),
            conflict_summary: s(),
            error: s(),
            notice: s(),
            mass_text: s(),
            mass_dialog: signal(false),
            mass_guard: MassDeleteGuard::default(),
            device: s(),
            status_device_name: s(),
            name_line: signal(display_name("", "")),
            same_id_new_device: Rc::new(Cell::new(true)),
            link_target: Rc::new(RefCell::new(None)),
            group: s(),
            group_name: s(),
            group_line: s(),
            saved: Rc::new(RefCell::new(Form::default())),
            storage_kind: signal(f.kind),
            storage_detail: signal(storage_detail(&f)),
            residue_line: signal(residue_text(&f)),
            interval_pending: Rc::new(Cell::new(false)),
            content_pending: Rc::new(Cell::new(false)),
            content_sent: Rc::new(Cell::new(None)),
            wiz_content_then: Rc::new(Cell::new(None)),
            busy: signal(false),
            backend: signal(0),
            wd_url: s(),
            wd_user: s(),
            wd_password: s(),
            s3_endpoint: s(),
            s3_region: s(),
            s3_bucket: s(),
            s3_prefix: s(),
            s3_access_key_id: s(),
            s3_secret: s(),
            s3_path_style: signal(false),
            skip_cert_verify: signal(false),
            interval: signal(f.interval_min as f64),
            mode: signal(f.mode.index()),
            device_name: s(),
            content_learned: signal(true),
            content_completion: signal(true),
            content_stats: signal(true),
            content_themes: signal(true),
            content_extensions: signal(true),
            content_schemas: signal(true),
            themes_desc: signal(String::new()),
            extensions_desc: signal(String::new()),
            schemas_desc: signal(String::new()),
            import_key: s(),
            new_key: s(),
            key_ack: signal(false),
            key_pending: signal(false),
            key_card: s(),
            key_circle: s(),
            key_fetched: Rc::new(RefCell::new(None)),
            key_set_dialog: signal(false),
            key_set_input: s(),
            key_set_hint: s(),
            key_set_err: s(),
            key_set_note: s(),
            key_leave_dialog: signal(false),
            reset_key_input: s(),
            reset_key_hint: s(),
            export_pass: s(),
            export_err: s(),
            link_mode: signal(false),
            link_text: s(),
            link_pass: s(),
            link_need_pass: signal(false),
            link_ack: signal(false),
            link_rows: signal(Vec::new()),
            link_reject: s(),
            wiz_from_link: signal(false),
            busy_text: s(),
            link_export_dialog: signal(false),
            reset_dialog: signal(false),
            reset_typed: s(),
            reset_guard: ResetGuard::default(),
            clear_dialog: signal(false),
            clear_guard: MassDeleteGuard::default(),
            base_dialog: signal(false),
            base_addr: signal(String::new()),
            base_creating: Rc::new(Cell::new(false)),
            clear_unknown: signal(false),
            clear_refreshed: signal(false),
            devices: signal(Vec::new()),
            devices_err: s(),
            remove_dialog: signal(false),
            remove_name: s(),
            remove_guard: RemoveGuard::default(),
            devices_loaded: Rc::new(Cell::new(false)),
            devices_loading: signal(false),
            devices_hint: signal(DEVICES_LOADING.to_string()),
            devices_line: signal(DEVICES_SUM_LOADING.to_string()),
            devices_dialog: signal(false),
            last_ok_seen: Rc::new(Cell::new(None)),
            removed_with_data: signal(Vec::new()),
            purge_text: s(),
            purge_dialog: signal(false),
            purge_guard: MassDeleteGuard::default(),
            usage_line: signal(usage_line(&StatusView::default())),
            usage_desc: s(),
            usage_warn: s(),
            manage_url: s(),
            needs_relogin: signal(false),
            remote_writable: signal(true),
            last_status: Rc::new(RefCell::new(StatusView::default())),
            status_received: Rc::new(Cell::new(false)),
            usage_busy: signal(false),
            syncing: signal(false),
            usage_ready: signal(false),
            usage: Rc::new(RefCell::new(None)),
            usage_rows: signal(Vec::new()),
            usage_dialog: signal(false),
            conflicts_dialog: signal(false),
            conflict_paths: signal(Vec::new()),
            conflict_confirm: s(),
            conflict_confirm_dialog: signal(false),
            wizard: signal(false),
            wiz_step: signal(WizStep::Storage),
            wiz_test_ok: signal(false),
            wiz_test_text: s(),
            wiz_can_retry: signal(false),
            wiz_sent: Rc::new(RefCell::new(None)),
            wiz_remote_init: signal(false),
            wiz_joined: signal(false),
            wiz_content_first: signal(false),
            wiz_content_hint: s(),
            wiz_no: signal("1 / 5".to_string()),
            wc_learned: signal(true),
            wc_completion: signal(true),
            wc_stats: signal(true),
            wc_themes: signal(true),
            wc_extensions: signal(true),
            wc_schemas: signal(true),
            wiz_needs_identity: signal(false),
            wiz_err: s(),
            wiz_done: s(),
            id_view: signal(IdentityView::default()),
            id_loaded: signal(false),
            id_mode: signal(0),
            id_dev_pick: signal(0),
            id_group_pick: signal(0),
            id_err: s(),
            login_phase: signal(LoginPhase::Idle),
            login_id: Rc::new(Cell::new(0)),
            login_method: s(),
            login_url: s(),
            login_code: s(),
            login_uri: s(),
            login_err: s(),
            login_hint: s(),
            relogin_keep_off: Rc::new(Cell::new(false)),
            login_expect: Rc::new(RefCell::new(None)),
            login_account: Rc::new(RefCell::new(None)),
            wiz_relogin: signal(false),
            inline_rpc: Rc::new(Cell::new(false)),
            clip: clip::ClipUi::new(),
            xfer: transfer::XferUi::new(),
            rename_dialog: signal(false),
            group_dialog: signal(false),
            identity_dialog: signal(false),
            rename_id: s(),
            rename_name: s(),
            rename_err: s(),
            group_mode: signal(0),
            group_choices: signal(Vec::new()),
            group_pick: signal(0),
            group_mine: signal(0),
            group_new_name: s(),
            group_rename: s(),
            group_err: s(),
            loaded: Rc::new(Cell::new(false)),
            tx: Rc::new(RefCell::new(None)),
        }
    }

    /// 注入后台 → UI 的发送端（`main()` 在 App 构建期调用一次）。
    pub fn set_tx(&self, tx: Sender<SyncMsg>) {
        *self.tx.borrow_mut() = Some(tx);
    }

    /// 进页取一次设置与状态；之后靠 `sync.statusChanged` 事件保持最新。
    fn load_once(&self) {
        if self.loaded.replace(true) {
            return;
        }
        if rpc::is_mock() {
            self.load_mock_now();
        } else {
            self.refresh();
        }
        self.refresh_transfer_list();
    }

    /// mock 下当场取齐：截图的合成点击发生在首几帧，要落在已加载好的页面上。
    fn load_mock_now(&self) {
        if let Ok(v) = rpc::call_core("sync.getSettings", &json!({})) {
            self.apply_form(&Form::from_settings(&v));
        }
        if let Ok(v) = rpc::call_core("sync.status", &json!({})) {
            self.devices_loaded.set(true);
            self.apply_status(&v);
        }
        if let Ok(v) = rpc::call_core("sync.command", &json!({ "op": "list_devices" })) {
            self.devices.set(parse_devices(&v));
            self.devices_hint.set(String::new());
            self.update_group_line();
            self.update_usage_rows();
        }
        if let Ok(v) = rpc::call_core("sync.command", &json!({ "op": "clip_peers", "args": {} })) {
            self.on_clip_peers(0, Ok(v));
        }
        if std::env::var("WIND_RPC_MOCK_SYNC_USAGE").as_deref() == Ok("dialog") {
            self.open_usage_dialog();
        }
        if std::env::var("WIND_RPC_MOCK_SYNC_DEVICES").as_deref() == Ok("fail") {
            self.devices_err.set("读取设备列表失败：mock".into());
            self.update_devices_line();
        }
        // 截图核对用的跳步钩子：只在 mock 下读，真实构建走不到这里。
        if let Ok(to) = std::env::var("WIND_RPC_MOCK_SYNC_WIZ") {
            self.mock_wizard_jump(&to);
        }
        if wind_sync_ipc::ANY_FILE
            && let Ok(to) = std::env::var("WIND_RPC_MOCK_SYNC_XFER")
        {
            self.mock_transfer_jump(&to);
        }
    }

    fn refresh(&self) {
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::Settings(rpc::call_core(
                "sync.getSettings",
                &json!({}),
            )));
            let _ = tx.send(SyncMsg::Status(rpc::call_core("sync.status", &json!({}))));
        });
    }

    /// 改号、换组之后：同一个线程里按「设置、状态、名册」的顺序取，组标题不会和本机卡错位。
    fn refresh_all(&self) {
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::Settings(rpc::call_core(
                "sync.getSettings",
                &json!({}),
            )));
            let _ = tx.send(SyncMsg::Status(rpc::call_core("sync.status", &json!({}))));
            let _ = tx.send(SyncMsg::Devices(rpc::call_core(
                "sync.command",
                &json!({ "op": "list_devices", "args": {} }),
            )));
        });
    }

    /// 过 `secs` 秒再按「设置、状态、名册」刷新一次（清除结果未知时等它做完）。
    fn refresh_all_after(&self, secs: u64) {
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let _ = tx.send(SyncMsg::Settings(rpc::call_core(
                "sync.getSettings",
                &json!({}),
            )));
            let _ = tx.send(SyncMsg::Status(rpc::call_core("sync.status", &json!({}))));
            let _ = tx.send(SyncMsg::Devices(rpc::call_core(
                "sync.command",
                &json!({ "op": "list_devices", "args": {} }),
            )));
        });
    }

    /// 拉一次设备名册（后台线程，不占 busy）。
    fn refresh_devices(&self) {
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        self.devices_loading.set(true);
        self.update_devices_line();
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::Devices(rpc::call_core(
                "sync.command",
                &json!({ "op": "list_devices", "args": {} }),
            )));
        });
    }

    /// 设备卡标题栏的「刷新」。
    fn refresh_devices_clicked(&self) {
        if !self.devices_loading.get() {
            self.refresh_devices();
        }
    }

    /// 点行内「移除」：记下目标并弹确认框，此时不发命令。
    fn request_remove(&self, dev: &DeviceView) {
        self.remove_guard.arm(&dev.id);
        self.remove_name.set(dev.title());
        self.remove_dialog.set(true);
    }

    /// 确认框里点确认：已上闸才放行并返回目标设备 id。
    fn take_remove_confirm(&self) -> Option<String> {
        let dev = self.remove_guard.take();
        if dev.is_some() {
            self.remove_dialog.set(false);
        }
        dev
    }

    fn confirm_remove(&self) {
        if let Some(dev) = self.take_remove_confirm() {
            self.run(
                "remove_device",
                vec![("remove_device", json!({ "dev": dev, "confirm": true }))],
            );
        }
    }

    /// `sync.statusChanged` 事件（及 `sync.status` 应答）落到界面。
    pub fn apply_status(&self, v: &Value) {
        let s = StatusView::parse(v);
        set_changed(self.installed, s.installed);
        set_changed(self.has_secret, s.has_secret);
        self.update_secret_hint();
        self.status_configured.set(s.configured());
        self.update_configured();
        // 有写入在途时状态可能是写之前的；开关等命令回执后的刷新再对齐。
        if !self.busy.get() {
            self.show_enabled(s.enabled);
        }
        set_changed(self.needs_identity, s.needs_identity);
        set_changed(self.dup_device, s.duplicate_device());
        set_changed(self.can_sync, can_sync_now(&s));
        set_changed(self.device, s.device.clone());
        set_changed(self.status_device_name, s.device_name.clone());
        self.update_name_line();
        self.same_id_new_device.set(s.same_id_new_device);
        set_changed(self.group, s.group.clone());
        set_changed(self.group_name, s.group_name.clone());
        self.update_group_line();
        set_changed(self.purge_text, purge_summary(&s.removed_with_data));
        set_changed(self.removed_with_data, s.removed_with_data.clone());
        set_changed(self.usage_busy, s.usage_busy);
        set_changed(self.syncing, s.phase == "syncing");
        set_changed(self.usage_ready, s.usage.is_some());
        *self.usage.borrow_mut() = s.usage.clone();
        self.update_wiz_content_hint();
        self.update_usage_rows();
        if s.installed && s.joined && !self.devices_loaded.replace(true) {
            self.refresh_devices();
        }
        let kind = s.error_kind();
        set_changed(self.phase, status_value(&s));
        set_changed(self.last_ok, s.last_ok_text());
        set_changed(self.conflicts, s.conflict_text());
        set_changed(self.conflict_paths, s.conflict_paths.clone());
        set_changed(self.conflict_summary, s.conflict_summary());
        let text = s.error_text();
        let pick = |k: ErrorKind, t: String| if kind == k { t } else { String::new() };
        set_changed(self.error, pick(ErrorKind::Danger, text.clone()));
        self.notice.set(match kind {
            ErrorKind::Notice => format!("{text}。会自动重试，无需处理"),
            ErrorKind::Update => text.clone(),
            _ => String::new(),
        });
        set_changed(self.mass_text, pick(ErrorKind::MassDelete, text));
        *self.last_status.borrow_mut() = s.clone();
        self.update_clip_circle();
        self.update_pending_line();
        // 一轮同步刚成功而名册里还看不到别的设备：重读一次（别的设备常是这一轮才出现的）
        let seen = self.last_ok_seen.replace(s.last_ok);
        // （第一次拿到状态时名册由上面的首次加载去读，这里不重复发）
        if self.status_received.get()
            && should_refresh_devices(seen, s.last_ok, self.devices.get().len())
        {
            self.refresh_devices();
        }
        self.status_received.set(true);
        self.update_storage_rows();
        self.update_residue();
        self.on_login_status(s.login.as_ref());
        self.apply_transfers(v);
    }

    /// 存储卡「已用空间」与官方同步的账号行：官方同步看账号用量，其余看本机统计。
    fn update_storage_rows(&self) {
        let st = self.last_status.borrow().clone();
        let saved = self.saved.borrow().clone();
        let today = chrono::Local::now().date_naive();
        let (line, desc, warn, manage, writable) = if saved.kind == StorageKind::Official {
            match &st.official {
                Some(o) => {
                    let d = official_usage_desc(o, today);
                    let (desc, warn) = if official_usage_warns(o) {
                        (String::new(), d)
                    } else {
                        (d, String::new())
                    };
                    let writable = official_writable(o);
                    (
                        official_usage_line(o),
                        desc,
                        warn,
                        o.manage_url.clone(),
                        writable,
                    )
                }
                // 重启后首轮之前还没取到账号状态
                None => (
                    official_usage_fallback(&st).unwrap_or_else(|| OFFICIAL_USAGE_NONE.to_string()),
                    String::new(),
                    String::new(),
                    String::new(),
                    true,
                ),
            }
        } else {
            (
                usage_line(&st),
                usage_desc(&st, today),
                String::new(),
                String::new(),
                true,
            )
        };
        self.update_usage_rows();
        set_changed(self.usage_line, line);
        set_changed(self.usage_desc, desc);
        set_changed(self.usage_warn, warn);
        set_changed(self.manage_url, manage);
        set_changed(self.remote_writable, writable);
        self.needs_relogin
            .set(self.status_received.get() && needs_login(&saved, &st));
    }

    /// 未知存储类型不算已配置：降级后状态快照可能仍报已加入，只读态要压过它。
    fn update_configured(&self) {
        let on = self.status_configured.get() && self.saved.borrow().kind != StorageKind::Unknown;
        if self.configured.get() != on {
            set_changed(self.configured, on);
            // 开关显示态依赖 configured
            self.show_enabled(on && self.saved.borrow().enabled);
        }
    }

    fn update_residue(&self) {
        self.has_residue
            .set(has_residue(self.has_secret.get(), &self.saved.borrow()));
        self.check_clear_landed();
    }

    /// 清除结果未知期间：状态与设置都显示没有残留了就当清除完成，关框。
    fn check_clear_landed(&self) {
        if self.clear_unknown.get() && !self.has_residue.get() && !self.configured.get() {
            self.clear_unknown.set(false);
            self.clear_refreshed.set(false);
            self.clear_guard.disarm();
            self.clear_dialog.set(false);
        }
    }

    /// 结果未知时点「刷新状态」：没清完就放开「清除」重试（core 若仍在清除会回「正在清除」）。
    fn refresh_clear_status(&self) {
        self.clear_refreshed.set(true);
        self.clear_guard.arm();
        self.refresh_all();
    }

    /// 明细各行；设备名取名册（名册没到时显示设备号）。官方同步取账号用量，与存储卡同源。
    fn update_usage_rows(&self) {
        let official = (self.saved.borrow().kind == StorageKind::Official)
            .then(|| self.last_status.borrow().official.clone())
            .flatten();
        let rows = match official {
            Some(o) => official_usage_rows(&o),
            None => self
                .usage
                .borrow()
                .as_ref()
                .map(|u| usage_rows(u, &self.devices.get()))
                .unwrap_or_default(),
        };
        set_changed(self.usage_rows, rows);
    }

    /// 「刷新」：同步进程在后台重算，进度与结果随状态回来。
    fn refresh_usage(&self) {
        self.run("refresh_usage", vec![("refresh_usage", json!({}))]);
    }

    fn open_usage_dialog(&self) {
        self.usage_dialog.set(true);
    }

    /// 设备行摘要：名册、组、读取状态任一变了都重算，值没变不写。
    fn update_devices_line(&self) {
        set_changed(
            self.devices_line,
            devices_summary(
                &self.devices.get(),
                &self.group.get(),
                self.devices_loading.get(),
                !self.devices_err.get().is_empty(),
            ),
        );
    }

    /// 点「设备」行的「查看…」：开对话框，名册还没读过就读一次。
    fn open_devices_dialog(&self) {
        self.devices_dialog.set(true);
        if !self.devices_loaded.replace(true) {
            self.refresh_devices();
        }
    }

    fn update_group_line(&self) {
        self.update_devices_line();
        self.group_line.set(group_line(
            &self.group.get(),
            &self.group_name.get(),
            &self.devices.get(),
        ));
    }

    /// 已保存的设置落到界面。存储表单只在没人编辑时跟着回到已保存的样子：命令失败后的
    /// 兜底刷新不能冲掉对话框里填了一半的内容。
    fn apply_form(&self, f: &Form) {
        *self.saved.borrow_mut() = f.clone();
        set_changed(self.storage_kind, f.kind);
        set_changed(self.storage_detail, storage_detail(f));
        set_changed(self.residue_line, residue_text(f));
        set_changed(self.storage_unknown, f.kind == StorageKind::Unknown);
        self.update_configured();
        self.update_storage_rows();
        if !self.wizard.get() {
            self.reset_storage_form();
        }
        set_changed(self.interval, f.interval_min as f64);
        set_changed(self.mode, f.mode.index());
        self.update_pending_line();
        set_changed(self.device_name, f.device_name.clone());
        self.update_name_line();
        set_changed(self.content_learned, f.content.learned);
        set_changed(self.content_completion, f.content.completion);
        set_changed(self.content_stats, f.content.stats);
        self.show_resources(f.content);
        self.apply_clip_form(f);
        self.refresh_local_sizes();
        self.update_secret_hint();
        self.update_residue();
    }

    fn update_name_line(&self) {
        self.name_line.set(display_name(
            &self.status_device_name.get(),
            &self.device_name.get(),
        ));
    }

    /// 向导里改了存储位置时，已存的密码会被 core 清掉，占位改成要新密码。
    fn update_secret_hint(&self) {
        let saved = self.saved.borrow().clone();
        let hint = if self.wizard.get() && backend_location_changed(&saved, &self.storage_form()) {
            RELOCATED_PLACEHOLDER
        } else {
            secret_placeholder(self.has_secret.get(), !saved.backend_blank())
        };
        if self.secret_hint.get() != hint {
            self.secret_hint.set(hint);
        }
    }

    fn reset_storage_form(&self) {
        let f = self.saved.borrow().clone();
        self.fill_storage_form(&Form {
            kind: wizard_default_kind(&f),
            ..f
        });
        self.wd_password.set(String::new());
        self.s3_secret.set(String::new());
    }

    /// 把一份存储设置填进存储表单的各个输入（不动密码框）。
    fn fill_storage_form(&self, f: &Form) {
        let f = f.clone();
        self.backend.set(f.kind.choice_index());
        self.wd_url.set(f.wd_url);
        self.wd_user.set(f.wd_user);
        self.s3_endpoint.set(f.s3_endpoint);
        self.s3_region.set(f.s3_region);
        self.s3_bucket.set(f.s3_bucket);
        self.s3_prefix.set(f.s3_prefix);
        self.s3_access_key_id.set(f.s3_access_key_id);
        self.s3_path_style.set(f.s3_path_style);
        self.skip_cert_verify.set(f.skip_cert_verify);
    }

    /// 机密一提交（或对话框一关）就从界面清掉，不留在信号里。
    fn clear_secrets(&self) {
        self.wd_password.set(String::new());
        self.s3_secret.set(String::new());
        self.import_key.set(String::new());
        self.link_text.set(String::new());
        self.link_pass.set(String::new());
    }

    /// 忘掉刚生成的同步密钥与「我已保存」。
    fn clear_new_key(&self) {
        self.new_key.set(String::new());
        self.key_ack.set(false);
    }

    /// 正显示新生成的同步密钥、还没勾「我已保存」：不让前进或关框。
    fn key_unacked(&self) -> bool {
        self.key_pending.get() || (!self.new_key.get().is_empty() && !self.key_ack.get())
    }

    /// 存储表单 + 已保存的其余设置。
    fn storage_form(&self) -> Form {
        Form {
            kind: StorageKind::from_choice(self.backend.get()),
            wd_url: self.wd_url.get(),
            wd_user: self.wd_user.get(),
            s3_endpoint: self.s3_endpoint.get(),
            s3_region: self.s3_region.get(),
            s3_bucket: self.s3_bucket.get(),
            s3_prefix: self.s3_prefix.get(),
            s3_access_key_id: self.s3_access_key_id.get(),
            s3_path_style: self.s3_path_style.get(),
            skip_cert_verify: self.skip_cert_verify.get(),
            ..self.saved.borrow().clone()
        }
    }

    /// 后台回到 UI 线程（channel 回调）。
    pub fn on_msg(&self, ctx: &mut EventCtx, msg: SyncMsg) {
        // windui 不把通道回调里的信号写入升成整窗：这一帧恰有别处的小脏区（悬停补间、光标闪烁）时，
        // 只换了文字的行（配对码、倒计时、状态行）停在旧值，也不会再出下一帧。
        ctx.mark_dirty_all();
        match msg {
            // 有写入在途时读到的可能是写之前的值；命令结束后的刷新会再带来最新的。
            SyncMsg::Settings(Ok(_)) if self.busy.get() => {}
            SyncMsg::Settings(Ok(v)) => {
                self.installed
                    .set(v.get("installed").and_then(Value::as_bool).unwrap_or(true));
                self.apply_form(&Form::from_settings(&v));
            }
            SyncMsg::Status(Ok(v)) => self.apply_status(&v),
            SyncMsg::Wizard { op, result } => self.on_wizard(op, result),
            SyncMsg::ClipPeers { epoch, result } => {
                self.on_clip_peers(epoch, result);
                self.flush_clip_toast(ctx);
            }
            SyncMsg::Devices(Ok(v)) => {
                self.devices_loading.set(false);
                self.devices_err.set(String::new());
                self.devices.set(parse_devices(&v));
                self.devices_hint.set(if self.devices.get().is_empty() {
                    DEVICES_EMPTY.to_string()
                } else {
                    String::new()
                });
                self.render_clip_peers();
                self.update_group_line();
                self.update_usage_rows();
            }
            SyncMsg::Devices(Err(e)) => {
                self.devices_loading.set(false);
                self.devices_hint.set(String::new());
                let (t, _) = failure_text("读取设备列表", &e);
                self.devices_err.set(t);
                self.update_devices_line();
            }
            SyncMsg::Settings(Err(e)) => {
                self.phase.set(format!("无法连接输入法服务：{e}"));
            }
            SyncMsg::Status(Err(e)) => {
                self.xfer_status_error(&e);
                self.phase.set(format!("无法连接输入法服务：{e}"));
            }
            SyncMsg::Transfer { op, id, result } => self.on_transfer_msg(ctx, op, &id, result),
            SyncMsg::TransferList(r) => self.on_transfer_list(r),
            SyncMsg::TransferPeers(r) => self.on_send_peers(r),
            SyncMsg::Command { op, result } => {
                self.busy.set(false);
                self.busy_text.set(String::new());
                let mut o = outcome(&op, &result);
                // 区块在后台读密钥，读不到不弹错（密钥框保持「正在读取…」）
                if op == "export_key" {
                    o.toast.clear();
                }
                // 指定密钥的错误显示在对话框里（或弹确认），不另弹
                let set_key_err = (op == "set_key" && !o.ok && self.key_dialogs_open())
                    .then(|| result.as_ref().err().cloned())
                    .flatten();
                if set_key_err.is_some() {
                    o.toast.clear();
                }
                if op == "export_link" && !self.link_export_dialog.get() {
                    o.toast.clear();
                }
                // 配对的结果在各自的对话框里（失败原因要翻译，成功提示由对话框逻辑给）
                if matches!(op.as_str(), "pair_open" | "pair_join" | "clip_rollback") {
                    o.toast.clear();
                }
                match (o.toast.is_empty(), o.ok, o.notice) {
                    (true, ..) => {}
                    (_, true, _) => ctx.toast_ok(o.toast),
                    (_, _, true) => ctx.toast_with(o.toast, ToastKind::Info, 3000),
                    _ => ctx.toast_err(o.toast),
                }
                match op.as_str() {
                    "export_key" => self.on_key_exported(o.key.clone()),
                    // 框已关就不再往剪贴板里放凭据。
                    "export_link" if o.ok && self.link_export_dialog.get() => {
                        if let Some(link) = result.as_ref().ok().and_then(link_from_reply) {
                            ctx.clipboard_set(&link);
                        }
                    }
                    "reset_remote" if self.reset_dialog.get() => {
                        self.forget_key_fetch();
                        self.key_ack.set(false);
                        self.new_key.set(o.key.clone().unwrap_or_default());
                    }
                    _ => {}
                }
                if o.ok {
                    match op.as_str() {
                        "set_key" => self.on_key_set_ok(),
                        "create_key_local" | "create_key" => self.forget_key_fetch(),
                        "remove_device" => self.refresh_devices(),
                        "rename" => self.rename_dialog.set(false),
                        "group" => self.group_dialog.set(false),
                        // 没拿到新密钥就不留框（可在服务器卡的同步密钥里看）。
                        "reset_remote" if self.new_key.get().is_empty() => {
                            self.reset_dialog.set(false);
                        }
                        "content" => {
                            if let Some(c) = self.content_sent.take() {
                                self.saved.borrow_mut().content = c;
                            }
                        }
                        "clear_config" => self.after_clear(),
                        "disable" => self.saved.borrow_mut().enabled = false,
                        "enable" => self.saved.borrow_mut().enabled = true,
                        _ => {}
                    }
                } else if let Some(e) = set_key_err {
                    self.on_key_set_failed(&e);
                } else if op == "reset_remote" && self.reset_dialog.get() {
                    // 失败后框还开着：可以直接再点一次。
                    self.reset_guard.arm();
                } else if op == "clear_config" && self.clear_dialog.get() {
                    if result.as_ref().is_err_and(|e| clear_result_unknown(e)) {
                        self.clear_unknown.set(true);
                        self.clear_refreshed.set(false);
                        self.refresh_all_after(CLEAR_RECHECK_SECS);
                    } else {
                        self.clear_guard.arm();
                    }
                }
                match op.as_str() {
                    "pair_open" => self.on_pair_opened(result.clone()),
                    "pair_join" => self.on_pair_joined(result.clone()),
                    "clip_enable" | "clip_disable" | "clip" | "clip_rollback" => {
                        self.on_clip_command(&op, o.ok)
                    }
                    _ => {}
                }
                self.flush_clip_toast(ctx);
                if op == OP_CONTENT && !o.ok {
                    // 失败：开关退回已保存的值，在途的后续改动一并作废
                    self.content_sent.set(None);
                    self.content_pending.set(false);
                    self.show_content(self.saved.borrow().content);
                }
                if self.content_pending.replace(false) {
                    self.send_content(self.content_now());
                }
                if matches!(op.as_str(), "enable" | "disable") {
                    // 失败时开关退回已保存的状态
                    let saved = self.saved.borrow().enabled;
                    self.show_enabled(saved);
                }
                if self.interval_pending.get() {
                    self.save_interval();
                }
                // 命令常带来状态变化（has_secret、阶段），事件之外再拉一次兜底。
                if matches!(op.as_str(), "rename" | "group" | "clear_config") {
                    self.refresh_all();
                } else {
                    self.refresh();
                }
            }
        }
    }

    /// 后台依次发若干条命令，遇错即停；`op` 是最终回执的名字，回执取最后一条的结果。
    fn run(&self, op: &str, cmds: Vec<(&'static str, Value)>) {
        let steps = cmds
            .into_iter()
            .map(|(name, args)| ("sync.command", json!({ "op": name, "args": args })))
            .collect();
        self.run_steps(op, steps);
    }

    /// 后台依次发若干步 RPC（方法 + 参数），遇错即停；`op` 是最终回执的名字。
    fn run_steps(&self, op: &str, steps: Vec<Step>) {
        if self.busy.get() {
            return;
        }
        // 测试里记下发了什么、不真发（Sender 造不出来）
        #[cfg(test)]
        if SENT.with(|s| s.borrow().is_some()) {
            self.busy.set(true);
            self.busy_text.set(cmd_busy_text(op).to_string());
            SENT.with(|s| {
                if let Some(v) = s.borrow_mut().as_mut() {
                    v.push((op.to_string(), steps));
                }
            });
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        self.busy.set(true);
        self.busy_text.set(cmd_busy_text(op).to_string());
        let op = op.to_string();
        std::thread::spawn(move || {
            let mut result = Ok(Value::Null);
            for (i, (method, params)) in steps.into_iter().enumerate() {
                result = rpc::call_core(method, &params).map_err(|e| {
                    let dev = params["args"]["device"].as_str();
                    step_failure_for(&op, i, dev, &e)
                });
                if result.is_err() {
                    break;
                }
            }
            let _ = tx.send(SyncMsg::Command { op, result });
        });
    }

    /// 状态行的说明：待上传、本机未同步的改动，手动模式下再加久未同步的提醒。
    fn update_pending_line(&self) {
        let st = self.last_status.borrow();
        let mut text = st.pending_text();
        let hint = stale_gap_text(
            self.saved.borrow().mode,
            st.last_ok,
            chrono::Local::now().timestamp(),
        );
        if !hint.is_empty() {
            text.push_str("；");
            text.push_str(&hint);
        }
        set_changed(self.pending, text);
    }

    /// 冲突对话框里点某一条：保留当前版本直接做；采用副本会覆盖当前文件，先确认。
    fn resolve_conflict(&self, path: &str, use_copy: bool) {
        if use_copy {
            self.conflict_confirm.set(path.to_string());
            self.conflict_confirm_dialog.set(true);
        } else {
            self.run("resolve_conflict", vec![resolve_conflict_cmd(path, false)]);
        }
    }

    /// 确认框里点「采用副本」。
    fn confirm_use_copy(&self) {
        let path = self.conflict_confirm.get();
        self.conflict_confirm.set(String::new());
        self.conflict_confirm_dialog.set(false);
        if !path.is_empty() {
            self.run("resolve_conflict", vec![resolve_conflict_cmd(&path, true)]);
        }
    }

    fn sync_now(&self) {
        self.run_steps("sync_now", sync_now_steps());
    }

    /// 同步间隔或同步方式改了即存（成功不提示）；有写入在途就等它结束再发最新值。
    fn save_interval(&self) {
        let blocked = self.busy.get() || self.login_waiting();
        let mode = SyncMode::from_index(self.mode.get());
        let step = interval_step(&self.saved.borrow(), self.interval.get(), mode, blocked);
        self.interval_pending.set(step == IntervalStep::Defer);
        if let IntervalStep::Send(f) = step {
            let steps = vec![("sync.setSettings", json!({ "settings": f.to_settings() }))];
            *self.saved.borrow_mut() = f;
            self.run_steps(OP_INTERVAL, steps);
        }
    }

    /// 同步内容开关：改了即存（成功不提示）。有写入在途就等它结束再按当前开关值重发；
    /// 没接通道时开关退回已保存的值。
    fn set_content(&self, change: impl FnOnce(&mut Content)) {
        let mut c = self.content_now();
        change(&mut c);
        self.show_content(c);
        // 登录等待中发不得 setSettings：开关退回。
        let can_send = self.tx.borrow().is_some() && !self.login_waiting();
        match content_dispatch(self.busy.get(), can_send) {
            ContentDispatch::Send => self.send_content(c),
            ContentDispatch::Defer => self.content_pending.set(true),
            ContentDispatch::Revert => self.show_content(self.saved.borrow().content),
        }
    }

    fn content_now(&self) -> Content {
        Content {
            learned: self.content_learned.get(),
            completion: self.content_completion.get(),
            stats: self.content_stats.get(),
            themes: self.content_themes.get(),
            extensions: self.content_extensions.get(),
            schemas: self.content_schemas.get(),
        }
    }

    /// 与已保存值不同才发。
    fn send_content(&self, c: Content) {
        if c == self.saved.borrow().content {
            return;
        }
        let steps = content_switch_steps(&self.saved.borrow(), c);
        self.content_sent.set(Some(c));
        self.run_steps(OP_CONTENT, steps);
    }

    fn show_content(&self, c: Content) {
        self.content_learned.set(c.learned);
        self.content_completion.set(c.completion);
        self.content_stats.set(c.stats);
        self.show_resources(c);
    }

    fn show_resources(&self, c: Content) {
        set_changed(self.content_themes, c.themes);
        set_changed(self.content_extensions, c.extensions);
        set_changed(self.content_schemas, c.schemas);
    }

    /// 刷新三个资源类说明里的本机体量（只读目录元数据）。
    fn refresh_local_sizes(&self) {
        let sizes = crate::user_dir::user_config_dir_for_mode(crate::mode::get())
            .map(|d| local_sizes(&d))
            .unwrap_or_default();
        self.schemas_desc
            .set(resource_desc(SCHEMAS_DESC, sizes.schemas));
        self.themes_desc
            .set(resource_desc(THEMES_DESC, sizes.themes));
        self.extensions_desc
            .set(resource_desc(EXTENSIONS_DESC, sizes.extensions));
    }

    /// 点「清除…」：先弹确认框并上闸，真正发命令要在框里再点一次。
    fn request_purge(&self) {
        self.purge_guard.arm();
        self.purge_dialog.set(true);
    }

    /// 确认框里点确认：已上闸才放行并返回要清除的设备号。
    fn take_purge_confirm(&self) -> Option<Vec<String>> {
        if !self.purge_guard.take() {
            return None;
        }
        self.purge_dialog.set(false);
        Some(self.removed_with_data.get())
    }

    fn confirm_purge(&self) {
        if let Some(devs) = self.take_purge_confirm().filter(|d| !d.is_empty()) {
            self.run("purge_devices", purge_commands(&devs));
        }
    }

    /// 「导出配置文本…」：口令从空开始。
    fn open_link_export(&self) {
        self.export_pass.set(String::new());
        self.export_err.set(String::new());
        self.link_export_dialog.set(true);
    }

    fn close_link_export(&self) {
        self.link_export_dialog.set(false);
        self.export_pass.set(String::new());
        self.export_err.set(String::new());
    }

    /// 「复制配置文本」：回执到了再写剪贴板（见 [`Self::on_msg`]）。
    fn export_link(&self) {
        match export_link_cmd(&self.export_pass.get()) {
            Err(e) => self.export_err.set(e),
            Ok(cmd) => {
                self.export_err.set(String::new());
                self.run("export_link", vec![cmd]);
            }
        }
    }

    fn open_reset_dialog(&self) {
        self.reset_typed.set(String::new());
        self.reset_key_input.set(String::new());
        self.clear_new_key();
        self.reset_guard.arm();
        self.reset_dialog.set(true);
    }

    /// 关「重置远端」：重置在途（新密钥还没回来）或新密钥显示着而没勾「我已保存」时不关。
    fn close_reset_dialog(&self) {
        if self.busy.get() || self.key_unacked() {
            return;
        }
        self.reset_guard.disarm();
        self.reset_dialog.set(false);
        self.clear_new_key();
    }

    fn confirm_reset(&self) {
        if !reset_word_ok(&self.reset_typed.get()) {
            return;
        }
        if let Some(args) = self.reset_guard.take() {
            let args = key::with_reset_key(args, &self.reset_key_input.get());
            self.run("reset_remote", vec![("reset_remote", args)]);
        }
    }

    /// 「清除同步配置…」：先弹确认框并上闸。
    fn open_clear_dialog(&self) {
        self.clear_unknown.set(false);
        self.clear_refreshed.set(false);
        self.clear_guard.arm();
        self.clear_dialog.set(true);
    }

    fn close_clear_dialog(&self) {
        if self.busy.get() {
            return;
        }
        self.clear_guard.disarm();
        self.clear_dialog.set(false);
        self.clear_unknown.set(false);
        self.clear_refreshed.set(false);
    }

    fn confirm_clear(&self) {
        if self.clear_unknown.get() && !self.clear_refreshed.get() {
            return;
        }
        if self.clear_guard.take() {
            self.clear_unknown.set(false);
            self.run(
                "clear_config",
                vec![("clear_config", json!({ "confirm": true }))],
            );
        }
    }

    /// 同步配置在别处被清除（「重置为默认设置」）：界面回到未配置。
    pub fn cleared_elsewhere(&self) {
        self.after_clear();
    }

    /// 同步配置在别处换过（从备份还原）：重新取设置、状态与名册。
    pub fn imported_elsewhere(&self) {
        self.refresh_all();
    }

    /// 清除成功：关框，本地先回到未配置（已保存表单、机密、设备号与名册都清掉），不等刷新：
    /// 期间点「开始配置…」不会预填旧存储、也不会因旧的 has_secret 免填密码。
    fn after_clear(&self) {
        self.clear_dialog.set(false);
        self.clear_unknown.set(false);
        self.clear_refreshed.set(false);
        self.has_secret.set(false);
        self.device.set(String::new());
        self.apply_form(&Form::default());
        self.devices.set(Vec::new());
        self.devices_err.set(String::new());
        self.devices_loaded.set(false);
        self.devices_dialog.set(false);
        self.update_devices_line();
        self.removed_with_data.set(Vec::new());
        self.purge_text.set(String::new());
        *self.link_target.borrow_mut() = None;
        self.status_configured.set(false);
        self.configured.set(false);
        self.show_enabled(false);
    }

    /// 总开关：关 → `enabled:false`，开 → `enabled:true`；与其他写入走同一条串行通道。
    /// 没发出去（忙或未接通道）时开关退回已保存的状态。
    fn set_master(&self, on: bool) {
        let sent = !self.busy.get() && self.tx.borrow().is_some() && !self.login_waiting();
        if sent {
            let op = if on { "enable" } else { "disable" };
            self.run_steps(op, master_switch_steps(&self.saved.borrow(), on));
        } else {
            self.show_enabled(self.saved.borrow().enabled);
        }
    }

    /// 开关的显示态：未配置时一律显示为关，不管 `enabled` 是什么。
    fn show_enabled(&self, enabled: bool) {
        set_changed(self.enabled, enabled && self.configured.get());
    }

    /// 「修改…」「给本机改号…」：输入框带出当前设备号与已保存的显示名称。
    fn open_rename_dialog(&self) {
        self.rename_id.set(self.device.get());
        self.rename_name
            .set(self.saved.borrow().device_name.clone());
        self.rename_err.set(String::new());
        self.rename_dialog.set(true);
    }

    fn save_rename(&self) {
        if self.busy.get() {
            return;
        }
        if self.device.get().is_empty() {
            self.rename_err
                .set("还没读到本机设备号，请稍后再试".to_string());
            return;
        }
        let steps = rename_steps(
            &self.device.get(),
            &self.rename_id.get(),
            &self.saved.borrow(),
            &self.rename_name.get(),
        );
        match steps {
            Err(e) => self.rename_err.set(e),
            Ok(steps) if steps.is_empty() => self.rename_dialog.set(false),
            Ok(steps) => {
                self.rename_err.set(String::new());
                self.run_steps("rename", steps);
            }
        }
    }

    /// 「修改…」（同步组）：列出同类设备所在的其他组；没有可加入的就默认「新建独立组」。
    fn open_group_dialog(&self) {
        let groups = joinable_groups(
            platform_class(std::env::consts::OS),
            &self.group.get(),
            &self.devices.get(),
        );
        let choices: Vec<(String, String)> = groups
            .iter()
            .map(|g| (g.id.clone(), format!("{} · {} 台", g.name, g.devices.len())))
            .collect();
        self.group_mode.set(if choices.is_empty() { 1 } else { 0 });
        self.group_choices.set(choices);
        self.group_pick.set(0);
        self.group_mine.set(0);
        self.group_new_name.set(String::new());
        self.group_rename.set(self.group_name.get());
        self.group_err.set(String::new());
        self.group_dialog.set(true);
    }

    /// 对话框当前选择对应的更换组动作。
    fn group_change(&self) -> Result<GroupChange, String> {
        match self.group_mode.get() {
            0 => match self.group_choices.get().get(self.group_pick.get()) {
                Some((g, _)) => Ok(GroupChange::Join {
                    group: g.clone(),
                    theirs: self.group_mine.get() == 0,
                }),
                None => Err("没有可加入的组".to_string()),
            },
            1 => check_group_name(&self.group_new_name.get(), false)
                .map(|name| GroupChange::NewGroup { name }),
            _ => check_group_name(&self.group_rename.get(), true)
                .map(|name| GroupChange::Rename { name }),
        }
    }

    fn save_group(&self) {
        if self.busy.get() {
            return;
        }
        let change = self.group_change();
        match change {
            Err(e) => self.group_err.set(e),
            Ok(c) => {
                self.group_err.set(String::new());
                self.run("group", group_change_commands(&c));
            }
        }
    }

    /// 点「确认删除…」：先弹确认框并上闸，真正发命令要在框里再点一次。
    fn request_mass_delete(&self) {
        self.mass_guard.arm();
        self.mass_dialog.set(true);
    }

    /// 确认框里点确认：已上闸才放行（并收回闸、关框）。
    fn take_mass_confirm(&self) -> bool {
        let ok = self.mass_guard.take();
        if ok {
            self.mass_dialog.set(false);
        }
        ok
    }

    fn confirm_mass_delete(&self) {
        if self.take_mass_confirm() {
            self.run(
                "confirm_mass_delete",
                vec![("confirm_mass_delete", json!({}))],
            );
        }
    }
}

/// 测试用：`Some` 时 `run_steps` 只记录（操作名、步骤）而不发出。
#[cfg(test)]
thread_local! {
    static SENT: RefCell<Option<Vec<(String, Vec<Step>)>>> = const { RefCell::new(None) };
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
