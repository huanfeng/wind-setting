//! 市场通用词库：协议安装（`windinput://import/dict`）后的确认、同 id 的更新，以及信息卡的
//! 「检查更新」。下载与元信息请求见 [`crate::dict_url_import`]，走后台网络任务、不卡界面。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{Value, json};

use super::state::{DOMAIN_UNIVERSAL, DictManagerState, PendingAction};
use super::universal::UDictInfo;
use super::universal_import::{
    ImportMode, PendingImport, count_entry_lines, effective_names, header_value, large_hint,
};
use crate::dict_url_import::{
    download_dict, download_url, fetch_latest_version, has_update, meta_url,
};
use crate::net_task::NetTasks;

/// 一个市场词库包：协议参数或检查更新得来。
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

/// 市场包能不能装：文件头的 `kind` 不是 `universal` 或一条都没有就不装。返回条数预估。
pub(crate) fn check_market_content(content: &str) -> Result<usize, String> {
    if let Some(k) = header_value(content, "kind").filter(|k| k != "universal") {
        return Err(format!("这不是通用词库（kind: {k}），没有安装"));
    }
    match count_entry_lines(content) {
        0 => Err("词库里没有词条，没有安装".to_string()),
        n => Ok(n),
    }
}

pub(crate) fn origin_json(pkg: &MarketPkg) -> Value {
    json!({ "kind": "market", "marketId": pkg.id, "version": pkg.version, "url": pkg.url })
}

/// 新装：`universal.import` 的参数。
pub(crate) fn install_params(pkg: &MarketPkg, name: &str, content: &str, enable: bool) -> Value {
    json!({
        "id": pkg.id, "name": name, "content": content, "format": "universal",
        "enable": enable, "origin": origin_json(pkg),
    })
}

/// 更新：`universal.update` 的参数。
pub(crate) fn update_params(dict_id: &str, pkg: &MarketPkg, content: &str) -> Value {
    json!({ "id": dict_id, "content": content, "origin": origin_json(pkg) })
}

/// 已装的库里由这个市场条目装来的那个（只认市场来源）。
pub(crate) fn installed_of<'a>(list: &'a [UDictInfo], market_id: &str) -> Option<&'a UDictInfo> {
    list.iter()
        .find(|d| d.market().is_some_and(|o| o.market_id == market_id))
}

/// id 撞上的非市场来源库（本地导入的），装进来会覆盖它。
pub(crate) fn local_conflict<'a>(list: &'a [UDictInfo], id: &str) -> Option<&'a UDictInfo> {
    list.iter().find(|d| d.id == id && d.market().is_none())
}

/// 检查更新的进度（按库 id 记）。
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateView {
    Checking,
    Latest,
    Available(String),
    Downloading(String),
}

/// 市场相关的状态。
#[derive(Clone, Default)]
pub struct MarketState {
    pub(super) updates: Rc<RefCell<HashMap<String, UpdateView>>>,
    net: Rc<RefCell<Option<Rc<NetTasks>>>>,
    /// 等「覆盖修改」确认的更新：(库 id, 包, 正文)。
    pending_update: Rc<RefCell<Option<(String, MarketPkg, String)>>>,
}

impl DictManagerState {
    /// 注入后台网络任务（`AppState` 构造时调一次）。
    pub(crate) fn set_universal_net(&self, net: Rc<NetTasks>) {
        self.set_pgroup_net(net.clone());
        *self.uni.market.net.borrow_mut() = Some(net);
    }

    pub(crate) fn universal_update_view(&self, id: &str) -> Option<UpdateView> {
        self.uni.market.updates.borrow().get(id).cloned()
    }

    fn set_update_view(&self, id: &str, v: Option<UpdateView>) {
        {
            let mut m = self.uni.market.updates.borrow_mut();
            match v {
                Some(v) => m.insert(id.to_string(), v),
                None => m.remove(id),
            };
        }
        self.bump_uni_card();
        self.bump_nav_epoch();
    }

