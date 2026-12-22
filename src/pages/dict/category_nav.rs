//! 词库窗中栏 — 当前数据域下的类别；「用户词库」再分出主词库与各分库。
//!
//! 取代原先横在表格上方的子标签行与分库切换器（分段 / 下拉两种形态）和「管理…」对话框：
//! 类别、分库、分库开关都在这一栏，每个节点右键给出它能做的事，栏顶按钮新建或导入分库。
//!
//! 点击只写 `sub_tab`（和分库的选择记忆），重载交给 `view::build_page_for` 里监听
//! `sub_tab` 的 effect，同左栏只写 `domain`。
//!
//! 整栏挂在 `nav_epoch` 上整体重建：切数据域、方案集变化、分库列表变化（含开关与条目数）
//! 时递增。选中态靠 `visible_when` 切换，不需要重建。
//!
//! 样式与主窗二级导航（`subnav`）一致：行高 30、12.5px、选中**不加粗**（只靠强调色、淡底
//! 与竖条）；分组标题同左栏的「全局 / 输入方案」，不可点。「系统词库」与「用户词库」同款
//! 是分组标题，其下挂一个条目（不缩进，没有勾选框那一列）「词库列表」，点它打开右栏的词库表。

use windui::prelude::*;

use super::phrase_groups::PGroupInfo;
use super::phrase_libs::{DEFAULT_LABEL as DEFAULT_LIB_LABEL, PLibInfo};
use super::sidebar::{SIDE_PAD, fold_chevron, fold_group_title, group_title, selectable};
use super::spec::{LogicalTab, WordCategory};
use super::state::DictManagerState;
use super::sys_cats::{SYS_TITLE, SysCat};
use super::user_libs::{MAIN_LABEL, UserLib};

/// 中栏总宽。放得下「快捷输入历史」与「主词库 + 五位条目数」；分库名更长时截断。
pub const CATNAV_W: i32 = 168;

/// 行高，同主窗二级导航。
const ROW_H: i32 = 30;
/// 行内左右内边距，同主窗二级导航。
const ROW_PAD_X: i32 = 10;
/// 勾选框那一列的宽度：分库的勾选框放在这里，主词库空着，两者的名字因此左对齐。
const CHECK_W: i32 = 20;

/// 中栏的一个节点。下标都是当前数据域的子标签下标（`sub_tab` 的定义域）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavNode {
    /// 一个类别。
    Tab(usize),
    /// 「用户词库」分组标题（不可选，右键新建 / 导入分库）。
    LibGroup(usize),
    /// 其余类别的分组标题（不可选、无菜单）。
    Heading,
    /// 主词库。
    Main(usize),
    /// 一个分库（文件主名）。
    Lib(usize, String),
    /// 「系统词库」分组标题（不可选、无菜单）。
    SysGroup,
    /// 分组下唯一的条目「词库列表」：点开右栏的词库表（不是类别，不切子标签、无菜单）。
    SysList,
    /// 命令短语域的「系统短语」分组标题：只折叠 / 展开，不可选（子标签下标）。
    PhraseRoot(usize),
    /// 「系统短语」下虚拟的「全部」：看全部系统短语，不是短语组、不能停用（子标签下标）。
    PhraseAll(usize),
    /// 「系统短语」下的一个短语组（组 id）。
    PhraseGroup(String),
    /// 命令短语域的「用户短语」分组标题（可折叠、不可选，右键新建分库）。
    PhraseUserGroup(usize),
    /// 「用户短语」下的「默认」（主用户短语，子标签下标）。
    PhraseMain(usize),
    /// 「用户短语」下的一个分库（文件主名）。
    PhraseLib(String),
}

impl NavNode {
    /// 节点所在的子标签下标。
    pub fn tab(&self) -> usize {
        match self {
            NavNode::Tab(i)
            | NavNode::LibGroup(i)
            | NavNode::Main(i)
            | NavNode::Lib(i, _)
            | NavNode::PhraseRoot(i)
            | NavNode::PhraseAll(i)
            | NavNode::PhraseUserGroup(i)
            | NavNode::PhraseMain(i) => *i,
            NavNode::Heading
            | NavNode::SysGroup
            | NavNode::SysList
            | NavNode::PhraseGroup(_)
            | NavNode::PhraseLib(_) => usize::MAX,
        }
    }

    /// 是不是分组标题。
    pub fn is_heading(&self) -> bool {
        matches!(
            self,
            NavNode::LibGroup(_)
                | NavNode::Heading
                | NavNode::SysGroup
                | NavNode::PhraseUserGroup(_)
                | NavNode::PhraseRoot(_)
        )
    }
}

/// 中栏的一行。
#[derive(Clone, Debug, PartialEq)]
pub struct NavEntry {
    pub node: NavNode,
    pub title: String,
    /// 缩进层级：0 = 类别，1 = 用户词库下的主词库与分库（留出勾选框那一列）。
    pub depth: u8,
    /// 分库：开关状态。
    pub enabled: Option<bool>,
    /// 主词库与分库：条目数。
    pub count: Option<u64>,
    /// 分库：有解析问题。
    pub warn: bool,
    /// 本行是可折叠分组的头：折叠键。
    pub fold: Option<&'static str>,
    /// 本行挂在这个折叠键的分组下（收起时不出）。
    pub under: Option<&'static str>,
}

/// 折叠键：中栏里能收起的分组。
pub(crate) const FOLD_USER_LIBS: &str = "user-libs";
pub(crate) const FOLD_SYS_DICTS: &str = "sys-dicts";
pub(crate) const FOLD_PHRASE_SYS: &str = "phrase-sys";
pub(crate) const FOLD_PHRASE_USER: &str = "phrase-user";

impl NavEntry {
    fn plain(node: NavNode, title: &str, depth: u8) -> Self {
        Self {
            node,
            title: title.to_string(),
            depth,
            enabled: None,
            count: None,
            warn: false,
            fold: None,
            under: None,
        }
    }

    fn folding(mut self, key: &'static str) -> Self {
        self.fold = Some(key);
        self
    }

    fn under(mut self, key: &'static str) -> Self {
        self.under = Some(key);
        self
    }
}

/// 去掉收起分组下的子项。
pub(crate) fn visible_entries(
    entries: Vec<NavEntry>,
    collapsed: &std::collections::HashSet<String>,
) -> Vec<NavEntry> {
    entries
        .into_iter()
        .filter(|e| !e.under.is_some_and(|k| collapsed.contains(k)))
        .collect()
}

/// 命令短语域的中栏：可折叠的「用户短语」（「默认」与各分库）、可折叠的「系统短语」及其下各短语组。
pub fn phrase_nav_entries(
    tabs: &[LogicalTab],
    groups: &[PGroupInfo],
    libs: &[PLibInfo],
    main_count: Option<u64>,
) -> Vec<NavEntry> {
    let mut out = Vec::new();
    let find = |t: LogicalTab| tabs.iter().position(|x| *x == t);
    if let Some(i) = find(LogicalTab::PhraseUser) {
        out.push(
            NavEntry::plain(
                NavNode::PhraseUserGroup(i),
                LogicalTab::PhraseUser.title(),
                0,
            )
            .folding(FOLD_PHRASE_USER),
        );
        let mut main =
            NavEntry::plain(NavNode::PhraseMain(i), DEFAULT_LIB_LABEL, 1).under(FOLD_PHRASE_USER);
        main.count = main_count;
        out.push(main);
        out.extend(libs.iter().map(|l| NavEntry {
            node: NavNode::PhraseLib(l.name.clone()),
            title: l.name.clone(),
            depth: 1,
            enabled: Some(l.enabled),
            count: Some(l.entries),
            warn: l.broken,
            fold: None,
            under: Some(FOLD_PHRASE_USER),
        }));
    }
    if let Some(i) = find(LogicalTab::PhraseSystem) {
        out.push(
            NavEntry::plain(NavNode::PhraseRoot(i), LogicalTab::PhraseSystem.title(), 0)
                .folding(FOLD_PHRASE_SYS),
        );
        out.push(
            NavEntry::plain(NavNode::PhraseAll(i), PHRASE_ALL_LABEL, 1).under(FOLD_PHRASE_SYS),
        );
        out.extend(groups.iter().map(|g| NavEntry {
            node: NavNode::PhraseGroup(g.id.clone()),
            title: g.label.clone(),
            depth: 1,
            enabled: Some(g.enabled),
            count: Some(g.entries),
            warn: false,
            fold: None,
            under: Some(FOLD_PHRASE_SYS),
        }));
    }
    out
}

