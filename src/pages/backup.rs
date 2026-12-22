//! 备份与还原、重置为默认设置（高级页卡片 + 两个对话框）。
//!
//! 走 `backup.create` / `backup.inspect` / `backup.restore` / `backup.reset` 四个 RPC。数据多时
//! 要跑好几秒甚至更久，一律放后台线程（[`NetTasks`]），进行中按钮禁用并在卡片里显示进度。
//!
//! 重置由 core 一次做完：先完整备份并校验 → 清除本机同步配置 → 按范围清数据，前两步失败就不动数据。

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use crate::net_task::NetTasks;
use crate::pages::dict::reactive::Feedback;
use crate::rpc;
use crate::widgets::{flat_panel, setting_row, setting_row_desc_signal};

/// 范围勾选（还原与重置各用一套）。
#[derive(Clone, Copy)]
pub struct Scope {
    pub config: Signal<bool>,
    pub data: Signal<bool>,
    pub stats: Signal<bool>,
    pub schemas: Signal<bool>,
    pub themes: Signal<bool>,
    pub extensions: Signal<bool>,
    pub state: Signal<bool>,
}

impl Scope {
    fn new() -> Self {
        Self {
            config: signal(true),
            data: signal(true),
            stats: signal(true),
            schemas: signal(true),
            themes: signal(true),
            extensions: signal(true),
            state: signal(true),
        }
    }

    fn all(&self) -> [(Signal<bool>, &'static [&'static str]); 7] {
        [
            (self.config, &["config"]),
            (self.data, DATA_SECTIONS),
            (self.stats, &["stats"]),
            (self.schemas, &["schemas"]),
            (self.themes, &["themes"]),
            (self.extensions, &["extensions"]),
            (self.state, &["state"]),
        ]
    }

    /// 每次打开对话框重置为全选。
    fn check_all(&self) {
        for (s, _) in self.all() {
            s.set(true);
        }
    }

    /// 勾选 → RPC sections 参数；全选返回 None（全部）。
    fn sections(&self) -> Option<Vec<String>> {
        let picks = self.all();
        if picks.iter().all(|(on, _)| on.get()) {
            return None;
        }
        Some(
            picks
                .iter()
                .filter(|(on, _)| on.get())
                .flat_map(|(_, ss)| ss.iter().map(|s| s.to_string()))
                .collect(),
        )
    }
}

/// 备份还原状态（Signal 为 Copy，可直接 Clone 进闭包）。
#[derive(Clone)]
pub struct BackupState {
    /// 创建选项：是否包含统计 / 界面状态（本机相关，默认不含）。
    pub include_stats: Signal<bool>,
    pub include_state: Signal<bool>,
    /// 还原确认对话框。
    pub restore_confirm_visible: Signal<bool>,
    pub restore_summary_msg: Signal<String>,
    pub restore_scope: Scope,
    /// 重置对话框。
    pub reset_visible: Signal<bool>,
    pub reset_scope: Scope,
    /// 本机配过数据同步：重置会连带清除同步配置，对话框里要说清楚。
    pub reset_sync_configured: Signal<bool>,
    /// 重置那一行的说明；重置后改为给出备份包的位置。
    pub reset_desc: Signal<String>,
    /// 有操作在后台跑：按钮禁用、显示进度。
    pub busy: Signal<bool>,
    pub busy_text: Signal<String>,
    /// 待还原的备份包路径（inspect 确认后执行）。
    pending_restore_path: Rc<RefCell<Option<std::path::PathBuf>>>,
    net: Rc<NetTasks>,
    /// 重置清掉了同步配置：让同步页回到未配置。
    on_sync_cleared: Rc<dyn Fn()>,
    pub feedback: Feedback,
}

/// 「数据」勾选项对应的还原段，须与 core `wind_transfer::backup::SECTIONS` 里的用户数据段一致。
const DATA_SECTIONS: &[&str] = &[
    "dict",
    "temp",
    "phrase",
    "freq",
    "shadow",
    "common_chars",
    "quick_format",
    "charset",
    "completion",
];

const RESET_DESC: &str = "先完整备份一次，再把选中的内容恢复到刚安装时的状态";

