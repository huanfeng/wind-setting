//! 「接收文件」确认小窗（`--transfer <id>`，设计见 WindInput `docs/design/sync-transfer.md` §4）。
//!
//! 服务有待确认的文件时拉起设置端并带上 id；设置端已在运行时参数经单实例通道转给已有进程，
//! 由它开本窗（同一 id 只前置已有的那个，见 [`single_key`]）。没在运行时本窗就是 `App` 的窗口，
//! 不建设置主窗。
//!
//! 数据全来自 `sync.status` 的 `transfers`（与传输卡同一份，见 `pages::sync::transfer`）：找不到这一项
//! 时显示「已处理或已过期」；服务不通时显示原因。关窗不等于拒绝，待确认的留给对方等到作废。
//! 只在 `wind_sync_ipc::ANY_FILE` 开启时可达（`cli::parse_transfer` 关着时一律不认）。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use windui::core::EventCtx;
use windui::prelude::*;

use crate::pages::sync::transfer::{RISKY_WARN, WinKind, WinView};
use crate::state::AppState;

/// 窗口标题。
pub const TITLE: &str = "接收文件";
pub(crate) const W: i32 = 440;
pub(crate) const H: i32 = 300;

/// 走秒的间隔；每 [`REFRESH_EVERY`] 次顺带重读一次状态（事件通道断线重连期间靠它补上）。
pub(crate) const TICK: Duration = Duration::from_secs(1);
const REFRESH_EVERY: u32 = 5;

/// 单例键：同一 id 只有一个小窗。
pub(crate) fn single_key(id: &str) -> String {
    format!("transfer:{id}")
}

/// 开（或前置）`id` 的小窗。
pub fn open(ctx: &mut EventCtx, app: &Rc<RefCell<AppState>>, id: &str) {
    let (app_c, id_c) = (app.clone(), id.to_string());
    ctx.open_window(
        Window::new(TITLE, W, H)
            .single(single_key(id))
            .frameless(true)
            .centered(true)
            .min_size(W, H)
            .on_interval(TICK, ticker(app))
            // Ctrl+W 关窗：`App::on_shortcut` 只归主窗，子窗要自己接。
            .on_shortcut(|ctx, ev| {
                if crate::shortcuts::is_close_window(&ev) {
                    ctx.request_close();
                    true
                } else {
                    false
                }
            })
            .content(move || build_content(app_c.clone(), &id_c)),
    );
}

