//! 统计页 — 输入习惯与效率指标。
//!
//! 与其他页不同，本页主体不是 manifest 驱动的配置表单，而是数据可视化：
//! 一次 [`data::fetch`] 取回快照，页面各块都从这份快照本地聚合，不再各自发 RPC。
//! 唯二的配置项（`stats.enabled` / `stats.track_english`）仍走 manifest 行渲染，
//! 保持与其他页一致的外观与写回路径。
//!
//! **数据区按块重建**：数字、条形图行数都随数据变化，逐个绑 `Signal<String>` 既繁琐又易漏，
//! 故用 [`Element::host_signal`] 把数据区挂在信号上——数据一到就重建子树。
//! 概览 / 输入日历 / 今日时段分布 / 输入详情**各挂一个 host**，而不是整块一个：
//! 二级导航的哨兵在建树时登记，塞进重建闭包里会每刷新一次就多登记一批（见 `build_page`）。
//! 设置区不依赖统计数据，留在宿主外，避免无谓重建。

pub mod charts;
pub mod data;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use windui::core::EventCtx;
use windui::prelude::*;

use crate::pages::dict::reactive::{Feedback, reactive_effect, toast_sink};
use crate::state::AppState;
use crate::widgets::{page, section, setting_row};
use data::{Bar, StatsData};

/// 数据清理的可选范围。`None` = 清空全部。
const PRUNE_OPTIONS: &[(&str, Option<i64>)] = &[
    ("30 天前", Some(30)),
    ("90 天前", Some(90)),
    ("180 天前", Some(180)),
    ("1 年前", Some(365)),
    ("2 年前", Some(730)),
    ("全部数据", None),
];

/// 数据区三态。
#[derive(Clone)]
enum View {
    Loading,
    Failed(String),
    /// `Rc` 承载：`host_signal` 每次重建都会 clone 载荷，180 天明细深拷贝不值当。
    Ready(Rc<StatsData>),
}

/// 后台 → UI 线程的消息（经 `main()` 注册的 `App::channel` 回投）。
pub enum StatsMsg {
    /// 同步设备名册取回：`ids` 是发起时的设备号，用来丢弃过期的应答。
    Roster {
        ids: Vec<String>,
        roster: Option<Vec<(String, String)>>,
    },
}

type RosterFn = fn() -> Option<Vec<(String, String)>>;
/// 后台线程投递消息：生产里包 `App::channel` 的发送端，测试里换成普通通道。
type Post = Arc<dyn Fn(StatsMsg) + Send + Sync>;

/// 待确认的破坏性操作。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pending {
    Idle,
    ClearAll,
    Prune(i64),
}

/// 统计页状态。
#[derive(Clone)]
pub struct StatsState {
    /// 数据区三态（恒 1 个元素，`host_signal` 的载体）。
    view: Signal<Vec<View>>,
    /// 是否已发起过加载——切页只拉一次，来回切换不重复请求。
    loaded: Rc<Cell<bool>>,
    /// 清理范围下拉选中项（索引对应 [`PRUNE_OPTIONS`]）。
    prune_idx: Signal<usize>,
    confirm_visible: Signal<bool>,
    confirm_msg: Signal<String>,
    pending: Rc<Cell<Pending>>,
    feedback: Feedback,
    /// 设备下拉的显示名；空 = 没有他机统计，下拉隐藏。
    device_labels: Signal<Vec<String>>,
    /// 与 `device_labels` 一一对应的 `device` 参数值。
    device_values: Rc<RefCell<Vec<String>>>,
    /// 设备下拉选中项。不持久化：每次进页面回到「全部设备」。
    device_idx: Signal<usize>,
    /// 当前数据对应的设备下拉索引，用来区分「用户切换」与「重载时程序复位」。
    fetched_idx: Rc<Cell<usize>>,
    /// 最近一次重载取到的他机设备号，名册应答据此判断是否过期。
    device_ids: Rc<RefCell<Vec<String>>>,
    post: Rc<RefCell<Option<Post>>>,
    /// 方案 `(id, 显示名)`，由 [`AppState::apply_loaded`] 填充。
    ///
    /// 用信号而非构建期快照：页面树在冷启动 RPC 回来之前就建好了，那时 `state.schemas`
    /// 还是空的——直接快照会让「方案占比」永远显示裸 id。
    pub schema_names: Signal<Vec<(String, String)>>,
}

