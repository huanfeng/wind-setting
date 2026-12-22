//! 搜索索引 —— 「设置界面上所有能被搜到的东西」的清单。
//!
//! 三个来源：
//! 1. **manifest 派生**（约 255 条）：`settings_manifest.toml` 的每个非 hidden 项；
//! 2. **手写页补充**（约 40 条）：方案管理/词库/统计/备份/桌面集成/关于这些手写卡片，
//!    manifest 里没有它们，只能登记；
//! 3. **方案级**（约 10 条）：方案设置对话框里的分节。它们「哪个方案」未定，
//!    故不生成跳转，只给指示信息。
//!
//! ## 为什么 group 不等于 Tab
//!
//! 最容易想当然的一处：以为 manifest 的 `group` 就是页面。实际上
//! - `general` 组渲染在**输入页**（`pages::input_page` 把它 extend 进去）；
//! - `schema` 组的五个 section 分散在方案页的五张卡片上：「主方案设置」一张，
//!   其余四节各成一张引擎卡（`manifest::scheme_config_section`）。
//!
//! 照 group 直接映射到 Tab，搜出来的项会指向一个根本不在那一页的锚点——
//! 跳过去什么也不会发生，且没有任何报错。故此处显式建表 [`placement_of`]，
//! 并由 `sections_have_placement` 守门：新增 (group, section) 组合而忘了登记就测试失败。

#[cfg(test)]
use std::collections::BTreeSet;

use crate::manifest::{MItem, Manifest};

/// 跳转目标 —— 「点了这条结果，界面该发生什么」。
///
/// `anchor` 是字符串键，与页面构建时挂上的锚点一一对应（P2 落地）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JumpTarget {
    /// 页面上直接成行的项：切页 → 滚动 → 闪烁。
    Row { tab: usize, anchor: String },
    /// 对话框内的项：切页 → 滚到宿主行 → 打开对话框 → 闪烁框内那行。
    RowInDialog {
        tab: usize,
        /// 宿主行（那个「设置…」/「码表方案配置」按钮所在行）的锚点。
        host_anchor: String,
        /// 对话框标识，与 `FieldRegistry::dialog_opens` 的键一致。
        dialog: String,
        anchor: String,
    },
    /// 手写页里没有细分锚点的整块：切页 → 闪烁整张卡片。
    Card { tab: usize, anchor: String },
    /// 方案级：跳到方案页，附指示条路径（「哪个方案」要用户自己选）。
    SchemaLevel { hint_path: Vec<String> },
    /// 不在引擎卡上的方案设置项（清单 `on_card = false`）：打开那张卡所绑方案的方案对话框，
    /// 停在 `tab` 页（`SettingsTab` 下标）。没有锚点可落，由跳转副作用汇直接执行。
    SchemeForm { card: String, tab: usize },
    /// 打开词库窗。
    ///
    /// 词库**不是**主窗的一页：它早已迁进独立窗口，主窗那一格只剩个永不显示的占位
    /// （`pages::dict_page` 返回空叶子）。所以词库相关的条目不能切页——切过去是一屏
    /// 空白——只能请求开窗，主窗停在原页不动（与侧栏那个「词库」动作项同一语义）。
    DictWindow,
}

impl JumpTarget {
    /// 目标所在 Tab（`SchemaLevel` 恒为方案页）。
    pub fn tab(&self) -> usize {
        match self {
            Self::Row { tab, .. } | Self::RowInDialog { tab, .. } | Self::Card { tab, .. } => *tab,
            Self::SchemaLevel { .. } | Self::SchemeForm { .. } => page_tab("schema"),
            // 归属上算词库页（`every_page_has_entries` 据此计数），但**不会**被切过去：
            // `jump::request` 对本变体不动 tab。
            Self::DictWindow => page_tab("dict"),
        }
    }
}

/// 一条可被搜到的设置项。
#[derive(Clone, Debug)]
pub struct SearchEntry {
    /// 稳定 id：manifest 项即其 key，手写项用 `<page>:<slug>`，方案级用 `schema-level:<slug>`。
    pub id: String,
    /// 主标题，结果列表首行；**拼音首字母只对它生效**（见 [`crate::search::matcher`]）。
    pub title: String,
    /// 附加检索词：hint 首句、配置 key 末段、别名。只参与子串匹配。
    pub keywords: Vec<String>,
    /// 面包屑，结果列表第二行。
    pub path: Vec<String>,
    pub target: JumpTarget,
    /// 手写条目所属的 `feature:` id（清单项为空）。
    ///
    /// 用户精简清单能在**运行期**藏掉这些手写卡（见 `crate::user_hide`），而索引不折
    /// 用户清单，故结果过滤靠它反查「这一条属于哪块」。清单项为空——它们的隐藏判据
    /// 按 key 从 `Manifest` 取。
    pub feature: &'static str,
}

impl SearchEntry {
    /// 该条目所属的手写卡 `feature:` id（清单项返回 `None`）。
    pub fn target_feature(&self) -> Option<&'static str> {
        Some(self.feature).filter(|f| !f.is_empty())
    }
}

/// 页 id → Tab 下标。走 `cli::page_to_index` 而非字面量：`PAGES` 与 `all_tabs` 的顺序
/// 本就靠约定对齐，这里再手抄一份下标，将来插一页就会指到隔壁那页上。
///
/// 页 id 是本模块写死的常量（都在 `PAGES` 里），故解析不出来属于编程错误，
/// 用 0 兜底并由 `every_page_has_entries` 守门（那条测试对每个页 id 都做了
/// `page_to_index(..).expect(..)`，写错的 id 在那里当场炸）。
fn page_tab(page: &str) -> usize {
    crate::cli::page_to_index(page).unwrap_or(0)
}

/// 一个 (group, section) 的渲染落点。
enum Placement {
    /// 页面上直接成行。
    Page(&'static str),
    /// 方案页四张引擎卡片之一（`pages::SCHEME_ENGINE_CARDS`）。
    SchemeCard {
        /// 卡片标题（如「码表」）。
        label: &'static str,
    },
}

/// 对话框内那一行的锚点后缀。
///
/// 同一个清单项可能**两处都有行**：`dialog_title` 宿主在卡片上留一行
/// 「<标题> …… [设置]」，它自己的控件又在对话框里。两处锚点若用同一个键，
/// 第一跳（滚到入口行）之后第二跳会被卡片上那一行再次认领——框是开了，
/// 闪的却还是外面那一行。
pub const IN_DIALOG_SUFFIX: &str = "#in-dialog";

/// 对话框内那一行的锚点键。
///
/// 渲染成**一整块**、没有单独一行可落的项（见 [`block_anchor_of`]）统一落到块锚点上。
pub fn in_dialog_anchor(key: &str) -> String {
    match block_anchor_of(key) {
        Some(block) => format!("{block}{IN_DIALOG_SUFFIX}"),
        None => format!("{key}{IN_DIALOG_SUFFIX}"),
    }
}

/// 页面上直接成行的项的锚点键。
///
/// 通常就是 key 本身；渲染成**一整块**、没有单独一行可落的项（见 [`block_anchor_of`]）
/// 统一落到块锚点上。[`in_dialog_anchor`] 的页面版，两者只差那个后缀。
pub fn page_anchor(key: &str) -> String {
    block_anchor_of(key).unwrap_or(key).to_string()
}

/// 「这一项没有自己的行，它在某一整块里」——返回那一块的锚点基名。
///
/// 模糊音那一组开关是挤在一个**网格**里的（`manifest::build_fuzzy_row` 的对话框），
/// 每格只有一个 `zh ↔ z` 大小的方块，逐格挂锚点没有意义：闪一个小方块，
/// 用户多半看不见。整块闪一次反而说得清「在这儿」。
/// 模糊音网格的总开关：网格整块显隐以它为准，见 `manifest::scheme_config_section`。
pub const FUZZY_MASTER: &str = "input.fuzzy.enabled";

/// 拼写纠错的总开关：「纠错与提示」一节里那一行带「扩展设置」，规则网格与自定义规则在框里
/// （`correction_ui::build_correction_row`）。
pub const CORRECTION_MASTER: &str = "input.correction.enabled";

/// 「提示来源」那一行的锚点：三个来源勾选挤在同一行里（`correction_ui::build_hint_sources_row`）。
pub const HINT_SOURCES_ANCHOR: &str = "input.correction.hint.sources";

/// 模糊音卡上的「与精确拼音统一词频排序」：卡片上自己的一行，不在拼音对网格里。
pub const FUZZY_EQUAL_RANK: &str = "input.fuzzy.equal_rank";

/// 模糊音网格那一块的项（总开关也算，它的页面锚点同是块锚点）。
fn in_fuzzy_grid(key: &str) -> bool {
    key.starts_with("input.fuzzy.") && key != FUZZY_EQUAL_RANK
}

fn block_anchor_of(key: &str) -> Option<&'static str> {
    if in_fuzzy_grid(key) {
        return Some("input.fuzzy");
    }
    if key.starts_with("input.correction.rules.") {
        return Some("input.correction.rules");
    }
    crate::correction_ui::is_hint_source(key).then_some(HINT_SOURCES_ANCHOR)
}

