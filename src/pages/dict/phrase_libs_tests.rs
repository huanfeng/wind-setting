use super::super::category_nav::NavNode;
use super::super::spec::WordCategory;
use super::*;

fn with_mock<R>(f: impl FnOnce() -> R) -> R {
    let _g = crate::rpc::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("WIND_RPC_MOCK", "1") };
    crate::rpc::take_mock_calls();
    let r = f();
    crate::rpc::force_mock_error("phraseLibs.create", None);
    unsafe { std::env::remove_var("WIND_RPC_MOCK") };
    r
}

fn calls_of(method: &str) -> Vec<Value> {
    crate::rpc::take_mock_calls()
        .into_iter()
        .filter(|(m, _)| m == method)
        .map(|(_, p)| p)
        .collect()
}

/// 停在命令短语域，mock 里有分库「工作」（启用）与「邮箱」（停用、五笔不生效）。
fn state() -> DictManagerState {
    let st = DictManagerState::new();
    st.on_nav_changed();
    st
}

#[test]
fn default_lib_has_its_own_switch_and_scope() {
    with_mock(|| {
        let st = state();
        st.select_plib(None);
        let d = st.plib_info("").unwrap();
        assert!(d.enabled && d.off_schemas == ["pinyin"]);
        assert_eq!(st.selected_plib_info().map(|l| l.name), Some(String::new()));
        assert!(st.plib_pane_active(), "「默认」也有设置按钮");
        crate::rpc::take_mock_calls();
        assert!(st.set_plib_enabled("", false));
        assert_eq!(
            calls_of("phraseLibs.setEnabled"),
            [json!({ "name": "", "enabled": false })]
        );
        assert!(st.set_plib_scope("", "wubi86", false));
        assert_eq!(
            calls_of("phraseLibs.setScope"),
            [json!({ "name": "", "offSchemas": ["pinyin", "wubi86"] })]
        );
    });
}

#[test]
fn list_parses_and_drops_nameless_items() {
    let l = parse_plibs(&json!([
        { "name": "a", "enabled": false, "offSchemas": ["wb"], "entries": 3, "file": "p/a", "broken": true },
        { "name": "b" },
        { "enabled": true },
    ]));
    assert_eq!(l.len(), 2);
    assert_eq!(
        (
            l[0].enabled,
            l[0].off_schemas.clone(),
            l[0].entries,
            l[0].broken
        ),
        (false, vec!["wb".to_string()], 3, true)
    );
    assert!(
        l[1].enabled && l[1].off_schemas.is_empty(),
        "缺省启用、全方案生效"
    );
}

/// 选中分库：类别变 PhraseLib，列表走 phraseLibs.entries 并带分库名；选「默认」回到 phrase.listUser。
#[test]
fn selecting_a_lib_switches_category_and_routes_calls() {
    with_mock(|| {
        let st = state();
        assert_eq!(st.plibs.list.get().len(), 2);
        assert_eq!(
            st.plibs.main_count.get(),
            Some(2),
            "默认的条数取自 phrase.listUser"
        );

        st.select_nav(&NavNode::PhraseLib("工作".into()));
        assert_eq!(st.current_tab(), LogicalTab::PhraseUser);
        assert_eq!(st.current_category(), WordCategory::PhraseLib);
        assert_eq!(st.selected_plib().as_deref(), Some("工作"));
        crate::rpc::take_mock_calls();
        st.reload();
        let l = calls_of("phraseLibs.entries");
        assert!(
            !l.is_empty() && l.iter().all(|p| p["name"] == "工作"),
            "{l:?}"
        );
        assert_eq!(st.pane_titles_now(), ("用户短语".into(), "工作".into()));
        assert_eq!(st.visible_rows().len(), 2);

        // 删一行带分库名
        let (m, p) = st.delete_call("gs", "公司地址");
        assert_eq!(m, "phraseLibs.remove");
        assert_eq!(
            (p["name"].as_str(), p["code"].as_str()),
            (Some("工作"), Some("gs"))
        );

        st.select_nav(&NavNode::PhraseMain(1));
        assert_eq!(st.current_category(), WordCategory::PhraseUser);
        crate::rpc::take_mock_calls();
        st.reload();
        assert!(!calls_of("phrase.listUser").is_empty());
        assert!(st.is_nav_selected(&NavNode::PhraseMain(1)));
        assert!(!st.is_nav_selected(&NavNode::PhraseLib("工作".into())));
    });
}

