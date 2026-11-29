//! 更新元数据拉取与校验。
//!
//! 解析与校验是纯函数（[`parse_latest_json`]），网络访问单独一层，便于脱网单测。
//!
//! 校验一律**从严**：`sha256`/`size` 缺失即拒绝升级，而不是退化成"不校验就装"。
//! 旧 Go 版正是因为官网渠道不带 size，让「%TEMP% 里一个被截断的同名文件」可以
//! 被当作完整包直接安装。

use std::io::Read;
use std::time::Duration;

use serde::Deserialize;

use wind_config::win_arch;

use super::{Artifact, Channel, ReleaseInfo, UpdateError};

const METADATA_TIMEOUT: Duration = Duration::from_secs(10);
const NOTES_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_METADATA_BYTES: usize = 64 * 1024;
const MAX_NOTES_BYTES: usize = 256 * 1024;

/// `latest.json` / `latest-dev.json` 的线上结构（camelCase）。
#[derive(Debug, Deserialize)]
struct LatestJson {
    #[serde(default)]
    version: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    channel: String,
    #[serde(default, rename = "exeUrl")]
    exe_url: String,
    #[serde(default, rename = "pkgUrl")]
    pkg_url: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    size: u64,
    #[serde(default, rename = "releaseNotesUrl")]
    release_notes_url: String,
    #[serde(default, rename = "publishedAt")]
    published_at: String,
    #[serde(default, rename = "minUpgradableFrom")]
    min_upgradable_from: String,
    /// Linux：按架构给出的安装包（`latest-linux.json`）。另两个平台没有这一项。
    #[serde(default)]
    debs: std::collections::HashMap<String, DebJson>,
    /// Linux：按架构给出的 `.rpm`，结构同 `debs`。老元数据没有这一项。
    #[serde(default)]
    rpms: std::collections::HashMap<String, DebJson>,
    /// Windows：非 x64 架构的安装包（目前只有 `arm64`），结构同 `debs` 的一项。x64 包仍在顶层
    /// （`exeUrl` / `sha256` / `size`）。老元数据没有这一项。
    #[serde(default)]
    exes: std::collections::HashMap<String, DebJson>,
}

/// `debs` / `rpms` 里的一项：一个架构的安装包。
#[derive(Debug, Default, Deserialize)]
struct DebJson {
    #[serde(default)]
    url: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    size: u64,
}

/// 解析并校验更新元数据。
///
/// `expected` 为本机变体对应的通道，`artifact` 为本机平台对应的安装包类型 —— 后者作参数
/// 而非在函数里读 `cfg!`，是为了让这段纯逻辑在任一平台上都能把两种产物都测到。
pub fn parse_latest_json(
    text: &str,
    expected: Channel,
    artifact: Artifact,
) -> Result<ReleaseInfo, UpdateError> {
    parse_latest_json_for_arch(
        text,
        expected,
        artifact,
        win_arch::detect_native_arch(),
        win_arch::running_pkg_arch(),
    )
}