impl Default for StatsState {
    fn default() -> Self {
        Self::new()
    }
}

impl StatsState {
    pub fn new() -> Self {
        Self {
            view: signal(vec![View::Loading]),
            loaded: Rc::new(Cell::new(false)),
            prune_idx: signal(0),
            confirm_visible: signal(false),
            confirm_msg: signal(String::new()),
            pending: Rc::new(Cell::new(Pending::Idle)),
            feedback: signal(None),
            device_labels: signal(Vec::new()),
            device_values: Rc::new(RefCell::new(Vec::new())),
            device_idx: signal(0),
            fetched_idx: Rc::new(Cell::new(0)),
            device_ids: Rc::new(RefCell::new(Vec::new())),
            post: Rc::new(RefCell::new(None)),
            schema_names: signal(Vec::new()),
        }
    }

    /// 注入后台 → UI 的发送端（`main()` 在 App 构建期调用一次）。
    pub fn set_tx(&self, tx: Sender<StatsMsg>) {
        self.set_post(Arc::new(move |m| {
            let _ = tx.send(m);
        }));
    }

    fn set_post(&self, post: Post) {
        *self.post.borrow_mut() = Some(post);
    }

    /// 后台消息落到界面（UI 线程）。
    pub fn on_msg(&self, msg: StatsMsg) {
        match msg {
            StatsMsg::Roster { ids, roster } => {
                if *self.device_ids.borrow() != ids {
                    return;
                }
                let fetched = self
                    .device_values
                    .borrow()
                    .get(self.fetched_idx.get())
                    .cloned();
                self.apply_devices(&ids, roster.as_deref());
                // 名册只换标签与排序：选中的还是那台设备时同步改记索引，免得被当成用户切换而重取
                let now = self
                    .device_values
                    .borrow()
                    .get(self.device_idx.get())
                    .cloned();
                if now.is_some() && now == fetched {
                    self.fetched_idx.set(self.device_idx.get());
                }
            }
        }
    }

    fn notify(&self, kind: ToastKind, msg: impl Into<String>) {
        self.feedback.set(Some((kind, msg.into())));
    }

    /// 首次进入统计页时拉一次数据。
    fn ensure_loaded(&self) {
        if self.loaded.replace(true) {
            return;
        }
        self.reload();
    }

    /// 重新拉取数据。
    ///
    /// 统计数据同步取：本地 redb 范围扫描 + 一次管道往返，180 天量级在毫秒档。
    /// 设备名册要等同步进程列远端（最慢几十秒），在后台线程取，回来经 [`Self::on_msg`] 换上设备名；
    /// 在此之前下拉显示设备号。
    ///
    /// 供底栏的「刷新数据」按钮调用（见 `shell::build_footer`）。
    pub fn reload(&self) {
        self.reload_with(
            data::fetch_devices,
            |dev| data::fetch(data::DEFAULT_DAYS_BACK, dev),
            data::fetch_roster,
        );
    }

    /// 已经进过本页才重取（没进过的，进去时自会取）。
    pub fn reload_if_loaded(&self) {
        if self.loaded.get() {
            self.reload();
        }
    }

    /// [`Self::reload`] 的可注入版本。
    fn reload_with(
        &self,
        fetch_ids: impl FnOnce() -> Vec<String>,
        fetch: impl Fn(&str) -> Result<StatsData, String>,
        roster: RosterFn,
    ) {
        self.loaded.set(true);
        let ids = fetch_ids();
        self.apply_devices(&ids, None);
        *self.device_ids.borrow_mut() = ids.clone();
        if !ids.is_empty()
            && let Some(post) = self.post.borrow().clone()
        {
            std::thread::spawn(move || {
                post(StatsMsg::Roster {
                    ids,
                    roster: roster(),
                })
            });
        }
        self.refetch_with(fetch);
    }

    /// 刷新设备下拉；原选中的设备不在了就回到「全部设备」。
    fn apply_devices(&self, ids: &[String], roster: Option<&[(String, String)]>) {
        let opts = data::device_options(ids, roster);
        let keep = self
            .device_values
            .borrow()
            .get(self.device_idx.get())
            .and_then(|cur| opts.iter().position(|o| &o.value == cur))
            .unwrap_or(0);
        *self.device_values.borrow_mut() = opts.iter().map(|o| o.value.clone()).collect();
        self.device_labels
            .set(opts.into_iter().map(|o| o.label).collect());
        self.device_idx.set(keep);
    }

