use super::super::category_nav::NavNode;
use super::super::phrase_groups_view::scope_checks;
use super::*;
use crate::state::SchemaInfo;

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
    crate::rpc::force_mock_reply("phraseGroups.preview", None);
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

/// 停在命令短语域（域 0），列表已按 mock 取到：datetime / symbols 随包，my-phrases 本地，
/// cmds 市场 v1.0、本地改过、开关与默认不同、含 2 条运行指令。
fn state() -> DictManagerState {
    let st = DictManagerState::new();
    st.on_nav_changed();
    st
}

// ── 解析与文案 ──

#[test]
fn list_parses_and_subtitle_shows_count_update_source_and_marks() {
    let list = parse_list(&json!([
        { "id": "a", "label": "", "layer": "builtin", "entries": 3, "effects": 0 },
        { "id": "b", "label": "常用命令", "layer": "user", "enabled": false, "entries": 5,
          "effects": 2, "modified": true, "offSchemas": ["wb"], "defaultEnabled": true,
          "origin": { "kind": "market", "marketId": "cmds", "version": "1.0", "url": URL } },
        { "id": "c", "label": "符号", "layer": "user", "entries": 1, "shadowsBuiltin": true },
        { "label": "无 id" },
    ]));
    assert_eq!(list.len(), 3, "缺 id 的丢弃");
    assert_eq!(list[0].label, "a", "没有名字用 id");
    assert!(list[0].enabled && !list[0].user, "缺省启用、随包");
    assert_eq!(nav_subtitle(&list[0], false), "3 条");
    assert!(list[1].user && !list[1].enabled);
    assert_eq!(list[1].off_schemas, ["wb"]);
    assert_eq!(
        nav_subtitle(&list[1], true),
        "5 条 · 有更新 · 市场 v1.0 · 已修改 · 含运行指令 2 条"
    );
    assert_eq!(nav_subtitle(&list[2], false), "1 条 · 已替代随包");
    assert_eq!(origin_text(&list[1]), "市场 · cmds · v1.0（本地已修改）");
    assert_eq!(origin_text(&list[0]), "随包");
    assert_eq!(
        origin_text(&list[2]),
        "本地导入，已替代随包版本（删除即恢复）"
    );
}

#[test]
fn deviates_compares_switch_and_scope_ignoring_order() {
    let g = |enabled, off: &[&str], doff: &[&str]| PGroupInfo {
        enabled,
        default_enabled: true,
        off_schemas: off.iter().map(|s| s.to_string()).collect(),
        default_off_schemas: doff.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    assert!(!g(true, &["a", "b"], &["b", "a"]).deviates());
    assert!(g(false, &[], &[]).deviates());
    assert!(g(true, &["a"], &[]).deviates());
    let user = |enabled| PGroupInfo {
        user: true,
        ..g(enabled, &[], &[])
    };
    assert!(!user(false).deviates(), "用户层组的开关不算偏离");
}

#[test]
fn scope_checks_list_every_visible_schema_including_mixed() {
    let s = |id: &str, kind: &str, hidden: bool| SchemaInfo {
        id: id.into(),
        name: if id == "mix" {
            String::new()
        } else {
            format!("名{id}")
        },
        kind: kind.into(),
        hidden,
        ..Default::default()
    };
    let schemas = [
        s("wb", "codetable", false),
        s("py", "pinyin", false),
        s("mix", "mixed", false),
        s("sp", "pinyin", true),
    ];
    let got: Vec<_> = scope_checks(&schemas, &["py".to_string()])
        .into_iter()
        .map(|c| (c.id, c.name, c.checked))
        .collect();
    assert_eq!(
        got,
        [
            ("wb".into(), "名wb".into(), true),
            ("py".into(), "名py".into(), false),
            ("mix".into(), "mix".into(), true),
        ],
        "隐藏方案不列"
    );
}

#[test]
fn schemas_that_load_no_phrases_are_marked() {
    let mut en = crate::state::SchemaInfo {
        id: "english".into(),
        ..Default::default()
    };
    en.phrases_off = true;
    let c = scope_checks(&[en], &[]);
    assert!(c[0].phrases_off && c[0].checked);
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
        "短语组里没有条目"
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
        st.open_pgroup_install(pkg("new-cmds", "2"), BODY.into());
        let d = &st.pgroups.dialog;
        assert!(d.visible.get());
        assert_eq!(d.title.get(), "安装短语组");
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
            "phraseGroups.list",
            Some(json!([{ "id": "new-cmds", "label": "常用命令", "entries": 5 }])),
        );
        st.submit_pgroup_import();
        crate::rpc::force_mock_reply("phraseGroups.list", None);
        assert_eq!(
            calls_of("phraseGroups.import"),
            [
                json!({ "id": "new-cmds", "name": "常用命令", "content": BODY, "enable": true,
                     "origin": { "kind": "market", "marketId": "new-cmds", "version": "2",
                                 "url": URL } })
            ]
        );
        assert!(!d.visible.get());
        assert_eq!(st.pgroups.current.get().as_deref(), Some("new-cmds"));
    });
}

