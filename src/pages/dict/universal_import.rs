//! 通用词库的导入：选文件 → 确认对话框（显示名、条数预估、将生效的方案、导入后启用）→
//! `universal.import`。格式交给 core 自动识别（`---` 文件头即通用词库格式，否则按纯词表）。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use serde_json::{Value, json};
use windui::core::EventCtx;
use windui::prelude::*;

use super::state::DictManagerState;
use super::universal::scope_checks;
use crate::state::SchemaInfo;

/// 超过这么多行提示「生成编码要一些时间」。
pub const LARGE_LINES: usize = 100_000;

/// 大库提示。
pub(crate) fn large_hint(lines: usize) -> Option<&'static str> {
    (lines > LARGE_LINES).then_some("词条较多，为各方案生成编码可能需要一些时间。")
}

/// 文件头（首个非空非注释行是 `---`，到 `...` 为止）的行；没有文件头为 `None`。
fn header_lines(content: &str) -> Option<(Vec<&str>, usize)> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let lines: Vec<&str> = content.lines().collect();
    let first = lines
        .iter()
        .position(|l| !l.trim().is_empty() && !l.starts_with('#'))?;
    if lines[first].trim_end() != "---" {
        return None;
    }
    let end = lines[first + 1..]
        .iter()
        .position(|l| l.trim_end() == "...")?
        + first
        + 1;
    Some((lines[first + 1..end].to_vec(), end + 1))
}

/// 文件头里某个键的值（去引号）。
pub(crate) fn header_value(content: &str, key: &str) -> Option<String> {
    let (head, _) = header_lines(content)?;
    head.iter().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == key).then(|| {
            v.trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .trim()
                .to_string()
        })
    })
}

/// 条数预估：正文里的非空、非注释行。
pub(crate) fn count_entry_lines(content: &str) -> usize {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let body_from = header_lines(content).map_or(0, |(_, b)| b);
    content
        .lines()
        .skip(body_from)
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        })
        .count()
}

/// `universal.import` 的参数（本地文件）。
pub(crate) fn import_params(name: &str, content: &str, enable: bool) -> Value {
    json!({ "name": name, "content": content, "format": "auto", "enable": enable })
}

/// 导入完成的提示。
pub(crate) fn import_result_text(label: &str, v: &Value) -> String {
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let mut msg = format!("已导入「{label}」{} 条", n("entries"));
    if n("badLines") > 0 {
        msg.push_str(&format!("；{} 行格式不对，已跳过", n("badLines")));
    }
    msg
}

/// 新装的库默认对哪些方案生效（能出码的全部）。
pub(crate) fn effective_names(schemas: &[SchemaInfo]) -> String {
    let names: Vec<String> = scope_checks(schemas, &[])
        .into_iter()
        .map(|(_, n, _)| n)
        .collect();
    if names.is_empty() {
        "暂无能出码的方案".to_string()
    } else {
        names.join("、")
    }
}

/// 名字的即时检查：空不报错（「确定」不可点），与已有库同名（不分大小写）报错。
pub(crate) fn name_error(name: &str, ids: &[String]) -> String {
    let name = name.trim();
    if !name.is_empty()
        && ids
            .iter()
            .any(|id| id.to_lowercase() == name.to_lowercase())
    {
        "已有同名的通用词库，换个名字".to_string()
    } else {
        String::new()
    }
}

/// 这次确认是哪一种。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ImportMode {
    /// 本地文件。
    File,
    /// 市场新装。
    Install(super::universal_market::MarketPkg),
    /// 市场更新已装的库（库 id）。
    Update(String, super::universal_market::MarketPkg),
}

/// 待确认的导入。
#[derive(Clone, Debug)]
pub(crate) struct PendingImport {
    pub content: String,
    pub mode: ImportMode,
}

/// 导入确认对话框的状态。
#[derive(Clone)]
pub struct ImportDialog {
    pub visible: Signal<bool>,
    pub title: Signal<String>,
    /// 显示名（可改）。
    pub name: Signal<String>,
    pub name_error: Signal<String>,
    /// 对话框里的说明行（文件、条数、将生效的方案）。
    pub info: Signal<String>,
    /// 大库等提示；空 = 不显示。
    pub warn: Signal<String>,
    pub enable: Signal<bool>,
    pub enable_label: Signal<String>,
    pub ok_label: Signal<String>,
    /// 更新已装的库：不显示显示名与启用勾选。
    pub updating: Signal<bool>,
    pub(super) pending: Rc<RefCell<Option<PendingImport>>>,
}

impl ImportDialog {
    pub fn new() -> Self {
        Self {
            visible: signal(false),
            title: signal(String::new()),
            name: signal(String::new()),
            name_error: signal(String::new()),
            info: signal(String::new()),
            warn: signal(String::new()),
            enable: signal(true),
            enable_label: signal("导入后启用".to_string()),
            ok_label: signal("导入".to_string()),
            updating: signal(false),
            pending: Rc::new(RefCell::new(None)),
        }
    }
}