impl BackupState {
    pub fn new(net: Rc<NetTasks>, on_sync_cleared: impl Fn() + 'static) -> Self {
        Self {
            include_stats: signal(false),
            include_state: signal(false),
            restore_confirm_visible: signal(false),
            restore_summary_msg: signal(String::new()),
            restore_scope: Scope::new(),
            reset_visible: signal(false),
            reset_scope: Scope::new(),
            reset_sync_configured: signal(false),
            reset_desc: signal(RESET_DESC.to_string()),
            busy: signal(false),
            busy_text: signal(String::new()),
            pending_restore_path: Rc::new(RefCell::new(None)),
            net,
            on_sync_cleared: Rc::new(on_sync_cleared),
            feedback: signal(None),
        }
    }

    /// 后台调一个 RPC，回到 UI 线程后跑 `done`。已有操作在跑时不发、返回 false。
    fn run(
        &self,
        text: &str,
        method: &'static str,
        params: Value,
        done: impl FnOnce(&Self, Result<Value, String>) + 'static,
    ) -> bool {
        if self.busy.get() {
            return false;
        }
        self.busy.set(true);
        self.busy_text.set(text.to_string());
        let state = self.clone();
        self.net.spawn(
            move |_| rpc::call_core(method, &params),
            move |r| {
                state.busy.set(false);
                state.busy_text.set(String::new());
                done(
                    &state,
                    r.unwrap_or_else(|| Err("内部错误，操作可能没有完成".into())),
                );
            },
        );
        true
    }

    fn notify(&self, kind: ToastKind, msg: impl Into<String>) {
        self.feedback.set(Some((kind, msg.into())));
    }

