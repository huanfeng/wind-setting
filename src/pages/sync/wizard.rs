//! 「开始配置…」向导与「确认本机身份」对话框（设计见 `sync-device-groups.md` §4.5、§7）。
//!
//! 四步：存储 → 测试连接 → 同步密钥 → 本机身份，之后是完成页。每步的命令在后台线程依次发，
//! 全部成功才前进，失败就地显示；关掉向导不回滚已完成的步骤（还没确认身份的话，
//! 状态卡会给「确认身份…」，打开的对话框与第 4 步同一份内容）。
//!
//! - 第 2 步：先存设置（`enabled: true`），再 `set_secret`、`test_connection`（顺序见
//!   [`save_steps`]），远端是否已初始化决定第 3 步是「生成同步密钥」还是「粘贴同步密钥」。
//! - 向导卡「从配置文本导入…」用同一个对话框走另一条流程（与手动填写互不切换）：先 `inspect_link`
//!   只解析、给用户核对存储位置，确认后 `import_link` 由 core 一次做完存设置、存密码、测连接、核对密钥，
//!   成功后到本机身份或完成页。导入最长等约 3 分钟，超时报「结果未知」时不当失败，提示刷新状态。
//! - 「重新配置…」同「开始配置…」，只是表单预填当前存储；换存储也走这里。
//! - 官方同步：第 2 步换成登录（[`WizStep::Login`]）。登录等待期间不发设置（core 会放掉登录保活），
//!   状态里的 `login` 变成 ok 后才存设置、测连接，之后同测试连接通过；导入官方账号的配置文本也先登录再导入。
//! - 第 3 步：生成同步密钥即建库，core 自动确认身份；显示密钥、勾选「我已保存同步密钥」后直接完成。
//!   粘贴同步密钥加入之后必须确认身份，core 在那之前不同步。
//!
//! 外框照首启设置向导（`src/wizard/view.rs`）：定宽定高，每步一个滚动容器按步骤显隐。

use serde_json::{Value, json};
use windui::prelude::*;

use super::dialogs::{btn, btn2, field, key_input, muted, new_key_block, storage_fields, tone};
use super::*;

const DIALOG_W: i32 = 600;
const DIALOG_H: i32 = 560;

/// 登录步：浏览器方式等授权时的提示。
pub(crate) const LOGIN_BROWSER_HINT: &str = "已在浏览器打开授权页，完成后回到这里";
/// 登录步：验证码方式的提示。
pub(crate) const LOGIN_DEVICE_HINT: &str = "在任意设备的浏览器打开下面的网址，输入这个验证码：";

// ───────────────────────────── 纯逻辑 ─────────────────────────────

/// 向导所在的步骤。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WizStep {
    Storage,
    /// 选要同步的内容：连上存储、看清云端有什么之后，第一次同步之前定下来。
    Content,
    Test,
    /// 官方同步代替测试连接：登录清风账号，成功后存设置、测连接。
    Login,
    Key,
    Identity,
    Done,
}

impl WizStep {
    /// 标题行的「n / 5」；完成页不编号。`content_first`：内容步排在同步密钥之前（远端还没有库、
    /// 或本机已加入的情形）；否则先粘贴密钥、看到云端已有什么，再选内容、确认身份。
    pub fn number(self, content_first: bool) -> Option<usize> {
        match (self, content_first) {
            (WizStep::Storage, _) => Some(1),
            (WizStep::Test | WizStep::Login, _) => Some(2),
            (WizStep::Content, true) => Some(3),
            (WizStep::Key | WizStep::Identity, true) => Some(4),
            (WizStep::Key, false) => Some(3),
            (WizStep::Content, false) => Some(4),
            (WizStep::Identity, false) => Some(5),
            (WizStep::Done, _) => None,
        }
    }
}

/// 向导与确认身份对话框发出的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizOp {
    /// 保存存储设置并测试连接。
    Test,
    /// 远端为空：生成同步密钥并建库。
    CreateKey,
    /// 远端已有：粘贴同步密钥加入。
    ImportKey,
    /// 建库时报远端已有同步库：测一次连接，看本机密钥能不能解开它（上次建库其实成功了）。
    Recover,
    /// 本机密钥能解开：取回同步密钥，补给用户确认保存。
    RecoverExport,
    /// 读设备名册（身份选项）。
    Devices,
    /// 按所选身份发命令。
    Confirm,
    /// 导入流程：解析配置文本（不连接），给用户确认存储位置。
    InspectLink,
    /// 导入流程：确认后导入配置文本。
    ImportLink,
    /// 官方同步：开始登录（浏览器或验证码）。
    LoginStart,
    /// 官方同步登录成功：存设置（切到该账号）、测连接、读状态。
    Bind,
    /// 导入配置文本之后，只存「同步内容」开关。
    Content,
}

impl WizOp {
    /// 回执会带回新的同步密钥（或为取回密钥而发）：在途时不许关框。
    pub(super) fn yields_key(self) -> bool {
        matches!(
            self,
            WizOp::CreateKey | WizOp::Recover | WizOp::RecoverExport
        )
    }
}

/// 当前步骤成功后去哪一步。`joined` 是测试连接时本机已加入（重新开启同步）；`mode` 是第 3 步的
/// 做法：生成同步密钥为 `"init"`，粘贴加入为 `"import"`；第 1 步选了官方同步为 `"official"`；
/// 测试通过时远端还没有同步库为 `"empty"`；`needs_identity` 取自随后的状态。
///
/// 内容步在第一次同步之前：远端没有库时先选内容再生成密钥（此时还没有密钥，同步不会开跑）；
/// 加入已有库时先粘贴密钥、看到云端有什么，再选内容；内容步选完去哪由 `wiz_content_then` 记着。
pub(crate) fn next_step(step: WizStep, joined: bool, mode: &str, needs_identity: bool) -> WizStep {
    match step {
        WizStep::Storage if mode == "official" => WizStep::Login,
        WizStep::Storage => WizStep::Test,
        WizStep::Test | WizStep::Login if joined || mode == "empty" => WizStep::Content,
        WizStep::Test | WizStep::Login => WizStep::Key,
        WizStep::Key if mode == "init" => WizStep::Done,
        WizStep::Key => WizStep::Content,
        WizStep::Content => identity_or_done(needs_identity),
        WizStep::Identity | WizStep::Done => WizStep::Done,
    }
}

fn identity_or_done(needs: bool) -> WizStep {
    if needs {
        WizStep::Identity
    } else {
        WizStep::Done
    }
}

/// 「上一步」的去处：同步密钥生效之后就回不去了。
pub(crate) fn back_step(step: WizStep) -> Option<WizStep> {
    match step {
        WizStep::Test | WizStep::Login | WizStep::Key => Some(WizStep::Storage),
        _ => None,
    }
}

/// 完成页的一句话，按从哪一步结束区分。
pub(crate) fn done_text(from: WizStep, mode: &str) -> &'static str {
    match (from, mode) {
        (WizStep::Key, "init") => {
            "同步已开启。本机是第一台设备，其他设备加入时粘贴刚才的同步密钥即可。"
        }
        (WizStep::Login, "relogin_off") => "已重新登录。同步仍处于关闭状态，需要时在状态卡打开。",
        (WizStep::Login, "relogin") => "已重新登录，同步会继续。",
        (WizStep::Test | WizStep::Login | WizStep::Content, _) => {
            "本机此前已加入，同步已重新开启。"
        }
        (WizStep::Identity, _) => "已确认本机身份，同步会在后台开始。",
        _ => "已加入同步库，同步会在后台开始。",
    }
}

/// 第 1 步的校验：要有存储地址；换了存储位置（core 会清掉旧密码）、或此前没有存储参数又没存过机密时要填密码。
/// 已有存储参数时可留空：core 有已存密码就继续，没有则测试连接报「尚未保存存储凭据」。
/// 官方同步没有地址与密码，登录代替。
pub(crate) fn check_wizard_storage(
    saved: &Form,
    new: &Form,
    has_secret: bool,
    secret: &str,
) -> Result<(), &'static str> {
    if new.kind == StorageKind::Official {
        return Ok(());
    }
    if new.backend_blank() {
        return Err("请填写存储地址");
    }
    let need = backend_location_changed(saved, new) || (saved.backend_blank() && !has_secret);
    if secret.is_empty() && need {
        return Err(if new.kind == StorageKind::S3 {
            "请填写 Secret"
        } else {
            "请填写密码"
        });
    }
    Ok(())
}

/// 第 2 步：存设置（启用）→ 存密码 → 测试连接 → 读状态（看是否待确认身份）。
pub(crate) fn wizard_test_steps(form: &Form, secrets: Vec<Value>) -> Vec<Step> {
    test_steps(form, secrets, json!({}))
}

/// 用户确认创建存储目录后的重测：密码已存上，不再发 `set_secret`；`test_connection` 带 `create_base`。
pub(crate) fn wizard_create_base_steps(form: &Form) -> Vec<Step> {
    test_steps(form, Vec::new(), json!({ "create_base": true }))
}

fn test_steps(form: &Form, secrets: Vec<Value>, test_args: Value) -> Vec<Step> {
    let on = Form {
        enabled: true,
        ..form.clone()
    };
    let mut cmds: Vec<(&'static str, Value)> =
        secrets.into_iter().map(|a| ("set_secret", a)).collect();
    cmds.push(("test_connection", test_args));
    let mut steps = save_steps(on.to_settings(), cmds);
    steps.push(("sync.status", json!({})));
    steps
}

/// 官方同步登录：`method` 为 `browser` / `device`；`expect` 是要求登录的账号（重新登录、导入配置文本）。
pub(crate) fn official_login_steps(method: &str, expect: Option<&str>) -> Vec<Step> {
    let mut args = json!({ "method": method });
    if let Some(a) = expect.filter(|a| !a.is_empty()) {
        args["expect_account"] = json!(a);
    }
    vec![("sync.command", json!({ "op": "login_start", "args": args }))]
}

/// 登录绑定存下去的那份设置：启用、存储切到这个官方账号。绑定成功后向导底稿与页面的「已保存设置」
/// 都要换成它，否则之后再存设置时账号是空的。
pub(crate) fn official_bound_form(form: &Form, account_id: &str, account: &str) -> Form {
    Form {
        enabled: true,
        kind: StorageKind::Official,
        official_account_id: account_id.to_string(),
        official_account: account.to_string(),
        skip_cert_verify: false,
        ..form.clone()
    }
}

/// 登录成功后：存设置（启用、切到这个账号，同步进程这时才把令牌写进机密）→ 测试连接 → 读状态。
pub(crate) fn official_bind_steps(form: &Form, account_id: &str, account: &str) -> Vec<Step> {
    let on = official_bound_form(form, account_id, account);
    let mut steps = save_steps(on.to_settings(), vec![("test_connection", json!({}))]);
    steps.push(("sync.status", json!({})));
    steps
}

/// 重新登录而总开关是关的：只把新账号写回设置（开关原样），不测连接，同步保持关闭。
pub(crate) fn official_relogin_off_steps(
    saved: &Form,
    account_id: &str,
    account: &str,
) -> Vec<Step> {
    let f = Form {
        kind: StorageKind::Official,
        official_account_id: account_id.to_string(),
        official_account: account.to_string(),
        skip_cert_verify: false,
        ..saved.clone()
    };
    vec![("sync.setSettings", json!({ "settings": f.to_settings() }))]
}

/// 重新配置时登录到了另一个账号：同步进程只认已保存的账号，要换账号得先清除配置。导入配置文本时不加。
pub(crate) fn login_error_hint(saved: &Form, err: &str, link_mode: bool) -> &'static str {
    if !link_mode
        && saved.kind == StorageKind::Official
        && err.trim() == wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT
    {
        SWITCH_ACCOUNT_HINT
    } else {
        ""
    }
}

