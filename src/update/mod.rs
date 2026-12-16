//! 在线升级：检查 → 下载 → 校验 → 拉起安装器 → 自身退出。
//!
//! 本模块**不依赖 windui**，进度经 [`UpdateMsg`] 通道上报，便于脱离 UI 单测。
//!
//! 两条硬约束：
//! 1. `windui::Signal` 是线程局部 arena 句柄，**非 Send**。下载线程不得直接写 Signal，
//!    必须经 `main()` 构建期注册的 `App::channel::<UpdateMsg>()` 回到 UI 线程。
//! 2. `rpc::call_core` 硬编码 5s 超时，升级链路全程不得经过它。
//!
//! 设计与分期见 `docs/online-update-plan.md`。

pub mod changelog;
pub mod download;
pub mod install;
pub mod notes;
pub mod source;
pub mod version;

use std::path::PathBuf;

/// 本机平台。元数据文件、安装包字段、能否自动安装都按它分。
///
/// 作枚举而不是在各处读 `cfg!`：纯逻辑（地址表、解析）以它为参数，在任一平台上跑测试都能
/// 把三个平台全部覆盖到——`cfg!` 在编译期取值，在哪个平台跑就只测得到哪一个。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    Windows,
    Mac,
    Linux,
}

impl Platform {
    pub const ALL: [Platform; 3] = [Self::Windows, Self::Mac, Self::Linux];

    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Linux
        }
    }
}

/// 更新通道。由二进制变体（`mode::AppMode`）决定，**用户不可切换** ——
/// Dev 与 Release 是并行安装的独立产品，不存在互相升级/降级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Dev,
}

impl Channel {
    /// 由当前运行变体推导。
    pub fn current() -> Self {
        match crate::mode::get() {
            crate::mode::AppMode::Release => Self::Stable,
            crate::mode::AppMode::Dev => Self::Dev,
        }
    }

    /// 元数据里的 `channel` 字段值。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Dev => "dev",
        }
    }

    /// 该通道的元数据地址，**按优先级排列**：靠前的先试，取不到或内容不可解析就退到下一个。
    /// 两个变体各看各的文件，互不干扰。
    ///
    /// **平台也各看各的**：Windows 的 `latest.json` 描述 `Setup.exe`，macOS 的
    /// `latest-mac.json` 描述 `.pkg`，Linux 的 `latest-linux.json` 按架构描述 `.deb`（`debs`）与 `.rpm`（`rpms`）。
    /// 合不成一个文件 —— 版本号、大小、sha256 都是每平台一份，而在野的老 Windows 客户端
    /// 只认顶层的那一组字段，改不动。
    ///
    /// # 为什么要多源
    ///
    /// `dl.windinput.com` 与 `windinput.com` 挂在不同的加速配置和节点上。已经观察到
    /// 部分国内网络对前者 TLS 握手失败（`schannel: failed to receive handshake`）而
    /// 后者正常。根因在链路不在服务端，客户端改不了，但多备一条路是能做的。
    ///
    /// # 为什么 dev 通道只有一个源
    ///
    /// 文档站的元数据由 `sync_release_notes.py` 从 **GitHub Release** 组装，而 dev 版
    /// 走的是另一条发布链路（主仓 `dev.ps1` 直推 R2），压根不进 GitHub Release ——
    /// 文档站没有也不该有那两个文件。
    ///
    /// 这里不能凭"多一个源总没坏处"随手补上：文档站对未匹配路径**返回 200 加首页
    /// HTML**（静态托管的 SPA 回落）而不是 404，列进去只会让 dev 用户白等一次超时，
    /// 再拿一坨 47KB 的 HTML 去解析。
    pub fn metadata_urls(self) -> &'static [&'static str] {
        self.metadata_urls_for(Platform::current())
    }

    /// [`metadata_urls`] 的纯函数版，平台作参数传入。
    ///
    /// 拆出来只为一件事：平台在**编译期**取值，在 Windows 上跑测试就永远走不到另两个
    /// 平台的分支 —— 地址写错（漏个 `-mac`、回退链文件名不一致）全都测不出来，得等那个
    /// 平台的用户装上才暴露。同 `Artifact` 把平台作参数的理由。
    ///
    /// Linux 的 dev 变体没有发行渠道，列一个固定地址只为让「两个通道指向不同文件」这条
    /// 契约在三个平台上一致；取不到就是检查失败，不会串到正式版的文件上。
    ///
    /// [`metadata_urls`]: Self::metadata_urls
    fn metadata_urls_for(self, platform: Platform) -> &'static [&'static str] {
        match (self, platform) {
            (Self::Stable, Platform::Windows) => &[
                "https://windinput.com/latest.json",
                "https://dl.windinput.com/latest.json",
            ],
            (Self::Dev, Platform::Windows) => &["https://dl.windinput.com/latest-dev.json"],
            (Self::Stable, Platform::Mac) => &[
                "https://windinput.com/latest-mac.json",
                "https://dl.windinput.com/latest-mac.json",
            ],
            (Self::Dev, Platform::Mac) => &["https://dl.windinput.com/latest-mac-dev.json"],
            (Self::Stable, Platform::Linux) => &[
                "https://windinput.com/latest-linux.json",
                "https://dl.windinput.com/latest-linux.json",
            ],
            (Self::Dev, Platform::Linux) => &["https://dl.windinput.com/latest-linux-dev.json"],
        }
    }
}

