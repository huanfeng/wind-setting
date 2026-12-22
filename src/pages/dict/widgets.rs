//! 词库窗里各类「库」（用户分库、短语分库、短语组）共用的界面件：中栏勾选行、设置对话框及其
//! 信息行、失败会退回的勾选框，以及读 RPC 返回的取值小函数。

use serde_json::Value;
use windui::prelude::*;

use super::dialogs::{dialog_body, dialog_footer, dialog_frame, dialog_header};
use super::sidebar::selectable;

/// 中栏行高，同主窗二级导航。
pub(crate) const NAV_ROW_H: i32 = 30;
/// 中栏行内左右内边距，同主窗二级导航。
pub(crate) const NAV_ROW_PAD_X: i32 = 10;
/// 中栏勾选框那一列的宽度：没有勾选框的行空着，名字仍对齐。
pub(crate) const NAV_CHECK_W: i32 = 20;

const SETTINGS_W: i32 = 520;
const CARD_LABEL_W: i32 = 72;

// ── RPC 返回取值 ─────────────────────────────────────────

pub(crate) fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

pub(crate) fn u64_of(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

pub(crate) fn bool_of(v: &Value, k: &str, default: bool) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(default)
}

pub(crate) fn strings_of(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

// ── 勾选框 ───────────────────────────────────────────────

/// 点了立即写入的勾选框：`write(新值)` 返回 `false`（写失败）时退回原状。
pub(crate) fn live_checkbox(
    label: impl Into<String>,
    on: Signal<bool>,
    write: impl Fn(bool) -> bool + 'static,
) -> Element {
    Element::checkbox(label.into(), on)
        .small()
        .on_toggle(move |_| {
            let next = !on.get();
            on.set(next);
            if !write(next) {
                on.set(!next);
            }
        })
}

// ── 中栏 ─────────────────────────────────────────────────

/// 中栏一行的名字。字重两态相同：加粗的中文糊，且选中时文字会横移。
pub(crate) fn nav_label(text: impl Into<String>, active: bool) -> Element {
    Element::label(text.into())
        .font_size(12.5)
        .font_weight(500)
        .fg_role(if active {
            Role::Accent
        } else {
            Role::TextMuted
        })
        .weight(1.0)
        .max_lines(1)
        .truncate(Truncate::End)
        .height(17)
}

/// 中栏行尾的条数。
pub(crate) fn nav_count(n: u64) -> Element {
    Element::label(n.to_string())
        .font_size(11.0)
        .fg_role(Role::TextDisabled)
        .max_lines(1)
}

/// 文件有问题的标记。
pub(crate) fn nav_warn() -> Element {
    Element::label("⚠").font_size(11.0).fg_role(Role::Warning)
}

/// 中栏一行的骨架（选中样式见 `selectable`）。
pub(crate) fn nav_row_frame() -> Element {
    Element::row()
        .width_match()
        .height(NAV_ROW_H)
        .corner(7.0)
        .cross(Align::Center)
        .spacing(4)
        .padding_xy(NAV_ROW_PAD_X, 0)
}

/// 中栏里可单独开关的一项。
pub(crate) struct NavCheck {
    pub label: String,
    pub tip: String,
    pub enabled: bool,
    pub warn: bool,
    pub count: u64,
    /// 不能单独开关：勾选框置灰，悬停显示这句说明。
    pub locked: Option<&'static str>,
}

/// 勾选框 + 名字 + 条数的一行；`set_enabled` 返回是否写成功。
pub(crate) fn nav_check_row(
    d: NavCheck,
    is_selected: impl Fn() -> bool + Clone + 'static,
    on_click: impl Fn() + 'static,
    set_enabled: impl Fn(bool) -> bool + Clone + 'static,
) -> Element {
    // 选中 / 未选中两套行共用一个信号
    let on = signal(d.enabled);
    selectable(NAV_ROW_H, is_selected, on_click, move |active| {
        let check = live_checkbox("", on, set_enabled.clone());
        let check = match d.locked {
            Some(why) => check.enabled(false).tooltip(why),
            None => check.tooltip("启用"),
        };
        let mut row = nav_row_frame()
            .tooltip(d.tip.clone())
            .child(
                Element::row()
                    .width(NAV_CHECK_W)
                    .cross(Align::Center)
                    .child(check),
            )
            .child(nav_label(d.label.clone(), active));
        if d.warn {
            row = row.child(nav_warn());
        }
        row.child(nav_count(d.count))
    })
}

// ── 设置对话框 ───────────────────────────────────────────

/// 设置里的一行：左侧标签 + 右侧内容。
pub(crate) fn card_row(label: &str, value: Element) -> Element {
    Element::row()
        .width_match()
        .cross(Align::Start)
        .spacing(8)
        .child(
            Element::label(label)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .width(CARD_LABEL_W),
        )
        .child(value.weight(1.0))
}

pub(crate) fn card_text(text: impl Into<String>, role: Role) -> Element {
    Element::label(text.into())
        .font_size(12.5)
        .fg_role(role)
        .max_lines(3)
        .width_match()
}

/// 点了立即生效的设置对话框：只有「关闭」，右上角带 ×；正文随 `epoch` 重建。
pub(crate) fn live_settings_dialog(
    title: Signal<String>,
    visible: Signal<bool>,
    epoch: Signal<Vec<u64>>,
    build: impl Fn() -> Element + 'static,
) -> Element {
    let body = dialog_body().child(Element::host_signal(epoch, move |_| build()).width_match());
    let footer = dialog_footer().child(Element::leaf().weight(1.0)).child(
        Element::button("关闭")
            .small()
            .on_click(move |_| visible.set(false)),
    );
    let frame = dialog_frame(SETTINGS_W, dialog_header(title), body, Some(footer));
    Element::dialog_closable(visible, frame, move |_| visible.set(false))
}
