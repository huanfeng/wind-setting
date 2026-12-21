//! 当前词条的符号列表历史。排序、移出或一次批量加入各占一步，文本框使用原生撤销。
use std::collections::VecDeque;
use windui::prelude::{Signal, signal};

const HISTORY_LIMIT: usize = 32;
type Snapshots = VecDeque<Vec<String>>;

#[derive(Clone, Copy)]
pub(super) struct SymbolHistory {
    undo: Signal<Snapshots>,
    redo: Signal<Snapshots>,
}

impl SymbolHistory {
    pub(super) fn new() -> Self {
        Self {
            undo: signal(Snapshots::new()),
            redo: signal(Snapshots::new()),
        }
    }

    pub(super) fn reset(self) {
        self.undo.set(Snapshots::new());
        self.redo.set(Snapshots::new());
    }

    pub(super) fn can_undo(self) -> bool {
        self.undo.with(|v| !v.is_empty())
    }

    pub(super) fn can_redo(self) -> bool {
        self.redo.with(|v| !v.is_empty())
    }

    pub(super) fn record(self, before: Vec<String>) {
        self.undo.update(|history| {
            if history.len() == HISTORY_LIMIT {
                history.pop_front();
            }
            history.push_back(before);
        });
        self.redo.set(Snapshots::new());
    }

    pub(super) fn step(self, redo: bool, current: Signal<Vec<String>>) -> Option<Vec<String>> {
        let (from, to) = if redo {
            (self.redo, self.undo)
        } else {
            (self.undo, self.redo)
        };
        let mut taken = None;
        from.update(|history| taken = history.pop_back());
        let next = taken?;
        let before = current.get();
        to.update(|history| history.push_back(before));
        Some(next)
    }
}
