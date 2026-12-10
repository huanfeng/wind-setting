//! 「同步密钥」：服务器卡里的一行 + 查看与更换的对话框。数据同步与设备互联共用的唯一根密钥（核心设计 `sync-clipboard.md` §3.7）。
//!
//! 密钥相同即同一个互联圈，也是同步库的加密密钥。对话框给显示（默认遮住）、复制、指定与生成；
//! 「重新生成」核心没有入口，随机数不放设置端，本版不做。
//!
//! 纯函数（输入容错、格式预检、遮罩、各状态可用操作、核心错误 → 界面动作）都在本文件上半，
//! 预检只用来即时提示，权威校验在核心：发出去的是用户输入原样，空白与连字符由核心容错。

use serde_json::{Value, json};
use windui::prelude::*;

use super::dialogs::{btn, btn2, dialog_frame_w, field, muted, tone};
use super::model::*;
use super::{SyncUi, page::KEY_TITLE};
use crate::rpc;
use crate::widgets::{CardItem, setting_row};

// ───────────────────────────── 文案 ─────────────────────────────

pub(super) const KEY_CARD_DESC: &str = "加密数据同步与设备互联的全部内容；密钥相同即为同一个圈";
pub(super) const ROW_KEY: &str = "同步密钥";
pub(super) const BTN_KEY_OPEN: &str = "查看与更换…";
pub(super) const SET_TITLE: &str = "更换密钥";
pub(super) const ROW_CIRCLE: &str = "互通圈";
pub(super) const NO_KEY_DESC: &str = "生成一把，或指定你已有的";
pub(super) const BTN_GENERATE: &str = "生成";
pub(super) const BTN_COPY: &str = "复制";
pub(super) const COPIED_TOAST: &str = "已复制。密钥能解开你的同步数据，勿发给他人";
pub(super) const SET_PLACEHOLDER: &str = "粘贴 52 位同步密钥";
pub(super) const SET_INTRO: &str = "粘贴一把已有的同步密钥，可含空格、换行与连字符。";
pub(super) const SET_NOTE_CIRCLE: &str = "设置后本机会离开当前互联圈，与原来圈里的设备不再互通。";
pub(super) const SET_NOTE_LOCKED: &str =
    "本机已在用同步库，不能直接换：下一步到「重置远端」，用这把密钥重建远端同步库。";
pub(super) const BTN_SET: &str = "设置";
pub(super) const BTN_TO_RESET: &str = "前往重置远端…";
pub(super) const LEAVE_TITLE: &str = "离开当前互联圈";
pub(super) const LEAVE_TEXT: &str = "设置后本机会离开当前互联圈，与原来圈里的设备不再互通。";
pub(super) const RESET_KEY_LABEL: &str = "使用指定密钥（留空则随机生成）";

// ───────────────────────────── 纯函数 ─────────────────────────────

/// 同步密钥的字符数（base32，不含连字符）。
pub(crate) const KEY_CHARS: usize = 52;

/// 整理粘贴来的密钥：去掉空白与各种连字符、转小写。
pub(crate) fn clean_key(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '－' | '—' | '–'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_base32(c: char) -> bool {
    c.is_ascii_lowercase() || ('2'..='7').contains(&c)
}

/// 本地格式预检的结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyCheck {
    Empty,
    Valid,
    Short(usize),
    Long(usize),
    BadChar(char),
}

/// 长度 52、字符 `a-z2-7`。只用于即时提示，通过与否不代替核心的校验（弱密钥只有核心判得了）。
pub(crate) fn precheck(input: &str) -> KeyCheck {
    let c = clean_key(input);
    if c.is_empty() {
        return KeyCheck::Empty;
    }
    if let Some(bad) = c.chars().find(|ch| !is_base32(*ch)) {
        return KeyCheck::BadChar(bad);
    }
    match c.chars().count() {
        n if n < KEY_CHARS => KeyCheck::Short(n),
        n if n > KEY_CHARS => KeyCheck::Long(n),
        _ => KeyCheck::Valid,
    }
}

