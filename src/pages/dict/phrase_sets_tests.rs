use super::super::category_nav::NavNode;
use super::*;

const URL: &str = "https://market.windinput.com/api/v1/packages/cmds/download.wpkg";
const BODY: &str = "name = \"常用命令\"\n";

fn pkg(id: &str, version: &str) -> MarketPkg {
    MarketPkg {
        id: id.into(),
        version: version.into(),
        url: URL.into(),
        name: "链接名".into(),
    }
}

fn with_mock<R>(f: impl FnOnce() -> R) -> R {
    let _g = crate::rpc::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("WIND_RPC_MOCK", "1") };
    crate::rpc::take_mock_calls();
    let r = f();
    crate::rpc::force_mock_reply("phraseSets.preview", None);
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

/// 停在命令短语域（域 0），列表已按 mock 取到：my-phrases 本地，cmds 市场 v1.0、本地改过、含 2 条运行指令。
fn state() -> DictManagerState {
    let st = DictManagerState::new();
    st.on_nav_changed();
    st
}

// ── 解析与文案 ──

#[test]
fn list_parses_and_subtitle_shows_source_count_and_effects() {
    let list = parse_list(&json!([
        { "id": "a", "label": "", "entries": 3, "effects": 0 },
        { "id": "b", "label": "常用命令", "enabled": false, "entries": 5, "effects": 2,
          "modified": true,
          "origin": { "kind": "market", "marketId": "cmds", "version": "1.0", "url": URL } },
        { "label": "无 id" },
    ]));
    assert_eq!(list.len(), 2, "缺 id 的丢弃");
    assert_eq!(list[0].label, "a", "没有名字用 id");
    assert!(list[0].enabled, "缺省启用");
    assert_eq!(nav_subtitle(&list[0]), "本地 · 3 条");
    assert!(!list[1].enabled);
    assert_eq!(
        nav_subtitle(&list[1]),
        "市场 v1.0 · 已修改 · 5 条 · 含运行指令 2 条"
    );
    assert_eq!(origin_text(&list[1]), "市场 · cmds · v1.0（本地已修改）");
    assert_eq!(origin_text(&list[0]), "本地导入");
}

#[test]
fn preview_text_lists_effects_with_examples() {
    let p = parse_preview(&json!({
        "label": "命令", "entries": 5, "effects": 2,
        "examples": [{ "code": "ie", "text": "$[open(x)]", "functions": ["open", "proc.run"] }]
    }))
    .unwrap();
    assert_eq!(
        effects_text(&p),
        "条数：5 条\n含运行指令：2 条\n示例：\n  ie → $[open(x)]（open、proc.run）"
    );
    assert!(effects_warning(&p).contains("含运行指令"));
    let none = Preview {
        entries: 1,
        ..Default::default()
    };
    assert_eq!(effects_text(&none), "条数：1 条\n含运行指令：0 条");
    assert_eq!(effects_warning(&none), "");
    assert_eq!(
        parse_preview(&json!({ "entries": 0 })).unwrap_err(),
        "短语集里没有条目"
    );
}

#[test]
fn long_example_text_is_clipped() {
    assert_eq!(clip(&"字".repeat(40)).chars().count(), EXAMPLE_TEXT_MAX + 1);
    assert_eq!(clip("a\nb"), "a b");
}

#[test]
fn payloads_carry_the_origin_only_for_market() {
    assert_eq!(
        import_params(Some(&pkg("cmds", "2")), "常用命令", BODY, false),
        json!({ "id": "cmds", "name": "常用命令", "content": BODY, "enable": false,
                "origin": { "kind": "market", "marketId": "cmds", "version": "2", "url": URL } })
    );
    assert_eq!(
        import_params(None, "x", BODY, true),
        json!({ "name": "x", "content": BODY, "enable": true })
    );
    assert_eq!(
        update_params("cmds", &pkg("cmds", "2"), BODY),
        json!({ "id": "cmds", "content": BODY,
                "origin": { "kind": "market", "marketId": "cmds", "version": "2", "url": URL } })
    );
}

// ── 安装 / 更新 / 导入 ──