/// 「系统短语」下虚拟分类的名字。
pub(crate) const PHRASE_ALL_LABEL: &str = "全部";

/// 「用户词库」分组之后其余类别的分组标题。
pub(crate) const OTHER_HEADING: &str = "其他";

/// 「系统词库」分组下那个条目的标题。
pub(crate) const SYS_LIST_TITLE: &str = "词库列表";

/// 底栏按钮「词库统计」的文案。说「词库」不说「主词库」：本栏的「主词库」是用户的主分库。
const STATS_TITLE: &str = "词库统计";

/// 按子标签序列与分库列表排出中栏。`libs` 为 `None`（不是方案域、或 core 不认分库）时
/// 「用户词库」只是普通的一类；否则它是一个分组（主词库 + 各分库），其余类别归到「其他」。
/// `main_count` 是主词库的条目数（还没取到为 `None`）。`cats` 非空时用户词库（分组或那一类）之后是「系统词库」分组标题与其下
/// 唯一的条目「词库列表」（不带计数、库再多也不变长；方案没有可列的系统词库时不出），其后
/// 的类别同样归到「其他」；方案没有用户词库时它们在最前。
pub fn nav_entries(
    tabs: &[LogicalTab],
    libs: Option<&[UserLib]>,
    main_count: Option<u64>,
    cats: &[SysCat],
) -> Vec<NavEntry> {
    let mut out = Vec::new();
    let mut grouped = false;
    let mut sys_pending = !cats.is_empty();
    if sys_pending && !tabs.contains(&LogicalTab::UserDict) {
        push_sys_group(&mut out);
        sys_pending = false;
        grouped = true;
    }
    for (i, tab) in tabs.iter().enumerate() {
        if sys_pending && i > 0 && tabs[i - 1] == LogicalTab::UserDict {
            push_sys_group(&mut out);
            sys_pending = false;
            grouped = true;
        }
        match (tab, libs) {
            (LogicalTab::UserDict, Some(libs)) => {
                grouped = true;
                out.push(
                    NavEntry::plain(NavNode::LibGroup(i), tab.title(), 0).folding(FOLD_USER_LIBS),
                );
                let mut main =
                    NavEntry::plain(NavNode::Main(i), MAIN_LABEL, 1).under(FOLD_USER_LIBS);
                main.count = main_count;
                out.push(main);
                out.extend(libs.iter().map(|l| NavEntry {
                    node: NavNode::Lib(i, l.name.clone()),
                    title: l.label.clone(),
                    depth: 1,
                    enabled: Some(l.enabled),
                    count: Some(l.entries),
                    warn: !l.issues.is_empty(),
                    fold: None,
                    under: Some(FOLD_USER_LIBS),
                }));
            }
            _ => {
                if grouped {
                    grouped = false;
                    out.push(NavEntry::plain(NavNode::Heading, OTHER_HEADING, 0));
                }
                out.push(NavEntry::plain(NavNode::Tab(i), tab.title(), 0));
            }
        }
    }
    if sys_pending {
        // 用户词库是最后一类
        push_sys_group(&mut out);
    }
    out
}

/// 「系统词库」分组标题 + 其下的「词库列表」（没有勾选框那一列，不缩进，同「其他」下的类别）。
fn push_sys_group(out: &mut Vec<NavEntry>) {
    out.push(NavEntry::plain(NavNode::SysGroup, SYS_TITLE, 0).folding(FOLD_SYS_DICTS));
    out.push(NavEntry::plain(NavNode::SysList, SYS_LIST_TITLE, 0).under(FOLD_SYS_DICTS));
}

impl DictManagerState {
    /// 当前数据域的中栏。
    pub fn nav_entries_now(&self) -> Vec<NavEntry> {
        if self.in_phrase_domain() {
            return phrase_nav_entries(
                &self.tabs_for_domain(),
                &self.pgroups.list.get(),
                &self.plibs.list.get(),
                self.plibs.main_count.get(),
            );
        }
        let libs = self.libs.list.get();
        nav_entries(
            &self.tabs_for_domain(),
            self.has_lib_group().then_some(libs.as_slice()),
            self.libs.main_count.get(),
            &self.cats.list.get(),
        )
    }

    /// 中栏实际显示的行：收起的分组不带子项。
    pub fn nav_visible_entries(&self) -> Vec<NavEntry> {
        visible_entries(self.nav_entries_now(), &self.nav_collapsed.borrow())
    }

    pub fn nav_fold_collapsed(&self, key: &str) -> bool {
        self.nav_collapsed.borrow().contains(key)
    }

    /// 展开 / 收起一个分组（会话内保持），重建中栏。
    pub fn toggle_nav_fold(&self, key: &str) {
        {
            let mut set = self.nav_collapsed.borrow_mut();
            if !set.remove(key) {
                set.insert(key.to_string());
            }
        }
        self.bump_nav_epoch();
    }

    /// 分组下有选中的子项（收起时标题代它着色）。
    pub fn nav_fold_holds_selection(&self, key: &str) -> bool {
        self.nav_entries_now()
            .iter()
            .any(|e| e.under == Some(key) && self.is_nav_selected(&e.node))
    }

    /// 中栏底栏的「词库统计」是否可用：只有方案域（全局域没有系统词库）。
    pub(crate) fn has_nav_stats(&self) -> bool {
        self.current_schema_id().is_some()
    }

    /// 打开当前方案的词库统计对话框（底栏按钮；不动选中的类别）。
    pub(crate) fn open_nav_stats(&self) {
        self.open_stats_at(self.domain.get());
    }

    /// 当前子标签下标（越界钳到末项，同 [`Self::current_tab`]）。
    fn current_tab_index(&self) -> usize {
        self.sub_tab
            .get()
            .min(self.tabs_for_domain().len().saturating_sub(1))
    }

    /// 节点是否选中。组标题从不高亮（选中的是它下面的主词库）。右栏开着系统词库时只有
    /// 「词库列表」高亮。
    pub fn is_nav_selected(&self, node: &NavNode) -> bool {
        if let NavNode::PhraseGroup(id) = node {
            return self.pgroups.current.get().as_deref() == Some(id.as_str());
        }
        if self.pgroups.current.get().is_some() {
            return false;
        }
        if self.cats.open.get() {
            return *node == NavNode::SysList;
        }
        let cur = self.current_tab_index();
        match node {
            NavNode::SysList => false,
            NavNode::Tab(i) | NavNode::PhraseAll(i) => cur == *i,
            NavNode::PhraseRoot(_) => false,
            NavNode::PhraseGroup(_) => false,
            NavNode::PhraseUserGroup(_) => false,
            NavNode::PhraseMain(i) => cur == *i && self.selected_plib().is_none(),
            NavNode::PhraseLib(n) => self.selected_plib().as_deref() == Some(n.as_str()),
            NavNode::LibGroup(_) | NavNode::Heading | NavNode::SysGroup => false,
            NavNode::Main(i) => cur == *i && self.libs.current.get().is_none(),
            NavNode::Lib(i, n) => cur == *i && self.libs.current.get().as_deref() == Some(n),
        }
    }