#[test]
fn unchecked_enable_is_sent() {
    with_mock(|| {
        let st = state();
        st.open_pgroup_install(pkg("n", "1"), BODY.into());
        st.pgroups.dialog.enable.set(false);
        crate::rpc::take_mock_calls();
        st.submit_pgroup_import();
        assert_eq!(calls_of("phraseGroups.import")[0]["enable"], json!(false));
    });
}

#[test]
fn preview_failure_or_zero_entries_installs_nothing() {
    with_mock(|| {
        let st = state();
        crate::rpc::force_mock_reply(
            "phraseGroups.preview",
            Some(json!({ "label": "", "entries": 0, "effects": 0, "examples": [] })),
        );
        st.open_pgroup_install(pkg("x", "1"), BODY.into());
        assert!(!st.pgroups.dialog.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "短语组无法安装：短语组里没有条目");
        crate::rpc::force_mock_reply("phraseGroups.preview", None);
        crate::rpc::force_mock_error("phraseGroups.preview", Some("TOML 解析失败"));
        st.open_pgroup_install(pkg("x", "1"), BODY.into());
        crate::rpc::force_mock_error("phraseGroups.preview", None);
        assert!(!st.pgroups.dialog.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert!(msg.starts_with("短语组无法安装："), "{msg}");
        assert!(msg.contains("TOML 解析失败"));
        st.open_pgroup_install(pkg(" ", "1"), BODY.into());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "链接缺少短语组 id，没有安装");
    });
}