/// 预检的提示；没问题（或还没输入）为空串。
pub(crate) fn precheck_hint(check: &KeyCheck) -> String {
    match check {
        KeyCheck::Empty | KeyCheck::Valid => String::new(),
        KeyCheck::Short(n) => format!("已输入 {n} 位，还差 {} 位", KEY_CHARS - n),
        KeyCheck::Long(n) => format!("已输入 {n} 位，多了 {} 位", n - KEY_CHARS),
        KeyCheck::BadChar(c) => format!("含无效字符「{c}」，只有字母与数字 2–7"),
    }
}

/// 区块何时显示：数据同步开着、设备互联总开关开着，或本机已有密钥。
pub(crate) fn key_card_shown(sync_on: bool, hub_on: bool, state: KeyState) -> bool {
    sync_on || hub_on || state != KeyState::None
}

/// 各密钥状态下区块里有哪些操作。没有「重新生成」：核心没有这个入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyActions {
    /// 显示 / 复制密钥与圈号。
    pub show_key: bool,
    /// 「生成」：只有还没有密钥时。
    pub generate: bool,
    /// 「指定密钥…」：任何状态都给（锁定态走重置远端）。
    pub specify: bool,
}

pub(crate) fn key_actions(state: KeyState) -> KeyActions {
    let has = state != KeyState::None;
    KeyActions {
        show_key: has,
        generate: !has,
        specify: true,
    }
}

/// 点「设置」之后怎么走。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetPlan {
    /// 直接调 `set_key`。
    Direct,
    /// 先弹「离开互联圈」确认，确认后带 `confirm: true`。
    ConfirmLeave,
    /// 锁定态不调 `set_key`，转去「重置远端」并带上这把密钥。
    GoReset,
}

pub(crate) fn set_plan(state: KeyState) -> SetPlan {
    match state {
        KeyState::None | KeyState::Free => SetPlan::Direct,
        KeyState::Circle => SetPlan::ConfirmLeave,
        KeyState::Locked => SetPlan::GoReset,
    }
}

/// 指定密钥对话框里的说明（按状态）。
pub(crate) fn set_note(state: KeyState) -> &'static str {
    match state {
        KeyState::Circle => SET_NOTE_CIRCLE,
        KeyState::Locked => SET_NOTE_LOCKED,
        _ => "",
    }
}

/// 核心 `set_key` 错误文案对应的界面动作；错误是纯字符串，按子串识别。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SetKeyErr {
    /// 在互联圈里没带确认：弹确认框。
    ConfirmLeave,
    /// 锁定态：引导到「重置远端」。
    UseReset,
    /// 密钥太规律：原样提示。
    Weak(String),
    /// 其余（格式错等）：原样提示。
    Other(String),
}

pub(crate) fn classify_set_error(e: &str) -> SetKeyErr {
    if e.contains("confirm_leave_circle") {
        SetKeyErr::ConfirmLeave
    } else if e.contains("重置远端") {
        SetKeyErr::UseReset
    } else if e.contains("太规律") {
        SetKeyErr::Weak(e.to_string())
    } else {
        SetKeyErr::Other(e.to_string())
    }
}

/// `set_key` 的命令；`confirm` 只在用户确认离开互联圈后带。密钥原样转发，格式整理交给核心。
pub(crate) fn set_key_steps(input: &str, confirm: bool) -> Vec<Step> {
    let mut args = json!({ "key": input.trim() });
    if confirm {
        args["confirm"] = json!(true);
    }
    vec![("sync.command", json!({ "op": "set_key", "args": args }))]
}

/// 重置远端的参数里补上用户指定的密钥；留空不带，由核心随机生成。
pub(crate) fn with_reset_key(mut args: Value, key_input: &str) -> Value {
    let k = key_input.trim();
    if !k.is_empty() {
        args["key"] = json!(k);
    }
    args
}

// ───────────────────────────── 界面状态 ─────────────────────────────

fn set_changed<T: Clone + PartialEq + 'static>(s: Signal<T>, v: T) {
    if s.get() != v {
        s.set(v);
    }
}

