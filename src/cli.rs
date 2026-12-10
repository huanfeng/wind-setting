//! 命令行参数解析:`--page` / `--tab` / 快捷 `--<page>` / `windinput://` 协议。
//! 冷启动与二次实例共用同一套解析。

use crate::pages::dict::spec::LogicalTab;

/// 规范页 id，**顺序即侧栏顺序**：方案 / 输入 / 按键 / 主题 / 外观 / 统计 / 词库 / 高级 / 关于，
/// `pages::all_tabs` 必须逐格对齐。
///
/// 「词库」排在「统计」之后：侧栏里只有它是**动作项**——点它开的是独立窗，主窗停在
/// 原页不动（见 `shell::build_nav` 里的 `is_action`）。把唯一一个「点了会跳出去」的
/// 条目从配置页中间挪到末尾那组，前面五格就都是纯粹的「切页」，行为一致。
const PAGES: &[&str] = &[
    "schema", "input", "keys", "theme", "ui", "stats", "dict", "sync", "advanced", "about",
];

/// 规范页 id → tab 索引。非法 id 返回 None(不兼容旧别名)。
pub fn page_to_index(page: &str) -> Option<usize> {
    PAGES.iter().position(|p| *p == page)
}

/// 解析目标页索引:`--page <id>` / `--page=<id>` / 快捷 `--<id>` / `--tab <n>`。无匹配返回 None。
pub fn parse_target(argv: &[String]) -> Option<usize> {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--page=") {
            return page_to_index(v);
        }
        if a == "--page" {
            return it.next().and_then(|v| page_to_index(v));
        }
        if a == "--tab" {
            return it.next().and_then(|v| v.parse::<usize>().ok());
        }
        if let Some(name) = a.strip_prefix("--")
            && let Some(i) = page_to_index(name)
        {
            return Some(i);
        }
    }
    None
}

/// argv 是否请求「应用兼容」窗（`--page compat` / `--page=compat` / `--compat`）。
///
/// `compat` 不是主窗的一页（PAGES 里没有）：它是独立窗，入口在「高级」页与全局搜索。
/// 冷启动时由 `App` 的那个窗口直接承载（同 `--page dict`）。
pub fn parse_compat_request(argv: &[String]) -> bool {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == "--compat" || a == "--page=compat" {
            return true;
        }
        if a == "--page" && it.next().is_some_and(|v| v == "compat") {
            return true;
        }
    }
    false
}

/// 互传确认小窗的请求 id（`--transfer <id>` / `--transfer=<id>`）。只在 `ANY_FILE` 开启时认；
/// id 来自对端，不合 [`wind_sync_ipc::transfer_id_is_plain`] 的一律不认。
pub fn parse_transfer(argv: &[String]) -> Option<String> {
    if !wind_sync_ipc::ANY_FILE {
        return None;
    }
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let id = if let Some(v) = a.strip_prefix("--transfer=") {
            v
        } else if a == "--transfer" {
            it.next()?.as_str()
        } else {
            continue;
        };
        return wind_sync_ipc::transfer_id_is_plain(id).then(|| id.to_string());
    }
    None
}

/// argv 里带了 `--transfer`（不论开关、不论 id 是否合规）。
pub fn has_transfer_arg(argv: &[String]) -> bool {
    argv.iter()
        .any(|a| a == "--transfer" || a.starts_with("--transfer="))
}

/// 带了 `--transfer` 却开不出小窗（本构建没开开关，或 id 不合规）：没有设置进程可转交时直接退出，
/// 不能因为服务那边开着开关就冷启动出整个设置窗。
pub fn transfer_without_window(argv: &[String]) -> bool {
    has_transfer_arg(argv) && parse_transfer(argv).is_none()
}

/// 从 argv 提取协议 URL(`windinput://` 前缀,大小写不敏感)。
pub fn parse_protocol(argv: &[String]) -> Option<String> {
    argv.iter()
        .find(|a| a.to_ascii_lowercase().starts_with("windinput://"))
        .cloned()
}

/// argv 是否请求「导入配置」深链(`--page import` / `--page=import` / `--import`)。
///
/// `import` 不是真实 Tab(PAGES 里没有,`parse_target` 对它返回 None):它是
/// 「切到高级页 + 弹出导入对话框 + 读一次剪贴板」的组合动作。解析归解析,
/// 执行在 main 的导入通道里(读剪贴板要 EventCtx,只能在 UI 线程事件里做)。
pub fn parse_import_request(argv: &[String]) -> bool {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == "--import" || a == "--page=import" {
            return true;
        }
        if a == "--page" && it.next().map(|s| s.as_str()) == Some("import") {
            return true;
        }
    }
    false
}