pub(crate) const SWITCH_ACCOUNT_HINT: &str = "要换用其他账号，请先在同步页清除同步配置";

/// 已存官方账号时导入另一个官方账号的配置文本：同步进程只认已保存的账号，登录前就拦下。
pub(crate) fn link_switches_account(saved: &Form, target: &Form) -> bool {
    let id = |f: &Form| f.official_account_id.trim().to_string();
    saved.kind == StorageKind::Official
        && target.kind == StorageKind::Official
        && !id(saved).is_empty()
        && id(saved) != id(target)
}

/// 登录状态的截止时间已过却仍在等：同步进程那边没收尾，界面按超时处理。
pub(crate) fn login_expired(l: &LoginView, now: i64) -> bool {
    l.state == "waiting" && l.expires_at > 0 && now >= l.expires_at
}

pub(crate) const LOGIN_TIMED_OUT: &str = "登录已超时，请重试";

/// 官方同步登录在向导里的进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginPhase {
    Idle,
    /// `login_start` 已发、回执未到：这时的状态可能还是上一次登录的，不看。
    Starting,
    /// 等用户在浏览器里授权；状态里的 `login` 变成 ok / error 再往下走。
    Waiting,
    /// 登录成功，正在存设置并测试连接（或导入配置文本）。
    Binding,
    Failed,
}

/// 第 3 步：远端为空时生成同步密钥（不看输入框），已有时粘贴同步密钥加入；之后读一次状态。
pub(crate) fn wizard_key_steps(
    remote_initialized: bool,
    key: &str,
) -> Result<Vec<Step>, &'static str> {
    if remote_initialized {
        import_key_steps(key)
    } else {
        Ok(create_key_steps())
    }
}

/// 测试连接失败后能否「重试」（不再带密码）：这次没发新密码，或 `set_secret`（第 `secret_step` 步）已成功。
pub(crate) fn can_retry_test(secret_step: Option<usize>, failed_at: usize) -> bool {
    secret_step.is_none_or(|i| failed_at > i)
}

/// 所选身份对应的 RPC 步骤。
pub(crate) fn identity_steps(c: &IdentityChoice) -> Vec<Step> {
    identity_commands(c)
        .into_iter()
        .map(|(op, args)| ("sync.command", json!({ "op": op, "args": args })))
        .collect()
}

/// 身份选项的界面形态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct IdentityView {
    /// 远端已有本机设备号时「恢复为 …（上次活跃：…）」的文案；空 = 列表形态。
    pub mine: String,
    pub my_id: String,
    /// 列表形态：可恢复的设备 `(设备号, 文案)`、可加入的组 `(组号, 「组名 · N 台」)`。
    pub devices: Vec<(String, String)>,
    pub groups: Vec<(String, String)>,
    /// 预选项：「本机」形态 0 = 恢复 / 1 = 作为新设备；列表形态 0 = 恢复 / 1 = 加入组 / 2 = 新建组。
    pub default_mode: usize,
    /// 预选项落在子列表（设备或组）里时的下标。
    pub default_sub: usize,
}

/// 把 [`identity_options`] 的结果整理成界面用的形态（文案、名册里的名字与台数）。
pub(crate) fn identity_view(
    opts: &[IdentityChoice],
    default: &IdentityChoice,
    my_id: &str,
    devs: &[DeviceView],
    today: chrono::NaiveDate,
) -> IdentityView {
    let find = |id: &str| devs.iter().find(|d| d.id == id);
    let mut v = IdentityView {
        my_id: my_id.to_string(),
        ..IdentityView::default()
    };
    if opts.contains(&IdentityChoice::NewDevice) {
        let seen = find(my_id).map_or(0, |d| d.last_seen);
        v.mine = format!(
            "恢复为 {my_id}（上次活跃：{}）",
            last_seen_text(seen, today)
        );
        v.default_mode = usize::from(*default == IdentityChoice::NewDevice);
        return v;
    }
    // 组的台数按名册里全部可读设备算（与设备卡一致），不只数同类设备：加入后同步的就是这一组。
    let readable: Vec<DeviceView> = devs.iter().filter(|d| d.readable).cloned().collect();
    let groups = group_devices(&readable, "");
    for o in opts {
        match o {
            IdentityChoice::Restore(id) => {
                if let Some(d) = find(id) {
                    let label = format!("{}（{id}） · {}", d.title(), d.detail(today));
                    v.devices.push((id.clone(), label));
                }
            }
            IdentityChoice::Join(g) => {
                let (name, n) = groups
                    .iter()
                    .find(|x| &x.id == g)
                    .map_or((g.clone(), 0), |x| (x.name.clone(), x.devices.len()));
                v.groups.push((g.clone(), format!("{name} · {n} 台")));
            }
            _ => {}
        }
    }
    let pos = |items: &[(String, String)], id: &str| items.iter().position(|(x, _)| x == id);
    (v.default_mode, v.default_sub) = match default {
        IdentityChoice::Restore(id) => (0, pos(&v.devices, id).unwrap_or(0)),
        IdentityChoice::Join(g) => (1, pos(&v.groups, g).unwrap_or(0)),
        _ => (2, 0),
    };
    v
}

/// 界面上的选择 → 身份；下标对不上时不猜。
pub(crate) fn identity_pick(
    v: &IdentityView,
    mode: usize,
    dev: usize,
    group: usize,
) -> Option<IdentityChoice> {
    if !v.mine.is_empty() {
        return match mode {
            0 => Some(IdentityChoice::Restore(v.my_id.clone())),
            1 => Some(IdentityChoice::NewDevice),
            _ => None,
        };
    }
    match mode {
        0 => v
            .devices
            .get(dev)
            .map(|(id, _)| IdentityChoice::Restore(id.clone())),
        1 => v
            .groups
            .get(group)
            .map(|(g, _)| IdentityChoice::Join(g.clone())),
        2 => Some(IdentityChoice::NewGroup),
        _ => None,
    }
}

/// 导入结果未知后，状态与设置显示本机已换到配置文本里的存储：待确认身份去第 4 步，否则完成。
/// 还没换过去（仍在导入）返回 `None`，保持提示。
pub(crate) fn link_landed_step(
    saved: &Form,
    target: &Form,
    configured: bool,
    needs_identity: bool,
) -> Option<WizStep> {
    (configured && storage_is(saved, target)).then_some(if needs_identity {
        WizStep::Identity
    } else {
        WizStep::Done
    })
}