impl SyncUi {
    /// 随同步状态更新：圈号、说明行与密钥本身（状态或圈号变了才重读）。
    pub(super) fn update_key_card(&self) {
        let (state, circle) = {
            let st = self.last_status.borrow();
            (st.key_state, st.circle.clone())
        };
        set_changed(self.key_circle, circle.clone());
        if state == KeyState::None {
            *self.key_fetched.borrow_mut() = None;
            if !self.key_card.get().is_empty() {
                self.key_card.set(String::new());
            }
            return;
        }
        let sig = (state, circle);
        if self.key_fetched.borrow().as_ref() == Some(&sig) {
            return;
        }
        if rpc::is_mock() {
            *self.key_fetched.borrow_mut() = Some(sig);
            if let Ok(v) = rpc::call_core("sync.command", &json!({ "op": "export_key" })) {
                self.key_card.set(key_from_reply(&v).unwrap_or_default());
            }
        } else if !self.busy.get() && self.tx.borrow().is_some() {
            *self.key_fetched.borrow_mut() = Some(sig);
            self.run("export_key", vec![("export_key", json!({}))]);
        }
    }

    /// `export_key` 回执：读到了就放进区块，没读到留空（占位「正在读取…」，不弹错）。
    pub(super) fn on_key_exported(&self, key: Option<String>) {
        self.key_card.set(key.unwrap_or_default());
    }

    /// 改了密钥的命令成功后要重读密钥。
    pub(super) fn forget_key_fetch(&self) {
        *self.key_fetched.borrow_mut() = None;
    }

    fn generate_key(&self) {
        self.run("create_key_local", vec![("create_key_local", json!({}))]);
    }

    pub(super) fn open_key_dialog(&self) {
        self.key_set_input.set(String::new());
        self.key_set_err.set(String::new());
        self.key_set_hint.set(String::new());
        self.key_set_note
            .set(set_note(self.clip.key_state.get()).to_string());
        self.key_set_dialog.set(true);
        // 区块在后台随状态读密钥；没读到（或读失败过）就再读一次
        if self.key_card.get().is_empty() {
            self.forget_key_fetch();
            self.update_key_card();
        }
    }

    pub(super) fn close_key_set(&self) {
        if self.busy.get() {
            return;
        }
        self.key_set_dialog.set(false);
        self.key_leave_dialog.set(false);
        self.key_set_input.set(String::new());
    }

    /// 输入变了：更新即时提示，并撤掉上一次核心给的错误。
    pub(super) fn on_key_set_input(&self) {
        set_changed(
            self.key_set_hint,
            precheck_hint(&precheck(&self.key_set_input.get())),
        );
        set_changed(self.key_set_err, String::new());
    }

    pub(super) fn on_reset_key_input(&self) {
        set_changed(
            self.reset_key_hint,
            precheck_hint(&precheck(&self.reset_key_input.get())),
        );
    }

    /// 对话框里点「设置」/「前往重置远端…」：按状态分流，锁定态绝不调 `set_key`。
    pub(super) fn submit_key_set(&self) {
        if self.busy.get() || self.key_set_input.get().trim().is_empty() {
            return;
        }
        match set_plan(self.clip.key_state.get()) {
            SetPlan::Direct => self.send_set_key(false),
            SetPlan::ConfirmLeave => self.key_leave_dialog.set(true),
            SetPlan::GoReset => self.go_reset_with_key(),
        }
    }

    pub(super) fn confirm_key_leave(&self) {
        if self.busy.get() {
            return;
        }
        self.key_leave_dialog.set(false);
        self.send_set_key(true);
    }

    fn send_set_key(&self, confirm: bool) {
        self.key_set_err.set(String::new());
        let steps = set_key_steps(&self.key_set_input.get(), confirm);
        self.run_steps("set_key", steps);
    }

    /// 锁定态：把粘贴的密钥带进「重置远端」的输入框并打开它。
    fn go_reset_with_key(&self) {
        let key = self.key_set_input.get();
        self.key_set_dialog.set(false);
        self.key_set_input.set(String::new());
        self.open_reset_dialog();
        self.reset_key_input.set(key);
        self.on_reset_key_input();
    }