    /// 按当前选中的设备取一次数据。`fetch` 注入便于测试。
    fn refetch_with(&self, fetch: impl Fn(&str) -> Result<StatsData, String>) {
        let idx = self.device_idx.get();
        self.fetched_idx.set(idx);
        let device = self
            .device_values
            .borrow()
            .get(idx)
            .cloned()
            .unwrap_or_else(|| "all".to_string());
        match fetch(&device) {
            Ok(d) => self.view.set(vec![View::Ready(Rc::new(d))]),
            Err(e) => self.view.set(vec![View::Failed(e)]),
        }
    }

    /// 下拉选中项变了才重取（不缓存跨设备结果）。
    fn on_device_changed(&self) {
        if self.device_idx.get() != self.fetched_idx.get() {
            self.refetch_with(|dev| data::fetch(data::DEFAULT_DAYS_BACK, dev));
        }
    }

    /// 按下拉选中的范围发起清理，先弹确认（不可恢复）。
    fn request_prune(&self) {
        let (label, days) = PRUNE_OPTIONS[self.prune_idx.get().min(PRUNE_OPTIONS.len() - 1)];
        let (pending, msg) = match days {
            None => (
                Pending::ClearAll,
                "确定要清空全部统计数据吗？此操作不可恢复。".to_string(),
            ),
            Some(d) => (
                Pending::Prune(d),
                format!("确定要清理{label}的统计数据吗？此操作不可恢复。"),
            ),
        };
        self.pending.set(pending);
        self.confirm_msg.set(msg);
        self.confirm_visible.set(true);
    }

    /// 执行已确认的操作，完成后刷新数据。
    fn run_pending(&self) {
        self.confirm_visible.set(false);
        let result = match self.pending.replace(Pending::Idle) {
            Pending::Idle => return,
            Pending::ClearAll => data::clear().map(|()| "统计数据已清空".to_string()),
            Pending::Prune(days) => {
                data::prune_before(days).map(|n| format!("已清理 {n} 天统计数据"))
            }
        };
        match result {
            Ok(msg) => {
                self.notify(ToastKind::Success, msg);
                self.reload();
            }
            Err(e) => self.notify(ToastKind::Error, format!("清理失败: {e}")),
        }
    }

    fn cancel_pending(&self) {
        self.pending.set(Pending::Idle);
        self.confirm_visible.set(false);
    }
}

// ───────────────────────── 页面组装 ─────────────────────────