/// 元数据里安装包地址的字段名。
///
/// 两平台**故意不共用一个键**。共用的话，「mac 客户端读到了 Windows 的元数据」这类串档
/// 会静默通过，最后下到一个装不上的文件 —— 与 `channel` 字段当初要防的是同一类事故，
/// 只是维度从通道换成了平台。各用各的键，串档会在解析阶段就报「缺少下载地址」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artifact {
    /// Windows 安装器，键 `exeUrl`。
    Exe,
    /// macOS 安装包，键 `pkgUrl`。
    Pkg,
    /// Linux 的 `.deb`，键 `debs.<架构>`（`amd64` / `arm64`）。地址、sha256、大小都在架构
    /// 那一项里，顶层没有。
    Deb(&'static str),
    /// Linux 的 `.rpm`（Fedora / openSUSE），键 `rpms.<架构>`（`x86_64` / `aarch64`）。
    /// 结构同 `debs`；老元数据没有这一项，缺失时按「缺少下载地址」报错。
    Rpm(&'static str),
    /// deepin / UOS 商店包（`com.windinput.ime`），键 `storeDebs.<架构>`。与上架商店的是同一份文件，
    /// 商店安装的程序只能取它：通用 `.deb` 与之互斥（Conflicts），装上去会换掉商店那份。
    StoreDeb(&'static str),
}

impl Artifact {
    /// 本机平台对应的产物类型。
    pub fn current() -> Self {
        Self::for_platform(Platform::current())
    }

    pub fn for_platform(platform: Platform) -> Self {
        match platform {
            Platform::Windows => Self::Exe,
            Platform::Mac => Self::Pkg,
            Platform::Linux if store_managed() => Self::StoreDeb(deb_arch()),
            Platform::Linux => Self::for_pkg_format(pkg_format()),
        }
    }

    /// Linux 上某种包格式对应的产物（架构取本机的）。
    pub fn for_pkg_format(format: PkgFormat) -> Self {
        match format {
            PkgFormat::Deb => Self::Deb(deb_arch()),
            PkgFormat::Rpm => Self::Rpm(rpm_arch()),
        }
    }

    /// 元数据里的键名，用于出错时告诉用户到底缺了哪一个。
    pub fn key(self) -> String {
        match self {
            Self::Exe => "exeUrl".to_string(),
            Self::Pkg => "pkgUrl".to_string(),
            Self::Deb(arch) => format!("debs.{arch}"),
            Self::Rpm(arch) => format!("rpms.{arch}"),
            Self::StoreDeb(arch) => format!("storeDebs.{arch}"),
        }
    }
}

/// Linux 安装包格式。决定取元数据里的哪一组、怎么装。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkgFormat {
    Deb,
    Rpm,
}

impl PkgFormat {
    /// 文件扩展名（不含点）。
    pub fn ext(self) -> &'static str {
        match self {
            Self::Deb => "deb",
            Self::Rpm => "rpm",
        }
    }

    /// 按已下载文件的扩展名判断格式：安装时认文件本身，不再重新探测系统。
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "deb" => Some(Self::Deb),
            "rpm" => Some(Self::Rpm),
            _ => None,
        }
    }
}

/// 在「本机有 dpkg / 有 rpm」两个探测结果上选包格式（纯函数，便于单测）。
///
/// - 只有一边在：就是它。
/// - 两边都在（Debian 上装了 `rpm` 工具、Fedora 上装了 `dpkg` 都常见）：看 `windinput`
///   实际是被哪边的数据库装上的，`installed_by` 惰性取值，只在这个分歧点才去跑子进程。
/// - 查不出（开发构建、手工解压运行）或两边都不在：保持升级功能一直以来的 deb 行为。
///
/// 不能只看「谁在 PATH 里」：那会让装了 `dpkg` 的 Fedora 用户拿到一个装不上的 `.deb`。
pub fn pick_pkg_format(
    has_dpkg: bool,
    has_rpm: bool,
    installed_by: impl FnOnce() -> Option<PkgFormat>,
) -> PkgFormat {
    match (has_dpkg, has_rpm) {
        (false, true) => PkgFormat::Rpm,
        (true, true) => installed_by().unwrap_or(PkgFormat::Deb),
        _ => PkgFormat::Deb,
    }
}

