//! 备份与还原、重置为默认设置：高级页卡片三个入口，各开一个对话框。
//!
//! 走 `backup.create` / `backup.inspect` / `backup.restore` / `backup.reset` 四个 RPC。数据多时
//! 要跑好几秒甚至更久，一律放后台线程（[`NetTasks`]）。选项、选路径、进度与出错原因都在对话框里：
//! 进行中控件全部禁用、对话框关不掉、窗口也不让关（[`BackupState::refuse_close`]），做完自动关闭。
//!
//! 重置由 core 一次做完：先完整备份并校验 → 清除本机同步配置 → 按范围清数据，前两步失败就不动数据。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use crate::net_task::NetTasks;
use crate::pages::dict::reactive::Feedback;
use crate::pages::sync::{LINK_REPLACE_HINT, MIN_PASSPHRASE_CHARS};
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
    pub create_visible: Signal<bool>,
    pub restore_visible: Signal<bool>,
    pub reset_visible: Signal<bool>,
    /// 创建选项：是否包含统计 / 界面状态（本机相关，默认不含）。
    pub include_stats: Signal<bool>,
    pub include_state: Signal<bool>,
    /// 同步配置：创建与重置时「带上」，还原时「还原」。含机密，每次打开都要重新勾。
    pub include_sync: Signal<bool>,
    /// 同步配置的口令；关框即清空。
    pub sync_pass: Signal<String>,
    /// 本机配过数据同步。
    pub sync_configured: Signal<bool>,
    /// 备份包：创建与重置时是保存位置，还原时是要读的文件。空 = 还没选。
    pub path: Signal<String>,
    /// 选好的备份包读过摘要，可以还原了。
    pub inspected: Signal<bool>,
    pub restore_summary_msg: Signal<String>,
    /// 选好的备份包带没带同步配置、要不要口令。
    pub package_sync: Signal<bool>,
    pub package_sync_encrypted: Signal<bool>,
    pub restore_scope: Scope,
    pub reset_scope: Scope,
    /// 重置前要先问清本机配没配同步，问到之前不能开始。
    pub reset_ready: Signal<bool>,
    /// 重置那一行的说明；重置后改为给出备份包的位置。
    pub reset_desc: Signal<String>,
    /// 有操作在后台跑：对话框里显示进度、其余禁用。
    pub busy: Signal<bool>,
    pub busy_text: Signal<String>,
    /// 正在跑的操作属于哪个对话框。
    running: Signal<Option<Signal<bool>>>,
    /// 当前对话框里的出错原因。
    pub error: Signal<String>,
    /// 上次选的文件夹，下次的默认位置。
    last_dir: Rc<RefCell<Option<PathBuf>>>,
    net: Rc<NetTasks>,
    on_changed: Rc<dyn Fn(Changed)>,
    /// 设置里有没有未保存的修改（还原、重置会丢弃它们）。
    has_unsaved: Rc<RefCell<Option<Box<dyn Fn() -> bool>>>>,
    pub unsaved: Signal<bool>,
    pub feedback: Feedback,
}