/// (group, section) → 落点。返回 `None` = 未登记，由守门测试报出。
fn placement_of(group: &str, section: &str) -> Option<Placement> {
    // 方案页五张引擎卡：卡片名取 `pages::SCHEME_ENGINE_CARDS`，面包屑与界面同源。
    if group == "schema"
        && let Some((label, _)) = crate::pages::SCHEME_ENGINE_CARDS
            .iter()
            .find(|(_, s)| *s == section)
    {
        return Some(Placement::SchemeCard { label });
    }
    let p = match (group, section) {
        // ── 方案组其余各节直接成行：主方案设置、临时拼音、临时英文 ──
        ("schema", "主方案设置" | "模糊音" | "临时拼音" | "临时英文") => {
            Placement::Page("schema")
        }
        // ── 其余组：整组落在一页上 ──
        // general 组没有自己的页，跟着 input 页渲染（见模块文档）。
        ("input", _) | ("general", _) => Placement::Page("input"),
        ("keys", _) => Placement::Page("keys"),
        ("ui", _) => Placement::Page("ui"),
        ("theme", _) => Placement::Page("theme"),
        ("advanced", _) => Placement::Page("advanced"),
        ("stats", _) => Placement::Page("stats"),
        _ => return None,
    };
    Some(p)
}

/// 分组 key → 面包屑首段（页面名）。与 `pages::all_tabs` 的标签一致。
fn group_label(group: &str) -> &'static str {
    match group {
        "schema" => "方案",
        // general 组渲染在输入页，面包屑也就该写「输入」——写「常规」会指向一个
        // 界面上根本不存在的页名。
        "input" | "general" => "输入",
        "keys" => "按键",
        "ui" => "外观",
        "theme" => "主题",
        "stats" => "统计",
        "advanced" => "高级",
        _ => "设置",
    }
}

/// 从 manifest 项取附加检索词：hint 首句 + 配置 key 末段。
///
/// hint 只取首句且截断：它是一整段说明，整段进检索词会让「的」「是」这类字
/// 匹配上几乎所有项，把结果列表变成噪音。
fn keywords_of(key: &str, item: &MItem) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(h) = item.hint.as_deref() {
        let head: String = h
            .split(['；', ';', '。', '（', '('])
            .next()
            .unwrap_or(h)
            .chars()
            .take(28)
            .collect();
        if !head.is_empty() {
            out.push(head);
        }
    }
    // 配置 key 的末两段：用户搜 `codetable` / `auto_phrase` 这类英文标识时能命中。
    let tail: Vec<&str> = key.rsplit('.').take(2).collect();
    for t in tail.into_iter().rev() {
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    out
}

/// 由 manifest 派生索引条目。
fn manifest_entries(manifest: &Manifest) -> Vec<SearchEntry> {
    let mut out = Vec::new();
    for key in &manifest.order {
        let Some(item) = manifest.get(key) else {
            continue;
        };
        if item.hidden || item.label.is_empty() {
            continue;
        }
        // 模糊音网格整块以总开关可见与否为准（`manifest::scheme_config_section`），
        // 总开关被定制版藏掉时格子虽未 hidden，界面上也没有那张网格可落。
        if (in_fuzzy_grid(key) || key == FUZZY_EQUAL_RANK) && !manifest.is_visible(FUZZY_MASTER) {
            continue;
        }
        // 与门控开关合并成一行的「设置」按钮没有自己的落点，行锚点归开关；收进别人对话框的项
        // 仍然可搜（落点是那个对话框），不在此跳过。
        if manifest.merged_into_gate(item) {
            continue;
        }
        let Some(placement) = placement_of(&item.group, &item.section) else {
            continue; // 未登记的组合：由 sections_have_placement 报出，不静默塞进索引
        };
        let page_name = group_label(&item.group);
        // 寄居在别人对话框里的项（`dialog_extra_for` / `dialog_group`），面包屑要
        // 带上宿主对话框那一层，否则用户看到的路径会停在卡片上、找不到东西。
        let host = manifest
            .dialog_host_of(item)
            .map(|h| h.key.clone())
            // `dialog_title` 宿主：卡片上只留一行「<标题> …… [设置]」，**它自己的控件
            // 也在框里**（见 `manifest::build_grouped_dialog_row`）。所以它是自己的宿主，
            // 目标该是 RowInDialog——当成 Row 的话，跳过去只滚到入口行就停了，
            // 而寄居在同一个框里的兄弟项却会开框，两者层级不一致。
            .or_else(|| item.dialog_title.as_ref().map(|_| key.clone()))
            // 模糊音的 13 组拼音对没有清单层面的对话框声明（网格是手写的，见
            // `manifest::build_fuzzy_row`），但它们确实在总开关那一行的对话框里。
            .or_else(|| {
                (in_fuzzy_grid(key) && key != FUZZY_MASTER).then(|| FUZZY_MASTER.to_string())
            });
        let (target, mut path) = match placement {
            Placement::Page(page) => {
                let tab = page_tab(page);
                match &host {
                    Some(h) => (
                        JumpTarget::RowInDialog {
                            tab,
                            // 入口行的锚点未必等于宿主项自己的 key：宿主若是个被开关
                            // 合并掉的 `dialog_button`（`gate_key`），卡片上那一行属于
                            // **开关**，锚点也就是开关的 key。指错了第一跳无人认领，
                            // 框永远不会开。
                            // 再过一道 `page_anchor`：宿主行若是整块（模糊音），挂的是块锚点。
                            host_anchor: page_anchor(&row_anchor_of(manifest, h)),
                            // 对话框注册表的键仍是宿主项自己的 key。
                            dialog: h.clone(),
                            anchor: in_dialog_anchor(key),
                        },
                        vec![
                            page_name.to_string(),
                            item.section.clone(),
                            dialog_label(manifest, h),
                        ],
                    ),
                    None => (
                        JumpTarget::Row {
                            tab,
                            anchor: page_anchor(key),
                        },
                        vec![page_name.to_string(), item.section.clone()],
                    ),
                }
            }
            // 这四节 2026-09 起铺在方案页上（原先各在一个对话框里），主开关那一行是普通的
            // 页面行，一跳到位；收进「扩展设置」的参数才需要先滚到入口行、再开框。
            // 面包屑跟着界面走：「全局方案配置」那一层已经撤掉（见 `pages::scheme_page`）。
            // 不上卡的项（或收在不上卡的主开关的「扩展设置」里）：只在方案对话框里。
            Placement::SchemeCard { label }
                if !item.on_card || host.as_ref().is_some_and(|h| !on_card(manifest, h)) =>
            {
                let aux = key.starts_with(crate::dialogs::schema_codetable::AUX_PREFIX);
                let tab = if aux {
                    crate::dialogs::schema_manager::SettingsTab::Aux
                } else {
                    crate::dialogs::schema_manager::SettingsTab::Overrides
                };
                (
                    JumpTarget::SchemeForm {
                        card: label.to_string(),
                        tab: tab.index(),
                    },
                    vec![
                        page_name.to_string(),
                        label.to_string(),
                        format!("完整设置 · {}", tab.label()),
                    ],
                )
            }
            Placement::SchemeCard { label } => match &host {
                Some(h) => (
                    JumpTarget::RowInDialog {
                        tab: page_tab("schema"),
                        host_anchor: page_anchor(&row_anchor_of(manifest, h)),
                        dialog: h.clone(),
                        anchor: in_dialog_anchor(key),
                    },
                    vec![
                        page_name.to_string(),
                        label.to_string(),
                        dialog_label(manifest, h),
                    ],
                ),
                None => (
                    JumpTarget::Row {
                        tab: page_tab("schema"),
                        anchor: page_anchor(key),
                    },
                    vec![page_name.to_string(), label.to_string()],
                ),
            },
        };
        // 卡内小标题（如「学习与扩展」）再补一层，路径才够指到那一行。
        if let Some(sub) = item.subsection.as_deref() {
            path.push(sub.to_string());
        }
        out.push(SearchEntry {
            id: key.clone(),
            title: item.label.clone(),
            keywords: keywords_of(key, item),
            path,
            target,
            feature: "",
        });
    }
    out
}