/// 统计页。
pub fn build_page(state: &AppState, nav: &crate::subnav::SubNav) -> Element {
    let mgr = state.stats_mgr.clone();

    let schema_names = mgr.schema_names;

    // ★ 四块数据区**各挂一个 `host_signal`**，而不是整块数据区一个、里面再拼四块。
    //
    // 二级导航的哨兵是**建树时**登记的（`SubNav::wrap` 当场分配一个分块序号），而
    // `host_signal` 的闭包每次数据变化都会重跑。四块挤在一个 host 里的话，哨兵要么只能
    // 盖住整块（导航就只有「使用统计」一条，等于没分类），要么写进闭包里——那样每刷新
    // 一次就再登记四个新分块，而 `shell` 早在建窗时就把清单快照走了，新登记的永远显示
    // 不出来，`tops` 却在无限变长。拆成四个 host 就没有这个矛盾：哨兵在外层，重建只
    // 发生在它包着的那一块里面。
    //
    // 代价是 Loading/Failed 这两态得挑一块来显示，否则同一句「加载中…」会出现四遍。
    // 交给「概览」——它在最上面，也是数据没到时唯一该占位的地方。
    let view = mgr.view;
    // 「概览」块：数据没到时由它显示 加载中／失败。
    let overview = Element::host_signal(view, move |v| match v {
        View::Ready(d) => summary_cards(&d),
        View::Loading => hint_row("加载中…"),
        View::Failed(e) => hint_row(&format!("统计数据加载失败：{e}")),
    });
    // 其余三块：数据没到时**整块隐藏**。
    //
    // ⚠ 隐藏而不是返回 `Element::leaf()`。`arrange_linear` 取的是 `visible_children`，
    // 不可见的子节点连同它那一档 `spacing` 一起被跳过；而一个**可见的 0×0 叶子**照样
    // 占一档——那样加载中／失败时「加载中…」下面会凭空多出三段 18px 空白。
    // 可见性必须挂在 `nav.wrap` **外面**：wrap 出来的 stack 自己是可见的，只把里面那层
    // 藏掉，stack 仍然是 col 的一个可见子节点，spacing 照吃不误。
    let ready_now = move || view.with(|v| matches!(v.first(), Some(View::Ready(_))));
    let data_block = |label: &str, ready: Rc<dyn Fn(&StatsData) -> Element>| {
        let host = Element::host_signal(view, move |v| match v {
            View::Ready(d) => ready(&d),
            _ => Element::leaf(),
        });
        // `wrap_when` 而不是 `wrap` + 外挂 visible_when：块隐藏时**导航里那一条也要跟着
        // 不出**，否则用户点下去只会滚到一个 0 高度的空点（哨兵在不可见子树里不认领
        // 请求，那条请求还会一直挂着，等数据到了再毫无来由地跳一下）。
        nav.wrap_when(label, 0, host, ready_now)
    };

    // 刷新入口在底栏（`shell::build_footer`，仅本页可见）：页内浮层要么挡内容、
    // 要么得在页尾留一块专供让位的空白，而底栏本就是全局操作区，天然常驻可点。
    let top = Element::col()
        .width_match()
        .spacing(12)
        .child(device_picker(&mgr))
        .child(overview);
    let body = Element::col()
        .width_match()
        .spacing(18)
        // 搜索锚点：「使用统计」落在概览块，「清空统计数据」落在设置卡。
        .child(nav.wrap(
            "概览",
            0,
            crate::search::anchor::wrap(top, "stats:overview", state.jump),
        ))
        // 数据不足一天时 `calendar_section` 返回 None（画不出格子），块内为空。
        .child(data_block(
            "输入日历",
            Rc::new(|d| calendar_section(d).unwrap_or_else(Element::leaf)),
        ))
        .child(data_block("今日时段分布", Rc::new(hours_section)))
        .child(data_block(
            "输入详情",
            Rc::new(move |d| detail_section(d, &schema_names.get())),
        ))
        .child(nav.wrap(
            "统计设置",
            0,
            crate::search::anchor::wrap(settings_section(state), "stats:settings", state.jump),
        ))
        .child(load_effect(state));

    page(body)
}

/// 顶部「设备」下拉：只在有他机统计时显示；切换即重取数据。
fn device_picker(mgr: &StatsState) -> Element {
    let labels = mgr.device_labels;
    let m = mgr.clone();
    let on_change = reactive_effect(move || m.device_idx.version(), {
        let m = mgr.clone();
        move || m.on_device_changed()
    });
    Element::row()
        .cross(Align::Center)
        .spacing(8)
        .child(Element::label("设备").font_size(13.0).fg_role(Role::Text))
        .child(Element::dropdown_signal(labels, mgr.device_idx).min_width(160))
        .child(on_change)
        .visible_when(move || labels.with(|l| !l.is_empty()))
}

/// 切到统计页时懒加载。
///
/// `reactive_effect` 以构建时版本为基线、构建帧不触发，故这里额外判一次当前 tab——
/// 覆盖「`--page stats` 直接进本页」的冷启动路径（那时 tab 已是终值，不会再有版本变化）。
fn load_effect(state: &AppState) -> Element {
    let tab = state.tab;
    let target = crate::cli::page_to_index("stats");
    let mgr = state.stats_mgr.clone();
    if target == Some(tab.get()) {
        mgr.ensure_loaded();
    }
    let mgr_eff = mgr;
    reactive_effect(
        move || tab.version(),
        move || {
            if target == Some(tab.get()) {
                mgr_eff.ensure_loaded();
            }
        },
    )
}

/// 今日时段分布卡片。今日无输入时给空态提示而非一排空柱。
fn hours_section(d: &StatsData) -> Element {
    let today = d.today();
    let total = today.map_or(0, |t| t.total);
    let body = if total == 0 {
        hint_row("今日暂无输入")
    } else {
        charts::hour_bars(today.map_or([0; 24], |t| t.hours), total)
    };
    section("今日时段分布", vec![body.padding_xy(0, 12)])
}