    /// 选中节点：先记下用户词库里选的是主词库还是哪个分库，再切子标签（切子标签由 effect
    /// 重载；子标签没变而分库变了，由 [`Self::select_lib`] 重载）。
    pub fn select_nav(&self, node: &NavNode) {
        match node {
            NavNode::LibGroup(_)
            | NavNode::Heading
            | NavNode::SysGroup
            | NavNode::PhraseUserGroup(_)
            | NavNode::PhraseRoot(_) => return,
            NavNode::PhraseMain(_) => {
                self.select_plib(None);
                return;
            }
            NavNode::PhraseLib(n) => {
                self.select_plib(Some(n.clone()));
                return;
            }
            NavNode::SysList => {
                self.clear_pgroup_selection();
                self.open_sys_cats();
                return;
            }
            NavNode::PhraseGroup(id) => {
                self.select_pgroup(id);
                return;
            }
            _ => {}
        }
        if self.clear_pgroup_selection() {
            // 同一子标签：不会触发重载，表格要自己退回全部系统短语
            self.refresh_pane_titles();
            self.rebuild_list();
        }
        // 先收起系统词库再选分库：选分库会按「当前类别」重载
        let was_open = self.cats.open.get();
        self.cats.close();
        let lib_before = self.selected_lib();
        match node {
            NavNode::Main(_) => self.select_lib(None),
            NavNode::Lib(_, n) => self.select_lib(Some(n.clone())),
            _ => {}
        }
        if self.sub_tab.get() != node.tab() {
            self.sub_tab.set(node.tab());
        } else if was_open && lib_before == self.selected_lib() {
            // 子标签与分库都没变：没有别的路会重载，表格还是系统词库那一屏
            self.reset_table_view();
            self.reload();
        }
    }

    /// 右栏标题的两段：(类别或分组名, 对象名)，界面上以「 · 」相连；没有对象的类别副标题为空。
    /// 用户词库分了库时对象是「主词库」或分库名；系统词库是「词库列表」或某本库的名字。
    pub(crate) fn pane_titles_now(&self) -> (String, String) {
        if let Some(id) = self.selected_pgroup_id() {
            return (
                LogicalTab::PhraseSystem.title().to_string(),
                self.pgroup_label(&id),
            );
        }
        if self.in_phrase_domain() && self.current_tab() == LogicalTab::PhraseSystem {
            return (
                LogicalTab::PhraseSystem.title().to_string(),
                PHRASE_ALL_LABEL.to_string(),
            );
        }
        if self.in_phrase_domain() && self.current_tab() == LogicalTab::PhraseUser {
            return (
                LogicalTab::PhraseUser.title().to_string(),
                self.selected_plib()
                    .unwrap_or_else(|| DEFAULT_LIB_LABEL.to_string()),
            );
        }
        match self.current_category() {
            WordCategory::SysDicts => return (SYS_TITLE.into(), SYS_LIST_TITLE.into()),
            WordCategory::SysEntries => return (SYS_TITLE.into(), self.sys_view_title()),
            _ => {}
        }
        let tab = self.current_tab();
        if tab != LogicalTab::UserDict || !self.has_lib_group() {
            return (tab.title().to_string(), String::new());
        }
        let part = match self.selected_lib() {
            Some(n) => self
                .libs
                .list
                .get()
                .into_iter()
                .find(|l| l.name == n)
                .map_or(n, |l| l.label),
            None => MAIN_LABEL.to_string(),
        };
        (tab.title().to_string(), part)
    }

    /// 节点的右键菜单。右键先选中该节点（同文件管理器），菜单项因此都按「当前」来做。
    /// 分组标题不可选，右键也不换掉正在看的那一项。
    pub fn nav_menu_items(&self, node: &NavNode) -> Vec<MenuItem> {
        // 系统词库没有菜单。
        if matches!(node, NavNode::SysGroup | NavNode::SysList) {
            return Vec::new();
        }
        self.select_nav(node);
        match node {
            NavNode::PhraseRoot(_) | NavNode::PhraseAll(_) => self.pgroup_group_menu_items(),
            NavNode::PhraseGroup(id) => self.pgroup_menu_items(id),
            NavNode::PhraseUserGroup(_) => self.plib_group_menu_items(),
            NavNode::PhraseMain(_) => {
                let mut items = self.plib_default_menu_items();
                let file = self.file_menu_items();
                if !file.is_empty() {
                    items.push(MenuItem::separator());
                    items.extend(file);
                }
                items
            }
            NavNode::PhraseLib(n) => self.plib_menu_items(n),
            NavNode::LibGroup(_) => self.lib_add_menu_items(),
            NavNode::Heading | NavNode::SysGroup | NavNode::SysList => Vec::new(),
            NavNode::Lib(_, name) => self.lib_menu_items(name),
            NavNode::Tab(_) | NavNode::Main(_) => self.file_menu_items(),
        }
    }

    /// 「用户词库」组标题与栏顶「+」的菜单。
    pub fn lib_add_menu_items(&self) -> Vec<MenuItem> {
        let (m_new, m_imp, m_dir) = (self.clone(), self.clone(), self.clone());
        vec![
            MenuItem::run("新建分库…", move |_| m_new.open_lib_create(), false),
            MenuItem::run(
                "从文件导入为分库…",
                move |ctx| m_imp.pick_lib_import_file(ctx),
                false,
            ),
            MenuItem::separator(),
            MenuItem::run("打开分库目录", move |_| m_dir.open_libs_dir(), false),
        ]
    }

    fn lib_menu_items(&self, name: &str) -> Vec<MenuItem> {
        let Some(lib) = self.libs.list.get().into_iter().find(|l| l.name == name) else {
            return Vec::new();
        };
        let (m_on, n_on, next) = (self.clone(), lib.name.clone(), !lib.enabled);
        let (m_edit, n_edit) = (self.clone(), lib.name.clone());
        let (m_ren, n_ren) = (self.clone(), lib.name.clone());
        let m_dir = self.clone();
        let (m_del, n_del, l_del) = (self.clone(), lib.name.clone(), lib.label.clone());
        vec![
            MenuItem::run(
                if lib.enabled { "停用" } else { "启用" },
                move |_| {
                    m_on.set_lib_enabled(&n_on, next);
                },
                false,
            ),
            MenuItem::run("编辑文件", move |_| m_edit.edit_lib_file(&n_edit), false),
            MenuItem::run("重命名…", move |_| m_ren.open_lib_rename(&n_ren), false),
            MenuItem::run("打开分库目录", move |_| m_dir.open_libs_dir(), false),
            MenuItem::separator(),
            MenuItem::run(
                "删除分库…",
                move |_| m_del.request_delete_user_lib(&n_del, &l_del),
                false,
            )
            .danger(),
        ]
    }

    /// 普通类别与主词库：这一类与文件相关的操作，最后是打开数据目录。
    fn file_menu_items(&self) -> Vec<MenuItem> {
        let mut items = Vec::new();
        if self.edit_file_target().is_some() {
            let m = self.clone();
            items.push(MenuItem::run("编辑文件", move |_| m.do_edit_file(), false));
        }
        if self.io_entry_visible() && self.io_entry_enabled() {
            let (m_imp, m_exp) = (self.clone(), self.clone());
            items.push(MenuItem::run(
                "导入…",
                move |ctx| m_imp.do_import(ctx),
                false,
            ));
            items.push(MenuItem::run(
                "导出…",
                move |ctx| m_exp.do_export(ctx),
                false,
            ));
        }
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        let m = self.clone();
        items.push(MenuItem::run(
            "打开数据目录",
            move |_| m.open_data_dir(),
            false,
        ));
        items
    }
}