impl Default for ImportDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl DictManagerState {
    /// 「导入…」：选文件后打开确认对话框。
    pub fn pick_universal_import_file(&self, ctx: &mut EventCtx) {
        let state = self.clone();
        ctx.request_pick_file(
            PickDialog::new()
                .title("选择词库文件")
                .filter("词库文件（通用词库 / 纯词表）", &["yaml", "txt"]),
            move |path| match path {
                Some(path) => state.open_universal_import(&path),
                None => crate::file_pick::report_failure(|m| state.notify_err(m)),
            },
        );
    }

    /// 读文件、填确认对话框。
    pub(crate) fn open_universal_import(&self, path: &Path) {
        let content =
            match crate::text_file::read_utf8_limited(path, crate::text_file::IMPORT_MAX_BYTES) {
                Ok(c) => c,
                Err(e) => {
                    self.notify_err(&e);
                    return;
                }
            };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let lines = count_entry_lines(&content);
        if lines == 0 {
            self.notify_err("文件里没有可导入的词条。");
            return;
        }
        let name = header_value(&content, "name")
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| super::user_libs::name_from_file(path));
        let d = &self.uni.import;
        d.title.set("导入通用词库".into());
        d.ok_label.set("导入".into());
        d.enable_label.set("导入后启用".into());
        d.updating.set(false);
        d.info.set(format!(
            "文件：{file_name}\n条数：约 {lines} 条\n将生效的方案：{}",
            effective_names(&self.schemas.borrow())
        ));
        d.warn
            .set(large_hint(lines).unwrap_or_default().to_string());
        d.enable.set(true);
        d.name.set(name);
        *d.pending.borrow_mut() = Some(PendingImport {
            content,
            mode: ImportMode::File,
        });
        self.on_universal_import_name_changed();
        d.visible.set(true);
    }

    /// 名字输入变化（effect 调用）。
    pub fn on_universal_import_name_changed(&self) {
        let file = matches!(
            self.uni.import.pending.borrow().as_ref().map(|p| &p.mode),
            Some(ImportMode::File)
        );
        // 市场装的 id 是市场条目 id，显示名不决定 id，不查重。
        let err = if file {
            let ids: Vec<String> = self.uni.list.get().into_iter().map(|d| d.id).collect();
            name_error(&self.uni.import.name.get(), &ids)
        } else {
            String::new()
        };
        if self.uni.import.name_error.get() != err {
            self.uni.import.name_error.set(err);
        }
    }

    pub fn universal_import_ready(&self) -> bool {
        let d = &self.uni.import;
        d.updating.get() || (!d.name.get().trim().is_empty() && d.name_error.get().is_empty())
    }

    pub fn cancel_universal_import(&self) {
        *self.uni.import.pending.borrow_mut() = None;
        self.uni.import.visible.set(false);
    }

    /// 「导入」：成功关对话框、重取列表并选中新库；失败留着对话框。
    pub fn submit_universal_import(&self) {
        if !self.universal_import_ready() {
            return;
        }
        let Some(p) = self.uni.import.pending.borrow().clone() else {
            return;
        };
        let name = self.uni.import.name.get().trim().to_string();
        let enable = self.uni.import.enable.get();
        let params = match &p.mode {
            ImportMode::File => import_params(&name, &p.content, enable),
            ImportMode::Install(pkg) => {
                super::universal_market::install_params(pkg, &name, &p.content, enable)
            }
            ImportMode::Update(id, pkg) => {
                if self.run_market_update(id, pkg, &p.content) {
                    self.cancel_universal_import();
                }
                return;
            }
        };
        match crate::rpc::call_core("universal.import", &params) {
            Ok(v) => {
                let id = v.get("id").and_then(Value::as_str).unwrap_or(&name);
                self.cancel_universal_import();
                self.uni.current.set(Some(id.to_string()));
                self.reload();
                let label = self.universal_label(id);
                self.notify_ok(&import_result_text(&label, &v));
            }
            Err(e) => self.notify_err(&format!("导入失败：{e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_body_lines_after_the_header() {
        let c = "# 清风输入法通用词库\n---\nname: \"术语\"\nkind: universal\n...\n深度求索\tshen du qiu suo\t6000\n\n# 注释\n强依赖\n";
        assert_eq!(count_entry_lines(c), 2);
        assert_eq!(header_value(c, "name").as_deref(), Some("术语"));
        assert_eq!(header_value(c, "kind").as_deref(), Some("universal"));
        assert_eq!(header_value(c, "version"), None);
        // 纯词表：没有文件头，每个非空行一条
        assert_eq!(count_entry_lines("\u{feff}中国\n计算机\n\n"), 2);
        assert_eq!(header_value("中国\n", "name"), None);
        // `---` 没有收尾的 `...`：不当文件头
        assert_eq!(count_entry_lines("---\n甲\n"), 2);
    }

    #[test]
    fn large_hint_above_the_threshold() {
        assert_eq!(large_hint(LARGE_LINES), None);
        assert_eq!(
            large_hint(LARGE_LINES + 1),
            Some("词条较多，为各方案生成编码可能需要一些时间。")
        );
    }

    #[test]
    fn import_params_use_auto_format() {
        assert_eq!(
            import_params("术语", "甲\n", false),
            json!({ "name": "术语", "content": "甲\n", "format": "auto", "enable": false })
        );
    }

    #[test]
    fn result_text_mentions_bad_lines() {
        assert_eq!(
            import_result_text("术语", &json!({ "entries": 12, "badLines": 0 })),
            "已导入「术语」12 条"
        );
        assert_eq!(
            import_result_text("术语", &json!({ "entries": 12, "badLines": 3 })),
            "已导入「术语」12 条；3 行格式不对，已跳过"
        );
    }

    #[test]
    fn name_error_catches_existing_ids() {
        let ids = vec!["Terms".to_string()];
        assert_eq!(name_error("", &ids), "");
        assert_eq!(name_error(" terms ", &ids), "已有同名的通用词库，换个名字");
        assert_eq!(name_error("成语", &ids), "");
    }

    // ── mock RPC ──────────────────────────────────────────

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

    fn state() -> DictManagerState {
        let st = DictManagerState::new();
        *st.schemas.borrow_mut() = vec![
            SchemaInfo {
                id: "wubi86".into(),
                name: "五笔86".into(),
                kind: "codetable".into(),
                ..Default::default()
            },
            SchemaInfo {
                id: "quanpin".into(),
                name: "全拼".into(),
                kind: "pinyin".into(),
                ..Default::default()
            },
        ];
        st.domain.set(super::super::state::DOMAIN_UNIVERSAL);
        st.on_nav_changed();
        st
    }

    fn temp_file(tag: &str, file: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wind_uimport_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(file);
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn import_dialog_prefills_and_sends_content() {
        with_mock(|| {
            let st = state();
            let p = temp_file("send", "网络词.txt", "中国\n计算机\n");
            st.open_universal_import(&p);
            let d = &st.uni.import;
            assert!(d.visible.get());
            assert_eq!(d.name.get(), "网络词", "没有文件头取文件主名");
            assert_eq!(
                d.info.get(),
                "文件：网络词.txt\n条数：约 2 条\n将生效的方案：五笔86、全拼"
            );
            assert!(d.enable.get(), "默认导入后启用");
            assert_eq!(d.warn.get(), "");
            d.enable.set(false);
            crate::rpc::take_mock_calls();
            st.submit_universal_import();
            let calls: Vec<Value> = crate::rpc::take_mock_calls()
                .into_iter()
                .filter(|(m, _)| m == "universal.import")
                .map(|(_, p)| p)
                .collect();
            assert_eq!(
                calls,
                [
                    json!({ "name": "网络词", "content": "中国\n计算机\n", "format": "auto",
                         "enable": false })
                ]
            );
            assert!(!d.visible.get());
            let (_, msg) = st.feedback.get().unwrap();
            assert_eq!(msg, "已导入「new-dict」2 条");
            let _ = std::fs::remove_dir_all(p.parent().unwrap());
        });
    }

    #[test]
    fn header_name_is_the_default_and_clashes_block_submit() {
        with_mock(|| {
            let st = state();
            let p = temp_file(
                "head",
                "x.dict.yaml",
                "---\nname: computer-terms\nkind: universal\n...\n甲\n",
            );
            st.open_universal_import(&p);
            assert_eq!(st.uni.import.name.get(), "computer-terms");
            assert_eq!(
                st.uni.import.name_error.get(),
                "已有同名的通用词库，换个名字"
            );
            assert!(!st.universal_import_ready());
            crate::rpc::take_mock_calls();
            st.submit_universal_import();
            assert!(
                crate::rpc::take_mock_calls()
                    .iter()
                    .all(|(m, _)| m != "universal.import")
            );
            let _ = std::fs::remove_dir_all(p.parent().unwrap());
        });
    }

    #[test]
    fn empty_file_is_refused_before_the_dialog() {
        with_mock(|| {
            let st = state();
            let p = temp_file("empty", "空.txt", "# 只有注释\n\n");
            st.open_universal_import(&p);
            assert!(!st.uni.import.visible.get());
            let (_, msg) = st.feedback.get().unwrap();
            assert_eq!(msg, "文件里没有可导入的词条。");
            let _ = std::fs::remove_dir_all(p.parent().unwrap());
        });
    }

    #[test]
    fn large_file_warns() {
        with_mock(|| {
            let st = state();
            let body = "词\n".repeat(LARGE_LINES + 1);
            let p = temp_file("large", "大.txt", &body);
            st.open_universal_import(&p);
            assert_eq!(
                st.uni.import.warn.get(),
                "词条较多，为各方案生成编码可能需要一些时间。"
            );
            let _ = std::fs::remove_dir_all(p.parent().unwrap());
        });
    }
}
