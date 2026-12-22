//! 市场通用词库的下载与检查更新：与方案包同一套官方域逐跳校验（[`crate::schema_url_import`]），
//! 正文读进内存（词库要整段经 RPC 交给 core，受 16 MB 帧上限约束）。
//!
//! 市场接口：元信息 `GET /api/v1/packages/<id>`（JSON，含 `version`），下载
//! `GET /api/v1/packages/<id>/download.wpkg`（dict 包体就是 UTF-8 的通用词库文本）。
//! 主机取安装时下载地址的主机，所以只认官方域。

use std::sync::atomic::AtomicBool;

use crate::net_task::{ReadError, read_limited};
use crate::schema_url_import::{download_agent, fetch_official, http_fetch, parse_official_https};

/// 报错文案里的主语。
pub(crate) const LABEL: &str = "词库";
/// 词库正文上限：整段经 RPC 交给 core，留出信封余量。
const DICT_MAX: usize = 15 * 1024 * 1024;
/// 元信息上限。
const META_MAX: usize = 1024 * 1024;

/// 由下载地址的主机拼出 `/api/v1/packages/<id>` 下的地址（`tail` 为空即元信息地址）。
fn package_url(download_url: &str, market_id: &str, tail: &[&str]) -> Result<String, String> {
    if market_id.trim().is_empty() {
        return Err("缺少市场条目 id".to_string());
    }
    let mut u = parse_official_https(download_url).map_err(|e| format!("{LABEL}{e}"))?;
    u.set_query(None);
    u.set_fragment(None);
    u.path_segments_mut()
        .map_err(|_| "下载地址无效".to_string())?
        .clear()
        .extend(["api", "v1", "packages", market_id.trim()])
        .extend(tail);
    Ok(u.to_string())
}

/// 元信息地址：`https://<主机>/api/v1/packages/<id>`。
pub(crate) fn meta_url(download_url: &str, market_id: &str) -> Result<String, String> {
    package_url(download_url, market_id, &[])
}

/// 下载地址：`https://<主机>/api/v1/packages/<id>/download.wpkg`。
pub(crate) fn download_url(download_url: &str, market_id: &str) -> Result<String, String> {
    package_url(download_url, market_id, &["download.wpkg"])
}

/// 元信息里的 `version`。
pub(crate) fn parse_meta_version(text: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("市场返回的信息无法解析：{e}"))?;
    v.get("version")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "市场返回的信息里没有版本号".to_string())
}

/// 市场版本与已装版本不同才算有更新（版本号不比大小，只比是否相同）。
pub(crate) fn has_update(installed: &str, latest: &str) -> bool {
    let latest = latest.trim();
    !latest.is_empty() && latest != installed.trim()
}

/// 正文按上限读成 UTF-8 文本。
fn read_text(body: impl std::io::Read, max: usize, cancel: &AtomicBool) -> Result<String, String> {
    let bytes = read_limited(body, max, cancel).map_err(|e| match e {
        ReadError::TooLarge => format!("{LABEL}超过 {} MB 限制", max / 1024 / 1024),
        ReadError::Cancelled => "已取消下载".to_string(),
        ReadError::Io(m) | ReadError::Write(m) => format!("读取{LABEL}失败：{m}"),
    })?;
    String::from_utf8(bytes).map_err(|_| format!("{LABEL}不是 UTF-8 文本"))
}

/// 校验官方域（每一跳）并下载为文本。**阻塞**，只在工作线程里调。
fn fetch_text(url: &str, max: usize, cancel: &AtomicBool) -> Result<String, String> {
    let agent = download_agent();
    let body = fetch_official(url, LABEL, |u| http_fetch(&agent, u, LABEL))?;
    read_text(body, max, cancel)
}

/// 下载词库正文。
pub fn download_dict(url: &str, cancel: &AtomicBool) -> Result<String, String> {
    fetch_text(url, DICT_MAX, cancel)
}

/// 取市场上的最新版本号。
pub fn fetch_latest_version(meta_url: &str, cancel: &AtomicBool) -> Result<String, String> {
    parse_meta_version(&fetch_text(meta_url, META_MAX, cancel)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DL: &str = "https://market.windinput.com/api/v1/packages/chengyu/download.wpkg?t=1#x";

    #[test]
    fn meta_and_download_urls_keep_the_host() {
        assert_eq!(
            meta_url(DL, "chengyu").unwrap(),
            "https://market.windinput.com/api/v1/packages/chengyu"
        );
        assert_eq!(
            download_url("https://windinput.com/x/y", "成语 2").unwrap(),
            "https://windinput.com/api/v1/packages/%E6%88%90%E8%AF%AD%202/download.wpkg",
            "id 按路径段转义"
        );
        assert_eq!(
            meta_url(DL, "a/b").unwrap(),
            "https://market.windinput.com/api/v1/packages/a%2Fb",
            "id 里的斜杠不拆段"
        );
    }

    #[test]
    fn foreign_or_missing_hosts_are_refused() {
        assert_eq!(
            meta_url("https://evil.com/api/v1/packages/x", "x").unwrap_err(),
            "词库链接必须来自 windinput.com 官方域名"
        );
        assert_eq!(
            meta_url("http://market.windinput.com/x", "x").unwrap_err(),
            "词库链接必须是 https://"
        );
        assert_eq!(meta_url("", "x").unwrap_err(), "词库链接必须是 https://");
        assert_eq!(meta_url(DL, " ").unwrap_err(), "缺少市场条目 id");
    }

    #[test]
    fn meta_version_is_read() {
        assert_eq!(
            parse_meta_version(r#"{"id":"x","kind":"dict","version":" 2.0 "}"#).unwrap(),
            "2.0"
        );
        assert!(parse_meta_version(r#"{"id":"x"}"#).is_err());
        assert!(parse_meta_version("<html>").is_err());
    }

    #[test]
    fn only_a_different_version_is_an_update() {
        assert!(has_update("1.0", "1.1"));
        assert!(has_update("1.1", "1.0"), "不比大小，回退也提示");
        assert!(!has_update("1.0", " 1.0 "));
        assert!(!has_update("1.0", ""));
        assert!(has_update("", "1.0"));
    }

    #[test]
    fn text_body_is_limited_and_utf8() {
        let no = AtomicBool::new(false);
        assert_eq!(read_text("词\n".as_bytes(), 100, &no).unwrap(), "词\n");
        let big = vec![b'a'; 3 * 1024 * 1024];
        assert_eq!(
            read_text(&big[..], 2 * 1024 * 1024, &no).unwrap_err(),
            "词库超过 2 MB 限制"
        );
        assert_eq!(
            read_text(&[0xffu8, 0xfe][..], 100, &no).unwrap_err(),
            "词库不是 UTF-8 文本"
        );
    }
}