/// 这里的操作改动了什么，其他页要跟上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    /// 配置、方案、主题、词库等整批换过。
    Data,
    SyncCleared,
    SyncRestored,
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
    pub fn new(net: Rc<NetTasks>, on_changed: impl Fn(Changed) + 'static) -> Self {
        Self {
            create_visible: signal(false),
            restore_visible: signal(false),
            reset_visible: signal(false),
            include_stats: signal(false),
            include_state: signal(false),
            include_sync: signal(false),
            sync_pass: signal(String::new()),
            sync_configured: signal(false),
            path: signal(String::new()),
            inspected: signal(false),
            restore_summary_msg: signal(String::new()),
            package_sync: signal(false),
            package_sync_encrypted: signal(false),
            restore_scope: Scope::new(),
            reset_scope: Scope::new(),
            reset_ready: signal(false),
            reset_desc: signal(RESET_DESC.to_string()),
            busy: signal(false),
            busy_text: signal(String::new()),
            running: signal(None),
            error: signal(String::new()),
            last_dir: Rc::default(),
            net,
            on_changed: Rc::new(on_changed),
            has_unsaved: Rc::default(),
            unsaved: signal(false),
            feedback: signal(None),
        }
    }

    pub fn set_unsaved_probe(&self, f: impl Fn() -> bool + 'static) {
        *self.has_unsaved.borrow_mut() = Some(Box::new(f));
    }

    /// 进行中不让关窗口，返回要提示的话。
    pub fn refuse_close(&self) -> Option<&'static str> {
        self.busy
            .get()
            .then_some("正在处理备份，请等待完成后再关闭")
    }

    /// 在对话框 `dlg` 里跑一个 RPC：成功后跑 `done`，失败把原因留在框里。已有操作在跑时不发、返回 false。
    fn run(
        &self,
        dlg: Signal<bool>,
        text: &str,
        method: &'static str,
        params: Value,
        done: impl FnOnce(&Self, Value) + 'static,
    ) -> bool {
        if self.busy.get() {
            return false;
        }
        self.busy.set(true);
        self.running.set(Some(dlg));
        self.busy_text.set(text.to_string());
        self.error.set(String::new());
        let state = self.clone();
        self.net.spawn(
            move |_| rpc::call_core(method, &params),
            move |r| {
                let r = r.unwrap_or_else(|| Err("内部错误，操作可能没有完成".into()));
                // 失败也可能已经动过一部分
                if matches!(method, "backup.restore" | "backup.reset") {
                    (state.on_changed)(Changed::Data);
                }
                if let Some(v) = state.settle(dlg, r) {
                    done(&state, v);
                }
            },
        );
        true
    }

    /// 操作结束：解除忙碌；失败时原因留在框里，返回 `None`。
    fn settle(&self, dlg: Signal<bool>, r: Result<Value, String>) -> Option<Value> {
        self.busy.set(false);
        self.busy_text.set(String::new());
        // 进行中按 Esc 会翻掉显示标志（框仍显示着，见 `frame`），结束时对齐回来
        dlg.set(true);
        r.map_err(|e| self.error.set(explain(&e))).ok()
    }

    fn notify(&self, kind: ToastKind, msg: impl Into<String>) {
        self.feedback.set(Some((kind, msg.into())));
    }

    /// 打开对话框：清掉上次的路径、口令、出错原因与同步勾选，再查本机配没配同步。
    fn open(&self, dlg: Signal<bool>, done: impl FnOnce(&Self) + 'static) {
        if self.busy.get() {
            return;
        }
        self.path.set(String::new());
        self.sync_pass.set(String::new());
        self.include_sync.set(false);
        self.sync_configured.set(false);
        self.inspected.set(false);
        self.package_sync.set(false);
        self.reset_ready.set(false);
        self.unsaved
            .set(self.has_unsaved.borrow().as_ref().is_some_and(|f| f()));
        dlg.set(true);
        self.run(
            dlg,
            "正在读取…",
            "sync.getSettings",
            json!({}),
            move |state, v| {
                state
                    .sync_configured
                    .set(v.get("configured").and_then(Value::as_bool) != Some(false));
                done(state);
            },
        );
    }

    pub fn close(&self, dlg: Signal<bool>) {
        if !self.busy.get() {
            dlg.set(false);
            self.sync_pass.set(String::new());
        }
    }

    /// 预填的保存位置：上次选的文件夹，没有则「文档」。
    fn default_path(&self, prefix: &str) -> String {
        let dir = self.last_dir.borrow().clone().or_else(dirs::document_dir);
        dir.map(|d| d.join(default_name(prefix)).to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn picked(&self, path: &Path) {
        *self.last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
        self.path.set(path.to_string_lossy().into_owned());
        self.error.set(String::new());
    }

    /// 选保存位置（save 对话框异步请求，禁同步弹框，见 dict::do_export_phrases 注释）。
    fn pick_save(&self, ctx: &mut EventCtx, prefix: &str) {
        let state = self.clone();
        let cur = PathBuf::from(self.path.get());
        let mut d = PickDialog::new()
            .title("选择备份保存位置")
            .filter("备份包", &["zip"]);
        d = match cur.file_name() {
            Some(n) => d.file_name(n.to_string_lossy()),
            None => d.file_name(default_name(prefix)),
        };
        if let Some(p) = cur.parent().filter(|p| p.is_dir()) {
            d = d.directory(p);
        }
        ctx.request_save_file(d, move |path| match path {
            Some(path) => state.picked(&path),
            None => crate::file_pick::report_failure(|m| state.error.set(m.into())),
        });
    }

    /// 选要还原的备份包，选好就读摘要。
    fn pick_package(&self, ctx: &mut EventCtx) {
        let state = self.clone();
        let mut d = PickDialog::new()
            .title("选择备份包")
            .filter("备份包", &["zip"]);
        if let Some(p) = self.last_dir.borrow().as_deref() {
            d = d.directory(p);
        }
        ctx.request_pick_file(d, move |path| match path {
            Some(path) => state.inspect(&path),
            None => crate::file_pick::report_failure(|m| state.error.set(m.into())),
        });
    }

    fn inspect(&self, path: &Path) {
        self.picked(path);
        self.inspected.set(false);
        self.package_sync.set(false);
        self.include_sync.set(false);
        self.sync_pass.set(String::new());
        self.run(
            self.restore_visible,
            "正在读取备份…",
            "backup.inspect",
            json!({ "path": path.to_string_lossy() }),
            |state, v| state.on_inspected(&v),
        );
    }

    fn on_inspected(&self, v: &Value) {
        if v["manifest"]["kind"] != "backup" {
            self.error
                .set("该文件不是整机备份包（方案包请到方案页导入）".into());
            return;
        }
        let sync = v["manifest"]["contents"]
            .as_array()
            .and_then(|a| a.iter().find(|e| e["type"] == "sync"));
        self.package_sync.set(sync.is_some());
        self.package_sync_encrypted
            .set(sync.is_some_and(|e| e["meta"]["encrypted"] == true));
        // 本机已有同步配置时不默认替换
        self.include_sync
            .set(sync.is_some() && !self.sync_configured.get());
        self.restore_summary_msg
            .set(Self::format_inspect_summary(v));
        self.restore_scope.check_all();
        self.inspected.set(true);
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

    /// 同步配置的参数。`encrypting`：口令是现设的（可留空、有最短长度），否则是解开备份用的（必填）。
    fn add_sync(&self, params: &mut Value, encrypting: bool) -> Result<(), String> {
        if !self.include_sync.get() {
            return Ok(());
        }
        params["includeSync"] = json!(true);
        let pass = self.sync_pass.get();
        let n = pass.trim().chars().count();
        if encrypting {
            if n > 0 && n < MIN_PASSPHRASE_CHARS {
                return Err(format!(
                    "口令至少 {MIN_PASSPHRASE_CHARS} 个字符，或留空不加密"
                ));
            }
        } else if !self.package_sync_encrypted.get() {
            return Ok(());
        } else if n == 0 {
            return Err("请输入备份时设置的同步配置口令".into());
        }
        if n > 0 {
            params["syncPassphrase"] = json!(pass);
        }
        Ok(())
    }

    /// 成功：关掉对话框再提示结果。
    fn finish(&self, dlg: Signal<bool>, kind: ToastKind, msg: impl Into<String>) {
        self.close(dlg);
        self.notify(kind, msg);
    }

    pub fn open_create(&self) {
        self.open(self.create_visible, |state| {
            state.path.set(state.default_path("windinput-backup"));
        });
    }

    pub fn start_create(&self) {
        let mut params = json!({
            "path": self.path.get(),
            "includeStats": self.include_stats.get(),
            "includeState": self.include_state.get(),
        });
        if let Err(e) = self.add_sync(&mut params, true) {
            return self.error.set(e);
        }
        self.run(
            self.create_visible,
            "正在备份…",
            "backup.create",
            params,
            |state, v| {
                let n = v["manifest"]["contents"].as_array().map_or(0, Vec::len);
                let dlg = state.create_visible;
                state.finish(dlg, ToastKind::Success, format!("备份完成（{n} 个条目）"));
            },
        );
    }

    pub fn open_restore(&self) {
        self.open(self.restore_visible, |_| {});
    }

    /// 开始还原（strategy: "merge" | "replace"）。
    pub fn start_restore(&self, strategy: &str) {
        let mut params = json!({ "path": self.path.get(), "strategy": strategy });
        if let Err(e) = self.add_sync(&mut params, false) {
            return self.error.set(e);
        }
        if let Some(sections) = self.restore_scope.sections() {
            if sections.is_empty() && !self.include_sync.get() {
                return self.error.set("未勾选任何还原范围".into());
            }
            params["sections"] = json!(sections);
        }
        self.run(
            self.restore_visible,
            "正在还原…",
            "backup.restore",
            params,
            |state, v| {
                let (restored, conflicts) = (count(&v, "restored"), count(&v, "conflicts"));
                let mut msg = format!("已还原 {restored} 项");
                if conflicts > 0 {
                    msg += &format!("（跳过已存在 {conflicts} 项）");
                }
                msg += "，部分设置重启后生效";
                let mut kind = ToastKind::Success;
                if v["syncRestored"] == true {
                    (state.on_changed)(Changed::SyncRestored);
                    msg += "。同步配置已还原，请到「同步」页确认本机身份";
                    if let Some(w) = v["syncWarning"].as_str() {
                        kind = ToastKind::Info;
                        msg += &format!("；其余同步设置没有还原: {w}");
                    }
                }
                state.finish(state.restore_visible, kind, msg);
            },
        );
    }

    pub fn open_reset(&self) {
        self.reset_scope.check_all();
        self.open(self.reset_visible, |state| {
            state
                .path
                .set(state.default_path("windinput-backup-before-reset"));
            state.reset_ready.set(true);
        });
    }

    /// 开始重置：备份、断开同步、清数据全部交给 core。
    pub fn start_reset(&self) {
        let mut params = json!({ "path": self.path.get() });
        if let Err(e) = self.add_sync(&mut params, true) {
            return self.error.set(e);
        }
        if let Some(sections) = self.reset_scope.sections() {
            if sections.is_empty() {
                return self.error.set("未勾选任何重置范围".into());
            }
            params["sections"] = json!(sections);
        }
        self.run(
            self.reset_visible,
            "正在备份并重置…",
            "backup.reset",
            params,
            |state, v| {
                if v["syncCleared"] == true {
                    (state.on_changed)(Changed::SyncCleared);
                }
                let path = v["path"].as_str().unwrap_or_default();
                state.reset_desc.set(format!("重置前的备份：{path}"));
                let skipped = count(&v, "skipped");
                let (kind, msg) = if skipped > 0 {
                    (
                        ToastKind::Info,
                        format!("已重置，但有 {skipped} 项正在使用、未能清除；重启输入法后可再试"),
                    )
                } else {
                    (
                        ToastKind::Success,
                        "已恢复默认设置，建议重启输入法使其全部生效".to_string(),
                    )
                };
                state.finish(state.reset_visible, kind, msg);
            },
        );
    }
}

fn default_name(prefix: &str) -> String {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    format!("{prefix}-{stamp}.zip")
}

/// 官方同步要先登录才能还原，光看原文不知道去哪登录。
fn explain(e: &str) -> String {
    if e.contains(LINK_NEED_LOGIN) {
        return format!(
            "{e}。可先取消勾选「同步配置」还原其他内容，在「同步」页登录后再单独还原它"
        );
    }
    e.to_string()
}

/// 与 core `wind_sync_ipc::LINK_NEED_LOGIN` 一致。
const LINK_NEED_LOGIN: &str = "请先登录配置文本里的清风账号";

fn count(v: &Value, key: &str) -> usize {
    v.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

/// 高级页「备份与还原」卡片：三个入口。
pub fn build_backup_section(state: &BackupState) -> Element {
    let btn = |text: &str, open: fn(&BackupState)| {
        let (st, busy) = (state.clone(), state.busy);
        Element::button(text)
            .small()
            .outline_soft()
            .enabled_when(move || !busy.get())
            .on_click(move |_| open(&st))
    };
    // toast 槽走 attachment，理由见 widgets::card_with_attachment。
    crate::widgets::section_with_attachment(
        "备份与还原",
        vec![
            setting_row(
                "创建备份",
                Some("打包配置、词库与短语（含分库）、用户方案、主题与扩展为 zip 备份包"),
                btn("备份…", BackupState::open_create),
            ),
            setting_row(
                "从备份还原",
                Some("从备份包恢复，可选还原范围与合并/替换策略"),
                btn("还原…", BackupState::open_restore),
            ),
            setting_row_desc_signal(
                "重置为默认设置",
                state.reset_desc,
                btn("重置…", BackupState::open_reset),
            ),
        ],
        crate::pages::dict::reactive::toast_sink(state.feedback),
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

fn text(t: &str, role: Role, lines: usize) -> Element {
    Element::label(t)
        .font_size(12.5)
        .fg_role(role)
        .width_match()
        .max_lines(lines)
}

/// 三个对话框的共同骨架：标题 + `body` + 出错原因 / 进度 + 「取消」与 `actions`。
/// 进行中除进度外全部禁用，框也关不掉。
fn frame(
    state: &BackupState,
    dlg: Signal<bool>,
    title: &str,
    body: Element,
    actions: Vec<Element>,
) -> Element {
    let (busy, error) = (state.busy, state.error);
    let cancel = state.clone();
    let progress = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(10)
        .child(Element::progress_indeterminate().width(120))
        .child(
            Element::label_signal(state.busy_text)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .weight(1.0)
                .max_lines(1),
        )
        .visible_when(move || busy.get());
    let content = flat_panel()
        .width(460)
        .padding(20)
        .spacing(14)
        .child(
            Element::label(title)
                .font_size(15.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .height(24)
                .width_match(),
        )
        .child(Element::divider())
        .child(body.enabled_when(move || !busy.get()))
        .child(
            Element::label_signal(error)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(5)
                .visible_when(move || !error.get().is_empty()),
        )
        .child(progress)
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(8)
                .enabled_when(move || !busy.get())
                .child(Element::leaf().weight(1.0))
                .child(
                    Element::button("取消")
                        .small()
                        .outline_soft()
                        .on_click(move |_| cancel.close(dlg)),
                )
                .children(actions),
        );
    // Esc / Alt+F4 会直接翻掉 `dlg`：进行中照样显示着，第二下才轮到窗口的关闭守卫，由它拦下
    let running = state.running;
    Element::dialog(dlg, content)
        .visible_when(move || dlg.get() || (busy.get() && running.get() == Some(dlg)))
}

/// 「位置」一行：路径 + 选择按钮。
fn path_row(
    state: &BackupState,
    label: &str,
    empty: &'static str,
    pick: impl Fn(&BackupState, &mut EventCtx) + 'static,
) -> Element {
    let st = state.clone();
    let shown = state.path.map(move |p| match p.is_empty() {
        true => empty.to_string(),
        false => p.clone(),
    });
    Element::col()
        .width_match()
        .spacing(4)
        .child(text(label, Role::TextMuted, 1))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(10)
                .child(
                    Element::label_signal(shown)
                        .font_size(12.5)
                        .fg_role(Role::Text)
                        .weight(1.0)
                        .max_lines(3),
                )
                .child(
                    Element::button("选择…")
                        .small()
                        .outline_soft()
                        .on_click(move |ctx| pick(&st, ctx)),
                ),
        )
}

/// 还原、重置之后设置会整份重载。
fn unsaved_row(state: &BackupState) -> Element {
    let unsaved = state.unsaved;
    text(
        "设置里有未保存的修改，完成后会重新加载设置，这些修改将丢失。",
        Role::Warning,
        2,
    )
    .visible_when(move || unsaved.get())
}

fn pass_input(state: &BackupState, placeholder: &str) -> Element {
    Element::text_input(state.sync_pass, placeholder)
        .password()
        .reveal_toggle()
        .width_match()
}

/// 「包含同步配置」：本机没配过同步时不可勾；勾上才露出口令框与提醒。
fn include_sync_rows(state: &BackupState, label: &str) -> Element {
    let (on, configured) = (state.include_sync, state.sync_configured);
    Element::col()
        .width_match()
        .spacing(8)
        .child(
            Element::checkbox(label, on)
                .small()
                .fg_role(Role::Text)
                .enabled_when(move || configured.get()),
        )
        .child(
            Element::col()
                .width_match()
                .spacing(8)
                .child(pass_input(state, "口令：至少 8 位，留空则不加密"))
                .child(text(SYNC_WARN, Role::Warning, 4))
                .visible_when(move || on.get()),
        )
}

const SYNC_WARN: &str = "同步配置含同步密钥（WebDAV、S3 另含存储密码）。\
     不设口令时，拿到备份包的人就能读取你同步的数据；口令忘了找不回来。";

/// 「创建备份」对话框。
pub fn build_create_dialog(state: &BackupState) -> Element {
    let (ok, path) = (state.clone(), state.path);
    let body = Element::col()
        .width_match()
        .spacing(12)
        .child(text(
            "配置、词库与短语、用户方案、主题与扩展总会备份，下面几项可选。",
            Role::Text,
            2,
        ))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(12)
                .child(
                    Element::checkbox("包含统计", state.include_stats)
                        .small()
                        .fg_role(Role::Text),
                )
                .child(
                    Element::checkbox("包含界面状态", state.include_state)
                        .small()
                        .fg_role(Role::Text),
                ),
        )
        .child(include_sync_rows(state, "包含同步配置"))
        .child(path_row(state, "保存位置", "未选择", |s, ctx| {
            s.pick_save(ctx, "windinput-backup")
        }));
    let start = Element::button("开始备份")
        .small()
        .enabled_when(move || !path.get().is_empty())
        .on_click(move |_| ok.start_create());
    frame(state, state.create_visible, "创建备份", body, vec![start])
}

/// 「重置为默认设置」对话框：说明 + 同步提示（配过才显示）+ 范围 + 备份选项。
pub fn build_reset_dialog(state: &BackupState) -> Element {
    let ok = state.clone();
    let (sync, path, ready) = (state.sync_configured, state.path, state.reset_ready);
    let body = Element::col()
        .width_match()
        .spacing(12)
        .child(text(RESET_WHAT, Role::Text, 4))
        .child(unsaved_row(state))
        .child(text(RESET_SYNC, Role::Warning, 7).visible_when(move || sync.get()))
        .child(text("重置范围", Role::TextMuted, 1))
        .children(scope_rows(&state.reset_scope))
        .child(path_row(
            state,
            "备份保存位置",
            "未选择",
            |s, ctx| s.pick_save(ctx, "windinput-backup-before-reset"),
        ))
        .child(include_sync_rows(state, "备份里包含同步配置").visible_when(move || sync.get()));
    let start = Element::button("备份并重置")
        .small()
        .danger()
        .enabled_when(move || ready.get() && !path.get().is_empty())
        .on_click(move |_| ok.start_reset());
    frame(
        state,
        state.reset_visible,
        "重置为默认设置",
        body,
        vec![start],
    )
}

const RESET_WHAT: &str = "选中的内容会从本机删除，恢复到刚安装时的状态。删除前会先做一次完整备份，\
     之后可用「从备份还原」恢复。";
const RESET_SYNC: &str = "本机配置过数据同步。为避免把这次删除同步到其他设备，重置时会一并清除本机的同步配置，\
     云端和其他设备上的数据不受影响。想以后接着同步，请勾选「备份里包含同步配置」；\
     重新加入同步后，云端的配置与词库会再次同步到本机。";

/// 「从备份还原」对话框：选备份包 → 摘要 + 范围 + 同步配置 → 合并（默认）/ 替换（danger）。
pub fn build_backup_restore_dialog(state: &BackupState) -> Element {
    let (inspected, on, configured) = (state.inspected, state.include_sync, state.sync_configured);
    let (has_sync, encrypted) = (state.package_sync, state.package_sync_encrypted);
    let sync = Element::col()
        .width_match()
        .spacing(8)
        .child(
            Element::checkbox("同步配置", on)
                .small()
                .fg_role(Role::Text),
        )
        .child(
            pass_input(state, "备份时设置的同步配置口令")
                .visible_when(move || on.get() && encrypted.get()),
        )
        .child(text(RESTORE_SYNC, Role::TextMuted, 3).visible_when(move || on.get()))
        .child(
            text(LINK_REPLACE_HINT, Role::Warning, 3)
                .visible_when(move || on.get() && configured.get()),
        )
        .visible_when(move || has_sync.get());
    let details = Element::col()
        .width_match()
        .spacing(12)
        .child(
            Element::label_signal(state.restore_summary_msg)
                .font_size(13.0)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(6),
        )
        .child(text("还原范围", Role::TextMuted, 1))
        .children(scope_rows(&state.restore_scope))
        .child(sync)
        .child(unsaved_row(state))
        .visible_when(move || inspected.get());
    let body = Element::col()
        .width_match()
        .spacing(12)
        .child(path_row(
            state,
            "备份包",
            "请选择要还原的备份包",
            BackupState::pick_package,
        ))
        .child(details);
    let action = |label: &str, strategy: &'static str| {
        let st = state.clone();
        Element::button(label)
            .small()
            .enabled_when(move || inspected.get())
            .on_click(move |_| st.start_restore(strategy))
    };
    frame(
        state,
        state.restore_visible,
        "从备份还原",
        body,
        vec![
            action("替换还原", "replace").danger(),
            action("合并还原", "merge"),
        ],
    )
}

const RESTORE_SYNC: &str =
    "还原同步配置需要联网核对存储与密钥；完成后到「同步」页确认本机身份才会开始同步。";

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

    /// 走 mock RPC、手动收后台结果的一套状态；`changes` 记同步页收到的通知。
    struct Rig {
        st: BackupState,
        net: Rc<NetTasks>,
        queue: Queue,
        changes: Rc<RefCell<Vec<Changed>>>,
        _env: std::sync::MutexGuard<'static, ()>,
    }

    impl Rig {
        fn new() -> Self {
            let env = rpc::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            unsafe { std::env::set_var("WIND_RPC_MOCK", "1") };
            let net = Rc::new(NetTasks::default());
            let queue = Queue::default();
            let q = queue.clone();
            net.set_sink(move |m| q.lock().unwrap().push(m));
            let changes = Rc::new(RefCell::new(Vec::new()));
            let c = changes.clone();
            Rig {
                st: BackupState::new(net.clone(), move |x| c.borrow_mut().push(x)),
                net,
                queue,
                changes,
                _env: env,
            }
        }

        fn finish(&self) {
            assert!(self.st.busy.get(), "没有操作在跑");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(m) = self.queue.lock().unwrap().pop() {
                    return self.net.on_done(m);
                }
                assert!(std::time::Instant::now() < deadline, "后台没有回结果");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            unsafe { std::env::remove_var("WIND_RPC_MOCK") };
        }
    }

    fn package(sync: Option<bool>) -> Value {
        let contents: Vec<Value> = sync
            .map(|e| json!({ "type": "sync", "path": "sync/config.json", "meta": { "encrypted": e } }))
            .into_iter()
            .collect();
        json!({ "manifest": { "kind": "backup", "contents": contents } })
    }

    /// 进行中：框关不掉、不接第二个、拒绝关窗；完成后自动关闭并提示。
    #[test]
    fn create_keeps_dialog_until_done() {
        let r = Rig::new();
        let st = &r.st;
        st.open_create();
        assert!(st.create_visible.get());
        r.finish();
        assert!(st.path.get().is_empty() || st.path.get().ends_with(".zip"));
        assert!(st.refuse_close().is_none());

        st.path.set("D:/b.zip".into());
        st.start_create();
        assert!(st.busy.get() && st.refuse_close().is_some());
        st.close(st.create_visible);
        assert!(st.create_visible.get(), "进行中关不掉");
        assert!(!st.run(
            st.create_visible,
            "x",
            "backup.create",
            json!({}),
            |_, _| { panic!("不该执行") }
        ));
        assert!(st.feedback.get().is_none(), "没回结果前不报完成");
        r.finish();
        assert!(!st.create_visible.get());
        assert!(matches!(st.feedback.get(), Some((ToastKind::Success, _))));
    }

    /// 失败：对话框留着并显示原因（哪怕中途按过 Esc），可以改了再试。
    #[test]
    fn failure_stays_in_the_dialog() {
        let r = Rig::new();
        let st = &r.st;
        st.create_visible.set(true);
        st.start_create();
        st.create_visible.set(false); // Esc
        assert!(
            st.settle(st.create_visible, Err("磁盘已满".into()))
                .is_none()
        );
        assert!(!st.busy.get());
        assert!(st.create_visible.get());
        assert!(st.error.get().contains("磁盘已满"));
        assert!(st.feedback.get().is_none());
    }

    /// 同步配置默认不带；带上时口令可留空，但不能太短。
    #[test]
    fn sync_config_is_opt_in_with_optional_passphrase() {
        let r = Rig::new();
        let st = &r.st;
        let build = |encrypting| {
            let mut p = json!({});
            st.add_sync(&mut p, encrypting).map(|()| p)
        };
        assert_eq!(build(true).unwrap(), json!({}));
        st.include_sync.set(true);
        assert_eq!(build(true).unwrap(), json!({ "includeSync": true }));
        st.sync_pass.set("1234567".into());
        assert!(build(true).is_err());
        st.sync_pass.set("12345678".into());
        let full = json!({ "includeSync": true, "syncPassphrase": "12345678" });
        assert_eq!(build(true).unwrap(), full);
        // 还原：没加密的不带口令，加密的必填
        assert_eq!(build(false).unwrap(), json!({ "includeSync": true }));
        st.package_sync_encrypted.set(true);
        assert_eq!(build(false).unwrap(), full);
        st.sync_pass.set(String::new());
        assert!(build(false).is_err());

        // 重新打开回到不带
        st.open_create();
        r.finish();
        assert!(!st.include_sync.get());
    }

    /// 还原：读过摘要才能开始；本机没配过同步才默认勾上包里的同步配置。
    #[test]
    fn restore_reads_package_then_runs() {
        let r = Rig::new();
        let st = &r.st;
        st.open_restore();
        r.finish();
        assert!(!st.inspected.get());
        st.restore_scope.config.set(false);
        st.inspect(Path::new("a.zip"));
        r.finish();
        assert!(st.inspected.get() && !st.package_sync.get());
        assert!(st.restore_scope.sections().is_none(), "每次重置为全选");

        st.on_inspected(&package(Some(true)));
        assert!(st.package_sync_encrypted.get());
        assert!(!st.include_sync.get(), "本机配过，不默认替换");
        st.sync_configured.set(false);
        st.on_inspected(&package(Some(false)));
        assert!(st.include_sync.get());

        st.start_restore("merge");
        r.finish();
        assert!(!st.restore_visible.get());
        assert_eq!(*r.changes.borrow(), [Changed::Data, Changed::SyncRestored]);
        let (_, msg) = st.feedback.get().unwrap();
        assert!(msg.contains("确认本机身份"), "{msg}");

        st.inspected.set(false);
        st.on_inspected(&json!({ "manifest": { "kind": "scheme" } }));
        assert!(!st.inspected.get() && !st.error.get().is_empty());
    }

    /// 只勾同步配置也能还原；什么都不勾不行。
    #[test]
    fn restore_needs_something_selected() {
        let r = Rig::new();
        let st = &r.st;
        for (s, _) in st.restore_scope.all() {
            s.set(false);
        }
        st.start_restore("merge");
        assert!(!st.busy.get() && !st.error.get().is_empty());
        st.include_sync.set(true);
        st.start_restore("merge");
        r.finish();
        assert!(st.error.get().is_empty());
    }

    /// 重置：问清同步状态才能开始；完成后给出备份位置、通知同步页。
    #[test]
    fn reset_reports_backup_path_and_sync_change() {
        let r = Rig::new();
        let st = &r.st;
        st.open_reset();
        assert!(!st.reset_ready.get());
        r.finish();
        assert!(st.reset_ready.get() && st.sync_configured.get());

        st.path.set("D:/b.zip".into());
        st.start_reset();
        assert!(st.reset_visible.get() && st.busy.get());
        r.finish();
        assert!(!st.reset_visible.get());
        assert_eq!(*r.changes.borrow(), [Changed::Data, Changed::SyncCleared]);
        assert!(st.reset_desc.get().contains("D:/b.zip"));
        assert!(matches!(st.feedback.get(), Some((ToastKind::Success, _))));
    }
}