/// 构建中栏：栏顶（数据域名 + 分库「+」）与节点列表，整体挂在 `nav_epoch` 上重建。
/// 底色同主窗二级导航（`SurfaceAlt`，与右栏同色、靠分隔线分开）。
pub fn build_category_nav(mgr: &DictManagerState) -> Element {
    let (m_head, m_list) = (mgr.clone(), mgr.clone());
    let head = Element::host_signal(mgr.nav_epoch, move |_| build_head(&m_head));
    let list =
        Element::host_signal(mgr.nav_epoch, move |_| build_list(&m_list)).padding_xy(SIDE_PAD, 0);
    // 底栏随数据域重建：全局域整条不出（不留空条）。
    let m_foot = mgr.clone();
    let foot = Element::host_signal(mgr.nav_epoch, move |_| {
        build_nav_footer(&m_foot).unwrap_or_else(|| Element::leaf().height(0))
    });
    Element::col()
        .width(CATNAV_W)
        .height_match()
        .bg_role(Role::SurfaceAlt)
        .padding_xy(0, 10)
        .spacing(4)
        .child(head)
        .child(Element::scroll().fill().weight(1.0).child(list))
        .child(foot)
}

/// 栏底按钮栏：分隔线 + 一排按钮，样式同左栏底栏。只有方案域有（目前只有「词库统计」）。
fn build_nav_footer(mgr: &DictManagerState) -> Option<Element> {
    if mgr.in_phrase_domain() {
        return Some(super::phrase_groups_view::build_nav_footer(mgr));
    }
    if !mgr.has_nav_stats() {
        return None;
    }
    let m = mgr.clone();
    Some(
        Element::col()
            .width_match()
            .child(Element::divider())
            .child(
                Element::row()
                    .width_match()
                    .cross(Align::Center)
                    .spacing(6)
                    .padding_xy(SIDE_PAD + ROW_PAD_X, 8)
                    .child(
                        Element::button(STATS_TITLE)
                            .small()
                            .outline_soft()
                            .weight(1.0)
                            .tooltip("查看当前方案系统词库的词数分布与重码")
                            .on_click(move |_| m.open_nav_stats()),
                    ),
            ),
    )
}

/// 栏顶：数据域名（去掉「 · 引擎」后缀，同左栏）+ 有分库时的「+」。
fn build_head(mgr: &DictManagerState) -> Element {
    let label = mgr.domain_label_at(mgr.domain.get());
    let name = label
        .split_once(" · ")
        .map_or(label.clone(), |(n, _)| n.to_string());
    let mut row = Element::row()
        .width_match()
        .height(28)
        .cross(Align::Center)
        .spacing(6)
        .padding_xy(SIDE_PAD + ROW_PAD_X, 0)
        .child(
            Element::label(name)
                .font_size(13.0)
                .font_weight(600)
                .fg_role(Role::Text)
                .max_lines(1)
                .weight(1.0),
        );
    if mgr.has_lib_group() {
        let m = mgr.clone();
        row = row.child(
            Element::button("+")
                .small()
                .outline_soft()
                .tooltip("新建或导入分库")
                .on_click(move |ctx| {
                    let items = m.lib_add_menu_items();
                    ctx.show_dropdown_menu(ctx.bounds(), items);
                }),
        );
    }
    row
}

fn build_list(mgr: &DictManagerState) -> Element {
    if mgr.domain.get() == super::state::DOMAIN_EMOJI {
        return super::emoji::build_tables(mgr);
    }
    let mut col = Element::col().width_match().spacing(1);
    for e in mgr.nav_visible_entries() {
        col = col.child(if e.node.is_heading() {
            heading_row(mgr, &e)
        } else if let NavNode::PhraseGroup(id) = &e.node {
            super::phrase_groups_view::nav_row(mgr, id)
        } else if let NavNode::PhraseLib(name) = &e.node {
            super::phrase_libs_view::nav_row(mgr, name)
        } else if matches!(e.node, NavNode::PhraseMain(_)) {
            super::phrase_libs_view::nav_row(mgr, "")
        } else {
            nav_row(mgr, e)
        });
    }
    if mgr.in_phrase_domain() && mgr.pgroups.list.get().is_empty() {
        col = col.child(super::phrase_groups_view::empty_note());
    }
    col
}

/// 分组标题：同左栏「全局 / 输入方案」。「用户词库」那条右键给新建 / 导入分库。
fn heading_row(mgr: &DictManagerState, e: &NavEntry) -> Element {
    let el = match e.fold {
        Some(key) => {
            let collapsed = mgr.nav_fold_collapsed(key);
            let m = mgr.clone();
            fold_group_title(
                &e.title,
                !collapsed,
                collapsed && mgr.nav_fold_holds_selection(key),
                move || m.toggle_nav_fold(key),
            )
        }
        None => group_title(&e.title),
    };
    match e.node {
        NavNode::LibGroup(_) | NavNode::PhraseUserGroup(_) | NavNode::PhraseRoot(_) => {
            let (m, node) = (mgr.clone(), e.node.clone());
            el.on_context_menu(move || m.nav_menu_items(&node))
        }
        _ => el,
    }
}

/// 一行：选中样式同左栏（`selectable`），行本体同主窗二级导航；右键给节点菜单。
fn nav_row(mgr: &DictManagerState, e: NavEntry) -> Element {
    let (m_sel, m_click, m_menu) = (mgr.clone(), mgr.clone(), mgr.clone());
    let (n_sel, n_click, n_menu) = (e.node.clone(), e.node.clone(), e.node.clone());
    // 分库的勾选框：选中 / 未选中两套行共用一个信号，开关失败时退回。
    let toggle = e
        .enabled
        .map(|on| (signal(on), mgr.clone(), e.node.clone()));
    let fold_mgr = mgr.clone();
    let fold = e.fold;
    selectable(
        ROW_H,
        move || {
            m_sel.is_nav_selected(&n_sel)
                || fold.is_some_and(|k| {
                    m_sel.nav_fold_collapsed(k) && m_sel.nav_fold_holds_selection(k)
                })
        },
        move || m_click.select_nav(&n_click),
        move |active| {
            let mut row = Element::row()
                .width_match()
                .height(ROW_H)
                .corner(7.0)
                .cross(Align::Center)
                .spacing(4)
                .padding_xy(ROW_PAD_X, 0);
            // 用户词库分组里的行留出勾选框那一列：分库放勾选框，主词库空着，名字对齐。
            if e.depth > 0 {
                let cell = Element::row().width(CHECK_W).cross(Align::Center);
                row = row.child(match &toggle {
                    // 主词库：与分库对称也有勾选框，但它总是开着、点不动。
                    None if matches!(e.node, NavNode::Main(_)) => cell.child(
                        Element::checkbox("", signal(true))
                            .small()
                            .enabled(false)
                            .tooltip("主词库总是启用"),
                    ),
                    None if matches!(e.node, NavNode::PhraseAll(_)) => cell.child(
                        Element::checkbox("", signal(true))
                            .small()
                            .enabled(false)
                            .tooltip("总是显示，不能停用"),
                    ),
                    Some((sig, m, node)) => {
                        let (sig, m, node) = (*sig, m.clone(), node.clone());
                        cell.child(Element::checkbox("", sig).small().on_toggle(move |_| {
                            let next = !sig.get();
                            sig.set(next);
                            let ok = match &node {
                                NavNode::Lib(_, n) => m.set_lib_enabled(n, next),
                                _ => false,
                            };
                            if !ok {
                                sig.set(!next);
                            }
                        }))
                    }
                    None => cell,
                });
            }
            // 字重两态相同（500）：同主窗二级导航，加粗的中文糊、且选中时文字会横移。
            row = row.child(
                Element::label(e.title.clone())
                    .font_size(12.5)
                    .font_weight(500)
                    .fg_role(if active {
                        Role::Accent
                    } else {
                        Role::TextMuted
                    })
                    .weight(1.0)
                    .max_lines(1)
                    .height(17),
            );
            if e.warn {
                row = row.child(
                    Element::label("⚠")
                        .font_size(11.0)
                        .fg_role(Role::Warning)
                        .tooltip("文件里有格式问题，选中后看详情"),
                );
            }
            if let Some(n) = e.count {
                row = row.child(
                    Element::label(n.to_string())
                        .font_size(11.0)
                        .fg_role(Role::TextDisabled)
                        .max_lines(1),
                );
            }
            if let Some(key) = e.fold {
                let m = fold_mgr.clone();
                row = row.child(fold_chevron(
                    !fold_mgr.nav_fold_collapsed(key),
                    ROW_H,
                    move || m.toggle_nav_fold(key),
                ));
            }
            row
        },
    )
    .on_context_menu(move || m_menu.nav_menu_items(&n_menu))
}