/// 本机的包格式（首次调用时探测，之后缓存）。探测会在两边都有时起 `rpm -q` / `dpkg -s`，
/// 只在更新链路里调用，不在输入或启动路径上。
pub fn pkg_format() -> PkgFormat {
    static FORMAT: std::sync::OnceLock<PkgFormat> = std::sync::OnceLock::new();
    *FORMAT.get_or_init(|| {
        use std::path::Path;
        let has_dpkg = install::which("dpkg").is_some() && Path::new("/var/lib/dpkg").is_dir();
        let has_rpm = install::which("rpm").is_some()
            && (Path::new("/var/lib/rpm").is_dir() || Path::new("/usr/lib/sysimage/rpm").is_dir());
        pick_pkg_format(has_dpkg, has_rpm, || {
            let ok = |cmd: &str, args: &[&str]| {
                std::process::Command::new(cmd)
                    .args(args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            };
            if ok("rpm", &["-q", "windinput"]) {
                Some(PkgFormat::Rpm)
            } else if ok("dpkg", &["-s", "windinput"]) {
                Some(PkgFormat::Deb)
            } else {
                None
            }
        })
    })
}

/// 本机对应的 Debian 架构名（与 `.deb` 文件名、元数据里的键一致）。
pub fn deb_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    }
}

/// 本机对应的 rpm 架构名（与 `.rpm` 文件名、元数据里的键一致）。
pub fn rpm_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    }
}

/// 远端元数据（`latest.json` / `latest-dev.json`）解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub channel: String,
    /// 安装包地址。取自 `exeUrl`（Windows）或 `pkgUrl`（macOS），见 [`Artifact`]。
    pub download_url: String,
    /// 安装包 sha256，64 位小写 hex。**必填** —— 缺失即拒绝升级。
    pub sha256: String,
    /// 安装包字节数。**必填** —— 用于下载前展示体积与下载后校验。
    pub size: u64,
    pub release_notes_url: String,
    pub published_at: String,
    /// 低于此版本需引导全新安装；空表示无限制。
    pub min_upgradable_from: String,
}

/// 一次检查的结论，供 UI 直接渲染。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub has_update: bool,
    pub local_version: String,
    pub remote_version: String,
    /// 已清洗的发布说明；拉取失败时为空串（不阻断主流程）。
    pub release_notes: String,
    pub download_url: String,
    pub sha256: String,
    pub size: u64,
    /// 本地版本无法解析（无 tag 的开发构建），已跳过升级判定。
    pub local_unparsable: bool,
}

impl CheckResult {
    /// 体积的人类可读形式，用于下载前告知用户流量开销。
    pub fn size_display(&self) -> String {
        format_size(self.size)
    }
}

/// 字节数格式化为 MB/KB。用于「更新包 48.2 MB」这类展示。
pub fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// 升级对话框的阶段。
///
/// `Consent` 是首次联网同意页 —— 输入法产品的隐私敏感性决定了不能默认联网，
/// 必须先取得明示同意（旧 Go 版同此约定，属产品级要求而非技术选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePhase {
    /// 尚未同意联网，展示说明与「允许联网并检查」。
    Consent,
    Checking,
    /// 有新版本，展示版本号、体积与发布说明。
    HasUpdate,
    /// 已是最新，或本地为无 tag 的开发构建。
    NoUpdate,
    Downloading,
    /// 已下载并校验通过，待安装。
    Ready,
    /// 安装进行中（仅 Linux：等 pkexec / 包管理器跑完，期间不可关闭对话框）。
    Installing,
    /// 安装已完成或已交给系统安装器（仅 Linux）。
    Installed,
    Error,
}

/// 后台线程 → UI 线程的消息。**必须 Send**，故只放 String/PathBuf/数值，不夹带 Signal。
#[derive(Debug, Clone)]
pub enum UpdateMsg {
    /// `silent = true` 表示启动时的后台自动检查：无更新或出错都不打扰用户，
    /// 只有确实发现新版本（且未被「跳过此版本」屏蔽）才弹出对话框。
    /// 用消息携带而非存进 AppState，避免与用户手动点击的检查互相串状态。
    ///
    /// `seq` 是这次检查的请求号，UI 侧只认**最新一次**请求的结果。检查是可以并存的：
    /// 网络慢时用户会关掉对话框再点一次（关闭并不取消已发出的请求），启动时的静默检查
    /// 也可能与手动检查撞在一起。没有请求号的话，先发的那次晚回来就会覆盖当前状态——
    /// 正在下载的界面被打回「发现新版本」，用户再点一次下载就起了第二个下载线程。
    CheckDone {
        result: Result<CheckResult, String>,
        silent: bool,
        seq: u64,
    },
    Progress {
        downloaded: u64,
        total: u64,
    },
    DownloadDone(PathBuf),
    DownloadFailed(String),
    /// 用户取消。与失败分开，UI 才能退回「可重试」而不是弹错误。
    DownloadCancelled,
    /// 安装线程结束（仅 Linux）。`Ok` 带给用户看的结果说明；`Err` 是可直接展示的中文错误。
    InstallDone(Result<String, String>),
    /// 安装进度（仅 Linux）：`ratio` 为 0~1，`text` 是包管理器报告的当前步骤。
    InstallProgress {
        ratio: f32,
        text: String,
    },
}