#[test]
fn protocol_install_confirms_with_effect_hint_then_imports() {
    with_mock(|| {
        let st = state();
        st.open_pset_install(pkg("new-cmds", "2"), BODY.into());
        let d = &st.psets.dialog;
        assert!(d.visible.get());
        assert_eq!(d.title.get(), "安装短语集");
        assert_eq!(
            d.info.get(),
            "来源：市场 · new-cmds · v2\n名称：常用命令\n条数：5 条\n含运行指令：2 条\n示例：\n  \
             ie → $[open(https://example.com)]（open）\n  sh → $[proc.run(calc)]（proc.run）"
        );
        assert!(d.warn.get().contains("2 条短语含运行指令"));
        assert!(d.enable.get(), "默认勾上");
        assert_eq!(d.enable_label.get(), "安装后启用");
        assert!(!d.name_editable.get(), "正文有名字，显示名不可改");
        crate::rpc::take_mock_calls();
        crate::rpc::force_mock_reply(
            "phraseSets.list",
            Some(json!([{ "id": "new-cmds", "label": "常用命令", "entries": 5 }])),
        );
        st.submit_pset_import();
        crate::rpc::force_mock_reply("phraseSets.list", None);
        assert_eq!(
            calls_of("phraseSets.import"),
            [
                json!({ "id": "new-cmds", "name": "常用命令", "content": BODY, "enable": true,
                     "origin": { "kind": "market", "marketId": "new-cmds", "version": "2",
                                 "url": URL } })
            ]
        );
        assert!(!d.visible.get());
        assert_eq!(st.psets.current.get().as_deref(), Some("new-cmds"));
    });
}

#[test]
fn unchecked_enable_is_sent() {
    with_mock(|| {
        let st = state();
        st.open_pset_install(pkg("n", "1"), BODY.into());
        st.psets.dialog.enable.set(false);
        crate::rpc::take_mock_calls();
        st.submit_pset_import();
        assert_eq!(calls_of("phraseSets.import")[0]["enable"], json!(false));
    });
}

#[test]
fn preview_failure_or_zero_entries_installs_nothing() {
    with_mock(|| {
        let st = state();
        crate::rpc::force_mock_reply(
            "phraseSets.preview",
            Some(json!({ "label": "", "entries": 0, "effects": 0, "examples": [] })),
        );
        st.open_pset_install(pkg("x", "1"), BODY.into());
        assert!(!st.psets.dialog.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "短语集无法安装：短语集里没有条目");
        crate::rpc::force_mock_reply("phraseSets.preview", None);
        crate::rpc::force_mock_error("phraseSets.preview", Some("TOML 解析失败"));
        st.open_pset_install(pkg("x", "1"), BODY.into());
        crate::rpc::force_mock_error("phraseSets.preview", None);
        assert!(!st.psets.dialog.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert!(msg.starts_with("短语集无法安装："), "{msg}");
        assert!(msg.contains("TOML 解析失败"));
        st.open_pset_install(pkg(" ", "1"), BODY.into());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "链接缺少短语集 id，没有安装");
    });
}

/// id 撞上本地导入的短语集：拒绝安装。
#[test]
fn id_colliding_with_a_local_set_is_refused() {
    with_mock(|| {
        let st = state();
        st.open_pset_install(pkg("my-phrases", "2"), BODY.into());
        assert!(!st.psets.dialog.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已有同名的本地短语集「我的短语」，请先改名或删除");
    });
}

/// 同 id 已装：对话框变成更新，改过的提示会覆盖，确定走 phraseSets.update。
#[test]
fn same_id_becomes_an_update_and_warns_when_modified() {
    with_mock(|| {
        let st = state();
        st.open_pset_install(pkg("cmds", "2"), BODY.into());
        let d = &st.psets.dialog;
        assert_eq!(d.title.get(), "更新短语集");
        assert!(d.updating.get());
        assert!(
            d.info
                .get()
                .starts_with("常用命令：来源 市场 · cmds\n版本：v1.0 → v2\n")
        );
        assert!(d.warn.get().contains("更新会覆盖你的修改"));
        assert!(d.warn.get().contains("含运行指令"));
        crate::rpc::take_mock_calls();
        st.submit_pset_import();
        let calls = crate::rpc::take_mock_calls();
        assert!(calls.iter().all(|(m, _)| m != "phraseSets.import"));
        let upd: Vec<&Value> = calls
            .iter()
            .filter(|(m, _)| m == "phraseSets.update")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(upd, [&update_params("cmds", &pkg("cmds", "2"), BODY)]);
        assert!(!d.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已更新「常用命令」到 v2，5 条");
    });
}

fn temp_file(tag: &str, file: &str, body: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wind_pset_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(file);
    std::fs::write(&p, body).unwrap();
    p
}

#[test]
fn file_import_shows_local_source_and_sends_no_origin() {
    with_mock(|| {
        let st = state();
        let p = temp_file("file", "cmds.toml", BODY);
        st.open_pset_file(&p);
        let d = &st.psets.dialog;
        assert_eq!(d.title.get(), "导入短语集");
        assert_eq!(d.enable_label.get(), "导入后启用");
        assert!(
            d.info
                .get()
                .starts_with("来源：本地文件 · cmds.toml\n名称：常用命令\n")
        );
        crate::rpc::take_mock_calls();
        st.submit_pset_import();
        assert_eq!(
            calls_of("phraseSets.import"),
            [json!({ "name": "常用命令", "content": BODY, "enable": true })]
        );
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    });
}

/// 正文没有 name：显示名可改，默认取文件主名；空名不可提交。
#[test]
fn nameless_file_uses_the_file_stem_and_requires_a_name() {
    with_mock(|| {
        let st = state();
        crate::rpc::force_mock_reply(
            "phraseSets.preview",
            Some(json!({ "label": "", "entries": 1, "effects": 0, "examples": [] })),
        );
        let p = temp_file("nameless", "我的.toml", "[[phrases]]\n");
        st.open_pset_file(&p);
        let d = &st.psets.dialog;
        assert!(d.name_editable.get());
        assert_eq!(d.name.get(), "我的");
        assert_eq!(d.warn.get(), "", "没有运行指令不提示");
        d.name.set("  ".into());
        assert!(!st.pset_import_ready());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    });
}

// ── 列表操作 ──

#[test]
fn reload_in_phrase_domain_loads_the_list() {
    with_mock(|| {
        let st = state();
        let ids: Vec<String> = st.psets.list.get().into_iter().map(|d| d.id).collect();
        assert_eq!(ids, ["my-phrases", "cmds"]);
    });
}

#[test]
fn enable_and_delete_send_rpcs() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        assert!(st.set_pset_enabled("cmds", true));
        assert_eq!(
            calls_of("phraseSets.setEnabled"),
            [json!({ "id": "cmds", "enabled": true })]
        );
        st.request_delete_pset("cmds");
        assert!(st.confirm_visible.get());
        assert_eq!(
            st.confirm_msg.get(),
            "确定删除短语集「常用命令」？会删除文件，不能恢复。"
        );
        crate::rpc::take_mock_calls();
        st.confirm_pending();
        assert_eq!(calls_of("phraseSets.delete"), [json!({ "id": "cmds" })]);
    });
}