    /// 协议下载完成：切到通用词库域，校验后弹确认框（同 id 已装则是更新）。
    pub(crate) fn open_market_install(&self, pkg: MarketPkg, content: String) {
        if pkg.id.trim().is_empty() {
            self.notify_err("链接缺少词库 id，没有安装");
            return;
        }
        let lines = match check_market_content(&content) {
            Ok(n) => n,
            Err(e) => {
                self.notify_err(&e);
                return;
            }
        };
        self.navigate_to(DOMAIN_UNIVERSAL, None);
        self.reload();
        if let Some(l) = local_conflict(&self.uni.list.get(), &pkg.id) {
            self.notify_err(&format!(
                "已有同名的本地词库「{}」，请先改名或删除",
                l.label
            ));
            return;
        }
        let d = &self.uni.import;
        let mut warn: Vec<&str> = Vec::new();
        let ver = |v: &str| {
            if v.is_empty() {
                "未知".to_string()
            } else {
                format!("v{v}")
            }
        };
        match installed_of(&self.uni.list.get(), &pkg.id).cloned() {
            Some(old) => {
                let from = old.market().map(|o| o.version.clone()).unwrap_or_default();
                d.title.set("更新通用词库".into());
                d.ok_label.set("更新".into());
                d.info.set(format!(
                    "{}：来源 市场 · {}\n版本：{} → {}\n条数：约 {lines} 条",
                    old.label,
                    pkg.id,
                    ver(&from),
                    ver(&pkg.version)
                ));
                if old.modified {
                    warn.push("本地改过这个词库，更新会覆盖你的修改。");
                }
                d.updating.set(true);
                *d.pending.borrow_mut() = Some(PendingImport {
                    content,
                    mode: ImportMode::Update(old.id.clone(), pkg),
                });
            }
            None => {
                let name = header_value(&content, "name")
                    .filter(|n| !n.is_empty())
                    .or_else(|| Some(pkg.name.clone()).filter(|n| !n.is_empty()))
                    .unwrap_or_else(|| pkg.id.clone());
                d.title.set("安装通用词库".into());
                d.ok_label.set("安装".into());
                d.enable_label.set("安装后启用".into());
                d.info.set(format!(
                    "来源：市场 · {} · {}\n条数：约 {lines} 条\n将生效的方案：{}",
                    pkg.id,
                    ver(&pkg.version),
                    effective_names(&self.schemas.borrow())
                ));
                d.updating.set(false);
                d.enable.set(true);
                d.name.set(name);
                *d.pending.borrow_mut() = Some(PendingImport {
                    content,
                    mode: ImportMode::Install(pkg),
                });
            }
        }
        if let Some(h) = large_hint(lines) {
            warn.push(h);
        }
        d.warn.set(warn.join("\n"));
        self.on_universal_import_name_changed();
        d.visible.set(true);
    }

    /// 写入更新。返回是否成功。
    pub(crate) fn run_market_update(&self, dict_id: &str, pkg: &MarketPkg, content: &str) -> bool {
        let label = self.universal_label(dict_id);
        match crate::rpc::call_core("universal.update", &update_params(dict_id, pkg, content)) {
            Ok(v) => {
                let n = v.get("entries").and_then(Value::as_u64).unwrap_or(0);
                self.set_update_view(dict_id, None);
                self.uni.current.set(Some(dict_id.to_string()));
                self.reload();
                self.notify_ok(&format!("已更新「{label}」到 v{}，{n} 条", pkg.version));
                true
            }
            Err(e) => {
                self.notify_err(&format!("更新失败：{e}"));
                false
            }
        }
    }

    /// 信息卡「检查更新」：后台取元信息比对版本。
    pub fn check_universal_update(&self, id: &str) {
        let Some(o) = self
            .uni
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .and_then(|d| d.market().cloned())
        else {
            return;
        };
        let meta = match meta_url(&o.url, &o.market_id) {
            Ok(u) => u,
            Err(e) => {
                self.notify_err(&format!("检查更新失败：{e}"));
                return;
            }
        };
        let Some(net) = self.uni.market.net.borrow().clone() else {
            self.notify_err("检查更新失败：网络任务不可用");
            return;
        };
        self.set_update_view(id, Some(UpdateView::Checking));
        let (m, id2) = (self.clone(), id.to_string());
        net.spawn(
            move |cancel| fetch_latest_version(&meta, cancel),
            move |r| m.on_update_checked(&id2, r.unwrap_or_else(|| Err("检查线程异常中断".into()))),
        );
    }