/// 升级链路的错误分类。用户可见文案一律中文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Network(String),
    InvalidMetadata(String),
    /// 元数据的 channel 与自身变体不符 —— 多半是 CDN 缓存串档，拒绝安装。
    ChannelMismatch {
        expected: String,
        got: String,
    },
    /// 元数据本身合法，但没有适用于本机架构的安装包（ARM64 包遇到只有 x64 包的版本）。
    /// 不是故障：等于「这一版对本机没有更新」，不能退到别的架构的包。
    NoPackageForArch(String),
    Download(String),
    Verify(String),
    Install(String),
    /// 用户主动取消。**不是故障** —— UI 不应按错误样式展示。
    Cancelled,
}

impl UpdateError {
    pub fn user_message(&self) -> String {
        match self {
            Self::Network(s) => format!("检查更新失败：{s}"),
            Self::InvalidMetadata(s) => format!("更新信息无效：{s}"),
            Self::ChannelMismatch { expected, got } => {
                format!("更新来源不匹配（期望 {expected}，实际 {got}），已取消升级")
            }
            Self::NoPackageForArch(arch) => {
                format!("最新版本暂未提供 {arch} 安装包，请稍后再试")
            }
            Self::Download(s) => format!("下载失败：{s}"),
            Self::Verify(s) => format!("校验失败：{s}"),
            Self::Install(s) => format!("启动安装程序失败：{s}"),
            Self::Cancelled => "已取消下载".to_string(),
        }
    }

    /// 是否为故障。取消是用户意图，不该弹错误提示。
    pub fn is_failure(&self) -> bool {
        !matches!(self, Self::Cancelled | Self::NoPackageForArch(_))
    }
}

/// 本平台是否具备自动升级通路。
///
/// Windows（`Setup.exe` + `ShellExecuteW` 提权）、macOS（`.pkg` + `open` 交给
/// Installer.app）与 Linux（`.deb` + `pkexec apt-get install` 或 `.rpm` + `pkexec dnf/zypper/rpm`，无 pkexec 时退到
/// `xdg-open` 交给桌面的软件安装器）各有一条。
///
/// 这道门不能省：版本号是各平台共用的，没有门就会在没有升级通路的平台上照常判定
/// 「有新版」，弹窗、下载、然后在安装那步报错 —— 整条链路唯一的产出是一个装不上的文件。
///
/// 用 `cfg!` 而非 `#[cfg]`：两边都参与编译，改坏了任一平台都会当场编译失败，
/// 不会出现"条件写错位置、悄悄失效"那种只在另一个平台才暴露的问题。
pub fn self_update_supported() -> bool {
    cfg!(any(windows, target_os = "macos", target_os = "linux"))
}

/// 应用商店目录的安装根（deepin / UOS 商店包装在 `/opt/apps/<appid>/`）。
const STORE_ROOT: &str = "/opt/apps/";

/// 路径是否在商店目录下。抽出以便单测。
fn is_store_managed_path(exe: &std::path::Path) -> bool {
    exe.starts_with(STORE_ROOT)
}

/// 本进程是否装在应用商店目录（deepin / UOS 商店包，`/opt/apps/<appid>/`）。
///
/// 商店包与通用包是同一份二进制，按 exe 实际位置判断，不另设开关。升级通路照常开放，
/// 但只取元数据里的 `storeDebs`（[`Artifact::StoreDeb`]），保证升级后的文件与商店分发的一致。
pub fn store_managed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .is_some_and(|p| is_store_managed_path(&p))
}

/// 本平台是否检查更新。三个平台都有元数据文件（Linux 是 `latest-linux.json`），
/// 检查本身不会落空；与 [`self_update_supported`] 分开，是为了日后某平台能查不能装时
/// 仍可只提示。
pub fn update_check_supported() -> bool {
    true
}

/// 启动时是否应发起自动检查。
///
/// 三重门控，缺一不可：
/// 1. 用户已明示同意联网 —— 输入法产品不得默认联网
/// 2. 用户未关闭自动检查
/// 3. 距上次检查已超过 `MIN_CHECK_INTERVAL_SECS`，避免频繁开关设置窗口就反复请网
pub fn should_auto_check(
    network_consent: bool,
    auto_check: bool,
    last_check_at: i64,
    now: i64,
) -> bool {
    /// 自动检查的最小间隔：24 小时。
    const MIN_CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;

    if !network_consent || !auto_check {
        return false;
    }
    // 时钟回拨（now < last）时也放行：否则一次错误的系统时间会把自动检查永久卡死
    now.saturating_sub(last_check_at) >= MIN_CHECK_INTERVAL_SECS || now < last_check_at
}