/// id 撞上本地导入的短语组：拒绝安装。
#[test]
fn id_colliding_with_a_local_group_is_refused() {
    with_mock(|| {
        let st = state();
        st.open_pgroup_install(pkg("my-phrases", "2"), BODY.into());
        assert!(!st.pgroups.dialog.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已有同名的本地短语组「我的短语」，请先改名或删除");
    });
}

/// id 撞上随包组：提示将以市场版替代，确认后按市场来源导入（删除即恢复随包）。
#[test]
fn id_colliding_with_a_builtin_group_offers_to_replace_it() {
    with_mock(|| {
        let st = state();
        st.open_pgroup_install(pkg("symbols", "2"), BODY.into());
        let d = &st.pgroups.dialog;
        assert!(d.visible.get());
        assert_eq!(d.title.get(), "安装短语组");
        assert!(
            d.warn
                .get()
                .contains("将以市场版替代随包的「符号」；之后删除市场版即恢复随包版本。")
        );
        crate::rpc::take_mock_calls();
        st.submit_pgroup_import();
        assert_eq!(
            calls_of("phraseGroups.import"),
            [
                json!({ "id": "symbols", "name": "常用命令", "content": BODY, "enable": true,
                     "origin": { "kind": "market", "marketId": "symbols", "version": "2",
                                 "url": URL } })
            ]
        );
    });
}

/// 只认市场来源同 marketId 为已装；同 id 但来源是别的市场条目不算（当本地同名拒绝）。
#[test]
fn installed_of_matches_market_id_only() {
    let list = parse_list(&json!([
        { "id": "x", "layer": "user",
          "origin": { "kind": "market", "marketId": "other", "version": "1" } },
        { "id": "y", "layer": "user", "origin": { "kind": "file" } },
    ]));
    assert_eq!(
        installed_of(&list, "other").map(|d| d.id.as_str()),
        Some("x")
    );
    assert!(installed_of(&list, "x").is_none());
    assert!(installed_of(&list, "y").is_none());
    assert_eq!(id_clash(&list, "y").map(|d| d.user), Some(true));
}

/// 同 id 已装：对话框变成更新，改过的提示会覆盖，确定走 phraseGroups.update。
#[test]
fn same_id_becomes_an_update_and_warns_when_modified() {
    with_mock(|| {
        let st = state();
        st.open_pgroup_install(pkg("cmds", "2"), BODY.into());
        let d = &st.pgroups.dialog;
        assert_eq!(d.title.get(), "更新短语组");
        assert!(d.updating.get());
        assert!(
            d.info
                .get()
                .starts_with("常用命令：来源 市场 · cmds\n版本：v1.0 → v2\n")
        );
        assert!(d.warn.get().contains("更新会覆盖你的修改"));
        assert!(d.warn.get().contains("含运行指令"));
        crate::rpc::take_mock_calls();
        st.submit_pgroup_import();
        let calls = crate::rpc::take_mock_calls();
        assert!(calls.iter().all(|(m, _)| m != "phraseGroups.import"));
        let upd: Vec<&Value> = calls
            .iter()
            .filter(|(m, _)| m == "phraseGroups.update")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(upd, [&update_params("cmds", &pkg("cmds", "2"), BODY)]);
        assert!(!d.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已更新「常用命令」到 v2，5 条");
    });
}

fn temp_file(tag: &str, file: &str, body: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wind_pgroup_{tag}_{}", std::process::id()));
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
        st.open_pgroup_file(&p);
        let d = &st.pgroups.dialog;
        assert_eq!(d.title.get(), "导入短语组");
        assert_eq!(d.enable_label.get(), "导入后启用");
        assert!(
            d.info
                .get()
                .starts_with("来源：本地文件 · cmds.toml\n名称：常用命令\n")
        );
        crate::rpc::take_mock_calls();
        st.submit_pgroup_import();
        assert_eq!(
            calls_of("phraseGroups.import"),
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
            "phraseGroups.preview",
            Some(json!({ "label": "", "entries": 1, "effects": 0, "examples": [] })),
        );
        let p = temp_file("nameless", "我的.toml", "[[phrases]]\n");
        st.open_pgroup_file(&p);
        let d = &st.pgroups.dialog;
        assert!(d.name_editable.get());
        assert_eq!(d.name.get(), "我的");
        assert_eq!(d.warn.get(), "", "没有运行指令不提示");
        d.name.set("  ".into());
        assert!(!st.pgroup_import_ready());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    });
}

// ── 列表操作 ──

#[test]
fn reload_in_phrase_domain_loads_the_list() {
    with_mock(|| {
        let st = state();
        let ids: Vec<String> = st.pgroups.list.get().into_iter().map(|d| d.id).collect();
        assert_eq!(ids, ["datetime", "symbols", "my-phrases", "cmds"]);
    });
}