    /// 创建整机备份（save 对话框异步请求，禁同步弹框，见 dict::do_export_phrases 注释）。
    pub fn do_create(&self, ctx: &mut EventCtx) {
        let state = self.clone();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        ctx.request_save_file(
            PickDialog::new()
                .title("创建备份")
                .file_name(&format!("windinput-backup-{stamp}.zip"))
                .filter("备份包", &["zip"]),
            move |path| {
                let Some(path) = path else {
                    return crate::file_pick::report_failure(|m| state.notify(ToastKind::Error, m));
                };
                state.run(
                    "正在备份…",
                    "backup.create",
                    json!({
                        "path": path.to_string_lossy(),
                        "includeStats": state.include_stats.get(),
                        "includeState": state.include_state.get(),
                    }),
                    |state, r| match r {
                        Ok(v) => {
                            let n = v
                                .get("manifest")
                                .and_then(|m| m.get("contents"))
                                .and_then(|c| c.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            state.notify(ToastKind::Success, format!("备份完成（{n} 个条目）"));
                        }
                        Err(e) => state.notify(ToastKind::Error, format!("备份失败: {e}")),
                    },
                );
            },
        );
    }

    /// 从备份还原：选 zip → `backup.inspect` 摘要 → 确认对话框（范围 + 策略）。
    pub fn do_restore(&self, ctx: &mut EventCtx) {
        let state = self.clone();
        ctx.request_pick_file(
            PickDialog::new()
                .title("从备份还原")
                .filter("备份包", &["zip"]),
            move |path| {
                let Some(path) = path else {
                    return crate::file_pick::report_failure(|m| state.notify(ToastKind::Error, m));
                };
                state.run(
                    "正在读取备份…",
                    "backup.inspect",
                    json!({ "path": path.to_string_lossy() }),
                    move |state, r| state.on_inspected(path, r),
                );
            },
        );
    }

    fn on_inspected(&self, path: std::path::PathBuf, r: Result<Value, String>) {
        let v = match r {
            Ok(v) => v,
            Err(e) => return self.notify(ToastKind::Error, format!("读取备份失败: {e}")),
        };
        let kind = v
            .get("manifest")
            .and_then(|m| m.get("kind"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if kind != "backup" {
            self.notify(
                ToastKind::Error,
                "该文件不是整机备份包（方案包请到方案页导入）",
            );
            return;
        }
        self.restore_summary_msg
            .set(Self::format_inspect_summary(&v));
        self.restore_scope.check_all();
        *self.pending_restore_path.borrow_mut() = Some(path);
        self.restore_confirm_visible.set(true);
    }

    /// inspect 响应 → 摘要正文（纯函数，便于单测）。
    fn format_inspect_summary(v: &Value) -> String {
        let m = v.get("manifest");
        let s = |k: &str| {
            m.and_then(|m| m.get(k))
                .and_then(|x| x.as_str())
                .unwrap_or("未知")
                .to_string()
        };
        // 各段条目数由 core 按还原段算好
        let n = |keys: &[&str]| -> u64 {
            keys.iter()
                .filter_map(|k| v.get("sections")?.get(*k)?.as_u64())
                .sum()
        };
        format!(
            "来源 v{} · {} · 创建于 {}\n配置 {} · 数据 {} · 方案文件 {} · 主题文件 {} · 扩展文件 {} · 统计 {} · 界面状态 {}\n\n\
             合并保留本地已有内容；替换以备份为准覆盖。",
            s("app_version"),
            s("platform"),
            s("created_at"),
            n(&["config"]),
            n(DATA_SECTIONS),
            n(&["schemas"]),
            n(&["themes"]),
            n(&["extensions"]),
            n(&["stats"]),
            n(&["state"]),
        )
    }

    /// 确认还原（strategy: "merge" | "replace"）。
    pub fn confirm_restore(&self, strategy: &str) {
        self.restore_confirm_visible.set(false);
        let Some(path) = self.pending_restore_path.borrow_mut().take() else {
            return;
        };
        let mut params = json!({ "path": path.to_string_lossy(), "strategy": strategy });
        if let Some(sections) = self.restore_scope.sections() {
            if sections.is_empty() {
                self.notify(ToastKind::Error, "未勾选任何还原范围");
                return;
            }
            params["sections"] = json!(sections);
        }
        self.run("正在还原…", "backup.restore", params, |state, r| match r {
            Ok(v) => {
                let (restored, conflicts) = (count(&v, "restored"), count(&v, "conflicts"));
                let msg = if conflicts > 0 {
                    format!("已还原 {restored} 项（跳过已存在 {conflicts} 项），部分设置重启后生效")
                } else {
                    format!("已还原 {restored} 项，部分设置重启后生效")
                };
                state.notify(ToastKind::Success, msg);
            }
            Err(e) => state.notify(ToastKind::Error, format!("还原失败: {e}")),
        });
    }

    /// 打开重置对话框：先问清本机配没配同步，决定要不要提示会清除同步配置。
    pub fn open_reset(&self) {
        self.run(
            "正在读取…",
            "sync.getSettings",
            json!({}),
            |state, r| match r {
                Ok(v) => {
                    state
                        .reset_sync_configured
                        .set(v.get("configured").and_then(Value::as_bool) != Some(false));
                    state.reset_scope.check_all();
                    state.reset_visible.set(true);
                }
                Err(e) => state.notify(ToastKind::Error, format!("暂时不能重置: {e}")),
            },
        );
    }

    /// 确认重置：选备份保存位置（取消即放弃），随后全部交给 core。
    pub fn confirm_reset(&self, ctx: &mut EventCtx) {
        let sections = self.reset_scope.sections();
        if sections.as_ref().is_some_and(Vec::is_empty) {
            self.notify(ToastKind::Error, "未勾选任何重置范围");
            return;
        }
        let state = self.clone();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        ctx.request_save_file(
            PickDialog::new()
                .title("重置前先备份：选择保存位置")
                .file_name(&format!("windinput-backup-before-reset-{stamp}.zip"))
                .filter("备份包", &["zip"]),
            move |path| {
                let Some(path) = path else {
                    return crate::file_pick::report_failure(|m| state.notify(ToastKind::Error, m));
                };
                state.start_reset(&path, sections);
            },
        );
    }

    fn start_reset(&self, path: &std::path::Path, sections: Option<Vec<String>>) {
        let mut params = json!({ "path": path.to_string_lossy() });
        if let Some(s) = sections {
            params["sections"] = json!(s);
        }
        self.reset_visible.set(false);
        self.run(
            "正在备份并重置…",
            "backup.reset",
            params,
            |state, r| match r {
                Ok(v) => {
                    if v.get("syncCleared").and_then(Value::as_bool) == Some(true) {
                        (state.on_sync_cleared)();
                    }
                    let path = v.get("path").and_then(Value::as_str).unwrap_or_default();
                    state.reset_desc.set(format!("重置前的备份：{path}"));
                    let skipped = count(&v, "skipped");
                    if skipped > 0 {
                        state.notify(
                            ToastKind::Info,
                            format!(
                                "已重置，但有 {skipped} 项正在使用、未能清除；重启输入法后可再试"
                            ),
                        );
                    } else {
                        state.notify(
                            ToastKind::Success,
                            "已恢复默认设置，建议重启输入法使其全部生效",
                        );
                    }
                }
                Err(e) => state.notify(ToastKind::Error, format!("重置失败: {e}")),
            },
        );
    }

    pub fn cancel_reset(&self) {
        self.reset_visible.set(false);
    }

    pub fn cancel_restore(&self) {
        *self.pending_restore_path.borrow_mut() = None;
        self.restore_confirm_visible.set(false);
    }
}

fn count(v: &Value, key: &str) -> usize {
    v.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

/// 高级页「备份与还原」卡片：创建（含两个可选项）+ 还原 + 重置入口，进行中时尾部显示进度。
pub fn build_backup_section(state: &BackupState) -> Element {
    let m_create = state.clone();
    let m_restore = state.clone();
    let m_reset = state.clone();
    let (busy, busy_text) = (state.busy, state.busy_text);

    let create_ctl = Element::row()
        .cross(Align::Center)
        .spacing(10)
        .child(
            Element::checkbox("包含统计", state.include_stats)
                .small()
                .fg_role(Role::Text),
        )
        .child(
            Element::checkbox("包含界面状态", state.include_state)
                .small()
                .fg_role(Role::Text),
        )
        .child(
            Element::button("创建")
                .small()
                .outline_soft()
                .enabled_when(move || !busy.get())
                .on_click(move |ctx| m_create.do_create(ctx)),
        );

    let restore_ctl = Element::button("还原")
        .small()
        .outline_soft()
        .enabled_when(move || !busy.get())
        .on_click(move |ctx| m_restore.do_restore(ctx));
    let reset_ctl = Element::button("重置…")
        .small()
        .outline_soft()
        .enabled_when(move || !busy.get())
        .on_click(move |_| m_reset.open_reset());
    let progress = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(10)
        .padding_xy(0, 8)
        .child(Element::progress_indeterminate().width(90))
        .child(
            Element::label_signal(busy_text)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .weight(1.0)
                .max_lines(1),
        )
        .visible_when(move || busy.get());

    // toast 槽走 attachment，理由见 widgets::card_with_attachment。
    crate::widgets::section_with_attachment(
        "备份与还原",
        vec![
            setting_row(
                "创建备份",
                Some("打包配置、词库与短语（含分库）、用户方案、主题与扩展为 zip 备份包"),
                create_ctl,
            ),
            setting_row(
                "从备份还原",
                Some("从备份包恢复，可选还原范围与合并/替换策略"),
                restore_ctl,
            ),
            setting_row_desc_signal("重置为默认设置", state.reset_desc, reset_ctl),
        ],
        Element::col()
            .width_match()
            .child(progress)
            .child(crate::pages::dict::reactive::toast_sink(state.feedback)),
    )
}

/// 范围勾选的两行。
fn scope_rows(scope: &Scope) -> Vec<Element> {
    let row = |items: &[(&'static str, Signal<bool>)]| {
        items.iter().fold(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(12),
            |r, (label, sig)| r.child(Element::checkbox(*label, *sig).small().fg_role(Role::Text)),
        )
    };
    vec![
        row(&[
            ("配置", scope.config),
            ("用户数据", scope.data),
            ("统计", scope.stats),
        ]),
        row(&[
            ("用户方案", scope.schemas),
            ("主题", scope.themes),
            ("扩展", scope.extensions),
            ("界面状态", scope.state),
        ]),
    ]
}

/// 重置对话框：说明 + 同步提示（配过才显示）+ 范围勾选 + 选备份位置并重置。
pub fn build_reset_dialog(state: &BackupState) -> Element {
    let (ok, cancel) = (state.clone(), state.clone());
    let sync = state.reset_sync_configured;
    let text = |t: &str, role: Role, lines: usize| {
        Element::label(t)
            .font_size(13.0)
            .fg_role(role)
            .width_match()
            .max_lines(lines)
    };
    let content = flat_panel()
        .width(440)
        .padding(20)
        .spacing(14)
        .child(
            Element::label("重置为默认设置")
                .font_size(15.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .height(24)
                .width_match(),
        )
        .child(Element::divider())
        .child(text(RESET_WHAT, Role::Text, 4))
        .child(text(RESET_SYNC, Role::Warning, 7).visible_when(move || sync.get()))
        .child(
            Element::label("重置范围")
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width_match(),
        )
        .children(scope_rows(&state.reset_scope))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(Element::leaf().weight(1.0))
                .child(
                    Element::button("取消")
                        .small()
                        .outline_soft()
                        .on_click(move |_| cancel.cancel_reset()),
                )
                .child(
                    Element::button("备份并重置…")
                        .small()
                        .danger()
                        .on_click(move |ctx| ok.confirm_reset(ctx)),
                ),
        );
    Element::dialog(state.reset_visible, content)
}

const RESET_WHAT: &str = "选中的内容会从本机删除，恢复到刚安装时的状态。删除前会先做一次完整备份，\
     下一步选择保存位置；之后可用「从备份还原」恢复。";
const RESET_SYNC: &str = "本机配置过数据同步。为避免把这次删除同步到其他设备，重置时会一并清除本机的同步配置，\
     包括存储密码与同步密钥，云端和其他设备上的数据不受影响。\
     备份里不含同步密钥，请先在「同步」页导出配置文本；之后重新加入同步，云端的配置与词库会再次同步到本机。";

/// 还原确认对话框：inspect 摘要 + 还原范围勾选 + 合并（默认）/ 替换（danger）。
pub fn build_backup_restore_dialog(state: &BackupState) -> Element {
    let merge = state.clone();
    let replace = state.clone();
    let cancel = state.clone();

    let content = flat_panel()
        .width(440)
        .padding(20)
        .spacing(14)
        .child(
            Element::label("从备份还原")
                .font_size(15.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .height(24)
                .width_match(),
        )
        .child(Element::divider())
        .child(
            Element::label_signal(state.restore_summary_msg)
                .font_size(13.0)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(6),
        )
        .child(
            Element::label("还原范围")
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width_match(),
        )
        .children(scope_rows(&state.restore_scope))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .child(Element::leaf().weight(1.0))
                .child(
                    Element::button("取消")
                        .small()
                        .outline_soft()
                        .on_click(move |_| cancel.cancel_restore()),
                )
                .child(
                    Element::button("替换还原")
                        .small()
                        .danger()
                        .on_click(move |_| replace.confirm_restore("replace")),
                )
                .child(
                    Element::button("合并还原")
                        .small()
                        .on_click(move |_| merge.confirm_restore("merge")),
                ),
        );
    Element::dialog(state.restore_confirm_visible, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_summary_sums_core_section_counts() {
        let v = json!({
            "manifest": {
                "app_version": "1.0.0", "platform": "windows", "created_at": "2026-07-13",
                "contents": []
            },
            "sections": {
                "config": 2, "dict": 3, "phrase": 4, "schemas": 2, "extensions": 5, "stats": 1
            }
        });
        let msg = BackupState::format_inspect_summary(&v);
        for want in [
            "v1.0.0",
            "配置 2",
            "数据 7",
            "方案文件 2",
            "主题文件 0",
            "扩展文件 5",
            "统计 1",
        ] {
            assert!(msg.contains(want), "缺「{want}」：{msg}");
        }
    }

    #[test]
    fn sections_all_checked_means_none() {
        let sc = Scope::new();
        assert!(sc.sections().is_none(), "全选 → 全部");
        sc.state.set(false);
        let secs = sc.sections().unwrap();
        assert!(!secs.contains(&"state".to_string()));
        assert!(secs.contains(&"config".to_string()));
        // 数据域展开为全部用户数据 section；少一个，取消任一勾选时那类就静默漏掉
        for k in DATA_SECTIONS {
            assert!(secs.contains(&k.to_string()), "缺 {k}");
        }
        for (s, _) in sc.all() {
            s.set(false);
        }
        assert_eq!(sc.sections(), Some(vec![]), "全不选不能变成「全部」");
        sc.check_all();
        assert!(sc.sections().is_none());
    }

    type Queue = std::sync::Arc<std::sync::Mutex<Vec<crate::net_task::NetDone>>>;

    /// 走 mock RPC、手动收后台结果的一套状态；`cleared` 记同步页被通知的次数。
    fn fixture() -> (BackupState, Rc<NetTasks>, Queue, Rc<std::cell::Cell<u32>>) {
        unsafe { std::env::set_var("WIND_RPC_MOCK", "1") };
        let net = Rc::new(NetTasks::default());
        let queue = Queue::default();
        let q = queue.clone();
        net.set_sink(move |m| q.lock().unwrap().push(m));
        let cleared = Rc::new(std::cell::Cell::new(0));
        let c = cleared.clone();
        let st = BackupState::new(net.clone(), move || c.set(c.get() + 1));
        (st, net, queue, cleared)
    }

    fn finish(net: &NetTasks, queue: &Queue) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(m) = queue.lock().unwrap().pop() {
                return net.on_done(m);
            }
            assert!(std::time::Instant::now() < deadline, "后台没有回结果");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// 操作在后台跑：调用立即返回、置忙，期间不接第二个；结果回来才弹提示并解除。
    #[test]
    fn operations_run_in_background_one_at_a_time() {
        let _g = rpc::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (st, net, queue, _) = fixture();
        *st.pending_restore_path.borrow_mut() = Some("a.zip".into());
        st.confirm_restore("merge");
        assert!(st.busy.get());
        assert!(!st.busy_text.get().is_empty());
        assert!(st.feedback.get().is_none(), "没回结果前不报完成");
        assert!(!st.run("x", "backup.create", json!({}), |_, _| panic!("不该执行")));
        finish(&net, &queue);
        assert!(!st.busy.get());
        assert!(matches!(st.feedback.get(), Some((ToastKind::Success, _))));
        unsafe { std::env::remove_var("WIND_RPC_MOCK") };
    }

    /// 选好包 → 后台读摘要 → 才弹确认框。
    #[test]
    fn restore_dialog_opens_after_inspection() {
        let _g = rpc::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (st, _, _, _) = fixture();
        st.restore_scope.config.set(false);
        st.on_inspected("a.zip".into(), rpc::call_core("backup.inspect", &json!({})));
        assert!(st.restore_confirm_visible.get());
        assert!(st.restore_scope.sections().is_none(), "每次打开重置为全选");
        let other = json!({ "manifest": { "kind": "scheme" } });
        st.restore_confirm_visible.set(false);
        st.on_inspected("a.zip".into(), Ok(other));
        assert!(!st.restore_confirm_visible.get());
        unsafe { std::env::remove_var("WIND_RPC_MOCK") };
    }

    /// 重置：打开时查同步状态；完成后给出备份位置、通知同步页。
    #[test]
    fn reset_reports_backup_path_and_sync_change() {
        let _g = rpc::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (st, net, queue, cleared) = fixture();
        st.open_reset();
        assert!(!st.reset_visible.get());
        finish(&net, &queue);
        assert!(st.reset_visible.get());
        assert!(st.reset_sync_configured.get());

        st.start_reset(std::path::Path::new("D:/b.zip"), None);
        assert!(!st.reset_visible.get() && st.busy.get());
        finish(&net, &queue);
        assert_eq!(cleared.get(), 1);
        assert!(st.reset_desc.get().contains("D:/b.zip"));
        assert!(matches!(st.feedback.get(), Some((ToastKind::Success, _))));
        unsafe { std::env::remove_var("WIND_RPC_MOCK") };
    }
}