/// 调试入口：本次启动是否强制发起检查，绕过 24h 节流与「自动检查」开关。
///
/// 存在的理由：正常路径下三重门控叠加「失败也记时间」，使得开发期几乎无法复现启动
/// 自动检查 —— 首次启动之后的 24 小时内，无论重启多少次都不会再请网，且没有任何
/// 外部可见迹象。手工改 `wind_setting.toml` 的 `last_check_at` 太容易误伤真实配置。
///
/// **不绕过 `network_consent`** —— 未经用户明示同意联网是产品底线，不设调试后门；
/// 开发机上在对话框里点一次同意即可持久化。
///
/// 触发方式（任一）：`--force-update-check` 参数，或 `WIND_UPDATE_FORCE=1` 环境变量。
pub fn force_check_requested(argv: &[String]) -> bool {
    if argv.iter().any(|a| a == "--force-update-check") {
        return true;
    }
    std::env::var("WIND_UPDATE_FORCE").is_ok_and(|v| v == "1")
}

/// 测试覆盖：`WIND_UPDATE_TEST_URL`（元数据地址，可为 `http://` 的本机/局域网服务）与
/// `WIND_UPDATE_TEST_LOCAL`（假装的本地版本号，开发构建的版本常无法解析）。
///
/// **只在 Dev 变体生效**：Dev 是独立并行的开发产品，正式版不读这两个变量，也就不会被环境里
/// 残留的变量改道到明文源。sha256 与大小校验不受影响。
pub fn test_override_url() -> Option<String> {
    if crate::mode::get() != crate::mode::AppMode::Dev {
        return None;
    }
    std::env::var("WIND_UPDATE_TEST_URL")
        .ok()
        .filter(|v| !v.is_empty())
}

fn test_override_local() -> Option<String> {
    test_override_url()?;
    std::env::var("WIND_UPDATE_TEST_LOCAL")
        .ok()
        .filter(|v| !v.is_empty())
}

/// 更新链路上的地址是否可接受：`https` 恒可；`http` 仅在测试覆盖生效时。
pub fn scheme_ok(url: &str) -> bool {
    scheme_ok_for(url, test_override_url().is_some())
}

/// [`scheme_ok`] 的纯函数版（`mode` 是进程级单例，测试里改不了，故把开关作参数）。
fn scheme_ok_for(url: &str, http_allowed: bool) -> bool {
    let l = url.to_ascii_lowercase();
    l.starts_with("https://") || (http_allowed && l.starts_with("http://"))
}

/// 检查更新：拉元数据 → 判定版本 → 按需拉发布说明。
///
/// 有更新时**总是**拉发布说明（对话框必然展示它）。`notes_when_up_to_date` 控制的是
/// 「已是最新」那条路径：用户手动点「检查更新」时即便没有新版本也想看看最新版改了
/// 什么，故要拉；而静默的启动检查在无更新时根本不弹界面，那次请求没有任何消费者，
/// 省掉即可。
///
/// **不得在 UI 线程调用** —— 含两次网络请求。结果经 [`UpdateMsg::CheckDone`] 回传。
pub fn check_update(
    notes_when_up_to_date: bool,
    include_beta: bool,
) -> Result<CheckResult, UpdateError> {
    let channel = Channel::current();
    let info = source::fetch_release_info(channel, include_beta)?;
    let local = test_override_local();
    let mut result = decide(&info, local.as_deref().unwrap_or(version::local_raw()))?;
    if result.has_update || notes_when_up_to_date {
        // 有更新时优先展示「当前 → 最新」跨版本记录；取不到再退回最新版单份说明。
        let span = if result.has_update {
            source::fetch_changelog_span(
                channel,
                local.as_deref().unwrap_or(version::local_raw()),
                &info.version,
            )
        } else {
            None
        };
        result.release_notes =
            span.unwrap_or_else(|| source::fetch_release_notes(&info.release_notes_url));
    }
    Ok(result)
}

/// 「已是最新」旁是否要标注「当前为测试版」：正式通道下本地版本带预发布后缀、而接收测试版的开关
/// 关着 —— 此时远端只有正式版可比，用户会疑惑「我在 beta 上怎么没更新」。
pub fn show_beta_hint(channel: Channel, local_raw: &str, include_beta: bool) -> bool {
    channel == Channel::Stable
        && !include_beta
        && version::parse(local_raw).is_some_and(|v| !v.pre.is_empty())
}

/// 关掉「接收测试版」时要不要重查：对话框正摆着测试版的「发现新版本」时要，
/// 否则「立即更新」仍会装上它，与退出测试版矛盾。
pub fn recheck_after_beta_off(phase: UpdatePhase, offered_version: Option<&str>) -> bool {
    phase == UpdatePhase::HasUpdate
        && offered_version
            .and_then(version::parse)
            .is_some_and(|v| !v.pre.is_empty())
}