/// 宿主项在不在引擎卡上。
fn on_card(manifest: &Manifest, key: &str) -> bool {
    manifest.get(key).is_none_or(|it| it.on_card)
}

/// 宿主项在**卡片上那一行**的锚点键。
///
/// 通常就是它自己；但被 `gate_key` 合并进开关行的 `dialog_button` 例外——那一行是
/// 开关的，锚点键也就是开关的 key（见 `manifest::section_rows` 的合并分支）。
fn row_anchor_of(manifest: &Manifest, host_key: &str) -> String {
    match manifest.get(host_key) {
        Some(it) if manifest.merged_into_gate(it) => {
            it.gate_key.clone().unwrap_or_else(|| host_key.to_string())
        }
        _ => host_key.to_string(),
    }
}

/// 宿主项的对话框显示名：分组对话框用 `dialog_title`，子对话框用「<label> · 扩展设置」。
fn dialog_label(manifest: &Manifest, host_key: &str) -> String {
    match manifest.get(host_key) {
        Some(i) => i
            .dialog_title
            .clone()
            .unwrap_or_else(|| format!("{} · 扩展设置", i.label)),
        None => host_key.to_string(),
    }
}

/// 手写页的一条补充索引。
struct Handwritten {
    /// 索引里的唯一标识（英文 slug）。
    id: &'static str,
    /// 界面上那块地方的锚点键。
    ///
    /// 与 `id` 分开是因为**多个条目常落在同一张卡片上**：方案页那五条（列表、方案设置、
    /// 导入、导出、网址导入）都在「输入方案」卡里，各挂一个锚点没有意义，也不可能——
    /// 一个节点只有一个锚点。
    anchor: &'static str,
    page: &'static str,
    title: &'static str,
    /// 面包屑第二段（卡片名）。
    section: &'static str,
    /// 空格分隔的附加检索词。
    keywords: &'static str,
    /// 所在卡片的定制版 `feature:` id：卡片被藏时条目一并不进索引。`""` = 不可隐藏。
    feature: &'static str,
}