/// 加 / 改词的保存调用：分库名随参数走、方法是 phraseLibs.*。
#[test]
fn save_calls_carry_the_lib_name() {
    with_mock(|| {
        let st = state();
        st.select_nav(&NavNode::PhraseLib("邮箱".into()));
        st.open_add();
        st.edit_code.set("yx".into());
        st.edit_text.set("a@b.com".into());
        st.edit_weight.set("1800".into());
        let (calls, _) = st.save_calls().unwrap();
        assert_eq!(calls[0].0, "phraseLibs.add");
        assert_eq!(calls[0].1["name"], "邮箱");
        assert_eq!(calls[0].1["code"], "yx");

        st.open_edit("yx", "a@b.com", 1800, 0);
        st.edit_text.set("a@c.com".into());
        let (calls, _) = st.save_calls().unwrap();
        assert_eq!(calls[0].0, "phraseLibs.update");
        assert_eq!(calls[0].1["name"], "邮箱");
        assert_eq!(calls[0].1["newText"], "a@c.com");

        // 「默认」不带 name，仍走 phrase.*
        st.select_nav(&NavNode::PhraseMain(1));
        st.open_add();
        st.edit_code.set("dz".into());
        st.edit_text.set("地址".into());
        st.edit_weight.set("1800".into());
        let (calls, _) = st.save_calls().unwrap();
        assert_eq!(calls[0].0, "phrase.add");
        assert!(calls[0].1.get("name").is_none());
    });
}

#[test]
fn enable_and_scope_write_through_and_scope_inverts_the_checkbox() {
    with_mock(|| {
        let st = state();
        assert!(st.set_plib_enabled("工作", false));
        assert_eq!(
            calls_of("phraseLibs.setEnabled"),
            [json!({ "name": "工作", "enabled": false })]
        );
        // 邮箱已在 wubi86 关着：再取消 pinyin → 两个都关；勾上 wubi86 → 只剩 pinyin
        assert!(st.set_plib_scope("邮箱", "pinyin", false));
        assert_eq!(
            calls_of("phraseLibs.setScope"),
            [json!({ "name": "邮箱", "offSchemas": ["wubi86", "pinyin"] })]
        );
        assert!(st.set_plib_scope("邮箱", "wubi86", true));
        assert_eq!(
            calls_of("phraseLibs.setScope"),
            [json!({ "name": "邮箱", "offSchemas": [] })]
        );
    });
}

#[test]
fn create_prompt_validates_then_creates_and_selects() {
    with_mock(|| {
        let st = state();
        st.open_new_plib();
        assert!(st.plibs.prompt_visible.get());
        st.plibs.name.set("a/b".into());
        st.submit_plib_prompt();
        assert!(
            st.plibs.name_error.get().contains("不能含"),
            "{}",
            st.plibs.name_error.get()
        );
        assert!(calls_of("phraseLibs.create").is_empty(), "不合法不发请求");
        st.plibs.name.set("工作".into());
        st.submit_plib_prompt();
        assert!(st.plibs.name_error.get().contains("已有同名"));
        assert!(st.plibs.prompt_visible.get());

        st.plibs.name.set("新库".into());
        st.submit_plib_prompt();
        assert_eq!(calls_of("phraseLibs.create"), [json!({ "name": "新库" })]);
        assert!(!st.plibs.prompt_visible.get());
        assert_eq!(
            st.plibs.current.get().as_deref(),
            Some("新库"),
            "新建后直接选中"
        );
    });
}

#[test]
fn core_error_stays_in_the_dialog() {
    with_mock(|| {
        let st = state();
        st.open_new_plib();
        st.plibs.name.set("新库".into());
        crate::rpc::force_mock_error("phraseLibs.create", Some("只读模式"));
        st.submit_plib_prompt();
        assert!(st.plibs.prompt_visible.get());
        assert!(st.plibs.name_error.get().contains("只读模式"));
    });
}

#[test]
fn rename_and_delete_follow_the_selection() {
    with_mock(|| {
        let st = state();
        st.select_nav(&NavNode::PhraseLib("工作".into()));
        st.open_rename_plib("工作");
        st.plibs.name.set("办公".into());
        st.submit_plib_prompt();
        assert_eq!(
            calls_of("phraseLibs.rename"),
            [json!({ "name": "工作", "newName": "办公" })]
        );
        // （mock 不会真改名，刷新后选中的名字不在列表里就回到「默认」；真改名时选中跟着走。）

        st.request_delete_plib("办公");
        assert!(st.confirm_visible.get());
        st.confirm_pending();
        assert_eq!(calls_of("phraseLibs.delete"), [json!({ "name": "办公" })]);
    });
}

/// 工具栏与右键的「编辑文件」都指向选中的分库；「默认」仍是主用户短语文件。
#[test]
fn edit_file_targets_the_selected_lib() {
    with_mock(|| {
        let st = state();
        st.select_plib(Some("工作".into()));
        let want = json!({ "kind": "phrase_lib", "name": "工作" });
        assert_eq!(st.edit_file_target(), Some(want.clone()));
        st.edit_plib_file("工作");
        assert_eq!(calls_of("data.beginEdit"), [want]);
        assert_eq!(st.edit_bars.get()[0].file, "phrases/工作.phrases.dict.yaml");
        st.finish_edit("phrases/工作.phrases.dict.yaml");
        assert!(st.edit_bars.get().is_empty());
        st.select_plib(None);
        assert_eq!(st.edit_file_target(), Some(json!({ "kind": "phrases" })));
    });
}
