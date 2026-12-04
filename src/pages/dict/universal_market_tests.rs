use super::*;
use crate::state::SchemaInfo;

const DICT: &str = "---\nname: 成语大全\nversion: \"2\"\nkind: universal\n...\n一针见血\tyi zhen jian xue\n一五一十\n";
const URL: &str = "https://market.windinput.com/api/v1/packages/cy/download.wpkg";

fn pkg(id: &str, version: &str) -> MarketPkg {
    MarketPkg {
        id: id.into(),
        version: version.into(),
        url: URL.into(),
        name: "链接名".into(),
    }
}

#[test]
fn market_content_must_be_universal_and_non_empty() {
    assert_eq!(check_market_content(DICT), Ok(2));
    assert_eq!(
        check_market_content("甲\n乙\n"),
        Ok(2),
        "没有文件头的纯词表也装"
    );
    assert_eq!(
        check_market_content("---\nkind: phrases\n...\n甲\n").unwrap_err(),
        "这不是通用词库（kind: phrases），没有安装"
    );
    assert_eq!(
        check_market_content("---\nkind: universal\n...\n# 空\n").unwrap_err(),
        "词库里没有词条，没有安装"
    );
}

#[test]
fn install_and_update_payloads_carry_the_origin() {
    let p = pkg("cy", "2");
    assert_eq!(
        install_params(&p, "成语", "甲\n", false),
        json!({ "id": "cy", "name": "成语", "content": "甲\n", "format": "universal",
                "enable": false,
                "origin": { "kind": "market", "marketId": "cy", "version": "2", "url": URL } })
    );
    assert_eq!(
        update_params("local-id", &p, "甲\n"),
        json!({ "id": "local-id", "content": "甲\n",
                "origin": { "kind": "market", "marketId": "cy", "version": "2", "url": URL } })
    );
}

#[test]
fn installed_matches_market_origin_only() {
    let list = super::super::universal::parse_list(&json!([
        { "id": "a" },
        { "id": "b", "origin": { "kind": "market", "marketId": "m-b" } },
    ]));
    assert!(installed_of(&list, "a").is_none(), "本地库不算市场已装");
    assert_eq!(local_conflict(&list, "a").map(|d| d.id.as_str()), Some("a"));
    assert!(local_conflict(&list, "b").is_none());
    assert_eq!(installed_of(&list, "m-b").map(|d| d.id.as_str()), Some("b"));
    assert!(installed_of(&list, "c").is_none());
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

fn calls_of(method: &str) -> Vec<Value> {
    crate::rpc::take_mock_calls()
        .into_iter()
        .filter(|(m, _)| m == method)
        .map(|(_, p)| p)
        .collect()
}

/// 方案集只有五笔；停在命令短语域（协议安装要自己切到通用词库域）。mock 列表里 chengyu
/// 是市场装的 v1.0、本地改过。
fn state() -> DictManagerState {
    let st = DictManagerState::new();
    *st.schemas.borrow_mut() = vec![SchemaInfo {
        id: "wubi86".into(),
        name: "五笔86".into(),
        kind: "codetable".into(),
        ..Default::default()
    }];
    st.on_nav_changed();
    st
}

#[test]
fn protocol_install_opens_the_confirm_in_the_universal_domain() {
    with_mock(|| {
        let st = state();
        st.open_market_install(pkg("new-cy", "2"), DICT.into());
        assert_eq!(st.domain.get(), DOMAIN_UNIVERSAL);
        let d = &st.uni.import;
        assert!(d.visible.get());
        assert_eq!(d.title.get(), "安装通用词库");
        assert_eq!(
            d.info.get(),
            "来源：市场 · new-cy · v2\n条数：约 2 条\n将生效的方案：五笔86"
        );
        assert_eq!(d.name.get(), "成语大全", "文件头的 name 优先");
        assert_eq!(d.enable_label.get(), "安装后启用");
        assert!(d.enable.get(), "默认勾上");
        assert!(st.universal_import_ready());
        crate::rpc::take_mock_calls();
        st.submit_universal_import();
        assert_eq!(
            calls_of("universal.import"),
            [
                json!({ "id": "new-cy", "name": "成语大全", "content": DICT, "format": "universal",
                     "enable": true,
                     "origin": { "kind": "market", "marketId": "new-cy", "version": "2",
                                 "url": URL } })
            ]
        );
        assert!(!d.visible.get());
    });
}

/// 名字取不到文件头就用链接里的 name，再没有用 id。
#[test]
fn install_name_falls_back_to_the_link() {
    with_mock(|| {
        let st = state();
        st.open_market_install(pkg("x", "1"), "甲\n".into());
        assert_eq!(st.uni.import.name.get(), "链接名");
        let mut p = pkg("x", "1");
        p.name.clear();
        st.open_market_install(p, "甲\n".into());
        assert_eq!(st.uni.import.name.get(), "x");
    });
}

#[test]
fn bad_package_is_refused_before_the_dialog() {
    with_mock(|| {
        let st = state();
        st.open_market_install(pkg("x", "1"), "---\nkind: phrases\n...\n甲\n".into());
        assert!(!st.uni.import.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "这不是通用词库（kind: phrases），没有安装");
        st.open_market_install(pkg(" ", "1"), DICT.into());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "链接缺少词库 id，没有安装");
    });
}