#[test]
fn enable_scope_reset_and_delete_send_rpcs() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        assert!(st.set_pgroup_enabled("cmds", true));
        assert_eq!(
            calls_of("phraseGroups.setEnabled"),
            [json!({ "id": "cmds", "enabled": true })]
        );
        // cmds 现不在五笔生效：勾上 → offSchemas 清掉；再取消拼音 → 追加
        assert!(st.set_pgroup_scope("cmds", "wubi86", true));
        assert!(st.set_pgroup_scope("cmds", "pinyin", false));
        assert_eq!(
            calls_of("phraseGroups.setScope"),
            [
                json!({ "id": "cmds", "offSchemas": [] }),
                json!({ "id": "cmds", "offSchemas": ["wubi86", "pinyin"] }),
            ]
        );
        st.reset_pgroup("cmds");
        assert_eq!(calls_of("phraseGroups.reset"), [json!({ "id": "cmds" })]);
        st.request_delete_pgroup("cmds");
        assert!(st.confirm_visible.get());
        assert_eq!(
            st.confirm_msg.get(),
            "确定删除短语组「常用命令」？会删除文件，不能恢复。"
        );
        crate::rpc::take_mock_calls();
        st.confirm_pending();
        assert_eq!(calls_of("phraseGroups.delete"), [json!({ "id": "cmds" })]);
    });
}

#[test]
fn builtin_groups_cannot_be_deleted_and_shadowing_ones_say_it_restores() {
    with_mock(|| {
        let st = state();
        st.request_delete_pgroup("symbols");
        assert!(!st.confirm_visible.get(), "随包组不出删除确认");
        crate::rpc::force_mock_reply(
            "phraseGroups.list",
            Some(json!([{ "id": "symbols", "label": "符号", "layer": "user",
                          "shadowsBuiltin": true, "entries": 1 }])),
        );
        st.reload();
        crate::rpc::force_mock_reply("phraseGroups.list", None);
        st.request_delete_pgroup("symbols");
        assert!(st.confirm_msg.get().contains("随包版本会恢复生效"));
    });
}

/// 菜单按状态给项：随包组没有删除；有改动才有恢复默认；市场组才有检查更新。
#[test]
fn menu_items_follow_group_state() {
    with_mock(|| {
        let st = state();
        let n = |id: &str| st.pgroup_menu_items(id).len();
        assert_eq!(n("symbols"), 4, "设置、停用、分隔线、从文件导入");
        assert_eq!(n("my-phrases"), 6, "多删除与分隔线");
        assert_eq!(n("cmds"), 8, "再多恢复默认、检查更新");
        assert_eq!(st.pgroup_group_menu_items().len(), 1);
    });
}

#[test]
fn selecting_a_group_stays_on_system_phrases_and_filters_the_table() {
    with_mock(|| {
        let st = state();
        let all = json!([
            { "code": "rq", "text": "$date", "weight": 1, "enabled": true, "isSystem": true, "group": "datetime" },
            { "code": "dd", "text": "x", "weight": 1, "enabled": true, "isSystem": true, "group": "symbols" },
            { "code": "sj", "text": "$time", "weight": 1, "enabled": true, "isSystem": true, "group": "datetime" },
        ]);
        st.apply_rows(&all);
        assert_eq!(st.visible_rows().len(), 3, "没选组：全部系统短语");

        st.select_pgroup("datetime");
        assert!(st.pgroup_open());
        let codes = |st: &DictManagerState| -> Vec<String> {
            st.visible_rows().into_iter().map(|r| r.code).collect()
        };
        assert_eq!(codes(&st), ["rq", "sj"], "只列该组条目");
        assert_eq!(st.page_status.get(), "共 2 条");
        assert_eq!(st.pane_titles_now(), ("系统短语".into(), "日期时间".into()));
        assert!(st.is_nav_selected(&NavNode::PhraseGroup("datetime".into())));
        assert!(!st.is_nav_selected(&NavNode::PhraseAll(0)));

        let rq = st.visible_rows()[0].clone();
        st.toggle_selected(&rq);
        assert_eq!(st.selected_count.get(), 1);
        st.select_nav(&NavNode::PhraseGroup("symbols".into()));
        assert_eq!(codes(&st), ["dd"]);
        assert_eq!(st.selected_count.get(), 0, "切组清多选");

        st.select_nav(&NavNode::PhraseRoot(0));
        assert!(st.pgroup_open(), "点标题只折叠，不改选中");
        st.select_nav(&NavNode::PhraseAll(0));
        assert!(!st.pgroup_open());
        assert_eq!(codes(&st).len(), 3, "点「全部」回到全部系统短语");
        assert!(st.is_nav_selected(&NavNode::PhraseAll(0)));
        assert!(!st.is_nav_selected(&NavNode::PhraseRoot(0)));
        assert_eq!(st.pane_titles_now().1, "全部");
    });
}