    pub(super) fn key_dialogs_open(&self) -> bool {
        self.key_set_dialog.get() || self.key_leave_dialog.get()
    }

    /// `set_key` 成功：收框，提示是否有变化。
    pub(super) fn on_key_set_ok(&self) {
        self.key_set_dialog.set(false);
        self.key_leave_dialog.set(false);
        self.key_set_input.set(String::new());
        self.forget_key_fetch();
    }

    /// `set_key` 失败：按核心文案分流（见 [`classify_set_error`]）。
    pub(super) fn on_key_set_failed(&self, e: &str) {
        match classify_set_error(e) {
            SetKeyErr::ConfirmLeave => {
                self.key_leave_dialog.set(true);
            }
            SetKeyErr::UseReset => {
                self.key_leave_dialog.set(false);
                self.key_set_note.set(SET_NOTE_LOCKED.to_string());
                self.key_set_err.set(e.to_string());
            }
            SetKeyErr::Weak(m) | SetKeyErr::Other(m) => {
                self.key_leave_dialog.set(false);
                self.key_set_err.set(m);
            }
        }
    }
}

// ───────────────────────────── 界面 ─────────────────────────────

fn vis(f: impl Fn() -> bool + 'static) -> crate::widgets::Vis {
    std::rc::Rc::new(f)
}

fn value(text: Signal<String>) -> Element {
    Element::label_signal(text)
        .font_size(13.0)
        .fg_role(Role::TextMuted)
        .max_lines(1)
}

/// 服务器卡里的「同步密钥」一行何时显示的判据。
pub(super) fn row_vis(ui: &SyncUi) -> crate::widgets::Vis {
    let (sync_on, hub_on, state) = (ui.enabled, ui.clip.enabled, ui.clip.key_state);
    vis(move || key_card_shown(sync_on.get(), hub_on.get(), state.get()))
}

/// 服务器卡里的「同步密钥」一行：一个按钮打开查看与更换的对话框。
pub(super) fn key_row(ui: &SyncUi) -> CardItem {
    let (busy, u) = (ui.busy, ui.clone());
    CardItem::RowWhen(
        setting_row(
            ROW_KEY,
            Some(KEY_CARD_DESC),
            btn2(BTN_KEY_OPEN)
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.open_key_dialog()),
        ),
        row_vis(ui),
    )
}

/// 「同步密钥」对话框与「离开互联圈」确认框。
pub(super) fn key_dialogs(ui: &SyncUi) -> Vec<Element> {
    vec![key_set_dialog(ui), key_leave_dialog(ui)]
}