/// 依次执行，遇错即停；成功时带回每一步的回执，失败时带回出错的是第几步。
fn run_all(steps: Vec<Step>) -> Result<Vec<Value>, (usize, String)> {
    steps
        .into_iter()
        .enumerate()
        .map(|(i, (method, params))| {
            #[cfg(test)]
            SENT.with(|s| s.borrow_mut().push((method, params.clone())));
            rpc::call_core(method, &params).map_err(|e| (i, e))
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// 测试用：本线程经 [`run_all`] 发出的每一步。
    pub(super) static SENT: std::cell::RefCell<Vec<Step>> = const { std::cell::RefCell::new(Vec::new()) };
}

// ───────────────────────────── 界面状态 ─────────────────────────────

impl SyncUi {
    /// 「开始配置…」/「重新配置…」：从已保存的存储设置开始，清掉上次留下的一切。
    pub(super) fn open_wizard(&self) {
        self.open_wizard_as(false);
    }

    /// 向导卡「从配置文本导入…」：同一个对话框开在导入流程。
    pub(super) fn open_wizard_link(&self) {
        self.open_wizard_as(true);
    }

    fn open_wizard_as(&self, link: bool) {
        self.reset_storage_form();
        self.clear_secrets();
        self.clear_new_key();
        self.wiz_step.set(WizStep::Storage);
        self.wiz_test_ok.set(false);
        self.wiz_test_text.set(String::new());
        self.wiz_can_retry.set(false);
        *self.wiz_sent.borrow_mut() = None;
        self.wiz_remote_init.set(false);
        self.wiz_joined.set(false);
        self.wiz_content_then.set(None);
        self.wiz_content_first.set(false);
        self.wiz_content_hint.set(String::new());
        self.wiz_no.set("1 / 5".into());
        self.show_wiz_content(self.saved.borrow().content);
        self.wiz_needs_identity.set(false);
        self.wiz_err.set(String::new());
        self.wiz_done.set(String::new());
        self.clear_link();
        self.link_mode.set(link);
        self.reset_identity();
        self.reset_login();
        self.wizard.set(true);
        self.update_secret_hint();
    }

    /// 清掉导入流程的输入、解析结果与报错（导入成功或重开向导时）。
    fn clear_link(&self) {
        self.link_text.set(String::new());
        self.link_pass.set(String::new());
        self.link_need_pass.set(false);
        *self.link_target.borrow_mut() = None;
        self.link_back();
    }

    /// 确认页「返回修改」：结果未知时不许（免得二次导入）。
    fn link_back_clicked(&self) {
        if !self.link_unknown.get() || self.link_refreshed.get() {
            self.link_back();
        }
    }

    /// 结果未知时的「刷新状态」：落地了 [`Self::check_link_landed`] 会接着走；没落地（还在导入或已失败）
    /// 就放开「返回修改」，core 若仍在导入会回「正在导入」。
    fn refresh_link_status(&self) {
        self.link_refreshed.set(true);
        self.refresh_all();
    }

    /// 导入结果未知且向导还开着：隔 [`LINK_RECHECK_SECS`] 秒自动复查一次，落地后 `link_unknown`
    /// 清掉，链自然停。复查带回的名册消息会再进来续上下一轮；窗口内已排过就不重复排。
    pub(super) fn schedule_link_recheck(&self) {
        if !self.wizard.get() || !self.link_unknown.get() {
            self.link_recheck_at.set(None);
            return;
        }
        let now = std::time::Instant::now();
        if self.link_recheck_at.get().is_some_and(|t| t > now) {
            return;
        }
        self.link_recheck_at.set(Some(
            now + std::time::Duration::from_secs(LINK_RECHECK_SECS),
        ));
        self.refresh_all_after(LINK_RECHECK_SECS);
    }

    /// 导入结果未知期间，每次状态或设置刷新后看导入是否已落地，落地了就接着走。
    pub(super) fn check_link_landed(&self) {
        if !self.wizard.get() || !self.link_unknown.get() {
            return;
        }
        let step = self.link_target.borrow().as_ref().and_then(|t| {
            link_landed_step(
                &self.saved.borrow(),
                t,
                self.configured.get(),
                self.needs_identity.get(),
            )
        });
        if let Some(step) = step {
            self.clear_link();
            self.go_after_import(step);
        }
    }

    /// 回到粘贴框，粘贴的内容留着。
    fn link_back(&self) {
        self.link_rows.set(Vec::new());
        self.link_official.set(false);
        self.link_reject.set(String::new());
        self.link_ack.set(false);
        self.link_unknown.set(false);
        self.link_refreshed.set(false);
        self.wiz_err.set(String::new());
    }

    /// 已配置的设备导入会换掉存储与同步密钥：先勾确认项。
    fn link_ready(&self) -> bool {
        !self.configured.get() || self.link_ack.get()
    }

    fn inspect_link(&self) {
        match inspect_link_steps(
            &self.link_text.get(),
            &self.link_pass.get(),
            self.link_need_pass.get(),
        ) {
            Err(e) => self.wiz_err.set(e.to_string()),
            Ok(steps) => {
                self.wiz_err.set(String::new());
                self.spawn_wizard(WizOp::InspectLink, steps);
            }
        }
    }

    fn import_link(&self) {
        // 上一次还没出结果：再发只会撞上 core 的「正在导入」；设置过不了校验的不发。
        if self.link_unknown.get() || !self.link_reject.get().is_empty() {
            return;
        }
        if !self.link_ready() {
            self.wiz_err.set(format!("请先勾选「{LINK_REPLACE_ACK}」"));
            return;
        }
        // 官方账号的配置文本：先登录这个账号，成功后再导入（见 [`Self::bind_login`]）。
        if self.link_official.get() {
            self.start_link_login();
            return;
        }
        self.send_import_link();
    }

    fn send_import_link(&self) {
        match import_link_steps(
            &self.link_text.get(),
            &self.link_pass.get(),
            self.link_need_pass.get(),
        ) {
            Err(e) => self.wiz_err.set(e.to_string()),
            Ok(steps) => {
                self.wiz_err.set(String::new());
                self.spawn_wizard(WizOp::ImportLink, steps);
                // 没发出去（无通道）就不算在途；mock 下当场执行完 busy 也已放下。
                self.link_importing.set(self.busy.get());
            }
        }
    }

    /// 关向导（取消、×、ESC、完成）：已完成的步骤不回滚，输入的机密清掉。
    /// 新生成的同步密钥还没勾「我已保存」时不关。
    pub(super) fn close_wizard(&self) {
        if self.key_unacked() || self.link_importing.get() {
            return;
        }
        self.cancel_login();
        self.wizard.set(false);
        self.base_dialog.set(false);
        self.clear_secrets();
        self.clear_new_key();
        self.reset_storage_form();
        self.update_secret_hint();
    }

    /// 状态卡「确认身份…」：与向导第 4 步同一份内容。
    pub(super) fn open_identity_dialog(&self) {
        self.reset_identity();
        self.identity_dialog.set(true);
        self.load_identity();
    }

    fn reset_identity(&self) {
        self.id_view.set(IdentityView::default());
        self.id_loaded.set(false);
        self.id_mode.set(0);
        self.id_dev_pick.set(0);
        self.id_group_pick.set(0);
        self.id_err.set(String::new());
    }

    fn load_identity(&self) {
        self.id_loaded.set(false);
        self.id_err.set(String::new());
        self.spawn_wizard(
            WizOp::Devices,
            vec![("sync.command", json!({ "op": "list_devices", "args": {} }))],
        );
    }

    /// 「下一步」/「确定」/「完成」：按当前步骤校验、发命令；回执到了才前进。
    pub(super) fn wizard_next(&self) {
        if self.busy.get() {
            return;
        }
        match self.wiz_step.get() {
            WizStep::Storage if self.link_mode.get() => {
                if self.link_rows.get().is_empty() {
                    self.inspect_link();
                } else {
                    self.import_link();
                }
            }
            WizStep::Storage => {
                let new = self.storage_form();
                let (wd, s3) = (self.wd_password.get(), self.s3_secret.get());
                let secret = if new.kind == StorageKind::S3 {
                    &s3
                } else {
                    &wd
                };
                let saved = self.saved.borrow().clone();
                if let Err(e) = check_wizard_storage(&saved, &new, self.has_secret.get(), secret) {
                    self.wiz_err.set(e.to_string());
                    return;
                }
                self.start_connect(new);
            }
            // 选好内容：存进设置，再去内容步之后的地方（存储设置已在连接测试那步存下）。
            WizStep::Content => self.spawn_wizard(WizOp::Content, self.content_step_steps()),
            WizStep::Test if self.wiz_test_ok.get() => self.after_connected(
                WizStep::Test,
                self.wiz_joined.get(),
                self.wiz_needs_identity.get(),
                "",
            ),
            // 登录成功后自动往下走，没有手动的下一步。
            WizStep::Test | WizStep::Login => {}
            // 已生成同步密钥：勾了「我已保存」才完成。
            WizStep::Key if !self.new_key.get().is_empty() => {
                if self.key_ack.get() {
                    self.go(WizStep::Done, WizStep::Key, "init");
                }
            }
            WizStep::Key => {
                let remote = self.wiz_remote_init.get();
                match wizard_key_steps(remote, &self.import_key.get()) {
                    Err(e) => self.wiz_err.set(e.to_string()),
                    Ok(steps) => {
                        self.wiz_err.set(String::new());
                        let op = if remote {
                            WizOp::ImportKey
                        } else {
                            WizOp::CreateKey
                        };
                        self.spawn_wizard(op, steps);
                    }
                }
            }
            WizStep::Identity => self.confirm_identity(),
            WizStep::Done => self.close_wizard(),
        }
    }

    /// 存储步校验通过之后：官方同步去登录，其余存设置并测试连接。
    fn start_connect(&self, new: Form) {
        let (wd, s3) = (self.wd_password.get(), self.s3_secret.get());
        // 官方同步：先登录，成功后才存设置（等待期间发设置会让 core 放掉登录保活）。
        if new.kind == StorageKind::Official {
            *self.wiz_sent.borrow_mut() = Some((new, None));
            self.clear_secrets();
            let next = next_step(WizStep::Storage, false, "official", false);
            self.go(next, WizStep::Storage, "");
            self.start_login("browser");
            return;
        }
        let secrets = secret_commands(new.kind, &wd, &s3);
        // wizard_test_steps 里 set_secret 紧跟在 setSettings 之后。
        let secret_step = (!secrets.is_empty()).then_some(1);
        let steps = wizard_test_steps(&new, secrets);
        *self.wiz_sent.borrow_mut() = Some((new, secret_step));
        self.clear_secrets();
        self.wiz_test_ok.set(false);
        self.wiz_test_text.set(String::new());
        self.go(WizStep::Test, WizStep::Storage, "");
        self.spawn_wizard(WizOp::Test, steps);
    }

    pub(super) fn show_wiz_content(&self, c: Content) {
        self.wc_learned.set(c.learned);
        self.wc_completion.set(c.completion);
        self.wc_stats.set(c.stats);
        self.wc_themes.set(c.themes);
        self.wc_extensions.set(c.extensions);
        self.wc_schemas.set(c.schemas);
    }

    fn wiz_content_now(&self) -> Content {
        Content {
            learned: self.wc_learned.get(),
            completion: self.wc_completion.get(),
            stats: self.wc_stats.get(),
            themes: self.wc_themes.get(),
            extensions: self.wc_extensions.get(),
            schemas: self.wc_schemas.get(),
        }
    }

    /// 导入配置文本之后的去处：待确认身份时先补一步内容选择，再去确认身份。
    fn go_after_import(&self, step: WizStep) {
        if step == WizStep::Identity {
            self.enter_content(WizStep::Identity, WizStep::Key, "import", false);
        } else {
            self.go(step, WizStep::Key, "import");
        }
    }

    /// 连接测试（或官方登录）通过之后：已加入或远端为空去内容步，否则去同步密钥步。
    /// 重新登录不问内容，沿用原来的去向。
    fn after_connected(&self, from: WizStep, joined: bool, needs: bool, mode: &str) {
        let remote = if self.wiz_remote_init.get() {
            ""
        } else {
            "empty"
        };
        let next = next_step(from, joined, remote, needs);
        match next {
            WizStep::Content if mode == "relogin" => self.go(identity_or_done(needs), from, mode),
            WizStep::Content => {
                let then = if joined {
                    identity_or_done(needs)
                } else {
                    WizStep::Key
                };
                self.enter_content(then, from, mode, true);
            }
            _ => self.go(next, from, mode),
        }
    }

    /// 内容步「下一步」发的命令：以向导里最近一次存下去的设置为底，叠上这一步选的内容。
    pub(super) fn content_step_steps(&self) -> Vec<Step> {
        let base = self
            .wiz_sent
            .borrow()
            .as_ref()
            .map_or_else(|| self.saved.borrow().clone(), |(f, _)| f.clone());
        let form = Form {
            enabled: true,
            content: self.wiz_content_now(),
            ..base
        };
        vec![(
            "sync.setSettings",
            json!({ "settings": form.to_settings() }),
        )]
    }

    /// 进内容步：开关取当前配置；`then` 是选完后去的步骤；`first` 表示内容步排在同步密钥之前。
    fn enter_content(&self, then: WizStep, from: WizStep, mode: &str, first: bool) {
        self.wiz_content_first.set(first);
        self.wiz_content_then.set(Some(then));
        self.show_wiz_content(self.saved.borrow().content);
        self.go(WizStep::Content, from, mode);
        // 已加入同步库、还没选内容时看看云端有什么，选择才有依据。
        if !first {
            self.refresh_usage();
        }
        self.update_wiz_content_hint();
    }

    /// 内容步顶上的一行：云端已有什么。
    pub(super) fn update_wiz_content_hint(&self) {
        if self.wiz_step.get() != WizStep::Content {
            return;
        }
        let first = self.wiz_content_first.get();
        let text = if first && !self.wiz_remote_init.get() {
            "云端还没有数据。".to_string()
        } else if first && self.usage.borrow().is_none() {
            // 已加入、没触发统计：没有现成数据就不显示，免得一直停在「正在统计」
            String::new()
        } else {
            cloud_content_line(self.usage.borrow().as_ref(), self.usage_busy.get())
        };
        self.wiz_content_hint.set(text);
    }

    /// 第 3 步「重试」：密码已存上，只重发设置与测试，不再要密码。
    fn retry_test(&self) {
        let Some((form, _)) = self.wiz_sent.borrow().clone() else {
            return;
        };
        *self.wiz_sent.borrow_mut() = Some((form.clone(), None));
        self.wiz_err.set(String::new());
        self.wiz_can_retry.set(false);
        self.spawn_wizard(WizOp::Test, wizard_test_steps(&form, Vec::new()));
    }

    /// 存储目录不存在的确认框点「创建」：带 `create_base` 重测，其余同「重试」。
    pub(super) fn confirm_create_base(&self) {
        if self.busy.get() || !self.base_dialog.get() {
            return;
        }
        let Some((form, _)) = self.wiz_sent.borrow().clone() else {
            return;
        };
        self.base_dialog.set(false);
        *self.wiz_sent.borrow_mut() = Some((form.clone(), None));
        self.wiz_err.set(String::new());
        self.wiz_can_retry.set(false);
        self.base_creating.set(true);
        self.spawn_wizard(WizOp::Test, wizard_create_base_steps(&form));
    }

    /// 点「取消」：不创建，提示留在测试页（Esc 关框同样留着这条提示）。
    pub(super) fn decline_create_base(&self) {
        self.base_dialog.set(false);
        self.wiz_err.set(BASE_DECLINED.to_string());
    }

    /// 「上一步」：同步密钥已生成就回不去了。
    pub(super) fn wizard_back(&self) {
        if !self.new_key.get().is_empty() {
            return;
        }
        if let Some(b) = back_step(self.wiz_step.get()) {
            if self.wiz_step.get() == WizStep::Login {
                self.cancel_login();
                *self.login_expect.borrow_mut() = None;
            }
            self.import_key.set(String::new());
            self.go(b, self.wiz_step.get(), "");
        }
    }

    fn go(&self, step: WizStep, from: WizStep, mode: &str) {
        self.wiz_err.set(String::new());
        if step == WizStep::Done {
            self.wiz_done.set(done_text(from, mode).to_string());
        }
        self.wiz_step.set(step);
        self.wiz_no.set(
            step.number(self.wiz_content_first.get())
                .map_or_else(String::new, |n| format!("{n} / 5")),
        );
        if step == WizStep::Identity {
            self.reset_identity();
            self.load_identity();
        }
    }

    fn confirm_identity(&self) {
        if self.busy.get() || !self.id_loaded.get() {
            return;
        }
        let pick = identity_pick(
            &self.id_view.get(),
            self.id_mode.get(),
            self.id_dev_pick.get(),
            self.id_group_pick.get(),
        );
        match pick {
            None => self.id_err.set("请选择一项".to_string()),
            Some(c) => {
                self.id_err.set(String::new());
                self.spawn_wizard(WizOp::Confirm, identity_steps(&c));
            }
        }
    }

    /// 后台依次发若干步，回执全部带回（测试连接要看结果、建库要拿密钥）。
    pub(super) fn spawn_wizard(&self, op: WizOp, steps: Vec<Step>) {
        if self.busy.get() {
            return;
        }
        if self.inline_rpc.get() {
            self.busy.set(true);
            self.key_pending.set(op.yields_key());
            self.on_wizard(op, run_all(steps));
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            return;
        };
        self.busy.set(true);
        self.key_pending.set(op.yields_key());
        std::thread::spawn(move || {
            let _ = tx.send(SyncMsg::Wizard {
                op,
                result: run_all(steps),
            });
        });
    }

    /// 向导 / 确认身份的回执。框已关才回来的结果只刷新页面，不再动对话框状态。
    pub(super) fn on_wizard(&self, op: WizOp, result: Result<Vec<Value>, (usize, String)>) {
        self.busy.set(false);
        self.key_pending.set(false);
        if op == WizOp::ImportLink {
            self.link_importing.set(false);
        }
        let open = match op {
            WizOp::Devices | WizOp::Confirm => self.wizard.get() || self.identity_dialog.get(),
            _ => self.wizard.get(),
        };
        if open {
            match result {
                Ok(rs) => self.wizard_ok(op, &rs),
                Err((at, e)) => self.wizard_failed(op, at, &e),
            }
        } else if op == WizOp::LoginStart && result.is_ok() {
            // 框已关才开始的登录：收回，免得同步进程白等。
            self.send_login_cancel();
        }
        if self.interval_pending.get() {
            self.save_interval();
        }
        if op != WizOp::Devices {
            self.refresh_all();
        }
    }

    fn wizard_failed(&self, op: WizOp, at: usize, e: &str) {
        let label = match op {
            WizOp::Test | WizOp::Recover => "测试连接",
            WizOp::CreateKey => "生成同步密钥",
            WizOp::ImportKey => "加入同步库",
            WizOp::RecoverExport => "读取同步密钥",
            WizOp::Devices => "读取设备列表",
            WizOp::Confirm => "确认身份",
            WizOp::InspectLink | WizOp::ImportLink => "导入配置文本",
            WizOp::Content => "保存同步内容",
            WizOp::LoginStart => "登录",
            WizOp::Bind => "测试连接",
        };
        let text = if matches!(op, WizOp::InspectLink | WizOp::ImportLink) {
            link_error_text(e)
        } else {
            key_error_text(label, e)
        };
        match op {
            // 存储目录还没建：先问，别直接报失败（带 create_base 的重测再失败就照常报）。
            WizOp::Test if !self.base_creating.replace(false) && base_missing(e).is_some() => {
                self.base_addr.set(base_missing(e).unwrap_or_default());
                self.wiz_test_ok.set(false);
                self.wiz_can_retry.set(true);
                self.wiz_err.set(BASE_DECLINED.to_string());
                self.base_dialog.set(true);
            }
            WizOp::Test => {
                let secret_step = self.wiz_sent.borrow().as_ref().and_then(|(_, i)| *i);
                self.wiz_test_ok.set(false);
                self.wiz_can_retry.set(can_retry_test(secret_step, at));
                self.wiz_err.set(text);
            }
            // 远端已有同步库：可能是上次建库其实成功了而回执丢了，先核对本机密钥。
            WizOp::CreateKey if e.contains(REMOTE_TAKEN) => {
                self.spawn_wizard(
                    WizOp::Recover,
                    vec![(
                        "sync.command",
                        json!({ "op": "test_connection", "args": {} }),
                    )],
                );
            }
            // 远端其实是空的：改成生成形态。
            WizOp::ImportKey if e.contains(REMOTE_EMPTY) => self.key_form(false, e),
            // 本机密钥解不开或读不到：只能粘贴加入。
            WizOp::RecoverExport => self.key_form(true, REMOTE_TAKEN_MSG),
            // 超时：同步进程可能还在做，不当失败，等用户刷新状态。
            WizOp::ImportLink if link_result_unknown(e) => {
                self.wiz_err.set(String::new());
                self.link_unknown.set(true);
                self.link_refreshed.set(false);
                self.schedule_link_recheck();
            }
            // 已导入、宿主没读到设置：原文显示（不加「失败」前缀），之后的状态与设置一到就按落地判断前进。
            WizOp::ImportLink if link_adopt_failed(e) => {
                self.wiz_err.set(text);
                self.link_unknown.set(true);
                self.link_refreshed.set(false);
                self.schedule_link_recheck();
            }
            // 兜底：经过 inspect 不应再出现，出现就回粘贴页露出口令框。
            WizOp::ImportLink if link_error_needs_passphrase(e) => {
                self.link_back();
                self.link_need_pass.set(true);
                self.wiz_err.set(text);
            }
            WizOp::CreateKey
            | WizOp::ImportKey
            | WizOp::InspectLink
            | WizOp::ImportLink
            | WizOp::Content
            | WizOp::Recover => self.wiz_err.set(text),
            WizOp::Devices | WizOp::Confirm => self.id_err.set(text),
            // 已取消（上一步）后才回来的失败不再显示。
            WizOp::LoginStart if self.login_phase.get() != LoginPhase::Starting => {}
            WizOp::LoginStart | WizOp::Bind => {
                self.login_err.set(text);
                self.settle_login(LoginPhase::Failed);
            }
        }
    }

    /// 切到粘贴（`join`）或生成形态，并说明原因；粘贴框清空。
    fn key_form(&self, join: bool, why: &str) {
        self.import_key.set(String::new());
        self.wiz_remote_init.set(join);
        self.wiz_err.set(why.to_string());
    }

    /// 显示刚生成（或取回）的同步密钥，等用户勾选已保存。
    fn show_new_key(&self, key: String) {
        self.key_ack.set(false);
        self.new_key.set(key);
        self.wiz_err.set(String::new());
    }

    fn wizard_ok(&self, op: WizOp, rs: &[Value]) {
        let status = rs.last().cloned().unwrap_or(Value::Null);
        match op {
            WizOp::Test => {
                self.base_creating.set(false);
                let reply = rs
                    .len()
                    .checked_sub(2)
                    .and_then(|i| rs.get(i))
                    .cloned()
                    .unwrap_or(Value::Null);
                let flag = |k: &str| reply.get(k).and_then(Value::as_bool).unwrap_or(false);
                self.apply_status(&status);
                self.wiz_remote_init.set(flag("remote_initialized"));
                self.wiz_joined.set(flag("joined"));
                self.wiz_needs_identity
                    .set(StatusView::parse(&status).needs_identity);
                self.wiz_test_text.set(connection_text(&reply));
                self.wiz_err.set(String::new());
                self.wiz_can_retry.set(false);
                self.wiz_test_ok.set(true);
            }
            WizOp::CreateKey => match rs.first().and_then(key_from_reply) {
                Some(k) => self.show_new_key(k),
                // 库已建好但没拿到密钥：直接完成，可在「服务器」里查看。
                None => self.go(WizStep::Done, WizStep::Key, "init"),
            },
            WizOp::Recover => {
                let joined = rs
                    .first()
                    .and_then(|v| v.get("joined"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if joined {
                    self.spawn_wizard(
                        WizOp::RecoverExport,
                        vec![("sync.command", json!({ "op": "export_key", "args": {} }))],
                    );
                } else {
                    self.key_form(true, REMOTE_TAKEN_MSG);
                }
            }
            WizOp::RecoverExport => match rs.first().and_then(key_from_reply) {
                Some(k) => self.show_new_key(k),
                None => self.key_form(true, REMOTE_TAKEN_MSG),
            },
            WizOp::ImportKey => {
                self.apply_status(&status);
                self.clear_secrets();
                self.enter_content(WizStep::Identity, WizStep::Key, "import", false);
            }
            // 解析失败走正常回执：要口令（或口令不对）就露出口令框，其余就地报错。
            WizOp::InspectLink => match parse_inspect(rs.first().unwrap_or(&Value::Null)) {
                LinkInspect::Preview(rows)
                    if link_switches_account(
                        &self.saved.borrow(),
                        &link_target(rs.first().unwrap_or(&Value::Null)),
                    ) =>
                {
                    *self.link_target.borrow_mut() = None;
                    self.link_official.set(false);
                    self.wiz_err.set(String::new());
                    self.link_ack.set(false);
                    self.link_reject.set(format!(
                        "{}。{SWITCH_ACCOUNT_HINT}",
                        wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT
                    ));
                    self.link_rows.set(rows);
                }
                LinkInspect::Preview(rows) => {
                    let target = link_target(rs.first().unwrap_or(&Value::Null));
                    self.link_official.set(target.kind == StorageKind::Official);
                    *self.link_target.borrow_mut() = Some(target);
                    self.wiz_err.set(String::new());
                    self.link_ack.set(false);
                    self.link_unknown.set(false);
                    self.link_reject.set(String::new());
                    self.link_rows.set(rows);
                }
                LinkInspect::NeedPassphrase(e) => {
                    self.link_need_pass.set(true);
                    self.wiz_err.set(e);
                }
                // 存储设置过不了校验（如公网明文 http）：列出来并说明原因，不给导入。
                LinkInspect::Rejected(rows, why) => {
                    *self.link_target.borrow_mut() = None;
                    self.link_official.set(false);
                    self.wiz_err.set(String::new());
                    self.link_ack.set(false);
                    self.link_reject.set(why);
                    self.link_rows.set(rows);
                }
                LinkInspect::Invalid(e) => self.wiz_err.set(e),
            },
            // 同粘贴同步密钥加入之后：待确认身份就到第 4 步。
            WizOp::ImportLink => {
                self.apply_status(&status);
                self.clear_secrets();
                self.clear_link();
                // 重复导入同一段配置文本时身份不变，不用再确认。
                let next = if StatusView::parse(&status).needs_identity {
                    WizStep::Identity
                } else {
                    WizStep::Done
                };
                self.go_after_import(next);
            }
            WizOp::Content => {
                if let Some(next) = self.wiz_content_then.take() {
                    self.go(next, WizStep::Content, "");
                }
            }
            WizOp::Devices => {
                let devs = parse_devices(rs.first().unwrap_or(&Value::Null));
                let my = self.device.get();
                let (opts, default) = identity_options(&my, &devs, self.same_id_new_device.get());
                let today = chrono::Local::now().date_naive();
                let v = identity_view(&opts, &default, &my, &devs, today);
                self.id_mode.set(v.default_mode);
                self.id_dev_pick.set(v.default_sub);
                self.id_group_pick.set(v.default_sub);
                self.id_view.set(v);
                self.id_err.set(String::new());
                self.id_loaded.set(true);
            }
            WizOp::Confirm => {
                self.identity_dialog.set(false);
                if self.wizard.get() {
                    self.go(WizStep::Done, WizStep::Identity, "");
                }
            }
            WizOp::LoginStart => self.login_started(rs.first().unwrap_or(&Value::Null)),
            // 同测试连接通过：远端有库去粘贴密钥，没有就生成；已加入的直接到身份或完成。
            // 重新登录且总开关关着：只写回了设置，直接完成。
            WizOp::Bind if self.relogin_keep_off.get() => {
                self.settle_login(LoginPhase::Idle);
                self.go(WizStep::Done, WizStep::Login, "relogin_off");
            }
            WizOp::Bind => {
                let reply = rs
                    .len()
                    .checked_sub(2)
                    .and_then(|i| rs.get(i))
                    .cloned()
                    .unwrap_or(Value::Null);
                let flag = |k: &str| reply.get(k).and_then(Value::as_bool).unwrap_or(false);
                self.apply_status(&status);
                self.settle_login(LoginPhase::Idle);
                // 绑定存下去的是带账号的设置；向导记着的底稿也要同步，否则内容步再存设置时账号是空的，
                // 核心回「请先登录清风账号」
                if let Some((id, account)) = self.login_account.borrow().clone() {
                    if let Some((f, _)) = self.wiz_sent.borrow_mut().as_mut() {
                        *f = official_bound_form(f, &id, &account);
                    }
                    let bound = official_bound_form(&self.saved.borrow(), &id, &account);
                    *self.saved.borrow_mut() = bound;
                }
                self.wiz_remote_init.set(flag("remote_initialized"));
                let needs = StatusView::parse(&status).needs_identity;
                let mode = if self.login_expect.borrow().is_some() && !self.link_mode.get() {
                    "relogin"
                } else {
                    ""
                };
                self.after_connected(WizStep::Login, flag("joined"), needs, mode);
            }
        }
    }

    // ───────────── 官方同步登录 ─────────────

    fn reset_login(&self) {
        self.login_phase.set(LoginPhase::Idle);
        self.login_id.set(0);
        self.login_method.set(String::new());
        self.login_url.set(String::new());
        self.login_code.set(String::new());
        self.login_uri.set(String::new());
        self.login_err.set(String::new());
        self.login_hint.set(String::new());
        *self.login_expect.borrow_mut() = None;
        *self.login_account.borrow_mut() = None;
        self.relogin_keep_off.set(false);
    }

    /// 登录等待中（`login_start` 在途或等授权）：这时不发 setSettings。
    pub(super) fn login_waiting(&self) -> bool {
        matches!(
            self.login_phase.get(),
            LoginPhase::Starting | LoginPhase::Waiting
        )
    }

    /// 登录告一段落：推迟的同步间隔这时补发。
    fn settle_login(&self, phase: LoginPhase) {
        self.login_phase.set(phase);
        if self.interval_pending.get() && !self.busy.get() {
            self.save_interval();
        }
    }

    /// 开始登录（`browser` / `device`），期望账号取 [`SyncUi::login_expect`]。
    pub(super) fn start_login(&self, method: &str) {
        if self.busy.get() {
            return;
        }
        let expect = self.login_expect.borrow().clone();
        self.login_method.set(method.to_string());
        self.login_url.set(String::new());
        self.login_code.set(String::new());
        self.login_uri.set(String::new());
        self.login_err.set(String::new());
        self.login_hint.set(String::new());
        *self.login_account.borrow_mut() = None;
        self.login_phase.set(LoginPhase::Starting);
        self.spawn_wizard(
            WizOp::LoginStart,
            official_login_steps(method, expect.as_deref()),
        );
    }

    /// 「用验证码登录」。
    pub(super) fn use_device_code(&self) {
        self.start_login("device");
    }

    /// 「重试」：已登录成功、只是存设置或测连接失败就重做那一步，否则重新登录。
    pub(super) fn retry_login(&self) {
        if self.login_account.borrow().is_some() {
            self.bind_login();
            return;
        }
        let method = self.login_method.get();
        self.start_login(if method.is_empty() {
            "browser"
        } else {
            &method
        });
    }

    /// 「重新打开」授权页。
    fn reopen_browser(&self) {
        self.open_browser(&self.login_url.get());
    }

    fn open_browser(&self, url: &str) {
        // 测试与 mock 截图不起浏览器。
        if url.is_empty() || cfg!(test) || rpc::is_mock() {
            return;
        }
        if let Err(e) = crate::open_external::open_url(url) {
            self.login_err
                .set(format!("无法打开浏览器（{e}），可改用验证码登录"));
        }
    }

    /// 存储卡「重新登录」：向导直接开在登录步，要求登录当前账号。
    pub(super) fn open_relogin(&self) {
        self.open_wizard();
        let saved = self.saved.borrow().clone();
        *self.login_expect.borrow_mut() =
            Some(saved.official_account_id.trim().to_string()).filter(|a| !a.is_empty());
        self.relogin_keep_off.set(!saved.enabled);
        *self.wiz_sent.borrow_mut() = Some((saved, None));
        self.go(WizStep::Login, WizStep::Storage, "");
        self.start_login("browser");
    }

    /// 配置文本是官方账号：登录它（带期望账号），成功后接着导入。
    fn start_link_login(&self) {
        let account = self
            .link_target
            .borrow()
            .as_ref()
            .map(|t| t.official_account_id.trim().to_string())
            .filter(|a| !a.is_empty());
        *self.login_expect.borrow_mut() = account;
        self.go(WizStep::Login, WizStep::Storage, "");
        self.start_login("browser");
    }

    /// 取消进行中的登录（上一步、关向导）；绑定在途不取消，否则令牌会被吊销。
    /// 已登录但绑定失败的也取消：同步进程手里那张没用上的令牌随之吊销。
    fn cancel_login(&self) {
        let unused =
            self.login_phase.get() == LoginPhase::Failed && self.login_account.borrow().is_some();
        if self.login_waiting() || unused {
            self.send_login_cancel();
        }
        self.settle_login(LoginPhase::Idle);
    }

    /// 发 `login_cancel`，不占 busy、不等结果。
    fn send_login_cancel(&self) {
        let steps = vec![("sync.command", json!({ "op": "login_cancel", "args": {} }))];
        if self.inline_rpc.get() {
            let _ = run_all(steps);
            return;
        }
        if self.tx.borrow().is_none() {
            return;
        }
        std::thread::spawn(move || {
            let _ = run_all(steps);
        });
    }

    /// `login_start` 的回执：浏览器方式打开授权页，验证码方式显示码。回执前已取消的收回。
    fn login_started(&self, reply: &Value) {
        if self.login_phase.get() != LoginPhase::Starting {
            self.send_login_cancel();
            return;
        }
        self.login_phase.set(LoginPhase::Waiting);
        self.login_id
            .set(reply.get("id").and_then(Value::as_u64).unwrap_or(0));
        let s = |k: &str| reply.get(k).and_then(Value::as_str).unwrap_or_default();
        if !s("user_code").is_empty() {
            self.login_code.set(s("user_code").to_string());
            self.login_uri.set(s("verification_uri").to_string());
        }
        if !s("url").is_empty() {
            self.login_url.set(s("url").to_string());
            self.open_browser(s("url"));
        }
    }

    /// 状态里的登录进度（[`SyncUi::apply_status`] 调用）。只看本向导发起、回执已到的这次登录。
    pub(super) fn on_login_status(&self, l: Option<&LoginView>) {
        let Some(l) = l else {
            return;
        };
        // 只认本次回执里的那次登录；回执未到（Starting）时编号未知，一概不看
        if !self.wizard.get()
            || self.login_phase.get() != LoginPhase::Waiting
            || l.id != self.login_id.get()
        {
            return;
        }
        if login_expired(l, chrono::Utc::now().timestamp()) {
            self.send_login_cancel();
            self.login_err.set(LOGIN_TIMED_OUT.to_string());
            self.login_hint.set(String::new());
            self.settle_login(LoginPhase::Failed);
            return;
        }
        if l.state == "waiting" && l.method == self.login_method.get() && !l.user_code.is_empty() {
            self.login_code.set(l.user_code.clone());
            self.login_uri.set(l.verification_uri.clone());
        }
        match l.state.as_str() {
            // 有命令在途时先不动，命令结束后的状态刷新会再带来 ok。
            "ok" if !self.busy.get() => {
                *self.login_account.borrow_mut() = Some((l.account_id.clone(), l.account.clone()));
                self.bind_login();
            }
            "error" => {
                self.login_err.set(l.error.clone());
                self.login_hint.set(
                    login_error_hint(&self.saved.borrow(), &l.error, self.link_mode.get())
                        .to_string(),
                );
                self.settle_login(LoginPhase::Failed);
            }
            _ => {}
        }
    }

    /// 登录成功之后：导入流程接着导入配置文本，手动向导存设置并测试连接。
    fn bind_login(&self) {
        let Some((id, account)) = self.login_account.borrow().clone() else {
            return;
        };
        self.login_err.set(String::new());
        if self.link_mode.get() {
            self.settle_login(LoginPhase::Idle);
            self.go(WizStep::Storage, WizStep::Login, "");
            self.send_import_link();
            return;
        }
        self.login_phase.set(LoginPhase::Binding);
        let form = self
            .wiz_sent
            .borrow()
            .as_ref()
            .map_or_else(|| self.saved.borrow().clone(), |(f, _)| f.clone());
        let steps = if self.relogin_keep_off.get() {
            official_relogin_off_steps(&form, &id, &account)
        } else {
            official_bind_steps(&form, &id, &account)
        };
        self.spawn_wizard(WizOp::Bind, steps);
    }

    /// 截图核对用：`WIND_RPC_MOCK_SYNC_WIZ=<步骤>` 直接把向导或对话框开到某一步。只在 mock 下由
    /// `load_mock_now` 调用（真实构建读不到这个变量），命令当场执行，不走后台线程。
    /// 向导：`storage` `storage_moved` `content` `link` `link_pass` `link_confirm` `link_unknown` `test` `key` `key_created` `identity` `identity_restore` `identity_join` `done`；
    /// 对话框：`identity_dialog` `key_view` `link_export` `clear` `clear_unknown` `clear_pending` `reset` `reset_typed` `reset_done`。
    /// 远端为空与否由 `WIND_RPC_MOCK_SYNC=fresh` 决定。
    pub(super) fn mock_wizard_jump(&self, to: &str) {
        self.inline_rpc.set(true);
        let mock_cmd = |op: &str, args: Value| {
            rpc::call_core("sync.command", &json!({ "op": op, "args": args }))
                .ok()
                .and_then(|v| key_from_reply(&v))
                .unwrap_or_default()
        };
        match to {
            "identity_dialog" => self.open_identity_dialog(),
            "key_view" => {
                self.export_dialog.set(true);
                self.exported_key.set(mock_cmd("export_key", json!({})));
            }
            "link_export" => self.open_link_export(),
            "clear" => self.open_clear_dialog(),
            // 清除超时、结果未知；clear_pending 是刷新过仍留有配置。
            "clear_unknown" | "clear_pending" => {
                self.open_clear_dialog();
                self.clear_unknown.set(true);
                self.clear_refreshed.set(to == "clear_pending");
            }
            "reset" | "reset_typed" | "reset_done" => {
                self.open_reset_dialog();
                if to == "reset_typed" {
                    self.reset_typed.set(RESET_CONFIRM_WORD.into());
                }
                if to == "reset_done" {
                    self.reset_guard.take();
                    self.new_key
                        .set(mock_cmd("reset_remote", json!({ "confirm": true })));
                }
            }
            "link" | "link_pass" | "link_confirm" | "link_unknown" => {
                self.open_wizard_link();
                self.link_text.set(MOCK_LINK_ENC.into());
                // 先不带口令解析，mock 回「要口令」露出口令框；口令 `slow` 的导入回「结果未知」。
                if to != "link" {
                    self.wizard_next();
                }
                if !matches!(to, "link" | "link_pass") {
                    let pass = if to == "link_unknown" {
                        "slow"
                    } else {
                        "mock-passphrase"
                    };
                    self.link_pass.set(pass.into());
                    self.wizard_next();
                }
                if to == "link_unknown" {
                    self.wizard_next();
                }
            }
            // 重新配置时改了地址、没填密码就点下一步：密码框旁的提示与底部错误。
            "storage_moved" => {
                self.open_wizard();
                self.wd_url.set("https://nas.example.com/dav/".into());
                self.update_secret_hint();
                self.wizard_next();
            }
            _ => self.mock_wizard_steps(to),
        }
        self.inline_rpc.set(false);
    }

    fn mock_wizard_steps(&self, to: &str) {
        self.open_wizard();
        self.wd_password.set("mock-password".into());
        if to != "storage" {
            self.wizard_next();
        }
        if matches!(to, "storage" | "test") {
            return;
        }
        // 远端为空先到内容步，已有库先到同步密钥步。
        self.wizard_next();
        if to == "content" {
            if self.wiz_step.get() == WizStep::Key {
                self.import_key.set(MOCK_KEY.into());
                self.wizard_next();
            }
            return;
        }
        if self.wiz_step.get() == WizStep::Content {
            self.wizard_next();
        }
        if to == "key" {
            return;
        }
        // 远端已有时贴一串密钥加入，为空时生成。
        self.import_key.set(MOCK_KEY.into());
        self.wizard_next();
        if self.wiz_step.get() == WizStep::Content {
            self.wizard_next();
        }
        match to {
            "done" => {
                self.key_ack.set(true);
                self.wizard_next();
            }
            // 展开「恢复为已有设备 / 加入已有组」的子列表（列表形态才有）。
            "identity_restore" | "identity_join" => {
                self.id_mode
                    .set(if to == "identity_restore" { 0 } else { 1 });
            }
            _ => {}
        }
    }
}

/// mock 截图里粘贴的配置文本（加了口令的形态，会露出口令框）。
const MOCK_LINK_ENC: &str = "windinput-sync#e1.q3Vf0kTz8mWc2YpL7hRb4nXs9dJg6aEu1oKiF5tGyHwQ";

/// mock 截图里粘贴的同步密钥（与 `rpc` mock 的格式相同：52 个 base32 字符，每 4 个一组）。
const MOCK_KEY: &str = "4cra-v4aq-os7p-s5zw-tw6e-6a5a-mtfw-rhkv-cruv-cppg-6wam-jbo5-4rta";

// ───────────────────────────── 界面 ─────────────────────────────

/// 向导对话框：标题行 → 各步正文（各自滚动、按步骤显隐）→ 错误条 → 按钮栏。
///
/// 错误固定在按钮栏上方，不放进滚动的正文：表单高时正文底部要滚动才看得到。
pub(super) fn wizard_dialog(ui: &SyncUi) -> Element {
    let step = ui.wiz_step;
    let page = move |body: Element, s: WizStep| {
        Element::scroll()
            .fill()
            .child(body)
            .visible_when(move || step.get() == s)
    };
    let pages = Element::stack()
        .fill()
        .weight(1.0)
        .child(page(storage_body(ui), WizStep::Storage))
        .child(page(content_body(ui), WizStep::Content))
        .child(page(test_body(ui), WizStep::Test))
        .child(page(login_body(ui), WizStep::Login))
        .child(page(key_body(ui), WizStep::Key))
        .child(page(identity_step_body(ui), WizStep::Identity))
        .child(page(done_body(ui), WizStep::Done));
    let frame = Element::col()
        .width(DIALOG_W)
        .height(DIALOG_H)
        .bg_role(Role::Surface)
        .border_role(Role::Border, 1)
        .corner(12.0)
        .shadow(Shadow::new(0.0, 16.0, 40.0, Color::rgba(0, 0, 0, 130)))
        .child(title_row(ui.wiz_no, ui.link_mode))
        .child(Element::divider())
        .child(pages)
        .child(error_bar(&[ui.wiz_err, ui.id_err]))
        .child(Element::divider())
        .child(wizard_footer(ui));
    let u = ui.clone();
    Element::dialog_closable(ui.wizard, frame, move |_| u.close_wizard())
}

/// 标题：手动向导带「n / 4」；导入流程只有标题，步数对不上。
fn title_row(n: Signal<String>, link: Signal<bool>) -> Element {
    let title = link.map(|l| {
        if *l {
            "从配置文本导入"
        } else {
            "设置数据同步"
        }
        .to_string()
    });
    Element::row()
        .width_match()
        .cross(Align::Center)
        // 右侧让出对话框自带的关闭按钮，步骤指示才不会压在 × 上。
        .padding_edges(Insets::new(18, 14, 52, 14))
        .child(
            Element::label_signal(title)
                .font_size(15.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .weight(1.0)
                .max_lines(1),
        )
        .child(
            Element::label_signal(n)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .max_lines(1)
                .visible_when(move || !link.get()),
        )
}

/// 对话框底部的错误条：有错误时才占位，始终在可见位置。
pub(super) fn error_bar(errs: &[Signal<String>]) -> Element {
    let all: Vec<Signal<String>> = errs.to_vec();
    let mut col = Element::col().width_match().spacing(4).padding_xy(20, 8);
    for e in errs {
        col = col.child(error_line(*e));
    }
    col.visible_when(move || all.iter().any(|e| !e.get().is_empty()))
}

fn body() -> Element {
    Element::col().width_match().spacing(14).padding_xy(20, 16)
}

/// 页头：标题 + 一句说明。
fn head(title: &str, lead: &str) -> Element {
    Element::col()
        .width_match()
        .spacing(4)
        .child(
            Element::label(title)
                .font_size(17.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(1),
        )
        .child(
            Element::label(lead)
                .font_size(13.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(3),
        )
}

fn error_line(err: Signal<String>) -> Element {
    Element::label_signal(err)
        .font_size(12.5)
        .fg_role(Role::Danger)
        .width_match()
        .max_lines(4)
        .visible_when(move || !err.get().is_empty())
}

fn storage_body(ui: &SyncUi) -> Element {
    let link_mode = ui.link_mode;
    let manual = Element::col()
        .width_match()
        .spacing(14)
        .child(head(
            "连接存储",
            "同步数据在本机加密后，存放到你选的存储里。",
        ))
        .child(storage_fields(ui))
        .visible_when(move || !link_mode.get());
    body()
        .child(manual)
        .child(link_form(ui).visible_when(move || link_mode.get()))
}

/// 导入流程：先粘贴（设了口令的文本要填口令），解析后到确认页核对存储位置。
fn link_form(ui: &SyncUi) -> Element {
    let rows = ui.link_rows;
    body_col()
        .child(link_paste(ui).visible_when(move || rows.get().is_empty()))
        .child(link_confirm(ui).visible_when(move || !rows.get().is_empty()))
}

fn body_col() -> Element {
    Element::col().width_match().spacing(12)
}

fn link_paste(ui: &SyncUi) -> Element {
    let (text, need) = (ui.link_text, ui.link_need_pass);
    body_col()
        .child(head(
            "粘贴配置文本",
            "在已配置的设备上点「服务器」→「导出配置文本…」复制，粘贴到这里，存储与同步密钥一次设好。",
        ))
        .child(field(
            "配置文本",
            Element::text_input(text, "windinput-sync#…")
                .multiline()
                .wrap(true)
                .font_family("Consolas")
                .width_match()
                .height(110),
        ))
        .child(
            field(
                "导入口令",
                Element::text_input(ui.link_pass, "导出时设的口令")
                    .password()
                    .reveal_toggle()
                    .width_match(),
            )
            .visible_when(move || need.get()),
        )
}

/// 确认页：存储摘要 + 提示；已配置的设备要勾确认项。导入在途时显示进度，结果未知时给「刷新状态」。
fn link_confirm(ui: &SyncUi) -> Element {
    let (cfg, importing, unknown) = (ui.configured, ui.link_importing, ui.link_unknown);
    let (refreshed, last_error) = (ui.link_refreshed, ui.error);
    // 「已导入但读设置失败」时错误行已说明结果，不再显示「结果未知」。
    let wiz_err = ui.wiz_err;
    let reject = ui.link_reject;
    let (u_back, u_refresh) = (ui.clone(), ui.clone());
    let rows = Element::switcher(ui.link_rows, |rows: Vec<(String, String)>| {
        let mut col = Element::col().width_match().spacing(6);
        for (k, v) in rows {
            col = col.child(
                Element::row()
                    .width_match()
                    .spacing(12)
                    .child(
                        Element::label(k)
                            .font_size(12.5)
                            .fg_role(Role::TextMuted)
                            .width(110),
                    )
                    .child(
                        Element::label(v)
                            .font_size(12.5)
                            .fg_role(Role::Text)
                            .max_lines(2)
                            .weight(1.0),
                    ),
            );
        }
        col
    });
    body_col()
        .child(head("确认导入", "请核对下面的存储位置，确认是你自己的。"))
        .child(rows)
        .child(
            Element::label_signal(reject.map(|r| format!("这段配置文本不能导入：{r}")))
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(4)
                .visible_when(move || !reject.get().is_empty()),
        )
        .child(tone(LINK_TRUST_HINT, Role::Warning).visible_when(move || reject.get().is_empty()))
        .child(
            Element::col()
                .width_match()
                .spacing(6)
                .child(tone(LINK_REPLACE_HINT, Role::Warning))
                .child(Element::checkbox(LINK_REPLACE_ACK, ui.link_ack))
                .visible_when(move || cfg.get() && reject.get().is_empty()),
        )
        .child(muted(LINK_IMPORTING).visible_when(move || importing.get()))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(
                    tone(LINK_UNKNOWN_TEXT, Role::Warning)
                        .weight(1.0)
                        .visible_when(move || wiz_err.get().is_empty()),
                )
                .child(
                    Element::leaf()
                        .weight(1.0)
                        .visible_when(move || !wiz_err.get().is_empty()),
                )
                .child(btn2("刷新状态").on_click(move |_| u_refresh.refresh_link_status()))
                .visible_when(move || unknown.get()),
        )
        .child(
            muted("还没换到这个存储：导入可能仍在进行，也可能已失败。可以「返回修改」重试。")
                .visible_when(move || unknown.get() && refreshed.get()),
        )
        .child(
            Element::label_signal(last_error.map(|e| format!("最近的同步错误：{e}")))
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(4)
                .visible_when(move || {
                    unknown.get() && refreshed.get() && !last_error.get().is_empty()
                }),
        )
        .child(
            Element::link("返回修改")
                .font_size(12.5)
                .enabled_when(move || !unknown.get() || refreshed.get())
                .on_click(move |_| u_back.link_back_clicked())
                .visible_when(move || !importing.get()),
        )
}

/// 最后一步（确认身份之前）：选要同步的内容，此时已连上存储，云端有什么看得见。默认值取自当前配置，
/// 重新配置时不会重置成全选。
fn content_body(ui: &SyncUi) -> Element {
    let hint = ui.wiz_content_hint;
    // 一行一项：名称、说明、开关，紧凑排列。
    let row = |label: &str, desc: Element, sig: Signal<bool>| {
        Element::row()
            .width_match()
            .cross(Align::Center)
            .spacing(12)
            .padding_xy(0, 5)
            .child(Element::label(label).font_size(13.5).width(64))
            .child(desc.weight(1.0))
            .child(Element::switch(sig))
    };
    let note = |text: &str| {
        Element::label(text)
            .font_size(12.0)
            .fg_role(Role::TextMuted)
            .max_lines(2)
    };
    let note_sig = |sig: Signal<String>| {
        Element::label_signal(sig)
            .font_size(12.0)
            .fg_role(Role::TextMuted)
            .max_lines(2)
    };
    body()
        .spacing(2)
        .child(head("选择要同步的内容", "词库、短语和设置始终同步。"))
        .child(
            Element::label_signal(hint)
                .font_size(12.5)
                .fg_role(Role::Accent)
                .width_match()
                .max_lines(2)
                .padding_xy(0, 6)
                .visible_when(move || !hint.get().is_empty()),
        )
        .child(row(
            "学习数据",
            note("临时词、选词计数、联想历史"),
            ui.wc_learned,
        ))
        .child(row(
            "补全历史",
            note("邮箱后缀、网址、快捷输入历史"),
            ui.wc_completion,
        ))
        .child(row(
            "打字统计",
            note("本机统计上传、其他设备统计下载"),
            ui.wc_stats,
        ))
        .child(row("方案", note_sig(ui.schemas_desc), ui.wc_schemas))
        .child(row("主题", note_sig(ui.themes_desc), ui.wc_themes))
        .child(row("扩展", note_sig(ui.extensions_desc), ui.wc_extensions))
}

fn test_body(ui: &SyncUi) -> Element {
    let (busy, ok, can_retry) = (ui.busy, ui.wiz_test_ok, ui.wiz_can_retry);
    let u = ui.clone();
    body()
        .child(head(
            "测试连接",
            "保存存储设置，并检查能否连上、存储里有没有同步数据。",
        ))
        .child(muted("正在连接…").visible_when(move || busy.get()))
        .child(
            Element::label_signal(ui.wiz_test_text)
                .font_size(13.0)
                .fg_role(Role::Success)
                .width_match()
                .max_lines(3)
                .visible_when(move || ok.get()),
        )
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(muted("连不上时点「上一步」检查地址与密码，或稍后重试。").weight(1.0))
                .child(
                    btn2("重试")
                        .on_click(move |_| u.retry_test())
                        .visible_when(move || can_retry.get()),
                )
                .visible_when(move || !busy.get() && !ok.get()),
        )
}

/// 官方同步的登录步：浏览器方式提示回到这里，可重新打开或改用验证码；验证码方式显示码与输入页。
fn login_body(ui: &SyncUi) -> Element {
    let (phase, method, busy) = (ui.login_phase, ui.login_method, ui.busy);
    let (url, code, uri, err) = (ui.login_url, ui.login_code, ui.login_uri, ui.login_err);
    let hint = ui.login_hint;
    let (u_reopen, u_device, u_retry, u_uri) = (ui.clone(), ui.clone(), ui.clone(), ui.clone());
    let is = move |p: LoginPhase| phase.get() == p;
    let device = move || method.get() == "device";
    let browser_waiting = Element::col()
        .width_match()
        .spacing(12)
        .child(muted(LOGIN_BROWSER_HINT))
        .child(
            Element::row()
                .spacing(8)
                .child(
                    btn2("重新打开")
                        .enabled_when(move || !url.get().is_empty())
                        .on_click(move |_| u_reopen.reopen_browser()),
                )
                .child(
                    btn2("用验证码登录")
                        .enabled_when(move || !busy.get())
                        .on_click(move |_| u_device.use_device_code()),
                ),
        )
        .visible_when(move || is(LoginPhase::Waiting) && !device());
    let device_waiting = Element::col()
        .width_match()
        .spacing(12)
        .child(muted(LOGIN_DEVICE_HINT))
        .child(
            Element::row()
                .cross(Align::Center)
                .spacing(12)
                .child(
                    Element::label_signal(code)
                        .font_family("Consolas")
                        .font_size(26.0)
                        .font_weight(600)
                        .fg_role(Role::Text)
                        .max_lines(1),
                )
                .child(btn2("复制").on_click(move |ctx| {
                    ctx.clipboard_set(&code.get());
                    ctx.toast_ok("已复制验证码");
                })),
        )
        .child(
            Element::link(uri)
                .font_size(13.0)
                .on_click(move |_| u_uri.open_browser(&u_uri.login_uri.get())),
        )
        .visible_when(move || is(LoginPhase::Waiting) && device() && !code.get().is_empty());
    body()
        .child(head(
            "登录清风账号",
            "官方同步用清风账号登录，同步数据仍在本机加密后才上传。",
        ))
        .child(muted("正在打开授权页…").visible_when(move || is(LoginPhase::Starting) && !device()))
        .child(muted("正在获取验证码…").visible_when(move || {
            device()
                && (is(LoginPhase::Starting) || is(LoginPhase::Waiting) && code.get().is_empty())
        }))
        .child(browser_waiting)
        .child(device_waiting)
        .child(muted("登录成功，正在连接…").visible_when(move || is(LoginPhase::Binding)))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(
                    Element::label_signal(err)
                        .font_size(12.5)
                        .fg_role(Role::Danger)
                        .max_lines(4)
                        .weight(1.0),
                )
                .child(
                    btn2("重试")
                        .enabled_when(move || !busy.get())
                        .on_click(move |_| u_retry.retry_login())
                        .visible_when(move || is(LoginPhase::Failed)),
                )
                .visible_when(move || !err.get().is_empty() || is(LoginPhase::Failed)),
        )
        .child(muted_signal(hint).visible_when(move || !hint.get().is_empty()))
}

fn muted_signal(text: Signal<String>) -> Element {
    Element::label_signal(text)
        .font_size(12.5)
        .fg_role(Role::TextMuted)
        .width_match()
        .max_lines(3)
}

/// 第 3 步：远端为空 → 「生成同步密钥」，生成后显示密钥并要求勾选已保存；远端已有 → 粘贴同步密钥。
fn key_body(ui: &SyncUi) -> Element {
    let (remote, key, busy) = (ui.wiz_remote_init, ui.new_key, ui.busy);
    let u = ui.clone();
    let create = Element::col()
        .width_match()
        .spacing(12)
        .child(head(
            "生成同步密钥",
            "同步数据在本机用同步密钥加密后才上传，存储服务看不到内容。",
        ))
        .child(
            Element::col()
                .width_match()
                .spacing(12)
                .child(muted(
                    "存储里还没有同步库。生成同步密钥后，本机就是第一台设备；其他设备加入时粘贴这串密钥。",
                ))
                .child(
                    Element::row().child(
                        btn("生成同步密钥")
                            .enabled_when(move || !busy.get())
                            .on_click(move |_| u.wizard_next()),
                    ),
                )
                .visible_when(move || key.get().is_empty()),
        )
        .child(new_key_block(ui).visible_when(move || !key.get().is_empty()))
        .visible_when(move || !remote.get());
    let join = Element::col()
        .width_match()
        .spacing(12)
        .child(head(
            "加入同步库",
            "存储里已有同步库。粘贴在其他设备上看到的同步密钥（「服务器」→「同步密钥」→「查看…」）。",
        ))
        .child(field("同步密钥", key_input(ui.import_key)))
        .visible_when(move || remote.get());
    body().child(create).child(join)
}

fn identity_step_body(ui: &SyncUi) -> Element {
    body()
        .child(head(
            "本机身份",
            "存储里已有设备。选择本机以什么身份加入；确认之前本机不会同步。",
        ))
        .child(identity_body(ui))
}

fn done_body(ui: &SyncUi) -> Element {
    let text = Element::col()
        .width_match()
        .spacing(4)
        .child(
            Element::label("设置完成")
                .font_size(17.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(1),
        )
        .child(
            Element::label_signal(ui.wiz_done)
                .font_size(13.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(4),
        );
    body().child(text)
}

/// 身份选项（向导第 4 步与确认身份对话框共用）。
fn identity_body(ui: &SyncUi) -> Element {
    let (view, mode, dev, group) = (ui.id_view, ui.id_mode, ui.id_dev_pick, ui.id_group_pick);
    let (loaded, busy) = (ui.id_loaded, ui.busy);
    let u = ui.clone();
    let options = Element::switcher(view, move |v: IdentityView| {
        identity_options_el(&v, mode, dev, group)
    });
    Element::col()
        .width_match()
        .spacing(12)
        .child(muted("正在读取设备列表…").visible_when(move || !loaded.get() && busy.get()))
        .child(
            Element::col()
                .width_match()
                .child(options)
                .visible_when(move || loaded.get()),
        )
        .child(
            Element::link("重新读取")
                .font_size(12.5)
                .on_click(move |_| u.load_identity())
                .visible_when(move || !loaded.get() && !busy.get()),
        )
}

fn identity_options_el(
    v: &IdentityView,
    mode: Signal<usize>,
    dev: Signal<usize>,
    group: Signal<usize>,
) -> Element {
    // 一项 = 单选 + 紧贴的说明（+ 选中时展开的子列表），项与项之间留开。
    let option = |label: &str, m: usize, cap: &str| {
        Element::col()
            .width_match()
            .spacing(2)
            .child(Element::radio(label, mode, m))
            .child(muted(cap).padding_xy(26, 0))
    };
    let sub = |items: &[(String, String)], pick: Signal<usize>, m: usize| {
        let mut c = Element::col()
            .width_match()
            .spacing(6)
            .padding_edges(Insets::new(26, 6, 0, 2));
        for (i, (_, label)) in items.iter().enumerate() {
            c = c.child(Element::radio(label.as_str(), pick, i));
        }
        c.visible_when(move || mode.get() == m)
    };
    let mut col = Element::col().width_match().spacing(12);
    if !v.mine.is_empty() {
        let new_cap = format!("本机改用新的设备号（如 {}-2），单独成组", v.my_id);
        return col
            .child(option(
                &v.mine,
                0,
                "沿用这台设备原来的设备号和同步组，用组内设置替换本机",
            ))
            .child(option("作为新设备", 1, &new_cap));
    }
    if !v.devices.is_empty() {
        col = col.child(
            option(
                "恢复为已有设备",
                0,
                "沿用它的设备号和同步组，用组内设置替换本机",
            )
            .child(sub(&v.devices, dev, 0)),
        );
    }
    if !v.groups.is_empty() {
        col = col
            .child(option("加入已有组", 1, "用组内设置替换本机").child(sub(&v.groups, group, 1)));
    }
    col.child(option("新建独立组", 2, "本机单独成组，保留本机设置"))
}

fn wizard_footer(ui: &SyncUi) -> Element {
    let (step, busy, ok, loaded) = (ui.wiz_step, ui.busy, ui.wiz_test_ok, ui.id_loaded);
    let (remote, key, ack) = (ui.wiz_remote_init, ui.new_key, ui.key_ack);
    let (link_mode, cfg, link_ack) = (ui.link_mode, ui.configured, ui.link_ack);
    let (link_rows, importing, unknown) = (ui.link_rows, ui.link_importing, ui.link_unknown);
    let (link_reject, link_official) = (ui.link_reject, ui.link_official);
    let (u_cancel, u_back, u_next) = (ui.clone(), ui.clone(), ui.clone());
    let (u_inspect, u_link) = (ui.clone(), ui.clone());
    let linking = move || step.get() == WizStep::Storage && link_mode.get();
    let confirming = move || linking() && !link_rows.get().is_empty();
    let primary = step.map(|s| {
        match s {
            WizStep::Identity => "确定",
            WizStep::Done => "完成",
            _ => "下一步",
        }
        .to_string()
    });
    Element::row()
        .width_match()
        .cross(Align::Center)
        .padding_xy(16, 12)
        .spacing(8)
        .child(
            btn2("取消")
                .enabled_when(move || !importing.get())
                .on_click(move |_| u_cancel.close_wizard())
                .visible_when(move || step.get() != WizStep::Done && key.get().is_empty()),
        )
        .child(Element::leaf().weight(1.0))
        .child(
            btn2("上一步")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_back.wizard_back())
                .visible_when(move || back_step(step.get()).is_some() && key.get().is_empty()),
        )
        .child(
            Element::switcher(primary, move |text: String| {
                let u = u_next.clone();
                btn(&text)
                    .enabled_when(move || {
                        !busy.get()
                            && match step.get() {
                                WizStep::Test => ok.get(),
                                // 远端为空：用正文的「生成同步密钥」，生成后勾了「我已保存」才能下一步。
                                WizStep::Key if !remote.get() => !key.get().is_empty() && ack.get(),
                                WizStep::Identity => loaded.get(),
                                _ => true,
                            }
                    })
                    .on_click(move |_| u.wizard_next())
            })
            // 登录步成功后自动往下走
            .visible_when(move || !linking() && step.get() != WizStep::Login),
        )
        .child(
            btn("下一步")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_inspect.wizard_next())
                .visible_when(move || linking() && !confirming()),
        )
        .child(
            Element::switcher(link_official, move |official: bool| {
                let u = u_link.clone();
                btn(if official {
                    "登录并导入"
                } else {
                    "导入"
                })
                .enabled_when(move || {
                    !busy.get() && !unknown.get() && (!cfg.get() || link_ack.get())
                })
                .on_click(move |_| u.wizard_next())
            })
            .visible_when(move || confirming() && link_reject.get().is_empty()),
        )
}

/// 状态卡「确认身份…」打开的对话框：内容同向导第 4 步。
pub(super) fn identity_dialog(ui: &SyncUi) -> Element {
    let visible = ui.identity_dialog;
    let (busy, loaded) = (ui.busy, ui.id_loaded);
    let content = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(12)
        .child(muted(
            "本机已加入同步，但还没确认身份，确认之前不会同步。选择本机以什么身份加入：",
        ))
        .child(identity_body(ui));
    let content = Element::col()
        .width_match()
        .child(
            Element::scroll()
                .width_match()
                .max_height(420)
                .child(content),
        )
        .child(error_bar(&[ui.id_err]));
    let u = ui.clone();
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            btn("确定")
                .enabled_when(move || !busy.get() && loaded.get())
                .on_click(move |_| u.confirm_identity()),
        );
    Element::dialog_closable(
        visible,
        super::dialogs::dialog_frame_w(520, "确认本机身份", content, footer),
        move |_| visible.set(false),
    )
}

#[cfg(test)]
#[path = "wizard_tests.rs"]
mod tests;