    /// 元信息回来：版本不同才提示有新版本。
    pub(crate) fn on_update_checked(&self, id: &str, res: Result<String, String>) {
        let Some(d) = self.uni.list.get().into_iter().find(|d| d.id == id) else {
            self.set_update_view(id, None);
            return;
        };
        let installed = d.market().map(|o| o.version.clone()).unwrap_or_default();
        match res {
            Ok(v) if has_update(&installed, &v) => {
                self.notify_info(&format!("「{}」有新版本 v{v}", d.label));
                self.set_update_view(id, Some(UpdateView::Available(v)));
            }
            Ok(_) => {
                self.notify_ok(&format!("「{}」已是最新版本", d.label));
                self.set_update_view(id, Some(UpdateView::Latest));
            }
            Err(e) => {
                self.notify_err(&format!("检查更新失败：{e}"));
                self.set_update_view(id, None);
            }
        }
    }

    /// 「更新」：后台下载新版本。
    pub fn download_universal_update(&self, id: &str) {
        let Some(UpdateView::Available(version)) = self.universal_update_view(id) else {
            return;
        };
        let Some(o) = self
            .uni
            .list
            .get()
            .into_iter()
            .find(|d| d.id == id)
            .and_then(|d| d.market().cloned())
        else {
            return;
        };
        let url = match download_url(&o.url, &o.market_id) {
            Ok(u) => u,
            Err(e) => {
                self.notify_err(&format!("下载更新失败：{e}"));
                return;
            }
        };
        let Some(net) = self.uni.market.net.borrow().clone() else {
            self.notify_err("下载更新失败：网络任务不可用");
            return;
        };
        self.set_update_view(id, Some(UpdateView::Downloading(version.clone())));
        let pkg = MarketPkg {
            id: o.market_id.clone(),
            version,
            url: url.clone(),
            name: String::new(),
        };
        let (m, id2) = (self.clone(), id.to_string());
        net.spawn(
            move |cancel| download_dict(&url, cancel),
            move |r| {
                m.on_update_downloaded(
                    &id2,
                    pkg,
                    r.unwrap_or_else(|| Err("下载线程异常中断".into())),
                )
            },
        );
    }

    /// 新版本下载完：本地改过先确认会覆盖，否则直接更新。
    pub(crate) fn on_update_downloaded(
        &self,
        id: &str,
        pkg: MarketPkg,
        res: Result<String, String>,
    ) {
        let content = match res.and_then(|c| check_market_content(&c).map(|_| c)) {
            Ok(c) => c,
            Err(e) => {
                self.notify_err(&format!("下载更新失败：{e}"));
                self.set_update_view(id, Some(UpdateView::Available(pkg.version)));
                return;
            }
        };
        let Some(d) = self.uni.list.get().into_iter().find(|d| d.id == id) else {
            self.set_update_view(id, None);
            return;
        };
        if d.modified {
            self.confirm_msg.set(format!(
                "「{}」本地改过，更新到 v{} 会覆盖你的修改。确定更新？",
                d.label, pkg.version
            ));
            self.set_update_view(id, Some(UpdateView::Available(pkg.version.clone())));
            *self.uni.market.pending_update.borrow_mut() = Some((id.to_string(), pkg, content));
            *self.pending.borrow_mut() = Some(PendingAction::UniversalUpdate);
            self.confirm_visible.set(true);
            return;
        }
        if !self.run_market_update(id, &pkg, &content) {
            self.set_update_view(id, Some(UpdateView::Available(pkg.version)));
        }
    }

    /// 覆盖确认通过。
    pub(crate) fn confirm_universal_update(&self) {
        let Some((id, pkg, content)) = self.uni.market.pending_update.borrow_mut().take() else {
            return;
        };
        self.run_market_update(&id, &pkg, &content);
    }
}

#[cfg(test)]
#[path = "universal_market_tests.rs"]
mod tests;