/// 手写页卡片补充索引。
///
/// ⚠ **编译器不管这张表**——与 `SettingsSection::ALL` 同类风险：新增一张手写卡片而
/// 忘了登记，它就永远搜不到，且没有任何报错。`every_page_has_entries` 只能守住
/// 「整页都漏了」，守不住「漏一张卡」。新增手写卡片时请顺手加一行。
///
/// `rustfmt::skip`：这是一张表，一行一条读起来最清楚；交给 rustfmt 会把每条拆成
/// 七行，22 条变成 150 多行，反倒看不出它是张表。
#[rustfmt::skip]
const HANDWRITTEN: &[Handwritten] = &[
    // ── 方案页：五条都落在「输入方案」卡上 ──
    Handwritten { id: "schema:list", anchor: "schema:list", page: "schema", title: "方案列表", section: "输入方案", keywords: "切换 启用 排序 拖动", feature: "" },
    Handwritten { id: "schema:shuangpin-layout", anchor: "schema:shuangpin-layout", page: "schema", title: "双拼布局", section: "双拼", keywords: "小鹤 自然码 搜狗 微软 智能abc 声母 韵母 键位 shuangpin", feature: "shuangpin_layout" },
    Handwritten { id: "schema:settings", anchor: "schema:list", page: "schema", title: "方案设置", section: "输入方案", keywords: "单个方案 配置 编辑", feature: "" },
    Handwritten { id: "schema:import", anchor: "schema:list", page: "schema", title: "导入方案包", section: "输入方案", keywords: "wpkg 安装 添加", feature: "" },
    Handwritten { id: "schema:export", anchor: "schema:list", page: "schema", title: "导出方案包", section: "输入方案", keywords: "wpkg 备份 分享", feature: "" },
    Handwritten { id: "schema:url-import", anchor: "schema:list", page: "schema", title: "从网址导入方案", section: "输入方案", keywords: "url 在线 下载", feature: "" },
    // ── 词库：走开窗，锚点用不上（见 JumpTarget::DictWindow）──
    Handwritten { id: "dict:manage", anchor: "dict:manage", page: "dict", title: "词库管理", section: "词库", keywords: "词条 编辑 删除 查找", feature: "" },
    Handwritten { id: "dict:add-word", anchor: "dict:manage", page: "dict", title: "添加词条", section: "词库", keywords: "造词 新增 自定义", feature: "" },
    Handwritten { id: "dict:import", anchor: "dict:manage", page: "dict", title: "导入词库", section: "词库", keywords: "文本 合并 覆盖", feature: "" },
    Handwritten { id: "dict:phrase-import", anchor: "dict:manage", page: "dict", title: "短语导入", section: "词库", keywords: "phrase 批量", feature: "" },
    // 方案设置里「扩展词库」那一节的开关，词库窗里也有（过渡期两处都在，见 schema_manager::EXT_DICTS_MOVED）。
    Handwritten { id: "dict:system", anchor: "dict:manage", page: "dict", title: "系统词库", section: "词库", keywords: "主词库 扩展词库 细胞词库 分类词库 附加 启用 查看 信息 词条 搜索 排序 加进用户词库 成语 地名 人名 网络热词", feature: "" },
    // ── 统计 ──
    Handwritten { id: "stats:overview", anchor: "stats:overview", page: "stats", title: "使用统计", section: "统计", keywords: "字数 击键 效率 图表", feature: "" },
    Handwritten { id: "stats:clear", anchor: "stats:settings", page: "stats", title: "清空统计数据", section: "统计设置", keywords: "重置 删除 归零", feature: "" },
    // ── 外观 ──
    Handwritten { id: "ui:appearance-preview", anchor: "ui:appearance-preview", page: "ui", title: "效果预览", section: "效果预览", keywords: "预览 候选窗 效果 实时", feature: "" },
    // ── 主题 ──
    Handwritten { id: "ui:theme-import", anchor: "ui:theme-import", page: "theme", title: "导入主题", section: "主题设置", keywords: "皮肤 toml 网址 安装", feature: "theme_transfer" },
    Handwritten { id: "ui:theme-export", anchor: "ui:theme-import", page: "theme", title: "导出主题", section: "主题设置", keywords: "皮肤 wtheme 主题包 分享 打包 备份", feature: "theme_transfer" },
    Handwritten { id: "ui:theme-editor", anchor: "ui:theme-editor", page: "theme", title: "主题编辑器连接", section: "主题编辑器", keywords: "皮肤 在线 编辑 服务 端口", feature: "theme_editor" },
    // ── 应用兼容：规则本身的字段来自核心的元数据、运行时才知道，索引只收页级入口 ──
    Handwritten { id: "compat:main", anchor: "advanced:compat", page: "advanced", title: "应用兼容性与独立配置", section: "应用兼容性", keywords: "兼容性 软件 进程 候选窗 位置 飞书 微信 excel wps 规则 compat", feature: "compat" },
    Handwritten { id: "compat:add", anchor: "advanced:compat", page: "advanced", title: "新增应用规则", section: "应用兼容性", keywords: "添加 进程名 exe 手动", feature: "compat" },
    Handwritten { id: "compat:import", anchor: "advanced:compat", page: "advanced", title: "导入应用兼容规则", section: "应用兼容性", keywords: "compat.toml 分享 合并 替换", feature: "compat" },
    Handwritten { id: "compat:export", anchor: "advanced:compat", page: "advanced", title: "导出应用兼容规则", section: "应用兼容性", keywords: "compat.toml 备份 分享", feature: "compat" },
    Handwritten { id: "compat:reset", anchor: "advanced:compat", page: "advanced", title: "还原应用兼容规则", section: "应用兼容性", keywords: "默认 恢复 全部还原", feature: "compat" },
    // ── 高级 ──
    Handwritten { id: "advanced:integration", anchor: "advanced:integration", page: "advanced", title: "桌面集成", section: "桌面集成", keywords: "协议 关联 注册", feature: "integration" },
    Handwritten { id: "advanced:protocol", anchor: "advanced:integration", page: "advanced", title: "协议关联", section: "桌面集成", keywords: "windinput 链接 深链", feature: "integration" },
    Handwritten { id: "advanced:file-assoc", anchor: "advanced:integration", page: "advanced", title: "文件关联", section: "桌面集成", keywords: "wpkg 双击 打开方式", feature: "integration" },
    Handwritten { id: "advanced:import-export", anchor: "advanced:import-export", page: "advanced", title: "导入与导出", section: "导入与导出", keywords: "配置 迁移 剪贴板", feature: "config_import" },
    Handwritten { id: "advanced:backup", anchor: "advanced:backup", page: "advanced", title: "备份与还原", section: "备份与还原", keywords: "快照 恢复 存档", feature: "backup" },
    Handwritten { id: "advanced:reset", anchor: "advanced:backup", page: "advanced", title: "重置为默认设置", section: "备份与还原", keywords: "恢复默认 恢复出厂 清空 清除 初始化 全部还原 reset", feature: "backup" },
    // 锚点即 `softkbd_editor::ANCHOR`。
    Handwritten { id: "input:softkeyboard", anchor: "input:softkeyboard", page: "input", title: "自定义软键盘", section: "软键盘", keywords: "软键盘 符号 键盘面 特殊符号 自定义 编辑 soft keyboard", feature: "softkeyboard" },
    // 锚点即 `pages::extensions::ANCHOR`；扩展自己的选项运行时才知道，索引只收卡片入口。
    Handwritten { id: "advanced:extensions", anchor: "advanced:extensions", page: "advanced", title: "扩展程序", section: "扩展程序", keywords: "扩展程序 实验性 插件 按键音 音效 朗读 extension plugin", feature: "extensions" },
    // 锚点即 `pages::sync::ANCHOR`。
    Handwritten { id: "sync", anchor: "sync", page: "sync", title: "数据同步", section: "服务器", keywords: "同步 云同步 官方同步 账号中心 已用空间 服务器 webdav s3 备份 多设备 同步密钥 配置文本 导入配置文本 导出配置文本 重新配置 更换存储 清除同步配置 加密 设备互联 剪贴板同步 同步剪贴板 局域网 配对 添加设备 加入设备 sync", feature: "sync" },
    // 锚点即 `pages::sync::page::DEVICES_ANCHOR`：设备卡（本机身份三行与设备名册）。
    Handwritten { id: "sync:devices", anchor: "sync:devices", page: "sync", title: "设备", section: "设备", keywords: "本机 设备号 显示名称 设备名 同步组 设备名册 移除设备 清除已移除设备 改号 sync device", feature: "sync" },
    // 两条都落在「内存占用」那一行（「诊断信息…」按钮所在行）；锚点即 `pages::memory::ANCHOR`。
    Handwritten { id: "advanced:memory", anchor: "advanced:memory", page: "advanced", title: "内存占用", section: "性能与诊断", keywords: "内存 诊断 复制 反馈 占用 方案 memory", feature: "memory" },
    Handwritten { id: "advanced:diagnostics", anchor: "advanced:memory", page: "advanced", title: "诊断信息", section: "性能与诊断", keywords: "内存 复制 反馈 自动刷新 排查 diagnostics", feature: "memory" },
    // ── 关于（内容不多，三条共用整页锚点）──
    Handwritten { id: "about:version", anchor: "about:main", page: "about", title: "版本信息", section: "关于", keywords: "版本号 内部版本 构建", feature: "" },
    Handwritten { id: "about:update", anchor: "about:main", page: "about", title: "检查更新", section: "关于", keywords: "升级 新版本 下载", feature: "update_check" },
];

/// 手写页面名（面包屑首段）。
fn page_label(page: &str) -> &'static str {
    match page {
        "schema" => "方案",
        "input" => "输入",
        "keys" => "按键",
        "ui" => "外观",
        "theme" => "主题",
        "dict" => "词库",
        "stats" => "统计",
        "sync" => "同步",
        "advanced" => "高级",
        "about" => "关于",
        _ => "设置",
    }
}

/// 同步页的传输卡（互传文件，开发期开关 `ANY_FILE` 开着才有这张卡，也才进索引）。
const TRANSFER_ENTRY: Handwritten = Handwritten {
    id: "sync:transfer",
    anchor: "sync:transfer",
    page: "sync",
    title: "文件互传",
    section: "文件互传",
    keywords: "设备互联 互传 互传文件 发送文件 接收文件 接收目录 接收设置 自动接收上限 单文件上限 传输记录 transfer",
    feature: "sync",
};