/// 定时器回调：推当前时刻（倒计时），隔几秒重读一次状态。
pub(crate) fn ticker(app: &Rc<RefCell<AppState>>) -> impl FnMut(&mut EventCtx) + 'static {
    let ui = app.borrow().sync.clone();
    let n = Cell::new(0u32);
    move |_ctx| {
        ui.xfer.now.set(now_ms());
        n.set(n.get().wrapping_add(1));
        if n.get().is_multiple_of(REFRESH_EVERY) {
            ui.refresh_status();
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 窗内容：标题栏 + 文件信息 / 状态 + 按钮。
pub fn build_content(app: Rc<RefCell<AppState>>, id: &str) -> Element {
    let ui = app.borrow().sync.clone();
    ui.ensure_transfer_status();
    let x = ui.xfer.clone();
    let view = signal(x.view_of(id));
    let (x_ver, x_eff, id_eff) = (x.clone(), x.clone(), id.to_string());
    let watch = crate::pages::dict::reactive::reactive_effect(
        move || x_ver.version(),
        move || {
            let v = x_eff.view_of(&id_eff);
            if view.get() != v {
                view.set(v);
            }
        },
    );
    let is = move |k: WinKind| move || view.with(|v| v.kind == k);
    let text = |f: fn(&WinView) -> String| view.map(f);

    let info = Element::col()
        .width_match()
        .spacing(6)
        .child(
            Element::label_signal(text(|v| format!("来自 {}", v.from)))
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .max_lines(1),
        )
        .child(
            Element::label_signal(text(|v| v.name.clone()))
                .font_size(15.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(2),
        )
        .child(
            Element::label_signal(text(|v| v.size.clone()))
                .font_size(12.5)
                .fg_role(Role::TextMuted),
        )
        .visible_when(move || view.with(WinView::has_file));

    let body = Element::col()
        .width_match()
        .weight(1.0)
        .padding_xy(20, 16)
        .spacing(10)
        .child(info)
        .child(
            Element::label(RISKY_WARN)
                .font_size(12.5)
                .fg_role(Role::Warning)
                .width_match()
                .max_lines(3)
                .visible_when(move || view.with(|v| v.risky && v.kind == WinKind::Pending)),
        )
        .child(
            Element::label_signal(text(|v| v.left.clone()))
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .visible_when(move || view.with(|v| !v.left.is_empty())),
        )
        .child(
            Element::progress(view.map(|v| v.frac))
                .width_match()
                .height(6)
                .visible_when(is(WinKind::Active)),
        )
        .child(
            Element::label_signal(text(|v| v.status.clone()))
                .font_size(13.0)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(3)
                .visible_when(move || view.with(|v| !v.status.is_empty())),
        )
        .child(
            Element::label_signal(text(|v| v.note.clone()))
                .font_size(12.5)
                .fg_role(Role::Danger)
                .width_match()
                .max_lines(3)
                .visible_when(move || view.with(|v| !v.note.is_empty())),
        )
        .child(watch);

    let op = |label: &str, primary: bool, op: &'static str, kind: WinKind| {
        let (u, id) = (ui.clone(), id.to_string());
        let b = Element::button(label).small();
        let b = if primary { b } else { b.outline_soft() };
        b.enabled_when(move || view.with(|v| v.accept_enabled() || v.cancel_enabled()))
            .visible_when(is(kind))
            .on_click(move |_| u.transfer_op(op, &id))
    };
    let (u_reveal, id_reveal) = (ui.clone(), id.to_string());
    let footer = Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .padding_xy(20, 14)
        .child(Element::leaf().weight(1.0))
        .child(op("拒绝", false, "transfer_reject", WinKind::Pending))
        .child(op("接受", true, "transfer_accept", WinKind::Pending))
        .child(op("取消", false, "transfer_cancel", WinKind::Active))
        .child(
            Element::button("打开所在文件夹")
                .small()
                .visible_when(move || view.with(|v| v.kind == WinKind::Done && v.dir_in))
                .on_click(move |_| u_reveal.reveal_transfer(&id_reveal)),
        )
        .child(
            Element::button("关闭")
                .small()
                .outline_soft()
                .visible_when(move || {
                    view.with(|v| !matches!(v.kind, WinKind::Pending | WinKind::Active))
                })
                .on_click(|ctx| ctx.request_close()),
        );

    Element::col()
        .fill()
        .bg_role(Role::Surface)
        .child(titlebar())
        .child(body)
        .child(footer)
}

/// 精简标题栏：小窗放不下设置窗那条（版本号与三个窗口按钮会把关闭键挤出窗外），只留图标、标题与最小化、关闭。
fn titlebar() -> Element {
    Element::row()
        .width_match()
        .height(40)
        .cross(Align::Stretch)
        .bg_role(Role::SurfaceAlt)
        .window_drag()
        .child(
            Element::row()
                .cross(Align::Center)
                .padding_xy(14, 0)
                .spacing(10)
                .child(crate::widgets::app_icon(24))
                .child(
                    Element::label(TITLE)
                        .font_size(13.0)
                        .font_weight(600)
                        .fg_role(Role::Text),
                ),
        )
        .child(Element::leaf().weight(1.0))
        .child(Element::window_button(WindowButtonKind::Minimize).fg_role(Role::Text))
        .child(Element::window_button(WindowButtonKind::Close).fg_role(Role::Text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_id_maps_to_same_single_key() {
        assert_eq!(single_key("a-1"), single_key("a-1"));
        assert_ne!(single_key("a-1"), single_key("a-2"));
        assert_ne!(single_key("main"), crate::MAIN_SINGLE_KEY, "不与主窗撞键");
    }

    /// 开窗要登记单例键（同 id 只前置），并挂走秒定时器。
    #[test]
    fn open_registers_single_key_and_ticker() {
        let app = Rc::new(RefCell::new(AppState::empty()));
        let res = windui::testing::run_with_ctx(|ctx| open(ctx, &app, "a-1"));
        assert_eq!(res.open_windows.len(), 1);
        assert_eq!(res.open_windows[0].single.as_deref(), Some("transfer:a-1"));
        assert_eq!(res.open_windows[0].intervals.len(), 1, "倒计时要走秒");
    }
}