#[cfg(test)]
mod tests {
    use super::super::spec::WordCategory;
    use super::*;
    use serde_json::json;

    fn lib(name: &str, enabled: bool) -> UserLib {
        UserLib {
            name: name.into(),
            label: name.into(),
            enabled,
            entries: 7,
            file: format!("wb/dicts/{name}.dict.yaml"),
            issues: Vec::new(),
        }
    }

    fn titles(v: &[NavEntry]) -> Vec<(String, u8)> {
        v.iter().map(|e| (e.title.clone(), e.depth)).collect()
    }

    #[test]
    fn user_dict_splits_into_main_and_libraries() {
        let tabs = [
            LogicalTab::UserDict,
            LogicalTab::Temp,
            LogicalTab::Freq,
            LogicalTab::Shadow,
        ];
        let libs = [lib("成语", true), lib("行业词", false)];
        let v = nav_entries(&tabs, Some(&libs), Some(1203), &[]);
        assert_eq!(
            titles(&v),
            [
                ("用户词库".into(), 0),
                ("主词库".into(), 1),
                ("成语".into(), 1),
                ("行业词".into(), 1),
                ("其他".into(), 0),
                ("临时词库".into(), 0),
                ("词频".into(), 0),
                ("候选调整".into(), 0),
            ]
        );
        assert_eq!(v[0].node, NavNode::LibGroup(0));
        assert!(v[0].node.is_heading() && v[4].node.is_heading());
        assert_eq!(v[1].node, NavNode::Main(0));
        assert_eq!(v[1].count, Some(1203), "主词库也显示条目数");
        assert_eq!(v[3].node, NavNode::Lib(0, "行业词".into()));
        assert_eq!(v[3].enabled, Some(false));
        assert_eq!(v[3].count, Some(7));
        assert_eq!(v[5].node, NavNode::Tab(1), "后面的类别下标不受分库行数影响");
        assert_eq!(v[7].node, NavNode::Tab(3));
    }

    /// 没有分库能力（全局域、旧 core）：用户词库就是普通一类；空分库列表仍分出主词库。
    #[test]
    fn without_library_support_user_dict_is_plain() {
        let tabs = [LogicalTab::UserDict, LogicalTab::Temp];
        assert_eq!(
            titles(&nav_entries(&tabs, None, None, &[])),
            [("用户词库".into(), 0), ("临时词库".into(), 0)]
        );
        assert_eq!(
            titles(&nav_entries(&tabs, Some(&[]), None, &[])),
            [
                ("用户词库".into(), 0),
                ("主词库".into(), 1),
                ("其他".into(), 0),
                ("临时词库".into(), 0)
            ]
        );
        let phrase = [LogicalTab::PhraseSystem, LogicalTab::PhraseUser];
        let v = nav_entries(&phrase, Some(&[lib("x", true)]), None, &[]);
        assert_eq!(titles(&v), [("系统短语".into(), 0), ("用户短语".into(), 0)]);
    }

    /// 中栏列表里没有「词库统计」：它是底栏按钮，不是节点。
    #[test]
    fn stats_is_not_a_nav_node() {
        let tabs = [LogicalTab::UserDict, LogicalTab::Temp];
        let v = nav_entries(&tabs, Some(&[]), None, &[]);
        assert_eq!(v.last().unwrap().title, "临时词库");
    }

    fn cat(id: &str, enabled: bool, count: Option<u64>) -> SysCat {
        SysCat {
            id: id.into(),
            label: format!("库{id}"),
            description: String::new(),
            group: "文史".into(),
            enabled,
            count,
            source: super::super::sys_cats::SysSource::Bundled,
            order: 1,
            togglable: true,
        }
    }

    /// 方案有系统词库：用户词库分组（主词库 / 分库）之后一个「系统词库」分组标题，不带计数、
    /// 不挂子项（库再多中栏也不变长），之后是「其他」分组。
    #[test]
    fn system_dict_group_follows_the_user_dict_group() {
        let tabs = [LogicalTab::UserDict, LogicalTab::Temp];
        let cats = [
            cat("a", true, Some(48721)),
            cat("b", false, Some(9)),
            cat("c", true, None),
        ];
        let libs = [lib("成语", true)];
        let v = nav_entries(&tabs, Some(&libs), None, &cats);
        assert_eq!(
            titles(&v),
            [
                ("用户词库".into(), 0),
                ("主词库".into(), 1),
                ("成语".into(), 1),
                ("系统词库".into(), 0),
                ("词库列表".into(), 0),
                ("其他".into(), 0),
                ("临时词库".into(), 0),
            ]
        );
        assert_eq!(v[3].node, NavNode::SysGroup);
        assert!(v[3].node.is_heading(), "系统词库是分组标题，同用户词库");
        assert_eq!(v[4].node, NavNode::SysList);
        assert!(!v[4].node.is_heading(), "「词库列表」是可点条目");
        assert_eq!((v[4].enabled, v[4].count), (None, None), "无勾选框、无计数");
        assert_eq!(v[3].node.tab(), usize::MAX);
        assert_eq!(v[4].node.tab(), usize::MAX);
        assert_eq!(v[0].node, NavNode::LibGroup(0), "子标签下标不受影响");
        assert_eq!(v[6].node, NavNode::Tab(1));
        assert_eq!(
            v.iter().filter(|e| e.node == NavNode::SysList).count(),
            1,
            "只挂一个条目，库再多中栏也不变长"
        );
    }

    /// 没有分库组：跟在「用户词库」那一类之后，后面照样分出「其他」；用户词库是最后一类或
    /// 方案没有用户词库时各自落位；没有可列的系统词库不出。
    #[test]
    fn system_dict_edge_cases() {
        let tabs = [LogicalTab::UserDict, LogicalTab::Temp];
        let v = nav_entries(&tabs, None, None, &[cat("a", false, None)]);
        assert_eq!(
            titles(&v),
            [
                ("用户词库".into(), 0),
                ("系统词库".into(), 0),
                ("词库列表".into(), 0),
                ("其他".into(), 0),
                ("临时词库".into(), 0),
            ]
        );
        let v = nav_entries(
            &[LogicalTab::UserDict],
            None,
            None,
            &[cat("a", false, None)],
        );
        assert_eq!(
            titles(&v),
            [
                ("用户词库".into(), 0),
                ("系统词库".into(), 0),
                ("词库列表".into(), 0)
            ]
        );
        let v = nav_entries(&[LogicalTab::Shadow], None, None, &[cat("a", false, None)]);
        assert_eq!(
            titles(&v),
            [
                ("系统词库".into(), 0),
                ("词库列表".into(), 0),
                ("其他".into(), 0),
                ("候选调整".into(), 0)
            ]
        );
        let v = nav_entries(&tabs, None, None, &[]);
        assert!(
            !v.iter()
                .any(|e| matches!(e.node, NavNode::SysGroup | NavNode::SysList))
        );
    }

    // ── 状态（mock RPC）────────────────────────────────────

    use crate::state::SchemaInfo;