fn handwritten_entries(manifest: &Manifest) -> Vec<SearchEntry> {
    HANDWRITTEN
        .iter()
        .chain(wind_sync_ipc::ANY_FILE.then_some(&TRANSFER_ENTRY))
        // 被定制版 `feature:` 藏掉的卡片：页面上没有落点，搜到了点过去什么都没有。
        .filter(|h| h.feature.is_empty() || !manifest.feature_hidden(h.feature))
        .filter(|h| {
            h.feature != crate::pages::extensions::FEATURE || crate::pages::extensions::SUPPORTED
        })
        .map(|h| SearchEntry {
            id: h.id.to_string(),
            title: h.title.to_string(),
            keywords: h.keywords.split_whitespace().map(str::to_string).collect(),
            path: vec![page_label(h.page).to_string(), h.section.to_string()],
            // 词库条目走开窗而不是切页（见 `JumpTarget::DictWindow`）。
            target: if h.page == "dict" {
                JumpTarget::DictWindow
            } else {
                JumpTarget::Card {
                    tab: page_tab(h.page),
                    anchor: h.anchor.to_string(),
                }
            },
            feature: h.feature,
        })
        .collect()
}

/// 方案设置对话框里的条目（per-schema）。
///
/// 这些设置**每个方案各有一份**，「哪个方案」在搜索时未定，故一律落
/// [`JumpTarget::SchemaLevel`]：跳到方案页 + 指示条，由用户自己选方案。
///
/// 收的是**分节 + 分节里的具体字段**。只收分节名不够——用户记得的是「横排时文字排列」
/// 这样的字段名，不是它归在哪一节；搜不到就会以为没有这个设置。
///
/// ⚠ **编译器不管这张表**，同 [`HANDWRITTEN`]：它对着的是
/// `dialogs::schema_manager::build_section` 里手写的那些行，那边加了字段、这边不加，
/// 新字段就永远搜不到。`SettingsSection::ALL` 也是同类的手写列表。
struct SchemaLevelItem {
    title: &'static str,
    /// 所属 TAB，取值须在 `schema_manager::SETTINGS_TABS` 里。
    tab: &'static str,
    /// 所属分节（面包屑末段兼指示条落点）。
    section: &'static str,
    keywords: &'static str,
}

#[rustfmt::skip]
const SCHEMA_LEVEL: &[SchemaLevelItem] = &[
    // ── 基本 ──
    SchemaLevelItem { title: "双拼布局", tab: "基本", section: "方案参数", keywords: "自然码 小鹤 微软 键位" },
    SchemaLevelItem { title: "扩展词库", tab: "基本", section: "扩展词库", keywords: "附加 词典 挂载 启用" },
    // ── 按键设置 ──
    SchemaLevelItem { title: "进入方式", tab: "按键设置", section: "进入方式", keywords: "直达 热键 切换 快捷键" },
    SchemaLevelItem { title: "切换到本方案按键", tab: "按键设置", section: "进入方式", keywords: "热键 直达 绑定" },
    // ── 辅助码 / 码表 / 方案覆盖 ──
    SchemaLevelItem { title: "辅助码", tab: "辅助码", section: "辅助码", keywords: "辅码 筛选 反查" },
    SchemaLevelItem { title: "本方案启用辅助码", tab: "辅助码", section: "辅助码", keywords: "辅码 方案默认" },
    SchemaLevelItem { title: "本方案直接辅助码", tab: "辅助码", section: "辅助码", keywords: "辅码 连续 双拼 引导键 方案默认" },
    SchemaLevelItem { title: "辅助码来源", tab: "辅助码", section: "辅助码", keywords: "辅码 码表 笔画 五笔 小鹤 自然码 跟随方案" },
    SchemaLevelItem { title: "输入行为", tab: "方案设置", section: "输入行为", keywords: "方案设置 码表 拼音 混输 英文 上屏 调频 恢复默认" },
    SchemaLevelItem { title: "启用整句输入", tab: "实验性功能", section: "整句输入（实验性）", keywords: "整句 组句 连续输入 切分 实验性 sentence_input" },
    SchemaLevelItem { title: "整句显示条数", tab: "实验性功能", section: "整句输入（实验性）", keywords: "整句 条数 备选 N-best sentence_count" },
    SchemaLevelItem { title: "整句备选条数", tab: "实验性功能", section: "整句输入（实验性）", keywords: "整句 条数 轮换 sentence_max_count" },
    SchemaLevelItem { title: "整句切换键", tab: "实验性功能", section: "整句输入（实验性）", keywords: "整句 切换 轮换 tab 反引号 sentence_cycle_key" },
    SchemaLevelItem { title: "语法模型权重", tab: "实验性功能", section: "整句输入（实验性）", keywords: "整句 语法模型 权重 sentence_grammar_weight" },
    SchemaLevelItem { title: "特殊模式", tab: "特殊模式", section: "特殊模式", keywords: "overlay 引导键 快符 生僻字 临时" },
    SchemaLevelItem { title: "进入即展示候选", tab: "特殊模式", section: "特殊模式", keywords: "overlay 引导键 首屏" },
    SchemaLevelItem { title: "本方案行为", tab: "自定义行为", section: "本方案行为", keywords: "标点 候选 短语 跟随全局" },
    SchemaLevelItem { title: "标点", tab: "自定义行为", section: "本方案行为", keywords: "中文标点 英文标点 跟随全局" },
    SchemaLevelItem { title: "每页候选数", tab: "自定义行为", section: "本方案行为", keywords: "候选数 条数 一页 per_page 跟随全局" },
    SchemaLevelItem { title: "候选排列", tab: "自定义行为", section: "本方案行为", keywords: "横排 竖排 方向 跟随全局" },
    SchemaLevelItem { title: "横排时文字排列", tab: "自定义行为", section: "本方案行为", keywords: "横排 旋转 竖排 蒙古文 text_orientation" },
    SchemaLevelItem { title: "候选文字字体", tab: "自定义行为", section: "本方案行为", keywords: "字体 字形 跟随外观" },
    SchemaLevelItem { title: "加载命令短语", tab: "自定义行为", section: "本方案行为", keywords: "短语 快捷短语 phrases 开关" },
    SchemaLevelItem { title: "自定义标点", tab: "自定义行为", section: "本方案行为", keywords: "标点 映射 符号" },
];

/// 方案级条目对应的全局设置项 key：那一项被定制版 / 用户精简藏掉时，方案对话框里的对应行也
/// 不出（见 `schema_manager::behavior_rows_hidden` / `aux_rows_hidden`），搜索里也不该再列。
/// 没有全局对应项的条目返回 `None`，恒列。
///
/// ⚠️ 与那两个函数是**同一份对应关系**，改一处要改另一处。
pub fn schema_level_hide_key(title: &str) -> Option<&'static str> {
    match title {
        "每页候选数" => Some("ui.candidate.per_page"),
        "候选排列" => Some("ui.candidate.layout"),
        "候选文字字体" => Some("ui.font.family"),
        "自定义标点" => Some("input.punct.custom_mappings"),
        // 来源下拉跟着总开关走（`AuxRowsHidden` 的说明）。
        "辅助码" | "辅助码来源" | "本方案启用辅助码" => {
            Some("schema.pinyin.aux_code.enabled")
        }
        "本方案直接辅助码" => Some("schema.pinyin.aux_code.direct"),
        _ => None,
    }
}

