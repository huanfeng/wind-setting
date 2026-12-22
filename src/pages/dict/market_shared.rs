//! 市场来源与更新进度的共用件：词库窗里「从市场装来的东西」（目前是短语组）的来源记录、
//! 协议包、检查更新状态，以及生效方案勾选的换算。

use serde_json::{Value, json};

/// 一个市场装来的东西的来源（core 侧 `origin`）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UOrigin {
    pub kind: String,
    pub market_id: String,
    pub version: String,
    pub sha256: String,
    /// 安装时的下载地址（检查更新据此找市场主机）。
    pub url: String,
}

impl UOrigin {
    pub fn is_market(&self) -> bool {
        self.kind == "market"
    }
}

/// 一个市场包：协议参数或检查更新得来。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarketPkg {
    /// 市场条目 id（新装时也是本地 id）。
    pub id: String,
    pub version: String,
    /// 下载地址。
    pub url: String,
    /// 协议里的名称提示。
    pub name: String,
}

pub(crate) fn origin_json(pkg: &MarketPkg) -> Value {
    json!({ "kind": "market", "marketId": pkg.id, "version": pkg.version, "url": pkg.url })
}

/// 检查更新的进度（按 id 记）。
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateView {
    Checking,
    Latest,
    Available(String),
    Downloading(String),
}

/// 勾选 / 取消一个方案后的 `offSchemas`：取消勾选写进去，勾上则移出。
pub(crate) fn off_after_toggle(off: &[String], id: &str, on: bool) -> Vec<String> {
    let mut v: Vec<String> = off.iter().filter(|s| *s != id).cloned().collect();
    if !on {
        v.push(id.to_string());
    }
    v
}