/// 本程序登记了文件关联的扩展名(见 `file_assoc::ALL`)。
///
/// 不认 `.zip`:太泛,不抢通用压缩包的关联,也不从命令行猜。具体是方案还是主题由
/// `config_import::route_of` 按扩展名分派,真正的类型判据在包内 manifest。
const IMPORTABLE_EXTS: [&str; 2] = ["wpkg", "wtheme"];

/// argv 里的包路径(文件关联双击时 shell 按 `"<exe>" "%1"` 传入)。
///
/// 跳过 argv[0](自身 exe 路径)、`--` 开头的旗标与协议 URL(含 `://`,归
/// [`parse_protocol`] 管;查询串末尾的 `a.wpkg` 会被 `Path::extension` 误认成扩展名)。
pub fn parse_import_file(argv: &[String]) -> Option<std::path::PathBuf> {
    argv.iter()
        .skip(1)
        .filter(|a| !a.starts_with("--"))
        .filter_map(|a| {
            // `file://` 是文件管理器经 `%U` 传来的本地文件，还原成路径；其余协议 URL 不认。
            if let Some(rest) = a.strip_prefix("file://") {
                Some(crate::protocol::percent_decode(rest))
            } else if a.contains("://") {
                None
            } else {
                Some(a.clone())
            }
        })
        .find(|a| {
            std::path::Path::new(a.as_str())
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| IMPORTABLE_EXTS.iter().any(|w| e.eq_ignore_ascii_case(w)))
        })
        .map(std::path::PathBuf::from)
}

/// 词库页深链参数(`--page dict` 时可选携带 `--schema` / `--type`)。
///
/// 两维各自可选:只给 `--type` 表示"当前数据域的该类型",只给 `--schema` 表示
/// "该方案的默认子标签"。真正的定位在 [`crate::pages::dict::state::DictManagerState::apply_deep_link`],
/// 本结构只负责把 argv 归一成意图,不碰方案列表(冷启动时方案列表尚未就绪)。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DictTarget {
    /// 方案 id / 引擎族名(`pinyin`/`codetable`/`mixed`)/ `phrase`;空 = 不指定。
    pub schema: String,
    /// 目标子标签;None = 不指定(或 `--type` 值非法)。
    pub tab: Option<LogicalTab>,
    /// `--type` 的原始取值(仅当解析失败时非空,供上层提示"未知类型 X")。
    pub bad_tab: String,
}

impl DictTarget {
    /// 两维都没给 —— 等价于只写了 `--page dict`,无需走深链路径。
    pub fn is_empty(&self) -> bool {
        self.schema.is_empty() && self.tab.is_none() && self.bad_tab.is_empty()
    }

    /// 写入 `--type` 取值:非法值不静默吞掉,留原值给上层 toast 提示,
    /// 否则用户只会看到"没反应"而无从判断是拼错还是功能没生效。
    fn set_tab(&mut self, v: &str) {
        match LogicalTab::from_cli_id(v) {
            Some(tab) => {
                self.tab = Some(tab);
                self.bad_tab.clear();
            }
            None => self.bad_tab = v.to_string(),
        }
    }
}

/// 解析词库页深链。仅当目标页确为 `dict` 时返回 `Some`,否则 `None`
/// (`--schema` 在 `--page add-word` 下另有含义,见 [`parse_add_word`])。
pub fn parse_dict_target(argv: &[String]) -> Option<DictTarget> {
    if parse_target(argv) != page_to_index("dict") {
        return None;
    }
    let mut t = DictTarget::default();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--schema=") {
            t.schema = v.to_string();
        } else if a == "--schema" {
            if let Some(v) = it.next() {
                t.schema = v.clone();
            }
        } else if let Some(v) = a.strip_prefix("--type=") {
            t.set_tab(v);
        } else if a == "--type" {
            if let Some(v) = it.next() {
                t.set_tab(v);
            }
        }
    }
    Some(t)
}

/// 加词界面参数(`--page add-word` 触发)。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AddWordParams {
    pub text: String,
    pub code: String,
    pub schema: String,
}