fn schema_level_entries(manifest: &Manifest) -> Vec<SearchEntry> {
    SCHEMA_LEVEL
        .iter()
        // 定制版藏掉的全局项：对应的方案级条目不进索引。
        .filter(|it| {
            schema_level_hide_key(it.title)
                .and_then(|k| manifest.get(k))
                .is_none_or(|i| !i.hidden)
        })
        .map(|it| SearchEntry {
            id: format!("schema-level:{}:{}", it.section, it.title),
            title: it.title.to_string(),
            keywords: it.keywords.split_whitespace().map(str::to_string).collect(),
            // 「<选择一个方案>」这一段是留给用户走的。
            path: vec![
                "方案".to_string(),
                "<选择一个方案>".to_string(),
                "方案设置…".to_string(),
                it.tab.to_string(),
                it.section.to_string(),
            ],
            feature: "",
            target: JumpTarget::SchemaLevel {
                hint_path: vec![
                    "方案".to_string(),
                    "<选择一个方案>".to_string(),
                    "方案设置…".to_string(),
                    it.tab.to_string(),
                    it.title.to_string(),
                ],
            },
        })
        .collect()
}

/// 构建完整索引（manifest + 手写 + 方案级）。启动时跑一次，之后常驻。
pub fn build_index(manifest: &Manifest) -> Vec<SearchEntry> {
    let mut out = manifest_entries(manifest);
    out.extend(handwritten_entries(manifest));
    out.extend(schema_level_entries(manifest));
    out
}

/// 索引里**参与拼音首字母检索**的全部汉字（即所有标题里的字）。
///
/// 供 `pinyin::tests::table_covers_every_title_char` 与生成脚本使用：拼音表只需覆盖
/// 标题，不必覆盖 hint——长句的首字母串没有检索价值，只会制造误命中。
#[cfg(test)]
pub fn title_chars(entries: &[SearchEntry]) -> BTreeSet<char> {
    entries
        .iter()
        .flat_map(|e| e.title.chars())
        .filter(|c| is_cjk(*c))
        .collect()
}

/// 是否为需要转拼音的汉字（CJK 基本区 + 扩展 A）。
#[cfg(test)]
pub fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}')
}