/// 查看（眼睛显示 / 遮住、复制、互通圈号）与更换（指定密钥）合在一个框里。
fn key_set_dialog(ui: &SyncUi) -> Element {
    let (input, hint, err, note, busy) = (
        ui.key_set_input,
        ui.key_set_hint,
        ui.key_set_err,
        ui.key_set_note,
        ui.busy,
    );
    let (state, circle) = (ui.clip.key_state, ui.key_circle);
    let key = ui.key_card;
    let has = move || key_actions(state.get()).show_key;
    let none = move || key_actions(state.get()).generate;
    let (u_in, u_ok, u_close, u_close2, u_gen) =
        (ui.clone(), ui.clone(), ui.clone(), ui.clone(), ui.clone());
    // 输入一变就更新提示，不论值怎么来的（粘贴、键入、清空）
    let watch = crate::pages::dict::reactive::reactive_effect(
        move || input.version(),
        move || u_in.on_key_set_input(),
    );
    let mono = Element::text_input(key, "正在读取…")
        .password()
        .reveal_toggle()
        .read_only()
        .font_family("Consolas")
        .weight(1.0);
    let key_row = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(10)
        .child(mono)
        .child(
            btn2(BTN_COPY)
                .enabled_when(move || !key.get().is_empty())
                .on_click(move |ctx| {
                    ctx.clipboard_set(&key.get());
                    ctx.toast_ok(COPIED_TOAST);
                }),
        )
        .visible_when(has);
    let circle_row = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(10)
        .child(
            Element::label(ROW_CIRCLE)
                .font_size(13.0)
                .fg_role(Role::Text),
        )
        .child(value(circle))
        .visible_when(move || has() && !circle.get().is_empty());
    let no_key = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(10)
        .child(
            Element::label(NO_KEY_DESC)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .weight(1.0),
        )
        .child(
            btn(BTN_GENERATE)
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_gen.generate_key()),
        )
        .visible_when(none);
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .spacing(10)
        .child(muted(KEY_CARD_DESC))
        .child(key_row)
        .child(circle_row)
        .child(no_key)
        .child(Element::divider())
        .child(
            Element::label(SET_TITLE)
                .font_size(13.5)
                .font_weight(600)
                .fg_role(Role::Text),
        )
        .child(muted(SET_INTRO))
        .child(
            Element::text_input(input, SET_PLACEHOLDER)
                .multiline()
                .wrap(true)
                .font_family("Consolas")
                .width_match()
                .height(84),
        )
        .child(watch)
        .child(
            Element::label_signal(hint)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(2)
                .visible_when(move || !hint.get().is_empty() && err.get().is_empty()),
        )
        .child(
            Element::label_signal(err)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(3)
                .visible_when(move || !err.get().is_empty()),
        )
        .child(
            Element::label_signal(note)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(3)
                .visible_when(move || !note.get().is_empty()),
        )
        .child(super::dialogs::busy_line(ui, 0));
    let can = move || !busy.get() && !input.get().trim().is_empty();
    let footer = Element::row()
        .spacing(8)
        .child(
            btn2("关闭")
                .enabled_when(move || !busy.get())
                .on_click(move |_| u_close.close_key_set()),
        )
        .child(
            btn(BTN_SET)
                .enabled_when(can)
                .on_click({
                    let u = u_ok.clone();
                    move |_| u.submit_key_set()
                })
                .visible_when(move || state.get() != KeyState::Locked),
        )
        .child(
            btn(BTN_TO_RESET)
                .enabled_when(can)
                .on_click(move |_| u_ok.submit_key_set())
                .visible_when(move || state.get() == KeyState::Locked),
        );
    Element::dialog_closable(
        ui.key_set_dialog,
        dialog_frame_w(520, KEY_TITLE, body, footer),
        move |_| u_close2.close_key_set(),
    )
}

fn key_leave_dialog(ui: &SyncUi) -> Element {
    let (visible, busy) = (ui.key_leave_dialog, ui.busy);
    let u = ui.clone();
    let body = Element::col()
        .width_match()
        .padding_xy(18, 14)
        .child(tone(LEAVE_TEXT, Role::Warning));
    let footer = Element::row()
        .spacing(8)
        .child(btn2("取消").on_click(move |_| visible.set(false)))
        .child(
            Element::button("确认设置")
                .small()
                .danger()
                .enabled_when(move || !busy.get())
                .on_click(move |_| u.confirm_key_leave()),
        );
    Element::dialog(visible, dialog_frame_w(460, LEAVE_TITLE, body, footer))
}

/// 「重置远端」确认区里的可选密钥输入（留空随机生成）。
pub(super) fn reset_key_field(ui: &SyncUi) -> Element {
    let (input, hint) = (ui.reset_key_input, ui.reset_key_hint);
    let u = ui.clone();
    let watch = crate::pages::dict::reactive::reactive_effect(
        move || input.version(),
        move || u.on_reset_key_input(),
    );
    Element::col()
        .width_match()
        .spacing(4)
        .child(field(
            RESET_KEY_LABEL,
            Element::text_input(input, SET_PLACEHOLDER)
                .font_family("Consolas")
                .width_match(),
        ))
        .child(watch)
        .child(
            Element::label_signal(hint)
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(2)
                .visible_when(move || !hint.get().is_empty()),
        )
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