/// 检测 argv 是否请求加词界面并解析 `--text/--code/--schema`(`=` 与空格两式)。
/// 触发条件:含 `--page add-word` / `--page=add-word` / `--add-word`。
pub fn parse_add_word(argv: &[String]) -> Option<AddWordParams> {
    let mut requested = false;
    let mut it = argv.iter().peekable();
    while let Some(a) = it.peek() {
        let a = a.as_str();
        if a == "--add-word" || a == "--page=add-word" {
            requested = true;
        } else if a == "--page" {
            // 向前看下一个是否 add-word
            let mut clone = it.clone();
            clone.next();
            if clone.peek().map(|s| s.as_str()) == Some("add-word") {
                requested = true;
            }
        }
        it.next();
    }
    if !requested {
        return None;
    }
    let mut p = AddWordParams::default();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--text=") {
            p.text = v.to_string();
        } else if a == "--text" {
            if let Some(v) = it.next() {
                p.text = v.to_string();
            }
        } else if let Some(v) = a.strip_prefix("--code=") {
            p.code = v.to_string();
        } else if a == "--code" {
            if let Some(v) = it.next() {
                p.code = v.to_string();
            }
        } else if let Some(v) = a.strip_prefix("--schema=") {
            p.schema = v.to_string();
        } else if a == "--schema" {
            if let Some(v) = it.next() {
                p.schema = v.to_string();
            }
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[cfg(feature = "any-file")]
    #[test]
    fn transfer_id_is_taken_only_when_plain() {
        assert_eq!(
            parse_transfer(&a(&["wind_setting", "--transfer", "desk-1-ab12"])),
            Some("desk-1-ab12".to_string())
        );
        assert_eq!(
            parse_transfer(&a(&["x", "--transfer=a_b.c"])),
            Some("a_b.c".to_string())
        );
        assert_eq!(parse_transfer(&a(&["x", "--transfer"])), None, "缺值");
        assert_eq!(parse_transfer(&a(&["x", "--transfer", "-x"])), None);
        assert_eq!(parse_transfer(&a(&["x", "--transfer", "a b"])), None);
        assert_eq!(parse_transfer(&a(&["x", "--transfer", "../x"])), None);
        assert_eq!(parse_transfer(&a(&["x", "--page", "sync"])), None);
        assert_eq!(
            parse_target(&a(&["x", "--transfer", "t-1"])),
            None,
            "不是切页"
        );
    }

    /// 开关关着：`--transfer` 不开小窗，进程直接退出（不冷启动整个设置窗）。
    #[cfg(not(feature = "any-file"))]
    #[test]
    fn transfer_arg_is_ignored_without_feature() {
        assert_eq!(parse_transfer(&a(&["x", "--transfer", "t-1"])), None);
        assert!(transfer_without_window(&a(&["x", "--transfer", "t-1"])));
        assert!(transfer_without_window(&a(&["x", "--transfer=t-1"])));
        assert!(!transfer_without_window(&a(&["x", "--page", "sync"])));
    }

    /// 开关开着：合规 id 开小窗；不合规的同样直接退出。
    #[cfg(feature = "any-file")]
    #[test]
    fn bad_transfer_id_exits_without_window() {
        assert!(!transfer_without_window(&a(&["x", "--transfer", "t-1"])));
        assert!(transfer_without_window(&a(&["x", "--transfer", "-bad"])));
        assert!(transfer_without_window(&a(&["x", "--transfer"])));
        assert!(!transfer_without_window(&a(&["x"])));
    }

    #[test]
    fn compat_request_forms() {
        assert!(parse_compat_request(&a(&["exe", "--page", "compat"])));
        assert!(parse_compat_request(&a(&["exe", "--page=compat"])));
        assert!(parse_compat_request(&a(&["exe", "--compat"])));
        assert!(!parse_compat_request(&a(&["exe", "--page", "dict"])));
        assert!(!parse_compat_request(&a(&["exe"])));
    }

    #[test]
    fn page_mapping() {
        assert_eq!(page_to_index("schema"), Some(0));
        assert_eq!(page_to_index("keys"), Some(2));
        assert_eq!(page_to_index("theme"), Some(3));
        assert_eq!(page_to_index("ui"), Some(4));
        assert_eq!(page_to_index("stats"), Some(5));
        assert_eq!(
            page_to_index("compat"),
            None,
            "应用兼容是独立窗，不是主窗的一页"
        );
        assert_eq!(page_to_index("dict"), Some(6));
        assert_eq!(page_to_index("sync"), Some(7));
        assert_eq!(page_to_index("advanced"), Some(8));
        assert_eq!(page_to_index("about"), Some(9));
        assert_eq!(page_to_index("nope"), None);
        assert_eq!(page_to_index("general"), None); // 旧别名不再支持
    }

    #[test]
    fn parse_target_forms() {
        assert_eq!(parse_target(&a(&["exe", "--page", "input"])), Some(1));
        assert_eq!(parse_target(&a(&["exe", "--page=about"])), Some(9));
        assert_eq!(parse_target(&a(&["exe", "--about"])), Some(9));
        assert_eq!(parse_target(&a(&["exe", "--tab", "5"])), Some(5));
        assert_eq!(parse_target(&a(&["exe"])), None);
    }

    #[test]
    fn parse_protocol_extract() {
        assert_eq!(
            parse_protocol(&a(&["exe", "windinput://import/theme?url=https://x"])).as_deref(),
            Some("windinput://import/theme?url=https://x")
        );
        assert_eq!(parse_protocol(&a(&["exe", "--page", "input"])), None);
    }

    /// `import` 深链三种写法都认;不是真实页,`parse_target` 必须继续返回 None,
    /// 否则会被当成 tab 索引乱切页。
    #[test]
    fn parse_import_request_forms() {
        assert!(parse_import_request(&a(&["exe", "--page", "import"])));
        assert!(parse_import_request(&a(&["exe", "--page=import"])));
        assert!(parse_import_request(&a(&["exe", "--import"])));
        assert!(!parse_import_request(&a(&["exe", "--page", "dict"])));
        assert!(!parse_import_request(&a(&["exe"])));
        assert_eq!(parse_target(&a(&["exe", "--page", "import"])), None);
        assert_eq!(parse_target(&a(&["exe", "--import"])), None);
    }

    /// 文件关联只登记 `.wpkg`,路由也只认 `.wpkg`:.zip/.toml 不从命令行猜。
    /// 扩展名判断走 `Path::extension`,路径末尾是多字节字符也不 panic。
    #[test]
    fn parse_import_file_takes_registered_package_exts() {
        assert_eq!(
            parse_import_file(&a(&["exe", r"C:\down\pkg.wpkg"])),
            Some(std::path::PathBuf::from(r"C:\down\pkg.wpkg"))
        );
        // 大小写不敏感 + 中文文件名
        assert_eq!(
            parse_import_file(&a(&["exe", r"C:\下载\方案包.WPKG"])),
            Some(std::path::PathBuf::from(r"C:\下载\方案包.WPKG"))
        );
        // 主题包同样认（与 file_assoc::ALL 登记的那两个扩展名对齐）
        assert_eq!(
            parse_import_file(&a(&["exe", r"C:\down\水墨.wtheme"])),
            Some(std::path::PathBuf::from(r"C:\down\水墨.wtheme"))
        );
        assert_eq!(
            parse_import_file(&a(&["exe", r"C:\down\x.WTHEME"])),
            Some(std::path::PathBuf::from(r"C:\down\x.WTHEME"))
        );
        // 文件管理器经 desktop 的 %U 传来的 file:// URI：还原成本地路径（含百分号编码的中文）
        assert_eq!(
            parse_import_file(&a(&["exe", "file:///home/u/%E6%B0%B4%E5%A2%A8.wtheme"])),
            Some(std::path::PathBuf::from("/home/u/水墨.wtheme"))
        );
        // 非 file 协议即便末尾像包名也不当文件
        assert_eq!(
            parse_import_file(&a(&[
                "exe",
                "windinput://import/theme?url=https://x/a.wpkg"
            ])),
            None
        );
        // 旗标与其它扩展名都不认
        assert_eq!(parse_import_file(&a(&["exe", "--page", "dict"])), None);
        assert_eq!(parse_import_file(&a(&["exe", r"C:\a\b.zip"])), None);
        assert_eq!(parse_import_file(&a(&["exe", r"C:\a\b.toml"])), None);
        assert_eq!(parse_import_file(&a(&["exe", r"C:\a\b.toml"])), None);
        // argv[0] 是自身路径,即便像 .wpkg 也跳过
        assert_eq!(parse_import_file(&a(&["weird.wpkg"])), None);
    }

    /// 协议 URL 不是包路径:`Path::extension` 会把查询串里的 `a.wpkg` 当扩展名,冷启动时
    /// 同一个 argv 会先走协议路由、又被当文件导入一次,首帧多弹一条「读取方案包失败」。
    #[test]
    fn parse_import_file_skips_protocol_urls() {
        let url = "windinput://import/schema?url=https%3A%2F%2Fdl.windinput.com%2Fa.wpkg";
        assert_eq!(parse_import_file(&a(&["exe", url])), None);
        assert_eq!(
            parse_import_file(&a(&[
                "exe",
                "WindInput://import/theme?url=https://x/b.wtheme"
            ])),
            None
        );
    }

    #[test]
    fn parse_dict_target_forms() {
        // 完整深链（空格式）
        let t = parse_dict_target(&a(&[
            "exe", "--page", "dict", "--schema", "wubi86", "--type", "shadow",
        ]))
        .unwrap();
        assert_eq!(t.schema, "wubi86");
        assert_eq!(t.tab, Some(LogicalTab::Shadow));
        assert!(t.bad_tab.is_empty());

        // `=` 式 + 快捷 --dict（与 --page dict 能力对等）
        let t2 =
            parse_dict_target(&a(&["exe", "--dict", "--schema=pinyin", "--type=freq"])).unwrap();
        assert_eq!(t2.schema, "pinyin");
        assert_eq!(t2.tab, Some(LogicalTab::Freq));

        // 两维各自可选
        let only_type =
            parse_dict_target(&a(&["exe", "--page", "dict", "--type", "shadow"])).unwrap();
        assert!(only_type.schema.is_empty());
        assert_eq!(only_type.tab, Some(LogicalTab::Shadow));

        let only_schema =
            parse_dict_target(&a(&["exe", "--page", "dict", "--schema", "wubi86"])).unwrap();
        assert_eq!(only_schema.schema, "wubi86");
        assert!(only_schema.tab.is_none());

        // 都不给 → is_empty（上层据此跳过深链）
        assert!(
            parse_dict_target(&a(&["exe", "--page", "dict"]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parse_dict_target_only_on_dict_page() {
        // 非词库页即便带 --schema 也不返回深链：那是 add-word 分支的参数，不能抢
        assert!(parse_dict_target(&a(&["exe", "--page", "input", "--schema", "wubi86"])).is_none());
        assert!(
            parse_dict_target(&a(&["exe", "--page", "add-word", "--schema", "pinyin"])).is_none()
        );
        assert!(parse_dict_target(&a(&["exe"])).is_none());
        // --tab 6 恰好是词库页下标：数字定位也应认深链
        assert_eq!(page_to_index("dict"), Some(6));
        assert!(parse_dict_target(&a(&["exe", "--tab", "6", "--type", "shadow"])).is_some());
    }

    #[test]
    fn parse_dict_target_keeps_bad_type_for_reporting() {
        let t = parse_dict_target(&a(&["exe", "--page", "dict", "--type", "候选调整"])).unwrap();
        assert!(t.tab.is_none());
        assert_eq!(
            t.bad_tab, "候选调整",
            "非法值应留存供上层提示，而非静默丢弃"
        );
        assert!(!t.is_empty(), "有非法值时不算空，仍需走深链路径以弹出提示");
    }

    #[test]
    fn parse_add_word_forms() {
        // --page add-word + 各参数(= 与空格两式)
        let p = parse_add_word(&a(&[
            "exe",
            "--page",
            "add-word",
            "--text=你好",
            "--code=nihao",
            "--schema=pinyin",
        ]))
        .unwrap();
        assert_eq!(p.text, "你好");
        assert_eq!(p.code, "nihao");
        assert_eq!(p.schema, "pinyin");
        // 空格式
        let p2 = parse_add_word(&a(&[
            "exe",
            "--page=add-word",
            "--text",
            "好",
            "--schema",
            "wubi",
        ]))
        .unwrap();
        assert_eq!(p2.text, "好");
        assert_eq!(p2.code, "");
        assert_eq!(p2.schema, "wubi");
        // 仅 --page add-word 无预填
        let p3 = parse_add_word(&a(&["exe", "--page", "add-word"])).unwrap();
        assert_eq!(p3.text, "");
        // 非 add-word → None
        assert!(parse_add_word(&a(&["exe", "--page", "input"])).is_none());
    }
}