/// 版本判定（纯函数，不联网）。发布说明留空，由调用方按需填充。
fn decide(info: &ReleaseInfo, local_raw: &str) -> Result<CheckResult, UpdateError> {
    // parse_latest_json 已校验过，此处再解析一次纯属防御，避免 unwrap。
    let remote = version::parse(&info.version)
        .ok_or_else(|| UpdateError::InvalidMetadata(format!("版本号无法解析：{}", info.version)))?;

    let verdict = version::verdict(local_raw, &remote);
    let (has_update, local_unparsable) = match verdict {
        version::Verdict::Upgrade { .. } => (true, false),
        version::Verdict::UpToDate => (false, false),
        // 无 tag 的开发构建：跳过升级提示，而不是把它当成 0.0.0 每次都提示
        version::Verdict::LocalUnparsable => (false, true),
    };

    Ok(CheckResult {
        has_update,
        local_version: local_raw.to_string(),
        remote_version: info.version.clone(),
        release_notes: String::new(),
        download_url: info.download_url.clone(),
        sha256: info.sha256.clone(),
        size: info.size,
        local_unparsable,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn pkg_format_follows_present_tools_and_owner() {
        use super::{PkgFormat::*, pick_pkg_format};
        // 只有一边：不必查谁装的
        assert_eq!(pick_pkg_format(true, false, || panic!("不该查")), Deb);
        assert_eq!(pick_pkg_format(false, true, || panic!("不该查")), Rpm);
        // 两边都有：按 windinput 的装包来源
        assert_eq!(pick_pkg_format(true, true, || Some(Rpm)), Rpm);
        assert_eq!(pick_pkg_format(true, true, || Some(Deb)), Deb);
        // 查不出来 / 两边都没有：保持原来的 deb
        assert_eq!(pick_pkg_format(true, true, || None), Deb);
        assert_eq!(pick_pkg_format(false, false, || panic!("不该查")), Deb);
    }

    #[test]
    fn linux_artifact_keys_per_format() {
        assert_eq!(Artifact::Deb("amd64").key(), "debs.amd64");
        assert_eq!(Artifact::Rpm("x86_64").key(), "rpms.x86_64");
        assert!(matches!(
            Artifact::for_pkg_format(PkgFormat::Rpm),
            Artifact::Rpm(a) if a == rpm_arch()
        ));
        assert!(matches!(
            Artifact::for_pkg_format(PkgFormat::Deb),
            Artifact::Deb(a) if a == deb_arch()
        ));
    }

    #[test]
    fn pkg_format_from_file_extension() {
        use std::path::Path;
        assert_eq!(
            PkgFormat::from_path(Path::new("/a/x.deb")),
            Some(PkgFormat::Deb)
        );
        assert_eq!(
            PkgFormat::from_path(Path::new("/a/x.rpm")),
            Some(PkgFormat::Rpm)
        );
        assert_eq!(PkgFormat::from_path(Path::new("/a/x.exe")), None);
        assert_eq!(PkgFormat::from_path(Path::new("/a/noext")), None);
    }

    use super::*;

    fn info(version: &str) -> ReleaseInfo {
        ReleaseInfo {
            version: version.to_string(),
            tag: format!("v{version}"),
            channel: "stable".to_string(),
            download_url: "https://dl.windinput.com/WindInput-Setup.exe".to_string(),
            sha256: "a".repeat(64),
            size: 48_234_496,
            release_notes_url: "https://dl.windinput.com/notes.md".to_string(),
            published_at: String::new(),
            min_upgradable_from: String::new(),
        }
    }

    #[test]
    fn decide_reports_upgrade_with_asset_details() {
        let r = decide(&info("0.107.0"), "v0.106.0").unwrap();
        assert!(r.has_update);
        assert_eq!(r.remote_version, "0.107.0");
        assert_eq!(r.size, 48_234_496);
        assert_eq!(r.size_display(), "46.0 MB");
        assert!(!r.local_unparsable);
        assert!(
            r.release_notes.is_empty(),
            "decide 不联网，说明应留空由调用方填"
        );
    }

    #[test]
    fn decide_reports_up_to_date() {
        let r = decide(&info("0.107.0"), "v0.107.0").unwrap();
        assert!(!r.has_update);
        assert!(!r.local_unparsable);
    }

    /// 拉取发布说明的判定（`check_update` 里的那个条件，抽出来单测——它不联网）。
    fn should_fetch_notes(has_update: bool, notes_when_up_to_date: bool) -> bool {
        has_update || notes_when_up_to_date
    }

    /// 有更新时**必须**拉说明，与静默与否无关。
    ///
    /// 这里曾差点写成 `want_notes = !silent`：静默检查发现新版本会照常弹窗，那个窗
    /// 恰恰最需要说明，却会是空的。判定依据是"这条路径会不会展示说明"，不是"静不静默"。
    #[test]
    fn notes_are_fetched_whenever_an_update_will_be_shown() {
        // silent=true → notes_when_up_to_date=false
        assert!(
            should_fetch_notes(true, false),
            "静默 + 有更新：会弹窗，必须有说明"
        );
        assert!(should_fetch_notes(true, true), "手动 + 有更新");
        assert!(
            should_fetch_notes(false, true),
            "手动 + 已最新：也要展示更新记录"
        );
        assert!(
            !should_fetch_notes(false, false),
            "静默 + 已最新：不弹界面，唯一可省的一格"
        );
    }

    /// 开发构建（无 tag）不提示升级，且要能让 UI 区分"已最新"与"跳过检查"。
    #[test]
    fn decide_flags_unparsable_local_build() {
        let r = decide(&info("0.107.0"), "a1b2c3d").unwrap();
        assert!(!r.has_update);
        assert!(r.local_unparsable);
    }

    #[test]
    fn decide_rejects_unparsable_remote_version() {
        let err = decide(&info("不是版本"), "v0.106.0").unwrap_err();
        assert!(matches!(err, UpdateError::InvalidMetadata(_)));
    }

    #[test]
    fn dev_prerelease_upgrade_is_detected() {
        let r = decide(&info("0.107.0-dev.4"), "v0.107.0-dev.3").unwrap();
        assert!(r.has_update);
    }

    #[test]
    fn beta_hint_only_for_prerelease_local_on_stable_with_switch_off() {
        assert!(show_beta_hint(Channel::Stable, "v0.136.0-beta.2", false));
        assert!(!show_beta_hint(Channel::Stable, "v0.136.0-beta.2", true));
        assert!(!show_beta_hint(Channel::Stable, "v0.136.0", false));
        assert!(!show_beta_hint(Channel::Stable, "a1b2c3d", false));
        assert!(!show_beta_hint(Channel::Dev, "v0.136.0-dev.3", false));
    }

    #[test]
    fn beta_off_rechecks_only_when_dialog_offers_a_beta() {
        assert!(recheck_after_beta_off(
            UpdatePhase::HasUpdate,
            Some("0.136.0-beta.2")
        ));
        assert!(!recheck_after_beta_off(
            UpdatePhase::HasUpdate,
            Some("0.135.1")
        ));
        assert!(!recheck_after_beta_off(UpdatePhase::HasUpdate, None));
        for phase in [
            UpdatePhase::Consent,
            UpdatePhase::Checking,
            UpdatePhase::NoUpdate,
            UpdatePhase::Downloading,
            UpdatePhase::Ready,
            UpdatePhase::Installing,
            UpdatePhase::Installed,
            UpdatePhase::Error,
        ] {
            assert!(
                !recheck_after_beta_off(phase, Some("0.136.0-beta.2")),
                "{phase:?} 不该重查"
            );
        }
    }

    #[test]
    fn local_beta_with_switch_off_is_up_to_date_not_downgrade() {
        let r = decide(&info("0.135.0"), "v0.136.0-beta.2").unwrap();
        assert!(
            !r.has_update,
            "关开关后远端只剩正式版，本地 beta 不得被「升级」回旧版"
        );
    }

    #[test]
    fn local_beta_upgrades_to_stable_same_base() {
        let r = decide(&info("0.136.0"), "v0.136.0-beta.3").unwrap();
        assert!(r.has_update);
    }

    #[test]
    fn local_beta_upgrades_to_next_beta() {
        let r = decide(&info("0.136.0-beta.10"), "v0.136.0-beta.2").unwrap();
        assert!(r.has_update, "beta.10 按数值大于 beta.2");
    }

    const DAY: i64 = 24 * 60 * 60;

    #[test]
    fn auto_check_requires_explicit_network_consent() {
        // 未同意联网时，即便开着自动检查也不得发起请求
        assert!(!should_auto_check(false, true, 0, DAY * 10));
    }

    #[test]
    fn auto_check_respects_user_switch() {
        assert!(!should_auto_check(true, false, 0, DAY * 10));
    }

    #[test]
    fn auto_check_throttles_within_24h() {
        let now = DAY * 10;
        assert!(
            !should_auto_check(true, true, now - 3600, now),
            "1 小时前查过，不应再查"
        );
        assert!(
            !should_auto_check(true, true, now - DAY + 60, now),
            "差一分钟到 24h"
        );
        assert!(
            should_auto_check(true, true, now - DAY, now),
            "满 24h 应放行"
        );
        assert!(should_auto_check(true, true, 0, now), "从未查过应放行");
    }

    /// 系统时间被调到过去时，若只用 now - last >= 间隔 判断，会把自动检查永久卡死。
    /// 调试入口的参数式。环境变量式不入测：`set_var` 在 edition 2024 是 unsafe，
    /// 且进程级环境是共享状态，并行测试下会互相踩（见 download.rs 中同类注释）。
    #[test]
    fn force_check_flag_is_recognized_only_when_present() {
        let argv = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(force_check_requested(&argv(&[
            "exe",
            "--force-update-check"
        ])));
        assert!(force_check_requested(&argv(&[
            "exe",
            "--page",
            "about",
            "--force-update-check"
        ])));
        assert!(!force_check_requested(&argv(&["exe", "--page", "about"])));
        // 不做前缀匹配：别的参数不该意外触发联网
        assert!(!force_check_requested(&argv(&[
            "exe",
            "--force-update-checkX"
        ])));
    }

    #[test]
    fn auto_check_survives_clock_rollback() {
        let now = DAY * 5;
        let last = DAY * 100; // 上次检查记录在“未来”
        assert!(should_auto_check(true, true, last, now));
    }

    /// 遍历 (通道 × 平台) 全部四种组合。**不能用 `metadata_urls()`** —— 那个读
    /// `cfg!(windows)`，在哪个平台上跑就只能测到哪一半。
    fn all_url_sets() -> Vec<(Channel, Platform, &'static [&'static str])> {
        let mut v = Vec::new();
        for c in [Channel::Stable, Channel::Dev] {
            for p in Platform::ALL {
                v.push((c, p, c.metadata_urls_for(p)));
            }
        }
        v
    }

    #[test]
    fn store_root_paths_are_store_managed() {
        use std::path::Path;
        assert!(is_store_managed_path(Path::new(
            "/opt/apps/com.windinput.ime/files/wind_setting"
        )));
        assert!(!is_store_managed_path(Path::new(
            "/usr/lib/windinput/wind_setting"
        )));
        // 前缀必须按路径分量比较：同名前缀的目录不算
        assert!(!is_store_managed_path(Path::new(
            "/opt/apps-extra/x/wind_setting"
        )));
    }

    #[test]
    fn channel_urls_are_distinct_and_https() {
        for p in Platform::ALL {
            assert_ne!(
                Channel::Stable.metadata_urls_for(p),
                Channel::Dev.metadata_urls_for(p),
                "两个通道必须指向不同文件，否则 dev 会收到 stable 包（{p:?}）"
            );
        }
        for (c, p, urls) in all_url_sets() {
            assert!(
                !urls.is_empty(),
                "{c:?}/{p:?} 一个源都没有，检查更新会直接失败"
            );
            for u in urls {
                assert!(u.starts_with("https://"), "更新源必须是 https：{u}");
            }
        }
    }

    /// 两个平台必须指向不同文件：mac 客户端读到 Windows 元数据会拿到 `.exe` 的
    /// sha256 与 size，反之亦然。`Artifact` 的键名之防是第二道，这里是第一道。
    #[test]
    fn platform_urls_are_distinct() {
        for c in [Channel::Stable, Channel::Dev] {
            for (i, a) in Platform::ALL.iter().enumerate() {
                for b in &Platform::ALL[i + 1..] {
                    assert_ne!(
                        c.metadata_urls_for(*a),
                        c.metadata_urls_for(*b),
                        "{c:?} 的 {a:?} 与 {b:?} 指向了同一组文件"
                    );
                }
            }
        }
    }

    /// 同一组内的多个源必须互不相同 —— 同一个地址列两遍，回退就退了个寂寞。
    #[test]
    fn fallback_sources_are_not_duplicated() {
        for (c, p, urls) in all_url_sets() {
            let uniq: std::collections::HashSet<_> = urls.iter().collect();
            assert_eq!(
                uniq.len(),
                urls.len(),
                "{c:?}/{p:?} 的源列表有重复：{urls:?}"
            );
        }
    }

    /// 同一组内的各源必须指向**同名文件**。
    ///
    /// 回退是为了换一条网络路径，不是换一份内容。若主源写 `latest.json`、备源手滑写成
    /// `latest-dev.json`，主源一挂，stable 用户就**静默**拿到 dev 包装上 —— 与 `channel`
    /// 字段当初要防的是同一类事故，只是这次的漏洞开在客户端自己的常量表里。
    #[test]
    fn fallback_sources_point_at_same_filename() {
        for (c, p, urls) in all_url_sets() {
            let names: Vec<&str> = urls
                .iter()
                .map(|u| u.rsplit('/').next().unwrap_or(u))
                .collect();
            assert!(
                names.windows(2).all(|w| w[0] == w[1]),
                "{c:?}/{p:?} 的各源文件名不一致：{names:?}"
            );
        }
    }

    #[test]
    fn channel_str_matches_metadata_contract() {
        assert_eq!(Channel::Stable.as_str(), "stable");
        assert_eq!(Channel::Dev.as_str(), "dev");
    }

    #[test]
    fn format_size_covers_each_magnitude() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(48 * 1024 * 1024), "48.0 MB");
        assert_eq!(format_size(50_540_544), "48.2 MB");
    }

    #[test]
    fn channel_mismatch_message_names_both_sides() {
        let e = UpdateError::ChannelMismatch {
            expected: "dev".into(),
            got: "stable".into(),
        };
        let msg = e.user_message();
        assert!(msg.contains("dev") && msg.contains("stable"));
    }

    /// 非 Dev 变体（测试默认 Release）下明文 http 一律拒绝，覆盖变量也无效。
    #[test]
    fn plain_http_is_rejected_outside_dev_variant() {
        assert!(scheme_ok("https://dl.windinput.com/a"));
        assert!(!scheme_ok("http://192.168.1.2/a"));
        assert!(test_override_url().is_none());
    }

    #[test]
    fn http_is_allowed_only_when_override_active() {
        assert!(scheme_ok_for("http://192.168.1.2/a", true));
        assert!(!scheme_ok_for("http://192.168.1.2/a", false));
        assert!(scheme_ok_for("HTTPS://x/a", false));
        assert!(!scheme_ok_for("ftp://x/a", true));
    }
}