#[test]
fn menu_offers_update_check_only_for_market_sets() {
    with_mock(|| {
        let st = state();
        let n = |id: &str| st.pset_menu_items(id).len();
        assert_eq!(n("my-phrases"), 3, "停用、分隔线、删除");
        assert_eq!(n("cmds"), 4, "多一项检查更新");
    });
}

#[test]
fn selecting_a_set_takes_over_the_pane_and_a_tab_gives_it_back() {
    with_mock(|| {
        let st = state();
        let tab = NavNode::Tab(0);
        assert!(st.is_nav_selected(&tab));
        st.select_pset("cmds");
        assert!(st.pset_open());
        assert!(!st.is_nav_selected(&tab), "类别不再高亮");
        st.select_nav(&tab);
        assert!(!st.pset_open());
        assert!(st.is_nav_selected(&tab));
    });
}

// ── 检查更新 ──

#[test]
fn version_check_offers_update_only_when_different() {
    with_mock(|| {
        let st = state();
        st.on_pset_update_checked("cmds", Ok("1.0".into()));
        assert_eq!(st.pset_update_view("cmds"), Some(UpdateView::Latest));
        st.on_pset_update_checked("cmds", Ok("1.1".into()));
        assert_eq!(
            st.pset_update_view("cmds"),
            Some(UpdateView::Available("1.1".into()))
        );
        st.on_pset_update_checked("cmds", Err("超时".into()));
        assert_eq!(st.pset_update_view("cmds"), None);
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "检查更新失败：超时");
    });
}

#[test]
fn check_update_is_market_only_and_runs_in_background() {
    with_mock(|| {
        let st = state();
        st.check_pset_update("my-phrases");
        assert_eq!(st.pset_update_view("my-phrases"), None, "本地的没有");
        st.check_pset_update("cmds");
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "检查更新失败：网络任务不可用");
        st.set_pset_net(Rc::new(NetTasks::default()));
        st.check_pset_update("cmds");
        assert_eq!(st.pset_update_view("cmds"), Some(UpdateView::Checking));
    });
}

/// 下载完的新版本走更新确认框（带运行指令提示），确认前不写。
#[test]
fn downloaded_update_opens_the_confirm_and_failure_keeps_the_offer() {
    with_mock(|| {
        let st = state();
        st.on_pset_update_checked("cmds", Ok("1.1".into()));
        crate::rpc::take_mock_calls();
        st.on_pset_update_downloaded("cmds", pkg("cmds", "1.1"), Ok(BODY.into()));
        assert!(st.psets.dialog.visible.get());
        assert!(st.psets.dialog.updating.get());
        assert!(st.psets.dialog.warn.get().contains("含运行指令"));
        assert!(calls_of("phraseSets.update").is_empty());
        st.cancel_pset_import();
        st.on_pset_update_downloaded("cmds", pkg("cmds", "1.1"), Err("断网".into()));
        assert_eq!(
            st.pset_update_view("cmds"),
            Some(UpdateView::Available("1.1".into()))
        );
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "下载更新失败：断网");
    });
}