    fn with_mock<R>(f: impl FnOnce() -> R) -> R {
        let _g = crate::rpc::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("WIND_RPC_MOCK", "1") };
        crate::rpc::take_mock_calls();
        let r = f();
        unsafe { std::env::remove_var("WIND_RPC_MOCK") };
        r
    }

    /// 一个码表方案，停在用户词库上（mock 分库：成语、hangye）。
    fn state() -> DictManagerState {
        let st = DictManagerState::new();
        *st.schemas.borrow_mut() = vec![SchemaInfo {
            id: "wb".into(),
            name: "五笔".into(),
            kind: "codetable".into(),
            ..Default::default()
        }];
        st.domain.set(super::super::state::GLOBAL_DOMAINS);
        st.sub_tab.set(0);
        st.on_nav_changed();
        st
    }

    /// 同 [`state`]，但方案 id 是 mock 里有分类词库的 `wubi86`（扩展、Emoji 开，行政区域关）。
    fn cats_state() -> DictManagerState {
        let st = DictManagerState::new();
        *st.schemas.borrow_mut() = vec![SchemaInfo {
            id: "wubi86".into(),
            name: "五笔".into(),
            kind: "codetable".into(),
            ..Default::default()
        }];
        st.domain.set(super::super::state::GLOBAL_DOMAINS);
        st.sub_tab.set(0);
        st.on_nav_changed();
        st
    }

    /// 测试里没有 effect：切子标签后手动走一遍导航。
    fn click(st: &DictManagerState, node: &NavNode) {
        let before = st.sub_tab.get();
        st.select_nav(node);
        if st.sub_tab.get() != before {
            st.on_nav_changed();
        }
    }

    /// 右栏标题的两段：(类别 / 分组名, 对象名)。
    fn pane(st: &DictManagerState) -> (String, String) {
        (st.pane_title.get(), st.pane_subtitle.get())
    }

    fn labels(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| {
                if i.separator {
                    "─".to_string()
                } else {
                    i.label.clone()
                }
            })
            .collect()
    }

    #[test]
    fn clicking_nodes_switches_category_and_library() {
        with_mock(|| {
            let st = state();
            let v = st.nav_entries_now();
            assert!(st.is_nav_selected(&v[1].node), "默认主词库");
            assert_eq!(
                v[1].count,
                Some(3),
                "主词库条目数取自 dict.listPaged 的总数"
            );
            assert_eq!(pane(&st), ("用户词库".into(), "主词库".into()));

            click(&st, &NavNode::Lib(0, "成语".into()));
            assert_eq!(st.current_category(), WordCategory::UserLib);
            assert!(st.is_nav_selected(&NavNode::Lib(0, "成语".into())));
            assert!(!st.is_nav_selected(&NavNode::Main(0)));
            assert_eq!(pane(&st), ("用户词库".into(), "成语".into()));

            click(&st, &NavNode::Tab(1));
            assert_eq!(st.current_category(), WordCategory::Temp);
            assert!(!st.is_nav_selected(&NavNode::Lib(0, "成语".into())));
            assert_eq!(
                pane(&st),
                ("临时词库".into(), String::new()),
                "无对象只显类别名"
            );

            // 从别的类别直接点分库：一步到位
            click(&st, &NavNode::Lib(0, "hangye".into()));
            assert_eq!(st.current_category(), WordCategory::UserLib);
            assert_eq!(st.selected_lib().as_deref(), Some("hangye"));
            assert_eq!(pane(&st), ("用户词库".into(), "行业词".into()));

            // 分组标题不可选：点了什么都不变
            click(&st, &NavNode::LibGroup(0));
            assert_eq!(st.selected_lib().as_deref(), Some("hangye"));
            assert!(!st.is_nav_selected(&NavNode::LibGroup(0)));
        });
    }

    /// 换域的跳转（导入后带过去、深链）也要重建中栏：两个全局域之间跳，分库列表前后都空，
    /// 不能指望分库列表变化来触发。
    #[test]
    fn jumping_to_another_domain_rebuilds_the_column() {
        with_mock(|| {
            let st = DictManagerState::new();
            st.on_nav_changed();
            let before = st.nav_epoch.get()[0];
            st.navigate_to(super::super::state::DOMAIN_QUICK, None);
            st.on_nav_changed(); // effect
            assert!(st.nav_epoch.get()[0] > before, "中栏应重建");
            assert_eq!(st.nav_entries_now()[0].title, "快捷输入");
        });
    }

    /// 在分库里删了词：中栏的条目数跟上表格总数（mock 列表报 3 条，表格实有 2 条）。
    #[test]
    fn library_count_follows_the_table() {
        with_mock(|| {
            let st = state();
            let before = st.nav_epoch.get()[0];
            click(&st, &NavNode::Lib(0, "成语".into()));
            let lib = st
                .libs
                .list
                .get()
                .into_iter()
                .find(|l| l.name == "成语")
                .unwrap();
            assert_eq!(lib.entries, 2);
            assert!(st.nav_epoch.get()[0] > before);
        });
    }

    /// 正在看的分库没了：回到主词库，分库里勾着的行一并清掉（否则「删除选中」会去删主词库
    /// 里的同名词）。
    #[test]
    fn vanished_library_clears_the_checked_rows() {
        with_mock(|| {
            let st = state();
            click(&st, &NavNode::Lib(0, "成语".into()));
            let row = st.display_rows.borrow()[0].clone();
            st.toggle_selected(&row);
            assert_eq!(st.selected_count.get(), 1);
            st.libs
                .memory
                .borrow_mut()
                .insert("wb".into(), "已删".into());
            st.reload_with_libs();
            assert_eq!(st.current_category(), WordCategory::UserDict);
            assert_eq!(st.selected_count.get(), 0);
        });
    }

    /// 左栏右键：先选中该条目；方案有数据才给「删除此方案的用户数据…」，确认后调 core。
    #[test]
    fn domain_menu_selects_and_offers_purge() {
        with_mock(|| {
            let st = state();
            let phrase = super::super::state::DOMAIN_PHRASE;
            assert_eq!(labels(&st.domain_menu_items(phrase)), ["打开数据目录"]);
            assert_eq!(st.domain.get(), phrase, "右键先选中");
            let wb = super::super::state::GLOBAL_DOMAINS;
            let items = st.domain_menu_items(wb);
            assert_eq!(
                labels(&items),
                ["词库统计…", "打开数据目录", "─", "删除此方案的用户数据…"]
            );
            let windui::event::MenuAction::Run(f) = &items[0].action else {
                panic!("应是普通动作");
            };
            windui::testing::run_with_ctx(|ctx| f(ctx));
            assert!(
                st.stats.visible.get(),
                "右键菜单与中栏底栏按钮打开同一个对话框"
            );
            assert_eq!(st.stats.view.borrow().schema_id, "wb");
            let windui::event::MenuAction::Run(f) = &items[3].action else {
                panic!("应是普通动作");
            };
            windui::testing::run_with_ctx(|ctx| f(ctx));
            assert!(st.confirm_visible.get(), "先确认");
            crate::rpc::take_mock_calls();
            st.confirm_pending();
            let calls: Vec<_> = crate::rpc::take_mock_calls()
                .into_iter()
                .filter(|(m, _)| m == "userdata.purgeSchema")
                .map(|(_, p)| p)
                .collect();
            assert_eq!(calls, vec![json!({"schemaId": "wb"})]);
        });
    }

    /// 右键组标题不换掉正在看的分库。
    #[test]
    fn right_clicking_the_group_keeps_the_selection() {
        with_mock(|| {
            let st = state();
            click(&st, &NavNode::Lib(0, "成语".into()));
            st.nav_menu_items(&NavNode::LibGroup(0));
            assert_eq!(st.selected_lib().as_deref(), Some("成语"));
        });
    }

    #[test]
    fn library_menu_acts_on_that_library() {
        with_mock(|| {
            let st = state();
            let items = st.nav_menu_items(&NavNode::Lib(0, "hangye".into()));
            assert_eq!(
                labels(&items),
                [
                    "启用",
                    "编辑文件",
                    "重命名…",
                    "打开分库目录",
                    "─",
                    "删除分库…"
                ],
                "mock 里行业词是关着的"
            );
            assert_eq!(st.selected_lib().as_deref(), Some("hangye"), "右键先选中");
            crate::rpc::take_mock_calls();
            let windui::event::MenuAction::Run(f) = &items[0].action else {
                panic!("启用项应是普通动作");
            };
            windui::testing::run_with_ctx(|ctx| f(ctx));
            let calls: Vec<_> = crate::rpc::take_mock_calls()
                .into_iter()
                .filter(|(m, _)| m == "userDicts.setEnabled")
                .map(|(_, p)| p)
                .collect();
            assert_eq!(
                calls,
                vec![json!({"schemaId": "wb", "name": "hangye", "enabled": true})]
            );
        });
    }

    /// 方案域有底栏与「词库统计」按钮，全局域没有（不留空条）；点按钮打开统计对话框、
    /// 不切类别、不改选中的节点。
    #[test]
    fn stats_button_bar_is_schema_only_and_opens_the_dialog() {
        with_mock(|| {
            let st = state();
            assert!(st.has_nav_stats());
            assert!(build_nav_footer(&st).is_some(), "方案域有底栏");
            let (before, selected) = (st.sub_tab.get(), st.is_nav_selected(&NavNode::Main(0)));
            assert!(!st.stats.visible.get());
            st.open_nav_stats();
            assert!(st.stats.visible.get());
            assert_eq!(st.sub_tab.get(), before, "不切类别");
            assert_eq!(st.is_nav_selected(&NavNode::Main(0)), selected, "选中不变");
            assert_eq!(st.stats.view.borrow().schema_id, "wb");
            // 取数前标题用左栏的方案名，回包后换成 core 给的
            assert_eq!(st.stats.view.borrow().title, "五笔 86");

            st.domain.set(super::super::state::DOMAIN_QUICK);
            assert!(!st.has_nav_stats(), "全局域没有系统词库");
            assert!(build_nav_footer(&st).is_none(), "全局域不出整条栏");
            // 命令短语域的底栏是「导入短语组」，不是词库统计
            st.domain.set(super::super::state::DOMAIN_PHRASE);
            assert!(build_nav_footer(&st).is_some());
        });
    }

    /// 中栏连同「系统词库」分组标题建得出来（可点的标题挂在容器上）。
    #[test]
    fn column_with_system_dict_builds() {
        with_mock(|| {
            let st = cats_state();
            let mut tree = windui::core::Tree::new();
            let root = build_category_nav(&st).build(&mut tree);
            tree.root = Some(root);
            tree.layout_root(
                windui::geometry::Size::new(CATNAV_W, 600),
                &mut windui::text::NullTextEngine,
            );
        });
    }

    /// 点「词库列表」：右栏换成词库表、只高亮这个条目、不切子标签；点回别的节点收起；从二级
    /// 点别处再点回来，落在一级。「系统词库」分组标题点不动、不高亮、无菜单。
    #[test]
    fn clicking_system_dict_opens_the_pane() {
        with_mock(|| {
            let st = cats_state();
            let v = st.nav_entries_now();
            let at = v.iter().position(|e| e.node == NavNode::SysList);
            let main_at = v.iter().position(|e| matches!(e.node, NavNode::Main(_)));
            assert!(at > main_at, "mock 的五笔有系统词库，在用户词库分组之后");
            assert!(
                !state()
                    .nav_entries_now()
                    .iter()
                    .any(|e| e.node == NavNode::SysList),
                "没有可列词库的方案（mock 的 wb）不出这个节点"
            );
            let before = st.sub_tab.get();
            crate::rpc::take_mock_calls();
            click(&st, &NavNode::SysList);
            assert!(st.cats.open.get());
            assert_eq!(st.sub_tab.get(), before);
            assert_eq!(
                st.current_category(),
                WordCategory::SysDicts,
                "右栏是词库表"
            );
            assert!(
                crate::rpc::take_mock_calls()
                    .iter()
                    .any(|(m, _)| m == "sysDict.categories"),
                "点开即取表"
            );
            assert!(st.is_nav_selected(&NavNode::SysList));
            assert!(!st.is_nav_selected(&NavNode::Main(0)));
            assert!(st.nav_menu_items(&NavNode::SysList).is_empty());
            assert!(!st.is_nav_selected(&NavNode::SysGroup), "分组标题不高亮");
            assert!(st.nav_menu_items(&NavNode::SysGroup).is_empty());
            click(&st, &NavNode::SysGroup);
            assert!(st.cats.open.get(), "点分组标题什么都不变");
            assert_eq!(pane(&st), ("系统词库".into(), "词库列表".into()));

            st.enter_sys_dict("wubi86_extra");
            assert!(st.cats.viewing.get().is_some());
            crate::rpc::take_mock_calls();
            click(&st, &NavNode::Main(0));
            assert!(!st.cats.open.get(), "点回主词库收起");
            assert!(st.cats.viewing.get().is_none(), "收起即回一级");
            assert!(st.is_nav_selected(&NavNode::Main(0)));
            assert_eq!(st.current_category(), WordCategory::UserDict);
            assert!(
                crate::rpc::take_mock_calls()
                    .iter()
                    .any(|(m, _)| m == "dict.listPaged"),
                "子标签没变也重取用户词库表"
            );

            click(&st, &NavNode::SysList);
            st.enter_sys_dict("wubi86_extra");
            click(&st, &NavNode::SysList);
            assert!(st.cats.viewing.get().is_none(), "再点节点回一级");
            st.domain.set(super::super::state::DOMAIN_PHRASE);
            st.on_nav_changed();
            assert!(!st.cats.open.get(), "换数据域收起");
        });
    }

    /// 带目标打开：从别的域跳到方案所在域并选中「词库列表」；导航 effect（测试里手动补一次）
    /// 跑完后不得把它收起。已在该域时没有 effect，直接落到列表。
    #[test]
    fn open_sys_list_of_selects_the_list_after_nav_effect() {
        with_mock(|| {
            let st = cats_state();
            st.domain.set(super::super::state::DOMAIN_PHRASE);
            st.on_nav_changed();
            assert!(!st.cats.open.get());

            assert!(st.open_sys_list_of("wubi86"));
            assert_eq!(st.domain.get(), super::super::state::GLOBAL_DOMAINS);
            st.on_nav_changed(); // 模拟 effect
            assert!(st.cats.open.get(), "effect 不得收起词库列表");
            assert_eq!(st.current_category(), WordCategory::SysDicts);
            assert!(st.is_nav_selected(&NavNode::SysList));

            // 再收起后在同域内重复调用：无 effect，直接打开
            st.select_nav(&NavNode::Main(0));
            assert!(!st.cats.open.get());
            assert!(st.open_sys_list_of("wubi86"));
            assert!(st.is_nav_selected(&NavNode::SysList));
        });
    }

    /// 方案不在域列表里：什么都不动（只开窗）；域里没有系统词库（混输）：落在该域，不留挂起落点。
    #[test]
    fn open_sys_list_of_degrades_for_unknown_and_mixed() {
        with_mock(|| {
            let st = DictManagerState::new();
            *st.schemas.borrow_mut() = vec![
                SchemaInfo {
                    id: "wubi86".into(),
                    name: "五笔".into(),
                    kind: "codetable".into(),
                    ..Default::default()
                },
                SchemaInfo {
                    id: "mixed".into(),
                    name: "混输".into(),
                    kind: "mixed".into(),
                    ..Default::default()
                },
            ];
            st.domain.set(super::super::state::DOMAIN_PHRASE);
            st.on_nav_changed();

            assert!(!st.open_sys_list_of("nope"), "未知/未启用方案不处理");
            assert_eq!(st.domain.get(), super::super::state::DOMAIN_PHRASE);
            st.on_nav_changed();
            assert!(!st.cats.open.get(), "没有挂起的落点");

            assert!(st.open_sys_list_of("mixed"));
            st.on_nav_changed();
            assert_eq!(st.domain_kind(), super::super::state::DomainKind::Mixed);
            assert!(!st.cats.open.get(), "混输没有系统词库，退化为落在该域");
            assert_eq!(st.current_category(), WordCategory::Shadow);
        });
    }

    #[test]
    fn group_and_file_menus() {
        with_mock(|| {
            let st = state();
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::LibGroup(0))),
                ["新建分库…", "从文件导入为分库…", "─", "打开分库目录"]
            );
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::Main(0))),
                ["编辑文件", "导入…", "导出…", "─", "打开数据目录"]
            );
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::Tab(1))),
                ["编辑文件", "导入…", "导出…", "─", "打开数据目录"],
                "临时词库也能编辑文件"
            );
        });
    }
    // ── 两级折叠 ───────────────────────────────────────────

    fn shown(st: &DictManagerState) -> Vec<String> {
        st.nav_visible_entries()
            .into_iter()
            .map(|e| e.title)
            .collect()
    }

    #[test]
    fn collapsing_hides_children_and_expanding_restores_them() {
        with_mock(|| {
            let st = state();
            let full = shown(&st);
            assert!(full.contains(&"主词库".to_string()) && full.contains(&"成语".to_string()));
            let epoch = st.nav_epoch.get();
            st.toggle_nav_fold(FOLD_USER_LIBS);
            assert_ne!(st.nav_epoch.get(), epoch, "重建中栏");
            let t = shown(&st);
            assert!(t.contains(&"用户词库".to_string()), "标题行仍在");
            assert!(!t.contains(&"主词库".to_string()) && !t.contains(&"成语".to_string()));
            assert!(t.contains(&"临时词库".to_string()), "其它分组不受影响");
            st.toggle_nav_fold(FOLD_USER_LIBS);
            assert_eq!(shown(&st), full);
        });
    }

    /// 选中项被收起：选中不变（右栏照旧），标题代它着色；展开后恢复。
    #[test]
    fn collapsing_the_selected_childs_group_keeps_the_selection() {
        with_mock(|| {
            let st = state();
            assert!(st.is_nav_selected(&NavNode::Main(0)));
            assert!(st.nav_fold_holds_selection(FOLD_USER_LIBS));
            st.toggle_nav_fold(FOLD_USER_LIBS);
            assert!(st.is_nav_selected(&NavNode::Main(0)), "选中不丢");
            assert!(st.nav_fold_holds_selection(FOLD_USER_LIBS));
            assert!(!st.nav_fold_holds_selection(FOLD_SYS_DICTS));
            st.toggle_nav_fold(FOLD_USER_LIBS);
            assert!(!st.nav_fold_collapsed(FOLD_USER_LIBS));
        });
    }

    #[test]
    fn system_dict_group_folds_too() {
        with_mock(|| {
            let st = cats_state();
            assert!(shown(&st).contains(&SYS_LIST_TITLE.to_string()));
            click(&st, &NavNode::SysList);
            st.toggle_nav_fold(FOLD_SYS_DICTS);
            assert!(!shown(&st).contains(&SYS_LIST_TITLE.to_string()));
            assert!(shown(&st).contains(&SYS_TITLE.to_string()));
            assert!(st.nav_fold_holds_selection(FOLD_SYS_DICTS), "词库列表开着");
        });
    }

    fn group(id: &str, label: &str, enabled: bool) -> PGroupInfo {
        PGroupInfo {
            id: id.into(),
            label: label.into(),
            enabled,
            entries: 4,
            ..Default::default()
        }
    }

    #[test]
    fn phrase_domain_lists_user_phrases_then_system_phrases_with_groups() {
        let tabs = [LogicalTab::PhraseSystem, LogicalTab::PhraseUser];
        let v = phrase_nav_entries(
            &tabs,
            &[group("a", "甲", true), group("b", "乙", false)],
            &[],
            None,
        );
        assert_eq!(
            titles(&v),
            [
                ("用户短语".into(), 0),
                ("默认".into(), 1),
                ("系统短语".into(), 0),
                ("全部".into(), 1),
                ("甲".into(), 1),
                ("乙".into(), 1),
            ]
        );
        assert_eq!(
            v[0].node,
            NavNode::PhraseUserGroup(1),
            "子标签下标仍是 系统=0 用户=1"
        );
        assert!(v[0].node.is_heading(), "「用户短语」是可折叠的标题");
        assert_eq!(v[1].node, NavNode::PhraseMain(1));
        assert!(v[1].under == Some(FOLD_PHRASE_USER));
        assert_eq!(v[2].node, NavNode::PhraseRoot(0));
        assert!(v[2].node.is_heading(), "「系统短语」只折叠，不可选");
        assert_eq!(v[2].fold, Some(FOLD_PHRASE_SYS));
        assert_eq!(v[3].node, NavNode::PhraseAll(0));
        assert!(v[3].enabled.is_none(), "虚拟的「全部」不能停用");
        assert_eq!(v[4].node, NavNode::PhraseGroup("a".into()));
        assert_eq!((v[4].enabled, v[4].count), (Some(true), Some(4)));
        assert_eq!(v[5].enabled, Some(false));
        assert!(v[4].under == Some(FOLD_PHRASE_SYS) && v[0].under.is_none());
        // 没有短语组与分库：只剩「用户短语」「默认」「系统短语」「全部」
        assert_eq!(phrase_nav_entries(&tabs, &[], &[], None).len(), 4);
    }

    #[test]
    fn phrase_groups_fold_under_system_phrases() {
        with_mock(|| {
            let st = DictManagerState::new();
            st.on_nav_changed();
            let full = shown(&st);
            assert_eq!(
                full,
                [
                    "用户短语",
                    "默认",
                    "工作",
                    "邮箱",
                    "系统短语",
                    "全部",
                    "日期时间",
                    "符号",
                    "我的短语",
                    "常用命令"
                ]
            );
            st.select_pgroup("cmds");
            st.toggle_nav_fold(FOLD_PHRASE_SYS);
            assert_eq!(shown(&st), ["用户短语", "默认", "工作", "邮箱", "系统短语"]);
            assert!(st.pgroup_open(), "收起不改选中");
            assert!(st.nav_fold_holds_selection(FOLD_PHRASE_SYS));
            st.toggle_nav_fold(FOLD_PHRASE_SYS);
            assert_eq!(shown(&st), full);
        });
    }

    #[test]
    fn phrase_nav_menus() {
        with_mock(|| {
            let st = DictManagerState::new();
            st.on_nav_changed();
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::PhraseRoot(0))),
                ["从文件导入短语组…"]
            );
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::PhraseGroup("cmds".into()))),
                [
                    "设置…",
                    "启用",
                    "恢复默认",
                    "检查更新",
                    "─",
                    "删除…",
                    "─",
                    "从文件导入短语组…"
                ]
            );
            assert!(
                st.is_nav_selected(&NavNode::PhraseGroup("cmds".into())),
                "右键先选中"
            );
            // 用户短语：标题与「默认」都能新建分库；分库有设置 / 开关 / 改名 / 删除
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::PhraseUserGroup(1))),
                ["新建短语分库…"]
            );
            let main = labels(&st.nav_menu_items(&NavNode::PhraseMain(1)));
            assert_eq!(main.first().map(String::as_str), Some("设置…"));
            assert!(main.iter().any(|l| l == "新建短语分库…"));
            assert_eq!(
                labels(&st.nav_menu_items(&NavNode::PhraseLib("工作".into()))),
                [
                    "设置…",
                    "停用",
                    "编辑文件",
                    "重命名…",
                    "打开分库目录",
                    "─",
                    "删除…",
                    "─",
                    "新建短语分库…"
                ]
            );
            assert!(st.is_nav_selected(&NavNode::PhraseLib("工作".into())));
            assert_eq!(st.current_category(), WordCategory::PhraseLib);
            assert_eq!(st.pane_titles_now(), ("用户短语".into(), "工作".into()));
        });
    }
}