/// id 撞上本地导入的库：拒绝安装，不进更新流程。
#[test]
fn id_colliding_with_a_local_dict_is_refused() {
    with_mock(|| {
        let st = state();
        st.open_market_install(pkg("computer-terms", "2"), DICT.into());
        assert!(!st.uni.import.visible.get());
        assert!(st.uni.import.pending.borrow().is_none());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已有同名的本地词库「计算机术语」，请先改名或删除");
    });
}

/// 同 id 已装：对话框变成更新，改过的提示会覆盖，确定走 universal.update。
#[test]
fn same_id_becomes_an_update() {
    with_mock(|| {
        let st = state();
        st.open_market_install(pkg("chengyu", "2"), DICT.into());
        let d = &st.uni.import;
        assert_eq!(d.title.get(), "更新通用词库");
        assert_eq!(d.ok_label.get(), "更新");
        assert!(d.updating.get());
        assert_eq!(
            d.info.get(),
            "成语：来源 市场 · chengyu\n版本：v1.0 → v2\n条数：约 2 条"
        );
        assert_eq!(d.warn.get(), "本地改过这个词库，更新会覆盖你的修改。");
        assert!(st.universal_import_ready());
        crate::rpc::take_mock_calls();
        st.submit_universal_import();
        let calls = crate::rpc::take_mock_calls();
        assert!(calls.iter().all(|(m, _)| m != "universal.import"));
        let upd: Vec<&Value> = calls
            .iter()
            .filter(|(m, _)| m == "universal.update")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(
            upd,
            [&json!({ "id": "chengyu", "content": DICT,
                      "origin": { "kind": "market", "marketId": "chengyu", "version": "2",
                                  "url": URL } })]
        );
        assert!(!d.visible.get());
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已更新「成语」到 v2，2 条");
    });
}

fn universal_state() -> DictManagerState {
    let st = state();
    st.domain.set(DOMAIN_UNIVERSAL);
    st.on_nav_changed();
    st
}

#[test]
fn same_version_is_up_to_date_and_a_different_one_offers_the_update() {
    with_mock(|| {
        let st = universal_state();
        st.on_update_checked("chengyu", Ok("1.0".into()));
        assert_eq!(
            st.universal_update_view("chengyu"),
            Some(UpdateView::Latest)
        );
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "「成语」已是最新版本");
        st.on_update_checked("chengyu", Ok("1.1".into()));
        assert_eq!(
            st.universal_update_view("chengyu"),
            Some(UpdateView::Available("1.1".into()))
        );
        st.on_update_checked("chengyu", Err("超时".into()));
        assert_eq!(st.universal_update_view("chengyu"), None);
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "检查更新失败：超时");
    });
}

/// 本地改过：下载完先确认会覆盖，确认后才 universal.update。
#[test]
fn modified_dict_confirms_before_updating() {
    with_mock(|| {
        let st = universal_state();
        st.on_update_checked("chengyu", Ok("1.1".into()));
        crate::rpc::take_mock_calls();
        st.on_update_downloaded("chengyu", pkg("chengyu", "1.1"), Ok(DICT.into()));
        assert!(st.confirm_visible.get());
        assert_eq!(
            st.confirm_msg.get(),
            "「成语」本地改过，更新到 v1.1 会覆盖你的修改。确定更新？"
        );
        assert!(calls_of("universal.update").is_empty(), "确认前不写");
        st.confirm_pending();
        let upd = calls_of("universal.update");
        assert_eq!(upd.len(), 1);
        assert_eq!(upd[0]["origin"]["version"], json!("1.1"));
        assert_eq!(st.universal_update_view("chengyu"), None, "更新后清掉提示");
    });
}

#[test]
fn unmodified_dict_updates_right_away() {
    with_mock(|| {
        let st = universal_state();
        crate::rpc::force_mock_reply(
            "universal.list",
            Some(
                json!([{ "id": "chengyu", "label": "成语", "modified": false,
                "origin": { "kind": "market", "marketId": "chengyu", "version": "1.0",
                            "url": URL } }]),
            ),
        );
        st.reload();
        crate::rpc::take_mock_calls();
        st.on_update_downloaded("chengyu", pkg("chengyu", "1.1"), Ok(DICT.into()));
        crate::rpc::force_mock_reply("universal.list", None);
        assert!(!st.confirm_visible.get());
        assert_eq!(calls_of("universal.update").len(), 1);
    });
}

#[test]
fn failed_download_keeps_the_update_offer() {
    with_mock(|| {
        let st = universal_state();
        st.on_update_downloaded("chengyu", pkg("chengyu", "1.1"), Err("断网".into()));
        assert_eq!(
            st.universal_update_view("chengyu"),
            Some(UpdateView::Available("1.1".into()))
        );
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "下载更新失败：断网");
    });
}

/// 检查更新：只对市场来源；元信息地址由下载地址的主机推出，请求在后台任务里。
#[test]
fn check_update_runs_in_the_background() {
    with_mock(|| {
        let st = universal_state();
        st.check_universal_update("computer-terms");
        assert_eq!(
            st.universal_update_view("computer-terms"),
            None,
            "本地库没有"
        );
        st.check_universal_update("chengyu");
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "检查更新失败：网络任务不可用");
        st.set_universal_net(Rc::new(NetTasks::default()));
        st.check_universal_update("chengyu");
        assert_eq!(
            st.universal_update_view("chengyu"),
            Some(UpdateView::Checking)
        );
    });
}