/// [`parse_latest_json`] 的纯函数形态：原生架构与包架构由调用方给，仅 `Artifact::Exe` 用到。
pub fn parse_latest_json_for_arch(
    text: &str,
    expected: Channel,
    artifact: Artifact,
    native: win_arch::NativeArch,
    pkg: win_arch::PkgArch,
) -> Result<ReleaseInfo, UpdateError> {
    let raw: LatestJson = serde_json::from_str(text)
        .map_err(|e| UpdateError::InvalidMetadata(format!("解析失败：{e}")))?;

    // 通道错配多半是 CDN 缓存串档（stable 用户拿到 dev 包）。宁可不升级也不能装错分支。
    if raw.channel != expected.as_str() {
        return Err(UpdateError::ChannelMismatch {
            expected: expected.as_str().to_string(),
            got: if raw.channel.is_empty() {
                "缺失".to_string()
            } else {
                raw.channel.clone()
            },
        });
    }

    if super::version::parse(&raw.version).is_none() {
        return Err(UpdateError::InvalidMetadata(format!(
            "版本号无法解析：{}",
            if raw.version.is_empty() {
                "缺失"
            } else {
                &raw.version
            }
        )));
    }

    // 按平台取各自的键。取不到（对端是另一平台的元数据，或字段拼错）会走同一条报错，
    // 且把键名带出来 —— 「缺 pkgUrl」比「下载地址无效」更能一眼看出是串档还是发布漏填。
    // Linux 的地址、sha256、大小都在 `debs.<架构>` / `rpms.<架构>` 里，顶层那两个字段不看。
    let missing = DebJson::default();
    let (url, raw_sha256, size) = match artifact {
        Artifact::Exe => match win_arch::pick_asset(native, pkg, raw.exes.contains_key("arm64")) {
            win_arch::AssetPick::X64 => (&raw.exe_url, &raw.sha256, raw.size),
            win_arch::AssetPick::Arm64 => {
                let d = raw.exes.get("arm64").unwrap_or(&missing);
                (&d.url, &d.sha256, d.size)
            }
            win_arch::AssetPick::NoneForArch => {
                return Err(UpdateError::NoPackageForArch("ARM64".to_string()));
            }
        },
        Artifact::Pkg => (&raw.pkg_url, &raw.sha256, raw.size),
        Artifact::Deb(arch) => {
            let d = raw.debs.get(arch).unwrap_or(&missing);
            (&d.url, &d.sha256, d.size)
        }
        Artifact::Rpm(arch) => {
            let d = raw.rpms.get(arch).unwrap_or(&missing);
            (&d.url, &d.sha256, d.size)
        }
    };
    if !super::scheme_ok(url) {
        return Err(UpdateError::InvalidMetadata(format!(
            "缺少有效的下载地址（字段 {}，须为 https://）",
            artifact.key()
        )));
    }

    let sha256 = raw_sha256.trim().to_ascii_lowercase();
    if !is_sha256_hex(&sha256) {
        return Err(UpdateError::InvalidMetadata(
            "缺少有效的 sha256 校验值".to_string(),
        ));
    }

    if size == 0 {
        return Err(UpdateError::InvalidMetadata("缺少安装包大小".to_string()));
    }

    // notes 地址允许缺失（拉不到就不显示），但给了就必须是 https。
    if !raw.release_notes_url.is_empty() && !super::scheme_ok(&raw.release_notes_url) {
        return Err(UpdateError::InvalidMetadata(
            "发布说明地址必须是 https://".to_string(),
        ));
    }

    let tag = if raw.tag.is_empty() {
        format!("v{}", raw.version)
    } else {
        raw.tag.clone()
    };

    Ok(ReleaseInfo {
        version: raw.version,
        tag,
        download_url: url.clone(),
        channel: raw.channel,
        sha256,
        size,
        release_notes_url: raw.release_notes_url,
        published_at: raw.published_at,
        min_upgradable_from: raw.min_upgradable_from,
    })
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 拉取指定通道的更新元数据。
///
/// 按 [`Channel::metadata_urls`] 的顺序逐个尝试，**第一个能解析出合法元数据的胜出**。
///
/// 判据是「解析成功」而非「请求成功」，这一点必须如此：文档站对不存在的路径返回
/// 200 加一坨首页 HTML 而不是 404，只看状态码会把那坨 HTML 当元数据交出去。同理，
/// 通道/平台串档（`ChannelMismatch`、缺 `pkgUrl`）也算这一源不可用而继续退 ——
/// 那种情况多半是某一边的 CDN 缓存串了档，另一源往往是好的。
pub fn fetch_release_info(channel: Channel) -> Result<ReleaseInfo, UpdateError> {
    let override_url = super::test_override_url();
    let override_slice;
    let urls: &[&str] = match &override_url {
        Some(u) => {
            tracing::warn!("使用测试更新源：{u}");
            override_slice = [u.as_str()];
            &override_slice
        }
        None => channel.metadata_urls(),
    };
    let mut last_err: Option<UpdateError> = None;

    for (idx, url) in urls.iter().enumerate() {
        match fetch_one(url, channel) {
            Ok(info) => {
                if idx > 0 {
                    tracing::info!("主更新源不可用，已回退到 {url}");
                }
                return Ok(info);
            }
            Err(e) => {
                tracing::warn!("更新源 {url} 不可用：{}", e.user_message());
                last_err = Some(e);
            }
        }
    }

    // 全部失败时报**最后一个**源的错。它是最后的退路，它的失败原因对用户最有参考
    // 价值；报主源的错会让人以为只是主源的问题，而实际上备用路径也已经断了。
    last_err.map_or_else(
        || Err(UpdateError::Network("没有可用的更新源".to_string())),
        Err,
    )
}

/// 从单个地址取回并解析元数据。
fn fetch_one(url: &str, channel: Channel) -> Result<ReleaseInfo, UpdateError> {
    let text =
        http_get_text(url, METADATA_TIMEOUT, MAX_METADATA_BYTES).map_err(UpdateError::Network)?;
    parse_latest_json(&text, channel, Artifact::current())
}

/// 拉取并清洗发布说明。**失败静默返回空串** —— 说明拉不到不该挡住升级。
pub fn fetch_release_notes(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    match http_get_text(url, NOTES_TIMEOUT, MAX_NOTES_BYTES) {
        Ok(text) => super::notes::clean(&text),
        Err(e) => {
            tracing::warn!("拉取发布说明失败，跳过：{e}");
            String::new()
        }
    }
}

/// 跨版本更新记录的地址。文档站构建时从 `releases.json` 产出，只在主站根下有，
/// dl 域名没有对应的重写规则，故不列备用源 —— 取不到就退回单版说明。
const CHANGELOG_URL: &str = "https://windinput.com/changelog.json";
const MAX_CHANGELOG_BYTES: usize = 1024 * 1024;

/// 拉取 `(local, remote]` 区间内各版本的更新记录。**任何失败都返回 `None`**，由调用方
/// 退回最新版单份说明。
///
/// 仅正式通道：dev 版不进文档站，没有这份数据。测试覆盖源生效时也跳过，免得单测去连公网。
pub fn fetch_changelog_span(channel: Channel, local_raw: &str, remote: &str) -> Option<String> {
    if channel != Channel::Stable || super::test_override_url().is_some() {
        return None;
    }
    let local = super::version::parse(local_raw)?;
    let remote = super::version::parse(remote)?;
    let text = match http_get_text(CHANGELOG_URL, NOTES_TIMEOUT, MAX_CHANGELOG_BYTES) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("拉取跨版本更新记录失败，退回单版说明：{e}");
            return None;
        }
    };
    super::changelog::compose(&super::changelog::parse(&text), &local, &remote)
}

