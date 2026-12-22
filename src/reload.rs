//! 整份重载：后台重取全部数据，回 UI 线程由 [`AppState::on_reloaded`] 换上。
//!
//! 还原备份、重置、导入、同步落地都可能一次动到配置、方案、主题、词库，逐项刷新总会漏，故一律整份重取。
//! 重取期间又来请求时只记下、取完再取一次，不拿半新的数据换上去。
//!
//! [`AppState::on_reloaded`]: crate::state::AppState::on_reloaded

use std::cell::{Cell, RefCell};
use windui::prelude::Sender;

use crate::state::LoadedState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReloadReq {
    /// 丢弃未保存的修改（还原、重置、点了「重新加载」）；否则把它们接着盖在新数据上。
    pub discard: bool,
    /// 数据本身换过：词库窗、统计也要重取。
    pub data: bool,
    /// 用户点的「重新加载」：要给回执。
    pub manual: bool,
    /// 在本窗里做的操作：已有自己的提示，不再说「已在别处更改」。
    pub local: bool,
}

impl ReloadReq {
    /// 命令行、同步、其他窗口改的。
    pub const EXTERNAL: Self = Self {
        discard: false,
        data: false,
        manual: false,
        local: false,
    };
    /// 本窗导入了方案包、配置片段。
    pub const IMPORTED: Self = Self {
        data: true,
        local: true,
        ..Self::EXTERNAL
    };
    /// 本窗做了还原、重置。
    pub const REPLACED: Self = Self {
        discard: true,
        ..Self::IMPORTED
    };
    pub const MANUAL: Self = Self {
        manual: true,
        ..Self::REPLACED
    };

    fn merge(self, o: Self) -> Self {
        Self {
            discard: self.discard || o.discard,
            data: self.data || o.data,
            manual: self.manual || o.manual,
            local: self.local || o.local,
        }
    }
}

type Msg = (ReloadReq, LoadedState);

#[derive(Default)]
pub struct Reloader {
    tx: RefCell<Option<Sender<Msg>>>,
    running: Cell<bool>,
    queued: Cell<Option<ReloadReq>>,
}

impl Reloader {
    pub fn set_tx(&self, tx: Sender<Msg>) {
        *self.tx.borrow_mut() = Some(tx);
    }

    pub fn request(&self, req: ReloadReq) {
        if self.running.get() {
            let q = self.queued.get();
            self.queued.set(Some(q.map_or(req, |q| q.merge(req))));
            return;
        }
        let Some(tx) = self.tx.borrow().clone() else {
            // 通道没接上（测试）：留着供断言
            self.queued.set(Some(req));
            return;
        };
        self.running.set(true);
        std::thread::spawn(move || {
            let _ = tx.send((req, LoadedState::fetch()));
        });
    }

    /// 一次重取到了：期间没有新请求才可以用，否则合并着再取一次，返回 `false`。
    pub fn arrived(&self, req: ReloadReq) -> bool {
        self.running.set(false);
        match self.queued.take() {
            Some(q) => {
                self.request(q.merge(req));
                false
            }
            None => true,
        }
    }

    #[cfg(test)]
    pub fn take_queued(&self) -> Option<ReloadReq> {
        self.queued.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 重取期间的请求不丢：取完合并着再取一次，要求取最强的那份。
    #[test]
    fn requests_during_fetch_are_merged_and_rerun() {
        let r = Reloader::default();
        r.running.set(true);
        r.request(ReloadReq::EXTERNAL);
        r.request(ReloadReq::REPLACED);
        assert!(!r.arrived(ReloadReq::EXTERNAL), "旧数据不能用");
        assert_eq!(r.take_queued(), Some(ReloadReq::REPLACED));
        assert!(r.arrived(ReloadReq::EXTERNAL));
    }
}