/// 输入日历卡片。无数据时整块不渲染。
///
/// 两张图的悬停详情都走框架 tooltip 浮层（`Widget::tooltip`），故卡片里没有
/// 额外的说明行——部件高度恒定，鼠标划过时布局不会上下跳。
fn calendar_section(d: &StatsData) -> Option<Element> {
    let first = d.days.first()?;
    let first_weekday = data::weekday_mon0(data::parse_key(&first.date)?);
    let days: Vec<(String, u32)> = d.days.iter().map(|x| (x.date.clone(), x.total)).collect();

    Some(section(
        "输入日历",
        vec![
            Element::col()
                .width_match()
                .padding_xy(0, 12)
                .child(charts::heatmap(days, first_weekday)),
        ],
    ))
}

/// 加载中 / 失败的居中提示。
fn hint_row(text: &str) -> Element {
    Element::label(text)
        .font_size(13.0)
        .fg_role(Role::TextMuted)
        .width_match()
        .padding_xy(0, 40)
        .text_align(Align::Center)
}

// ───────────────────────── 数字卡片 ─────────────────────────

/// 一张数字卡片：大字数值 + 标签 + 可选补充行。
///
/// 内边距与字号偏紧：四张卡片等分一行，在 560px 最小窗口下每列只剩 ~75px，
/// 再宽松一点「59.6万」这类值就会被省略号吃掉。
fn stat_card(value: String, label: &str, detail: Vec<String>) -> Element {
    let mut col = Element::col()
        .width_match()
        .cross(Align::Center)
        .spacing(3)
        .padding_xy(4, 14)
        .corner(13.0)
        .bg_role(Role::Surface)
        .border_role(Role::Border, 1)
        .child(
            Element::label(value)
                .font_size(20.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .width_match()
                .max_lines(1)
                .truncate(Truncate::End)
                .text_align(Align::Center)
                .height(28),
        )
        .child(
            Element::label(label)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .width_match()
                .max_lines(1)
                .text_align(Align::Center)
                .height(16),
        );
    for t in detail {
        col = col.child(
            Element::label(t)
                .font_size(11.0)
                .fg_role(Role::TextSubtle)
                .width_match()
                .max_lines(1)
                .truncate(Truncate::End)
                .text_align(Align::Center)
                .height(15),
        );
    }
    col
}

/// 四张概览卡片：今日 / 累计 / 日均 / 连续。
fn summary_cards(d: &StatsData) -> Element {
    let s = &d.summary;
    // 今日分类拆两行（中英 / 符数）：四张卡片等分一行，一行塞四项在窄窗口下必被省略。
    // 今日明细缺失时退回 summary 的中英两项（core 的 summary 只带这两个分类）。
    let today_detail = match d.today() {
        Some(t) if t.total > 0 => vec![
            format!(
                "中{} 英{}",
                data::format_num(t.chinese as u64),
                data::format_num(t.english as u64)
            ),
            format!(
                "符{} 数{}",
                data::format_num(t.punct as u64),
                data::format_num(t.other as u64)
            ),
        ],
        _ if s.today_chinese + s.today_english > 0 => vec![format!(
            "中{} 英{}",
            data::format_num(s.today_chinese as u64),
            data::format_num(s.today_english as u64)
        )],
        _ => Vec::new(),
    };
    Element::grid(
        4,
        12,
        vec![
            stat_card(
                data::format_num(s.today_chars as u64),
                "今日输入",
                today_detail,
            ),
            stat_card(
                data::format_num(s.total_chars),
                "累计输入",
                vec![format!("{} 天", s.active_days)],
            ),
            stat_card(data::format_num(s.daily_avg as u64), "日均输入", Vec::new()),
            stat_card(
                s.streak_current.to_string(),
                "连续天数",
                vec![format!("最长 {} 天", s.streak_max)],
            ),
        ],
    )
}

// ───────────────────────── 输入详情 ─────────────────────────

/// 详情格：左标签 + 右数值，淡底圆角块。
///
/// 弹性给右侧数值而非左侧标签：窄窗口下放不下时该截断的是数值尾巴（多为日期后缀），
/// 标签被吃成「..」则整行失去意义。
fn detail_item(label: &str, value: String) -> Element {
    Element::row()
        .width_match()
        .cross(Align::Center)
        .spacing(8)
        .padding_xy(10, 7)
        .corner(7.0)
        .bg_role(Role::SurfaceAlt)
        .child(
            Element::label(label)
                .font_size(12.5)
                .fg_role(Role::TextMuted)
                .max_lines(1),
        )
        .child(
            Element::label(value)
                .font_size(12.5)
                .font_weight(600)
                .fg_role(Role::Text)
                .weight(1.0)
                .max_lines(1)
                .truncate(Truncate::End)
                .text_align(Align::End),
        )
}

/// 小标题（详情卡片内的分组标题，比 section_header 轻一档）。
fn sub_title(text: &str) -> Element {
    Element::label(text)
        .font_size(12.5)
        .font_weight(600)
        .fg_role(Role::TextMuted)
        .width_match()
        .max_lines(1)
        .height(18)
        .margin_xy(0, 4)
}

/// 一组占比条（标题 + 若干行）。
///
/// `min_items` 之下整组不渲染：方案占比传 2——只有一个方案时永远是 100%，
/// 一根满格的条没有任何信息量（`data::schema_bars` 已滤掉零输入的方案）。
fn bar_group(
    title: &str,
    bars: &[Bar],
    color: charts::ChartColor,
    min_items: usize,
) -> Option<Element> {
    if bars.len() < min_items.max(1) {
        return None;
    }
    let mut col = Element::col()
        .width_match()
        .spacing(4)
        .child(sub_title(title));
    for b in bars {
        col = col.child(charts::bar_row(&b.label, b.pct, color));
    }
    Some(col)
}

/// 输入详情卡片：指标格 + 字符分类 / 码长分布 / 方案占比三组占比条。
fn detail_section(d: &StatsData, schema_names: &[(String, String)]) -> Element {
    let s = &d.summary;
    let mut items = vec![
        detail_item(
            "本周",
            format!("{} 字", data::format_num(s.week_chars as u64)),
        ),
        detail_item(
            "本月",
            format!("{} 字", data::format_num(s.month_chars as u64)),
        ),
    ];
    if s.max_day_chars > 0 {
        let date = s.max_day_date.get(5..).unwrap_or(&s.max_day_date);
        items.push(detail_item(
            "最高日",
            format!("{} 字 {date}", data::format_num(s.max_day_chars as u64)),
        ));
    }
    if s.avg_code_len > 0.0 {
        items.push(detail_item("平均码长", format!("{:.2}", s.avg_code_len)));
    }
    if s.first_select_rate > 0.0 {
        items.push(detail_item(
            "首选率",
            format!("{:.1}%", s.first_select_rate * 100.0),
        ));
    }
    for (label, v) in [
        ("今日速度", s.today_speed),
        ("平均速度", s.overall_speed),
        ("历史最快", s.max_speed),
    ] {
        if v > 0 {
            items.push(detail_item(label, format!("{v} 字/分钟")));
        }
    }

    let mut col = Element::col()
        .width_match()
        .spacing(8)
        .child(Element::grid(2, 8, items));

    let name_of = |id: &str| {
        schema_names
            .iter()
            .find(|(sid, _)| sid == id)
            .map_or_else(|| id.to_string(), |(_, n)| n.clone())
    };
    for g in [
        bar_group(
            "字符分类",
            &data::char_category_bars(&d.days),
            charts::AMBER,
            1,
        ),
        bar_group("码长分布", &data::code_len_bars(&d.days), charts::GREEN, 1),
        bar_group(
            "方案占比",
            &data::schema_bars(&d.days, name_of),
            charts::INDIGO,
            2,
        ),
    ]
    .into_iter()
    .flatten()
    {
        col = col.child(g);
    }

    section("输入详情", vec![col.padding_xy(0, 10)])
}

// ───────────────────────── 统计设置 ─────────────────────────

/// 统计设置卡片：manifest 的两个开关 + 刷新 + 数据清理。
fn settings_section(state: &AppState) -> Element {
    let keys: Vec<String> = state
        .manifest
        .sections_of("stats")
        .into_iter()
        .flat_map(|(_, k)| k)
        .collect();
    let (manifest_rows, head) = crate::manifest::section_rows_split(state, &keys);
    let mut rows: Vec<(Element, Option<crate::widgets::Vis>)> =
        manifest_rows.into_iter().map(|r| (r.el, r.vis)).collect();

    let mgr_prune = state.stats_mgr.clone();
    let labels: Vec<&str> = PRUNE_OPTIONS.iter().map(|(l, _)| *l).collect();
    let prune_ctl = Element::row()
        .cross(Align::Center)
        .spacing(8)
        .child(Element::dropdown(labels, state.stats_mgr.prune_idx).min_width(120))
        .child(
            Element::button("清理")
                .small()
                .danger()
                .on_click(move |_| mgr_prune.request_prune()),
        );
    rows.push((
        setting_row(
            "数据清理",
            Some("删除指定范围前的历史数据，不可恢复"),
            prune_ctl,
        ),
        None,
    ));
    rows.push((toast_sink(state.stats_mgr.feedback), None));

    crate::widgets::section_vis("统计设置", rows, head)
}

/// 清理确认对话框（挂在 shell 根层，覆盖整窗）。
pub fn build_stats_confirm_dialog(state: &StatsState) -> Element {
    let visible = state.confirm_visible;
    let s_cancel = state.clone();
    let s_close = state.clone();
    let s_ok = state.clone();

    let body = Element::col().width_match().spacing(8).child(
        Element::label_signal(state.confirm_msg)
            .font_size(13.0)
            .fg_role(Role::Text)
            .width_match()
            .max_lines(4),
    );
    let footer = Element::row()
        .width_match()
        .spacing(8)
        .child(Element::flex_spacer())
        .child(
            Element::button("取消")
                .small()
                .outline_soft()
                .on_click(move |_| s_cancel.cancel_pending()),
        )
        .child(
            Element::button("确定清理")
                .small()
                .danger()
                .on_click(move |_| s_ok.run_pending()),
        );

    Element::dialog_panel(
        visible,
        "确认清理",
        380,
        move |_: &mut EventCtx| s_close.cancel_pending(),
        body,
        footer,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_options_cover_clear_all() {
        // 「全部数据」必须是唯一的 None，否则 request_prune 会把清空误当成按天清理。
        let nones = PRUNE_OPTIONS.iter().filter(|(_, d)| d.is_none()).count();
        assert_eq!(nones, 1);
        assert_eq!(PRUNE_OPTIONS.last().unwrap().0, "全部数据");
    }

    #[test]
    fn request_prune_maps_selection_to_pending() {
        let s = StatsState::new();
        s.prune_idx.set(1); // 90 天前
        s.request_prune();
        assert_eq!(s.pending.get(), Pending::Prune(90));
        assert!(s.confirm_visible.get());
        assert!(s.confirm_msg.get().contains("90 天前"));

        s.prune_idx.set(PRUNE_OPTIONS.len() - 1); // 全部数据
        s.request_prune();
        assert_eq!(s.pending.get(), Pending::ClearAll);
        assert!(s.confirm_msg.get().contains("全部"));
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn device_picker_hidden_without_devices() {
        let s = StatsState::new();
        s.apply_devices(&[], Some(&[]));
        assert!(
            s.device_labels.get().is_empty(),
            "无他机统计时下拉应为空（隐藏）"
        );
        assert_eq!(s.device_idx.get(), 0);
    }

    #[test]
    fn device_picker_lists_all_self_and_peers() {
        let s = StatsState::new();
        let roster = vec![("m1".to_string(), "Mac".to_string())];
        s.apply_devices(&ids(&["m1", "gone"]), Some(&roster));
        assert_eq!(
            s.device_labels.get(),
            vec!["全部设备", "本机", "Mac", "已移除的设备（gone）"]
        );
        assert_eq!(*s.device_values.borrow(), vec!["all", "self", "m1", "gone"]);
        // 名册取不到：显示设备号。
        s.apply_devices(&ids(&["m1"]), None);
        assert_eq!(s.device_labels.get(), vec!["全部设备", "本机", "m1"]);
    }

    #[test]
    fn switching_device_refetches() {
        let s = StatsState::new();
        s.apply_devices(&ids(&["m1"]), None);
        let seen = RefCell::new(Vec::new());
        let f = |dev: &str| {
            seen.borrow_mut().push(dev.to_string());
            Ok(StatsData::default())
        };
        s.refetch_with(f);
        s.device_idx.set(2); // m1
        s.refetch_with(f);
        s.device_idx.set(1); // 本机
        s.refetch_with(f);
        assert_eq!(*seen.borrow(), vec!["all", "m1", "self"]);
        // 重载时设备消失 → 复位到全部设备。
        s.device_idx.set(2);
        s.apply_devices(&ids(&["other"]), None);
        assert_eq!(s.device_idx.get(), 0);
    }

    static ROSTER_THREAD: std::sync::Mutex<Option<std::thread::ThreadId>> =
        std::sync::Mutex::new(None);

    fn slow_roster() -> Option<Vec<(String, String)>> {
        *ROSTER_THREAD.lock().unwrap() = Some(std::thread::current().id());
        Some(vec![("m1".to_string(), "Mac".to_string())])
    }

    /// 名册走 `sync.command list_devices`，最慢几十秒：不能在 UI 线程同步取。
    #[test]
    fn reload_fetches_roster_in_background() {
        let s = StatsState::new();
        let (tx, rx) = std::sync::mpsc::channel();
        s.set_post(Arc::new(move |m| {
            let _ = tx.send(m);
        }));
        s.reload_with(|| ids(&["m1"]), |_| Ok(StatsData::default()), slow_roster);
        // 下拉先用设备号显示，数据照常取。
        assert_eq!(s.device_labels.get(), vec!["全部设备", "本机", "m1"]);
        assert!(matches!(s.view.get().first(), Some(View::Ready(_))));
        s.device_idx.set(2);
        s.fetched_idx.set(2);

        let msg = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_ne!(
            *ROSTER_THREAD.lock().unwrap(),
            Some(std::thread::current().id()),
            "名册不能在 reload 所在线程取"
        );
        s.on_msg(msg);
        assert_eq!(s.device_labels.get(), vec!["全部设备", "本机", "Mac"]);
        assert_eq!(s.device_idx.get(), 2, "名册回来不改选中项");
        assert_eq!(s.fetched_idx.get(), 2, "选中的设备没变，不该重取");
    }

    #[test]
    fn stale_roster_is_ignored() {
        let s = StatsState::new();
        s.apply_devices(&ids(&["m2"]), None);
        *s.device_ids.borrow_mut() = ids(&["m2"]);
        s.on_msg(StatsMsg::Roster {
            ids: ids(&["m1"]),
            roster: Some(vec![("m1".to_string(), "Mac".to_string())]),
        });
        assert_eq!(s.device_labels.get(), vec!["全部设备", "本机", "m2"]);
    }

    #[test]
    fn unchanged_device_idx_does_not_refetch() {
        let s = StatsState::new();
        s.apply_devices(&ids(&["m1"]), None);
        s.refetch_with(|_| Ok(StatsData::default()));
        // 放一个哨兵：若 on_device_changed 误取数，view 会被覆盖成 Ready/Failed。
        s.view.set(vec![View::Loading]);
        s.on_device_changed();
        assert!(matches!(s.view.get().first(), Some(View::Loading)));
    }

    fn bar(label: &str, pct: u32) -> Bar {
        Bar {
            label: label.into(),
            count: pct as u64,
            pct,
        }
    }

    /// 只剩一个方案时占比图恒为 100%，没有信息量——整组不渲染。
    /// 字符分类等单项仍要显示（它表达的是绝对构成，不是相互比较）。
    #[test]
    fn schema_group_needs_at_least_two_entries() {
        let one = vec![bar("五笔 86", 100)];
        let two = vec![bar("五笔 86", 62), bar("全拼·简", 38)];
        assert!(bar_group("方案占比", &one, charts::INDIGO, 2).is_none());
        assert!(bar_group("方案占比", &two, charts::INDIGO, 2).is_some());
        assert!(bar_group("字符分类", &one, charts::AMBER, 1).is_some());
        assert!(bar_group("字符分类", &[], charts::AMBER, 1).is_none());
    }

    #[test]
    fn cancel_clears_pending_action() {
        let s = StatsState::new();
        s.prune_idx.set(0);
        s.request_prune();
        s.cancel_pending();
        assert_eq!(s.pending.get(), Pending::Idle);
        assert!(!s.confirm_visible.get());
    }

    /// 守护：确认框取消后再点「确定」不应重放上一次的操作。
    #[test]
    fn run_pending_is_idempotent_after_cancel() {
        let s = StatsState::new();
        s.request_prune();
        s.cancel_pending();
        s.run_pending(); // pending 已清空 → 直接返回，不触碰 RPC
        assert_eq!(s.pending.get(), Pending::Idle);
        assert!(s.feedback.get().is_none(), "不应产生任何反馈");
    }
}