/// 带超时与大小上限的 HTTPS GET。仅允许 https。
fn http_get_text(url: &str, timeout: Duration, max_bytes: usize) -> Result<String, String> {
    if !super::scheme_ok(url) {
        return Err("仅支持 https 地址".to_string());
    }
    let resp = ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(3)
        .build()
        .get(url)
        // CDN 缓存可能滞后于刚上传的元数据，显式绕开
        .set("Cache-Control", "no-cache")
        .call()
        .map_err(|e| format!("{e}"))?;

    let mut reader = resp.into_reader().take((max_bytes + 1) as u64);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读取响应失败：{e}"))?;
    if bytes.len() > max_bytes {
        return Err("响应内容超出大小上限".to_string());
    }
    String::from_utf8(bytes).map_err(|_| "响应不是有效 UTF-8 文本".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_json(channel: &str) -> String {
        format!(
            r#"{{
              "version": "0.107.0",
              "tag": "v0.107.0",
              "channel": "{channel}",
              "exeUrl": "https://dl.windinput.com/WindInput-0.107.0-Setup.exe",
              "sha256": "{}",
              "size": 48234496,
              "releaseNotesUrl": "https://dl.windinput.com/WindInput-0.107.0-Release.md",
              "publishedAt": "2026-07-19T10:00:00Z"
            }}"#,
            "a".repeat(64)
        )
    }

    #[test]
    fn parses_well_formed_metadata() {
        let info =
            parse_latest_json(&valid_json("stable"), Channel::Stable, Artifact::Exe).unwrap();
        assert_eq!(info.version, "0.107.0");
        assert_eq!(info.tag, "v0.107.0");
        assert_eq!(info.size, 48234496);
        assert_eq!(info.sha256.len(), 64);
        assert!(info.download_url.starts_with("https://"));
    }

    fn json_with_arm64() -> String {
        valid_json("stable").replace(
            r#""releaseNotesUrl""#,
            &format!(
                r#""exes": {{ "arm64": {{ "url": "https://dl.windinput.com/WindInput-Setup-0.107.0-arm64.exe", "sha256": "{}", "size": 777 }} }},
              "releaseNotesUrl""#,
                "c".repeat(64)
            ),
        )
    }

    fn parse_arch(
        json: &str,
        native: win_arch::NativeArch,
        pkg: win_arch::PkgArch,
    ) -> Result<ReleaseInfo, UpdateError> {
        parse_latest_json_for_arch(json, Channel::Stable, Artifact::Exe, native, pkg)
    }

    /// ARM64 机器上的 ARM64 包：取 exes.arm64 的地址 / 校验值 / 大小，而不是顶层 x64 字段。
    #[test]
    fn arm64_package_takes_arm64_asset() {
        let info = parse_arch(
            &json_with_arm64(),
            win_arch::NativeArch::Arm64,
            win_arch::PkgArch::Arm64,
        )
        .unwrap();
        assert!(info.download_url.ends_with("-arm64.exe"));
        assert_eq!(info.size, 777);
        assert_eq!(info.sha256, "c".repeat(64));
    }

    /// ARM64 包遇到没有 ARM64 资产的版本：报「无适用包」，绝不退到 x64 包。
    #[test]
    fn arm64_package_without_arm64_asset_is_not_a_failure() {
        let err = parse_arch(
            &valid_json("stable"),
            win_arch::NativeArch::Arm64,
            win_arch::PkgArch::Arm64,
        )
        .unwrap_err();
        assert!(matches!(err, UpdateError::NoPackageForArch(_)));
        assert!(!err.is_failure());
    }

    /// ARM64 机器上装着 x64 包（仿真进程）：有 ARM64 资产就迁到原生包，没有则 x64 行为不变。
    #[test]
    fn emulated_x64_on_arm64_machine_prefers_arm64_asset() {
        use win_arch::{NativeArch::Arm64, PkgArch::X64};
        let with = parse_arch(&json_with_arm64(), Arm64, X64).unwrap();
        assert!(with.download_url.ends_with("-arm64.exe"));
        let without = parse_arch(&valid_json("stable"), Arm64, X64).unwrap();
        assert!(without.download_url.ends_with("-Setup.exe"));
    }

    /// x64 机器上新旧清单都取顶层 x64 字段，exes 不影响（旧清单兼容）。
    #[test]
    fn x64_machine_ignores_exes() {
        use win_arch::{NativeArch::X64, PkgArch::X64 as PkgX64};
        for json in [valid_json("stable"), json_with_arm64()] {
            let info = parse_arch(&json, X64, PkgX64).unwrap();
            assert_eq!(info.size, 48234496);
            assert!(info.download_url.ends_with("-Setup.exe"));
        }
    }

    /// exes.arm64 缺 sha256 时照常拒绝：ARM64 资产与 x64 一样从严校验。
    #[test]
    fn arm64_asset_is_validated_like_any_other() {
        let bad = json_with_arm64().replace(&"c".repeat(64), "zz");
        assert!(parse_arch(&bad, win_arch::NativeArch::Arm64, win_arch::PkgArch::Arm64).is_err());
    }

    #[test]
    fn dev_metadata_parses_with_prerelease_version() {
        let json = r#"{
          "version": "0.107.0-dev.3",
          "channel": "dev",
          "exeUrl": "https://dl.windinput.com/WindInputDev-Setup-0.107.0-dev.3.exe",
          "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
          "size": 1,
          "releaseNotesUrl": ""
        }"#;
        let info = parse_latest_json(json, Channel::Dev, Artifact::Exe).unwrap();
        assert_eq!(info.version, "0.107.0-dev.3");
        // tag 缺失时按版本号补
        assert_eq!(info.tag, "v0.107.0-dev.3");
    }

    /// CDN 缓存串档：stable 用户拿到 dev 元数据，必须拒绝。
    #[test]
    fn rejects_channel_mismatch() {
        let err =
            parse_latest_json(&valid_json("dev"), Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(matches!(err, UpdateError::ChannelMismatch { .. }));
    }

    #[test]
    fn rejects_missing_channel_field() {
        let json = valid_json("stable").replace(r#""channel": "stable","#, "");
        let err = parse_latest_json(&json, Channel::Stable, Artifact::Exe).unwrap_err();
        match err {
            UpdateError::ChannelMismatch { got, .. } => assert_eq!(got, "缺失"),
            other => panic!("期望 ChannelMismatch，实际 {other:?}"),
        }
    }

    /// 这是旧 Go 版的实际风险路径：没有 sha256 就装。
    #[test]
    fn rejects_missing_sha256() {
        let json = valid_json("stable").replace(&"a".repeat(64), "");
        let err = parse_latest_json(&json, Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(matches!(err, UpdateError::InvalidMetadata(_)));
        assert!(err.user_message().contains("sha256"));
    }

    #[test]
    fn rejects_malformed_sha256() {
        for bad in ["zz", &"a".repeat(63), &"a".repeat(65), &"g".repeat(64)] {
            let json = valid_json("stable").replace(&"a".repeat(64), bad);
            assert!(
                parse_latest_json(&json, Channel::Stable, Artifact::Exe).is_err(),
                "应拒绝非法 sha256: {bad}"
            );
        }
    }

    #[test]
    fn accepts_uppercase_sha256_and_normalizes() {
        let json = valid_json("stable").replace(&"a".repeat(64), &"A".repeat(64));
        let info = parse_latest_json(&json, Channel::Stable, Artifact::Exe).unwrap();
        assert_eq!(info.sha256, "a".repeat(64), "sha256 应归一化为小写");
    }

    #[test]
    fn rejects_zero_size() {
        let json = valid_json("stable").replace("48234496", "0");
        let err = parse_latest_json(&json, Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(err.user_message().contains("大小"));
    }

    #[test]
    fn rejects_non_https_download_url() {
        let json = valid_json("stable").replace(
            "https://dl.windinput.com/WindInput",
            "http://dl.windinput.com/WindInput",
        );
        let err = parse_latest_json(&json, Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(err.user_message().contains("https"));
    }

    #[test]
    fn rejects_unparsable_version() {
        let json =
            valid_json("stable").replace(r#""version": "0.107.0""#, r#""version": "不是版本""#);
        let err = parse_latest_json(&json, Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(err.user_message().contains("版本号"));
    }

    #[test]
    fn rejects_corrupt_json() {
        let err = parse_latest_json("{ 这不是 json", Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(matches!(err, UpdateError::InvalidMetadata(_)));
    }

    /// 契约守护：这段 JSON 是 `WindInput/scripts/dev.ps1` 的 `New-UpdateManifest`
    /// 实际产出的原文（2026-07-19 用 WindInputDev-Setup-0.104.0.exe 实测复制而来）。
    ///
    /// 打包脚本改字段名、改大小写、把 size 写成字符串、给 JSON 加 BOM —— 任一情况
    /// 都会让这个测试红掉，而不是等到用户点「检查更新」才发现升级链路是断的。
    #[test]
    fn parses_real_manifest_produced_by_pack_script() {
        let real = r#"{
  "version": "0.104.0",
  "tag": "v0.104.0",
  "channel": "dev",
  "exeUrl": "https://dl.windinput.com/WindInputDev-Setup-0.104.0.exe",
  "sha256": "d90233c00ca35673d27299be62ce791dbc9b81c76180862891276b0211392382",
  "size": 22659156,
  "releaseNotesUrl": "https://dl.windinput.com/WindInputDev-0.104.0-Release.md",
  "publishedAt": "2026-07-19T12:32:25Z"
}"#;
        let info = parse_latest_json(real, Channel::Dev, Artifact::Exe)
            .expect("打包脚本的产物必须能被解析");
        assert_eq!(info.version, "0.104.0");
        assert_eq!(info.tag, "v0.104.0");
        assert_eq!(info.size, 22_659_156);
        assert_eq!(
            info.sha256,
            "d90233c00ca35673d27299be62ce791dbc9b81c76180862891276b0211392382"
        );
        assert!(
            info.download_url
                .ends_with("WindInputDev-Setup-0.104.0.exe")
        );

        // 同一份 dev 元数据喂给正式版客户端必须被拒
        assert!(matches!(
            parse_latest_json(real, Channel::Stable, Artifact::Exe),
            Err(UpdateError::ChannelMismatch { .. })
        ));
    }

    /// macOS 的 `latest-mac.json`：结构与 Windows 相同，只是安装包字段换成 `pkgUrl`。
    #[test]
    fn parses_macos_metadata_with_pkg_url() {
        let mac = format!(
            r#"{{
              "version": "0.116.0",
              "tag": "v0.116.0",
              "channel": "stable",
              "pkgUrl": "https://dl.windinput.com/WindInput-0.116.0-macOS.pkg",
              "sha256": "{}",
              "size": 20971520,
              "releaseNotesUrl": "https://dl.windinput.com/WindInput-0.116.0-Release.md",
              "publishedAt": "2026-08-12T10:00:00Z"
            }}"#,
            "c".repeat(64)
        );
        let info = parse_latest_json(&mac, Channel::Stable, Artifact::Pkg).unwrap();
        assert_eq!(info.version, "0.116.0");
        assert!(info.download_url.ends_with("-macOS.pkg"));
    }

    /// 两平台各用各的键，全部理由就在这两条断言上。
    ///
    /// 若共用一个键名，下面两种串档（mac 客户端读到 Windows 元数据、反之）都会**静默通过**，
    /// 用户最后下到一个装不上的文件；用各自的键，串档在解析阶段就被挡住，且报错直接点名
    /// 缺的是哪个字段。这是 `channel` 字段防「通道串档」的同一手法，换到平台维度。
    #[test]
    fn cross_platform_metadata_is_rejected() {
        let win = valid_json("stable"); // 只有 exeUrl
        let err = parse_latest_json(&win, Channel::Stable, Artifact::Pkg).unwrap_err();
        assert!(
            err.user_message().contains("pkgUrl"),
            "mac 客户端读到 Windows 元数据应点名缺 pkgUrl，实际：{}",
            err.user_message()
        );

        let mac = win.replace("exeUrl", "pkgUrl");
        let err = parse_latest_json(&mac, Channel::Stable, Artifact::Exe).unwrap_err();
        assert!(
            err.user_message().contains("exeUrl"),
            "Windows 客户端读到 mac 元数据应点名缺 exeUrl，实际：{}",
            err.user_message()
        );
    }

    /// Linux 的 `latest-linux.json`：按架构取 `debs.<arch>`，结构与主仓 / 文档站产出的一致。
    #[test]
    fn parses_linux_metadata_per_arch() {
        let linux = format!(
            r#"{{
              "version": "0.125.0", "tag": "v0.125.0", "channel": "stable",
              "debs": {{
                "amd64": {{ "url": "https://dl.windinput.com/WindInput-0.125.0-linux-amd64.deb",
                           "sha256": "{a}", "size": 23000000 }},
                "arm64": {{ "url": "https://dl.windinput.com/WindInput-0.125.0-linux-arm64.deb",
                           "sha256": "{b}", "size": 22000000 }}
              }},
              "releaseNotesUrl": "https://dl.windinput.com/WindInput-0.125.0-Release.md",
              "publishedAt": "2026-10-10T00:00:00Z"
            }}"#,
            a = "a".repeat(64),
            b = "b".repeat(64)
        );
        let amd = parse_latest_json(&linux, Channel::Stable, Artifact::Deb("amd64")).unwrap();
        assert!(amd.download_url.ends_with("-linux-amd64.deb"));
        assert_eq!(amd.sha256, "a".repeat(64));
        assert_eq!(amd.size, 23_000_000);
        let arm = parse_latest_json(&linux, Channel::Stable, Artifact::Deb("arm64")).unwrap();
        assert!(arm.download_url.ends_with("-linux-arm64.deb"));
        assert_eq!(arm.size, 22_000_000);
    }

    /// Linux 客户端读到 Windows 元数据（只有顶层 exeUrl / sha256 / size）必须被拒，且点名
    /// 缺的是哪个架构的键；缺本机架构那一项同理。
    #[test]
    fn linux_rejects_foreign_or_partial_metadata() {
        let win = valid_json("stable");
        let err = parse_latest_json(&win, Channel::Stable, Artifact::Deb("amd64")).unwrap_err();
        assert!(
            err.user_message().contains("debs.amd64"),
            "{}",
            err.user_message()
        );

        let only_amd = format!(
            r#"{{ "version": "0.125.0", "channel": "stable",
                 "debs": {{ "amd64": {{ "url": "https://x/a.deb", "sha256": "{}", "size": 1 }} }} }}"#,
            "a".repeat(64)
        );
        let err =
            parse_latest_json(&only_amd, Channel::Stable, Artifact::Deb("arm64")).unwrap_err();
        assert!(
            err.user_message().contains("debs.arm64"),
            "{}",
            err.user_message()
        );
    }

    /// `rpms.<arch>` 与 `debs` 并存时各取各的；老元数据没有 `rpms` 时 deb 照常、rpm 点名报缺。
    #[test]
    fn parses_rpm_metadata_and_tolerates_missing_rpms() {
        let with_rpms = format!(
            r#"{{
              "version": "0.133.0", "tag": "v0.133.0", "channel": "stable",
              "debs": {{ "amd64": {{ "url": "https://dl.windinput.com/a.deb", "sha256": "{a}", "size": 10 }} }},
              "rpms": {{
                "x86_64": {{ "url": "https://dl.windinput.com/WindInput-0.133.0-linux-x86_64.rpm",
                            "sha256": "{b}", "size": 20 }},
                "aarch64": {{ "url": "https://dl.windinput.com/WindInput-0.133.0-linux-aarch64.rpm",
                             "sha256": "{b}", "size": 30 }}
              }}
            }}"#,
            a = "a".repeat(64),
            b = "b".repeat(64)
        );
        let x = parse_latest_json(&with_rpms, Channel::Stable, Artifact::Rpm("x86_64")).unwrap();
        assert!(x.download_url.ends_with("-linux-x86_64.rpm"));
        assert_eq!(x.size, 20);
        let a = parse_latest_json(&with_rpms, Channel::Stable, Artifact::Rpm("aarch64")).unwrap();
        assert_eq!(a.size, 30);
        // deb 不受 rpms 影响
        let d = parse_latest_json(&with_rpms, Channel::Stable, Artifact::Deb("amd64")).unwrap();
        assert_eq!(d.size, 10);

        let old = format!(
            r#"{{ "version": "0.132.0", "channel": "stable",
                 "debs": {{ "amd64": {{ "url": "https://x/a.deb", "sha256": "{}", "size": 1 }} }} }}"#,
            "a".repeat(64)
        );
        assert!(parse_latest_json(&old, Channel::Stable, Artifact::Deb("amd64")).is_ok());
        let err = parse_latest_json(&old, Channel::Stable, Artifact::Rpm("x86_64")).unwrap_err();
        assert!(
            err.user_message().contains("rpms.x86_64"),
            "{}",
            err.user_message()
        );
    }

    /// 该元数据在正式版客户端上应触发升级判定（本地版本更旧时）。
    #[test]
    fn real_manifest_drives_upgrade_decision() {
        let real = r#"{
  "version": "0.104.0", "tag": "v0.104.0", "channel": "dev",
  "exeUrl": "https://dl.windinput.com/WindInputDev-Setup-0.104.0.exe",
  "sha256": "d90233c00ca35673d27299be62ce791dbc9b81c76180862891276b0211392382",
  "size": 22659156, "releaseNotesUrl": "", "publishedAt": "2026-07-19T12:32:25Z"
}"#;
        let info = parse_latest_json(real, Channel::Dev, Artifact::Exe).unwrap();
        let remote = super::super::version::parse(&info.version).unwrap();
        assert!(matches!(
            super::super::version::verdict("v0.103.0", &remote),
            super::super::version::Verdict::Upgrade { .. }
        ));
    }

    #[test]
    fn empty_notes_url_skips_fetch_without_network() {
        assert_eq!(fetch_release_notes(""), "");
    }

    #[test]
    fn http_get_rejects_non_https_before_request() {
        let err = http_get_text("http://example.com/a.json", METADATA_TIMEOUT, 1024).unwrap_err();
        assert!(err.contains("https"));
    }
}