#[test]
fn selecting_a_group_from_user_phrases_switches_the_sub_tab() {
    with_mock(|| {
        let st = state();
        st.select_nav(&NavNode::Tab(1));
        assert_eq!(st.sub_tab.get(), 1);
        st.select_pgroup("cmds");
        assert_eq!(st.sub_tab.get(), 0, "切到系统短语");
        assert_eq!(st.selected_pgroup_id().as_deref(), Some("cmds"));
        // 之后的 on_nav_changed（下一帧的 effect）不清掉它
        st.on_nav_changed();
        assert_eq!(st.selected_pgroup_id().as_deref(), Some("cmds"));
        st.select_nav(&NavNode::Tab(1));
        assert!(!st.pgroup_open(), "选用户短语退出组");
        assert!(st.is_nav_selected(&NavNode::Tab(1)));
    });
}

/// 选中的组被删：中栏刷新后选中退回全部系统短语。
#[test]
fn deleting_the_selected_group_drops_the_selection() {
    with_mock(|| {
        let st = state();
        st.select_pgroup("cmds");
        crate::rpc::force_mock_reply(
            "phraseGroups.list",
            Some(json!([{ "id": "symbols", "label": "符号", "layer": "builtin" }])),
        );
        st.reload();
        crate::rpc::force_mock_reply("phraseGroups.list", None);
        assert!(!st.pgroup_open());
        assert_eq!(st.pane_titles_now().1, "全部");
    });
}

// ── 检查更新 ──

#[test]
fn version_check_offers_update_only_when_different() {
    with_mock(|| {
        let st = state();
        st.on_pgroup_update_checked("cmds", Ok("1.0".into()));
        assert_eq!(st.pgroup_update_view("cmds"), Some(UpdateView::Latest));
        st.on_pgroup_update_checked("cmds", Ok("1.1".into()));
        assert_eq!(
            st.pgroup_update_view("cmds"),
            Some(UpdateView::Available("1.1".into()))
        );
        st.on_pgroup_update_checked("cmds", Err("超时".into()));
        assert_eq!(st.pgroup_update_view("cmds"), None);
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "检查更新失败：超时");
    });
}

#[test]
fn check_update_is_market_only_and_runs_in_background() {
    with_mock(|| {
        let st = state();
        st.check_pgroup_update("my-phrases");
        assert_eq!(st.pgroup_update_view("my-phrases"), None, "本地的没有");
        st.check_pgroup_update("cmds");
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "检查更新失败：网络任务不可用");
        st.set_pgroup_net(Rc::new(NetTasks::default()));
        st.check_pgroup_update("cmds");
        assert_eq!(st.pgroup_update_view("cmds"), Some(UpdateView::Checking));
    });
}

/// 下载完的新版本走更新确认框（带运行指令提示），确认前不写。
#[test]
fn downloaded_update_opens_the_confirm_and_failure_keeps_the_offer() {
    with_mock(|| {
        let st = state();
        st.on_pgroup_update_checked("cmds", Ok("1.1".into()));
        crate::rpc::take_mock_calls();
        st.on_pgroup_update_downloaded("cmds", pkg("cmds", "1.1"), Ok(BODY.into()));
        assert!(st.pgroups.dialog.visible.get());
        assert!(st.pgroups.dialog.updating.get());
        assert!(st.pgroups.dialog.warn.get().contains("含运行指令"));
        assert!(calls_of("phraseGroups.update").is_empty());
        st.cancel_pgroup_import();
        st.on_pgroup_update_downloaded("cmds", pkg("cmds", "1.1"), Err("断网".into()));
        assert_eq!(
            st.pgroup_update_view("cmds"),
            Some(UpdateView::Available("1.1".into()))
        );
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "下载更新失败：断网");
    });
}