/// manifest 里出现过、但 [`placement_of`] 没登记的 (group, section) 组合。
///
/// 空 = 全部有落点。非空即说明新增了分组/分区却没告诉搜索索引，那批项会静默
/// 从搜索里消失——由 `sections_have_placement` 断言。
#[cfg(test)]
pub fn unplaced_sections(manifest: &Manifest) -> Vec<(String, String)> {
    let mut out = BTreeSet::new();
    for key in &manifest.order {
        let Some(item) = manifest.get(key) else {
            continue;
        };
        if item.hidden {
            continue;
        }
        if placement_of(&item.group, &item.section).is_none() {
            out.insert((item.group.clone(), item.section.clone()));
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest::from_embedded()
    }

    /// 手写条目标的 `feature` 必须是 core 认识的 id：写错一个字，定制者照文档写的选择器
    /// 就藏了卡片却藏不住搜索条目，且不报错。
    #[test]
    fn handwritten_features_are_known_ids() {
        let bad: Vec<(&str, &str)> = HANDWRITTEN
            .iter()
            .filter(|h| !h.feature.is_empty())
            .filter(|h| !wind_config::SETTINGS_FEATURES.contains(&h.feature))
            .map(|h| (h.id, h.feature))
            .collect();
        assert!(bad.is_empty(), "不在 SETTINGS_FEATURES 里：{bad:?}");
    }

    /// 每个 (group, section) 都必须有渲染落点，否则那批项搜不到且无报错。
    #[test]
    fn sections_have_placement() {
        let m = manifest();
        let missing = unplaced_sections(&m);
        assert!(
            missing.is_empty(),
            "这些 (group, section) 没在 placement_of 里登记，其设置项将无法被搜索到：{missing:?}"
        );
    }

    /// 索引非空且规模合理（防止派生逻辑整体失效却静默通过）。
    #[test]
    fn index_covers_manifest_items() {
        let m = manifest();
        let idx = build_index(&m);
        assert!(
            idx.len() > 200,
            "索引条目过少（{}），manifest 派生可能整体失效",
            idx.len()
        );
    }

    /// 每条都得有标题与面包屑——空标题在结果列表里是一行看不懂的东西。
    #[test]
    fn entries_have_title_and_path() {
        let m = manifest();
        for e in build_index(&m) {
            assert!(!e.title.is_empty(), "{} 标题为空", e.id);
            assert!(!e.path.is_empty(), "{} 面包屑为空", e.id);
        }
    }

    /// 内存诊断的两条手写条目落在「性能与诊断」分区里「内存占用」那一行的锚点上。
    /// 分区名 / 锚点任一改了而这里没跟，搜索就会跳到一个不存在的锚点（无报错、不滚动）。
    #[test]
    fn memory_entries_point_at_perf_diag_row() {
        let idx = build_index(&manifest());
        for id in ["advanced:memory", "advanced:diagnostics"] {
            let e = idx.iter().find(|e| e.id == id).expect(id);
            assert_eq!(
                e.path,
                vec![
                    "高级".to_string(),
                    crate::pages::memory::SECTION.to_string()
                ]
            );
            assert_eq!(
                e.target,
                JumpTarget::Card {
                    tab: page_tab("advanced"),
                    anchor: crate::pages::memory::ANCHOR.to_string(),
                }
            );
        }
    }

    /// id 唯一：重复 id 会让跳转认错锚点。
    #[test]
    fn entry_ids_are_unique() {
        let m = manifest();
        let idx = build_index(&m);
        let mut seen = BTreeSet::new();
        for e in &idx {
            assert!(seen.insert(e.id.clone()), "重复的索引 id：{}", e.id);
        }
    }

    /// 每个 Tab 都至少有一条索引——整页漏登记时报出。
    #[test]
    fn every_page_has_entries() {
        let m = manifest();
        let idx = build_index(&m);
        for page in [
            "schema", "input", "keys", "theme", "ui", "dict", "stats", "sync", "advanced", "about",
        ] {
            let tab = crate::cli::page_to_index(page).expect("页 id 应在 PAGES 里");
            assert!(
                idx.iter().any(|e| e.target.tab() == tab),
                "「{page}」页没有任何可搜索条目"
            );
        }
    }

    /// 主码表方案：manifest 里的项应落在方案页、直接成行。
    #[test]
    fn primary_codetable_is_a_page_row() {
        let m = manifest();
        let idx = build_index(&m);
        let e = idx
            .iter()
            .find(|e| e.id == "schema.primary_codetable")
            .expect("应索引到主码表方案");
        assert_eq!(e.title, "主码表方案");
        assert_eq!(
            e.target,
            JumpTarget::Row {
                tab: crate::cli::page_to_index("schema").unwrap(),
                anchor: "schema.primary_codetable".into(),
            }
        );
        assert_eq!(e.path, vec!["方案", "主方案设置"]);
    }

    /// schema 组的「上屏行为」项落在方案页「码表」那张卡上，一跳到位。
    ///
    /// 这几节曾经收在对话框里（目标是 `RowInDialog`），2026-09 铺开成页内卡片后必须是
    /// `Row`：仍按对话框生成的话，跳转会去找一个已经不存在的入口行与对话框注册项，
    /// 第一跳无人认领 —— 搜到了、点了、页也切了，就是不滚也不闪。
    #[test]
    fn scheme_behavior_items_land_on_page() {
        let m = manifest();
        let idx = build_index(&m);
        let e = idx
            .iter()
            .find(|e| e.id == "schema.codetable.auto_commit_at_full")
            .expect("上屏行为应有可索引项");
        match &e.target {
            JumpTarget::Row { tab, anchor } => {
                assert_eq!(*tab, crate::cli::page_to_index("schema").unwrap());
                assert_eq!(anchor, &e.id, "锚点键就是清单 key");
            }
            other => panic!("上屏行为应落页面行，实际 {other:?}"),
        }
        assert_eq!(e.path[1], "码表", "面包屑第二段就是卡片标题");
    }

    /// 收进「扩展设置」的引擎参数：先滚到主开关那一行、再开框、再闪框内那一行。
    /// 当成页面行的话，跳过去只滚到一个不存在的锚点，搜到了却不动。
    #[test]
    fn scheme_dialog_members_open_their_host_dialog() {
        let m = manifest();
        let idx = build_index(&m);
        let e = idx
            .iter()
            .find(|e| e.id == "schema.pinyin.frequency.half_life")
            .expect("热度半衰期应可搜到");
        assert_eq!(
            e.target,
            JumpTarget::RowInDialog {
                tab: crate::cli::page_to_index("schema").unwrap(),
                host_anchor: "schema.pinyin.frequency.enabled".into(),
                dialog: "schema.pinyin.frequency.enabled".into(),
                anchor: "schema.pinyin.frequency.half_life#in-dialog".into(),
            }
        );
        assert_eq!(e.path, vec!["方案", "全拼", "词频调整 · 扩展设置"]);
        // 双拼卡上的镜像同样开它自己的框。
        let e = idx
            .iter()
            .find(|e| e.id == "schema.shuangpin.frequency.half_life")
            .expect("双拼卡的镜像应可搜到");
        assert_eq!(
            e.target,
            JumpTarget::RowInDialog {
                tab: crate::cli::page_to_index("schema").unwrap(),
                host_anchor: "schema.shuangpin.frequency.enabled".into(),
                dialog: "schema.shuangpin.frequency.enabled".into(),
                anchor: "schema.shuangpin.frequency.half_life#in-dialog".into(),
            }
        );
        assert_eq!(e.path, vec!["方案", "双拼", "词频调整 · 扩展设置"]);
    }

    /// 不上卡的项（及收在不上卡主开关里的参数）：打开那张卡所绑方案的方案对话框；
    /// 辅助码项停在「辅助码」页，其余停在「方案设置」页。
    #[test]
    fn off_card_items_open_the_scheme_dialog() {
        use crate::dialogs::schema_manager::SettingsTab;
        let m = manifest();
        let idx = build_index(&m);
        let target = |id: &str| {
            idx.iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("{id} 应可搜到"))
                .clone()
        };
        let e = target("schema.codetable.frequency.strategy");
        assert_eq!(
            e.target,
            JumpTarget::SchemeForm {
                card: "码表".into(),
                tab: SettingsTab::Overrides.index(),
            }
        );
        assert_eq!(e.path, vec!["方案", "码表", "完整设置 · 方案设置"]);
        assert!(matches!(
            target("schema.codetable.short_code_yield_level").target,
            JumpTarget::SchemeForm { .. }
        ));
        assert_eq!(
            target("schema.pinyin.aux_code.direct").target,
            JumpTarget::SchemeForm {
                card: "全拼".into(),
                tab: SettingsTab::Aux.index(),
            }
        );
        assert!(matches!(
            target("schema.codetable.top_code_commit").target,
            JumpTarget::Row { .. }
        ));
    }

    /// 模糊音那 13 个开关挤在对话框的一个网格里，索引须落到**整块**的锚点上而不是各自
    /// 的 key（逐格闪一个 `zh ↔ z` 大小的方块没人看得见）；总开关则是页面上的那一行。
    #[test]
    fn fuzzy_items_use_block_anchor() {
        let m = manifest();
        let idx = build_index(&m);
        let pair = idx
            .iter()
            .find(|e| e.id == "input.fuzzy.n_l")
            .expect("模糊音应有可索引项");
        assert_eq!(
            pair.target,
            JumpTarget::RowInDialog {
                tab: crate::cli::page_to_index("schema").unwrap(),
                host_anchor: "input.fuzzy".into(),
                dialog: FUZZY_MASTER.into(),
                anchor: "input.fuzzy#in-dialog".into(),
            }
        );
        let master = idx.iter().find(|e| e.id == FUZZY_MASTER).unwrap();
        match &master.target {
            JumpTarget::Row { anchor, .. } => assert_eq!(anchor, "input.fuzzy"),
            other => panic!("模糊音总开关应落页面块锚点，实际 {other:?}"),
        }
    }

    /// 「与精确拼音统一词频排序」是模糊音卡上自己的一行，搜索落到那一行而不是对话框。
    #[test]
    fn equal_rank_is_a_row_on_the_fuzzy_card() {
        let idx = build_index(&manifest());
        let e = idx
            .iter()
            .find(|e| e.id == "input.fuzzy.equal_rank")
            .expect("统一词频开关应可搜索");
        assert!(
            matches!(&e.target, JumpTarget::Row { anchor, .. } if anchor == FUZZY_EQUAL_RANK),
            "{:?}",
            e.target
        );
    }

    /// 「纠错与提示」一节：行序照设计，规则与自定义规则在「拼写纠错」对话框里，
    /// 模糊音区不再有提示项。
    #[test]
    fn correction_section_layout() {
        let m = manifest();
        for old in [
            "input.fuzzy.hint",
            "input.fuzzy.hint_scope",
            "input.fuzzy.hint_tone",
        ] {
            assert!(m.get(old).is_none(), "{old} 应已删除");
        }
        let (_, keys) = m
            .sections_of("input")
            .into_iter()
            .find(|(s, _)| s == "纠错与提示")
            .expect("输入页应有「纠错与提示」一节");
        let rows: Vec<&str> = keys
            .iter()
            .filter(|k| m.renders_row(m.get(k).unwrap()))
            .map(String::as_str)
            .collect();
        assert_eq!(
            rows,
            [
                CORRECTION_MASTER,
                "input.correction.marker",
                "input.correction.hint.enabled",
                "input.correction.hint.fuzzy",
                "input.correction.hint.misread",
                "input.correction.hint.correction",
                "input.correction.hint.scope",
                "input.correction.hint.tone",
                "local.misread_table",
            ]
        );

        let idx = build_index(&m);
        let target = |key: &str| {
            idx.iter()
                .find(|e| e.id == key)
                .unwrap_or_else(|| panic!("{key} 应在索引里"))
                .target
                .clone()
        };
        for key in [
            "input.correction.rules.gn_ng",
            "input.correction.rules.ai_ia",
            "input.correction.custom",
        ] {
            match target(key) {
                JumpTarget::RowInDialog { dialog, .. } => assert_eq!(dialog, CORRECTION_MASTER),
                other => panic!("{key} 应落在拼写纠错对话框，实际 {other:?}"),
            }
        }
        match target("input.correction.rules.on_ong") {
            JumpTarget::RowInDialog { anchor, .. } => {
                assert_eq!(anchor, "input.correction.rules#in-dialog")
            }
            other => panic!("规则网格应落整块锚点，实际 {other:?}"),
        }
        for key in [
            "input.correction.hint.fuzzy",
            "input.correction.hint.misread",
            "input.correction.hint.correction",
        ] {
            match target(key) {
                JumpTarget::Row { anchor, .. } => assert_eq!(anchor, HINT_SOURCES_ANCHOR),
                other => panic!("{key} 应落在「提示来源」那一行，实际 {other:?}"),
            }
        }

        let cond = |key: &str| m.get(key).unwrap().enabled_when.clone();
        assert!(
            cond("input.correction.marker")
                .is_some_and(|w| w.starts_with("input.correction.enabled ")),
            "标记随纠错开关"
        );
        assert!(
            cond("input.correction.hint.scope")
                .is_some_and(|w| w.starts_with("input.correction.hint.enabled ")),
            "范围随「显示正确拼音」"
        );
        for key in ["input.correction.hint.fuzzy", "input.correction.hint.tone"] {
            assert!(cond(key).is_none(), "{key} 不依赖「显示正确拼音」");
        }
    }

    /// 「提示来源」那一行没有自己的清单项，三个来源项都要能用这四个字搜到。
    #[test]
    fn hint_sources_searchable_by_row_label() {
        let idx = build_index(&manifest());
        let hits: Vec<&str> = crate::search::matcher::search(&idx, "提示来源", 20)
            .iter()
            .map(|h| idx[h.index].id.as_str())
            .collect();
        for (k, _) in crate::correction_ui::HINT_SOURCES {
            assert!(hits.contains(&k), "搜「提示来源」应命中 {k}，实际 {hits:?}");
        }
    }

    /// 临时拼音 / 临时英文搬到了方案页，按键行为 / 候选无效按键搬到了按键页。
    #[test]
    fn moved_sections_land_on_their_new_pages() {
        let m = manifest();
        let idx = build_index(&m);
        for (id, page, path) in [
            (
                "input.temp_pinyin.candidate_layout",
                "schema",
                vec!["方案", "临时拼音"],
            ),
            ("input.enter_behavior", "keys", vec!["按键", "按键行为"]),
            (
                "keys.overflow.page_key",
                "keys",
                vec!["按键", "候选无效按键"],
            ),
        ] {
            let e = idx.iter().find(|e| e.id == id).expect(id);
            assert_eq!(
                e.target.tab(),
                crate::cli::page_to_index(page).unwrap(),
                "{id}"
            );
            assert_eq!(e.path, path, "{id}");
        }
    }

    /// general 组渲染在输入页，面包屑与 Tab 都该是「输入」。
    #[test]
    fn general_group_lands_on_input_page() {
        let m = manifest();
        let idx = build_index(&m);
        let e = idx
            .iter()
            .find(|e| m.get(&e.id).is_some_and(|i| i.group == "general"))
            .expect("general 组应有可索引项");
        assert_eq!(e.target.tab(), crate::cli::page_to_index("input").unwrap());
        assert_eq!(e.path[0], "输入");
    }

    /// 方案级条目不生成跳转，只带指示路径。
    #[test]
    fn schema_level_entries_are_hint_only() {
        let idx = schema_level_entries(&manifest());
        assert_eq!(idx.len(), SCHEMA_LEVEL.len());
        for e in idx {
            match e.target {
                JumpTarget::SchemaLevel { hint_path } => {
                    assert!(hint_path.len() >= 4, "指示路径太短：{hint_path:?}");
                    assert_eq!(hint_path[1], "<选择一个方案>");
                }
                other => panic!("方案级条目不该有直达目标：{other:?}"),
            }
        }
    }

    /// 方案级条目的 TAB 名必须是方案设置对话框里真有的 TAB——改名 / 拆页后没同步，
    /// 搜索给出的路径就指向一个不存在的页。
    #[test]
    fn schema_level_tabs_exist_in_the_dialog() {
        use crate::dialogs::schema_manager::SETTINGS_TABS;
        for it in SCHEMA_LEVEL {
            assert!(
                SETTINGS_TABS.contains(&it.tab),
                "「{}」的 TAB「{}」不在 {SETTINGS_TABS:?}",
                it.title,
                it.tab
            );
        }
    }

    /// 全局项被定制版藏掉时，对应的方案级条目也不进搜索。
    #[test]
    fn schema_level_entries_follow_custom_hide() {
        let (hide, errors) = wind_config::SettingsHide::parse(&[
            "key:ui.font.family",
            "key:schema.pinyin.aux_code.enabled",
        ]);
        assert!(errors.is_empty(), "{errors:?}");
        let m = crate::custom_hide::settings_manifest(&hide, false);
        let titles: Vec<String> = schema_level_entries(&m)
            .into_iter()
            .map(|e| e.title)
            .collect();
        assert!(!titles.contains(&"候选文字字体".to_string()), "字体被藏");
        assert!(!titles.contains(&"辅助码".to_string()), "辅助码总开关被藏");
        assert!(titles.contains(&"标点".to_string()), "别的不受牵连");
        let all: Vec<String> = schema_level_entries(&manifest())
            .into_iter()
            .map(|e| e.title)
            .collect();
        assert!(all.contains(&"候选文字字体".to_string()));
    }

    /// 转储标题语料，供 `scripts/gen-pinyin-initials.ps1` 生成拼音表。
    ///
    /// 走测试而不是让脚本正则扫源文件：语料来自三处（manifest 的 label、手写表的
    /// title、方案级分节名），正则扫 Rust 源既脆弱又会漏，而这里输出的就是索引
    /// 真正用的那批字，与守门测试同源。
    #[test]
    #[ignore = "生成脚本调用：cargo test dump_title_chars -- --ignored --nocapture"]
    fn dump_title_chars() {
        let chars = title_chars(&build_index(&manifest()));
        println!("<<<TITLE_CHARS>>>");
        println!("{}", chars.iter().collect::<String>());
        println!("<<<END>>>");
    }

    /// 标题语料只含汉字，且规模在预期量级（拼音表据此生成）。
    #[test]
    fn title_chars_are_reasonable() {
        let m = manifest();
        let chars = title_chars(&build_index(&m));
        assert!(
            (200..2000).contains(&chars.len()),
            "标题汉字数 {} 超出预期量级，拼音表可能需要重新生成",
            chars.len()
        );
        assert!(chars.iter().all(|c| is_cjk(*c)));
    }

    /// 同步是独立页：条目落在 sync 页、锚点即 `pages::sync::ANCHOR`，面包屑写「同步」。
    #[test]
    fn sync_entry_points_to_sync_page() {
        let idx = build_index(&manifest());
        let e = idx.iter().find(|e| e.id == "sync").expect("应有同步条目");
        assert_eq!(
            e.target,
            JumpTarget::Card {
                tab: crate::cli::page_to_index("sync").unwrap(),
                anchor: crate::pages::sync::ANCHOR.into(),
            }
        );
        assert_eq!(crate::pages::sync::ANCHOR, "sync");
        assert_eq!(e.path[0], "同步");
    }

    /// 「本机」「设备号」「显示名称」「设备」都落到合并后的设备卡。
    #[test]
    fn device_terms_land_on_the_devices_card() {
        let idx = build_index(&manifest());
        for q in ["本机", "设备号", "显示名称", "设备"] {
            let hits = crate::search::matcher::search(&idx, q, 30);
            assert!(
                hits.iter().any(|h| idx[h.index].id == "sync:devices"),
                "搜「{q}」应命中设备卡"
            );
        }
        let e = idx.iter().find(|e| e.id == "sync:devices").unwrap();
        assert_eq!(
            e.target,
            JumpTarget::Card {
                tab: crate::cli::page_to_index("sync").unwrap(),
                anchor: crate::pages::sync::DEVICES_ANCHOR.into(),
            }
        );
    }
}
