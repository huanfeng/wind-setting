use super::*;
use crate::state::SchemaInfo;

fn schema(id: &str, name: &str, kind: &str) -> SchemaInfo {
    SchemaInfo {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        ..Default::default()
    }
}

/// 五笔（码表）、全拼与双拼（拼音族）、英文与一个特殊码表方案。
fn schemas() -> Vec<SchemaInfo> {
    let mut hidden = schema("kuaifu", "快符", "codetable");
    hidden.hidden = true;
    vec![
        schema("wubi86", "五笔86", "codetable"),
        schema("quanpin", "全拼", "pinyin"),
        schema("shuangpin", "双拼", "pinyin"),
        schema("english", "英文", "english"),
        hidden,
    ]
}

fn dict(id: &str) -> UDictInfo {
    UDictInfo {
        id: id.into(),
        label: id.into(),
        enabled: true,
        ..Default::default()
    }
}

fn ready(ds: &str, rows: u64, failed: u64) -> UStatus {
    UStatus {
        data_schema: ds.into(),
        state: "ready".into(),
        rows,
        failed,
        error: None,
    }
}

#[test]
fn parse_list_reads_fields_origin_and_status() {
    let v = json!([
        { "id": "terms", "label": "术语", "enabled": false, "offSchemas": ["wubi86"],
          "entries": 12, "badLines": 2, "file": "universal/terms.dict.yaml",
          "origin": { "kind": "market", "marketId": "m1", "version": "2", "sha256": "ab",
                      "url": "https://market.windinput.com/x" },
          "modified": true,
          "status": [{ "dataSchema": "pinyin", "state": "failed", "rows": 0, "failed": 0,
                       "error": "坏了" }] },
        { "id": "plain", "label": "" },
        { "label": "没 id" }
    ]);
    let l = parse_list(&v);
    assert_eq!(l.len(), 2, "缺 id 的项丢弃");
    let d = &l[0];
    assert_eq!(
        (d.label.as_str(), d.enabled, d.entries, d.bad_lines),
        ("术语", false, 12, 2)
    );
    assert_eq!(d.off_schemas, ["wubi86"]);
    assert!(d.modified);
    let o = d.market().expect("市场来源");
    assert_eq!((o.market_id.as_str(), o.version.as_str()), ("m1", "2"));
    assert_eq!(o.url, "https://market.windinput.com/x");
    assert_eq!(d.status[0].error.as_deref(), Some("坏了"));
    assert_eq!(l[1].label, "plain", "没有显示名用 id");
    assert!(l[1].enabled && l[1].origin.is_none());
    assert!(parse_list(&json!(null)).is_empty());
}

#[test]
fn source_texts_follow_origin_and_modified() {
    let mut d = dict("a");
    d.entries = 30;
    assert_eq!(source_label(&d), "本地");
    assert_eq!(nav_subtitle(&d), "本地 · 30 条");
    assert_eq!(origin_text(&d), "本地导入");
    d.origin = Some(UOrigin {
        kind: "market".into(),
        market_id: "m1".into(),
        version: "1.2".into(),
        ..Default::default()
    });
    assert_eq!(source_label(&d), "市场 v1.2");
    assert_eq!(origin_text(&d), "市场 · m1 · v1.2");
    d.modified = true;
    assert_eq!(nav_subtitle(&d), "市场 v1.2 · 已修改 · 30 条");
    assert_eq!(origin_text(&d), "市场 · m1 · v1.2（本地已修改）");
    // 不是市场来源的 origin 当本地
    d.origin.as_mut().unwrap().kind = "file".into();
    d.modified = false;
    assert_eq!(source_label(&d), "本地");
}

#[test]
fn status_text_covers_each_state() {
    assert_eq!(status_text(None), "等待生成");
    assert_eq!(status_text(Some(&ready("x", 12, 0))), "已就绪 · 12 条");
    assert_eq!(
        status_text(Some(&ready("x", 12, 3))),
        "已就绪 · 12 条（3 条出不了码）"
    );
    let mut s = ready("x", 0, 0);
    s.state = "unsupported".into();
    assert_eq!(status_text(Some(&s)), "不支持：方案没有单字编码，出不了码");
    s.error = Some("缺单字表".into());
    assert_eq!(status_text(Some(&s)), "不支持：缺单字表");
    s.state = "failed".into();
    assert_eq!(status_text(Some(&s)), "生成失败：缺单字表");
}

/// 码表与拼音族可勾，英文与特殊方案不列；不在 offSchemas 里的勾着。
#[test]
fn scope_checks_list_encodable_schemas() {
    let off = vec!["shuangpin".to_string()];
    let c = scope_checks(&schemas(), &off);
    let got: Vec<(&str, bool)> = c.iter().map(|(id, _, on)| (id.as_str(), *on)).collect();
    assert_eq!(
        got,
        [("wubi86", true), ("quanpin", true), ("shuangpin", false)]
    );
    assert_eq!(c[0].1, "五笔86");
}

#[test]
fn unchecking_writes_off_schemas_and_checking_removes() {
    let off = off_after_toggle(&[], "wubi86", false);
    assert_eq!(off, ["wubi86"]);
    let off = off_after_toggle(&off, "quanpin", false);
    assert_eq!(off, ["wubi86", "quanpin"]);
    assert_eq!(off_after_toggle(&off, "wubi86", true), ["quanpin"]);
    assert_eq!(
        off_after_toggle(&off, "wubi86", false),
        ["quanpin", "wubi86"],
        "重复取消不重复写"
    );
}

/// 拼音族共用一个数据方案：全拼、双拼只算一个；关掉的方案不算；停用的库一个都不算。
#[test]
fn expected_data_schemas_fold_pinyin() {
    let mut d = dict("a");
    assert_eq!(expected_data_schemas(&d, &schemas()), ["wubi86", "pinyin"]);
    d.off_schemas = vec!["quanpin".into()];
    assert_eq!(
        expected_data_schemas(&d, &schemas()),
        ["wubi86", "pinyin"],
        "双拼还开着"
    );
    d.off_schemas = vec!["quanpin".into(), "shuangpin".into(), "wubi86".into()];
    assert!(expected_data_schemas(&d, &schemas()).is_empty());
    d.off_schemas.clear();
    d.enabled = false;
    assert!(expected_data_schemas(&d, &schemas()).is_empty());
}

#[test]
fn poll_until_every_data_schema_has_a_status() {
    let mut d = dict("a");
    assert!(needs_poll(&d, &schemas()));
    d.status = vec![ready("wubi86", 3, 0)];
    assert!(needs_poll(&d, &schemas()), "拼音还没状态");
    let mut un = ready("pinyin", 0, 0);
    un.state = "unsupported".into();
    d.status.push(un);
    assert!(!needs_poll(&d, &schemas()), "不支持也算有状态");
    d.enabled = false;
    d.status.clear();
    assert!(!needs_poll(&d, &schemas()), "停用的不轮询");
}

#[test]
fn status_lines_put_effective_schemas_first() {
    let mut d = dict("a");
    d.off_schemas = vec!["wubi86".into()];
    d.status = vec![ready("wubi86", 3, 1)];
    let lines = status_lines(&d, &schemas());
    assert_eq!(
        lines,
        [
            ("拼音".to_string(), "等待生成".to_string(), false),
            (
                "五笔86".to_string(),
                "已就绪 · 3 条（1 条出不了码）".to_string(),
                true
            ),
        ]
    );
}

#[test]
fn page_text_counts_from_one() {
    assert_eq!(page_text(0, 0), "");
    assert_eq!(page_text(0, 30), "第 1–30 条，共 30 条");
    assert_eq!(page_text(100, 250), "第 101–200 条，共 250 条");
}

// ── 状态（mock RPC）────────────────────────────────────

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

/// 停在「通用词库」域（mock 列表：本地的 computer-terms、市场装的 chengyu）。
fn state() -> DictManagerState {
    let st = DictManagerState::new();
    *st.schemas.borrow_mut() = schemas();
    st.domain.set(super::super::state::DOMAIN_UNIVERSAL);
    st.on_nav_changed();
    st
}

#[test]
fn entering_the_domain_lists_and_loads_the_first() {
    with_mock(|| {
        let st = state();
        assert!(st.in_universal());
        let ids: Vec<String> = st.uni.list.get().into_iter().map(|d| d.id).collect();
        assert_eq!(ids, ["computer-terms", "chengyu", "tangshi"]);
        assert_eq!(st.uni.current.get().as_deref(), Some("computer-terms"));
        assert_eq!(st.uni.total.get(), 3);
        assert_eq!(
            st.uni.rows.get()[0],
            ["深度求索", "shen du qiu suo", "6000"]
        );
        assert_eq!(st.uni.rows.get()[2], ["训练集", "", ""], "缺拼音、权重留空");
        assert!(
            crate::rpc::take_mock_calls()
                .iter()
                .all(|(m, _)| !m.starts_with("dict.") && !m.starts_with("userDicts.")),
            "不走通用表格的 RPC"
        );
    });
}

/// 切换选中只取词条，不重取列表。
#[test]
fn selecting_only_loads_entries() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        st.select_universal("chengyu");
        let calls = crate::rpc::take_mock_calls();
        assert!(calls.iter().all(|(m, _)| m != "universal.list"));
        let entries: Vec<&Value> = calls
            .iter()
            .filter(|(m, _)| m == "universal.entries")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(
            entries,
            [&json!({"id": "chengyu", "offset": 0, "limit": UNI_PAGE})]
        );
    });
}

#[test]
fn search_goes_to_the_server() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        st.uni.search.set(" shen ".into());
        st.on_universal_search_changed();
        assert_eq!(
            calls_of("universal.entries"),
            [json!({"id": "computer-terms", "offset": 0, "limit": UNI_PAGE, "query": "shen"})]
        );
    });
}

#[test]
fn toggle_sends_set_enabled_and_relists() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        assert!(st.set_universal_enabled("chengyu", true));
        let calls = crate::rpc::take_mock_calls();
        let set: Vec<&Value> = calls
            .iter()
            .filter(|(m, _)| m == "universal.setEnabled")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(set, [&json!({"id": "chengyu", "enabled": true})]);
        assert!(
            calls.iter().any(|(m, _)| m == "universal.list"),
            "写后重取列表"
        );
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "已启用「成语」");
        crate::rpc::force_mock_error("universal.setEnabled", Some("只读模式"));
        assert!(!st.set_universal_enabled("chengyu", true));
        crate::rpc::force_mock_error("universal.setEnabled", None);
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "操作失败：只读模式");
    });
}

#[test]
fn scope_toggle_writes_the_whole_off_list() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        // chengyu 已关 wubi86：再关全拼
        st.set_universal_scope("chengyu", "quanpin", false);
        assert_eq!(
            calls_of("universal.setScope"),
            [json!({"id": "chengyu", "offSchemas": ["wubi86", "quanpin"]})]
        );
        st.set_universal_scope("chengyu", "wubi86", true);
        assert_eq!(
            calls_of("universal.setScope"),
            [json!({"id": "chengyu", "offSchemas": []})]
        );
    });
}

#[test]
fn delete_needs_confirmation() {
    with_mock(|| {
        let st = state();
        st.request_delete_universal("chengyu");
        assert!(st.confirm_visible.get());
        assert_eq!(
            st.confirm_msg.get(),
            "确定删除通用词库「成语」？会删除文件，不能恢复。"
        );
        crate::rpc::take_mock_calls();
        st.confirm_pending();
        assert_eq!(calls_of("universal.delete"), [json!({"id": "chengyu"})]);
    });
}

/// computer-terms 只有五笔的状态、拼音还没有：开始轮询；每次 tick 重取列表，次数用完停。
#[test]
fn polls_while_a_data_schema_has_no_status() {
    with_mock(|| {
        let st = state();
        assert_eq!(st.uni.poll_left.get(), POLL_MAX);
        crate::rpc::take_mock_calls();
        st.universal_poll_tick();
        assert_eq!(calls_of("universal.list").len(), 1);
        assert_eq!(st.uni.poll_left.get(), POLL_MAX - 1);
        for _ in 0..POLL_MAX {
            st.universal_poll_tick();
        }
        assert_eq!(st.uni.poll_left.get(), 0);
        crate::rpc::take_mock_calls();
        st.universal_poll_tick();
        assert!(calls_of("universal.list").is_empty(), "用完就停");
    });
}

/// 轮询时 list 失败：旧列表与选中原样保留。
#[test]
fn failed_poll_keeps_list_and_selection() {
    with_mock(|| {
        let st = state();
        let (list, cur) = (st.uni.list.get(), st.uni.current.get());
        assert!(!list.is_empty() && cur.is_some());
        crate::rpc::force_mock_error("universal.list", Some("boom"));
        st.universal_poll_tick();
        crate::rpc::force_mock_error("universal.list", None);
        assert_eq!(st.uni.list.get(), list);
        assert_eq!(st.uni.current.get(), cur);
        assert!(st.uni.error.get().contains("boom"));
    });
}

/// 轮询时选中的库没了：换到第一个，并重取词条。
#[test]
fn poll_reloads_entries_when_selection_moves() {
    with_mock(|| {
        let st = state();
        crate::rpc::force_mock_reply(
            "universal.list",
            Some(json!([{ "id": "other", "label": "别的", "enabled": true }])),
        );
        crate::rpc::take_mock_calls();
        st.universal_poll_tick();
        crate::rpc::force_mock_reply("universal.list", None);
        assert_eq!(st.uni.current.get().as_deref(), Some("other"));
        assert_eq!(
            calls_of("universal.entries")
                .first()
                .map(|p| p["id"].clone()),
            Some(json!("other"))
        );
    });
}

#[test]
fn polling_stops_once_every_status_arrives() {
    with_mock(|| {
        let st = state();
        crate::rpc::force_mock_reply(
            "universal.list",
            Some(
                json!([{ "id": "computer-terms", "label": "计算机术语", "enabled": true,
                "status": [
                    { "dataSchema": "wubi86", "state": "ready", "rows": 3, "failed": 0 },
                    { "dataSchema": "pinyin", "state": "ready", "rows": 3, "failed": 0 }
                ] }]),
            ),
        );
        st.universal_poll_tick();
        st.universal_poll_tick();
        crate::rpc::force_mock_reply("universal.list", None);
        assert_eq!(st.uni.poll_left.get(), 0);
    });
}

#[test]
fn polling_stops_when_leaving_the_domain() {
    with_mock(|| {
        let st = state();
        st.domain.set(super::super::state::DOMAIN_PHRASE);
        st.on_nav_changed();
        crate::rpc::take_mock_calls();
        st.universal_poll_tick();
        assert!(calls_of("universal.list").is_empty());
        assert_eq!(st.uni.poll_left.get(), 0);
    });
}

#[test]
fn deep_link_keyword_reaches_the_domain() {
    let st = DictManagerState::new();
    assert_eq!(
        st.resolve_domain("universal"),
        Some(super::super::state::DOMAIN_UNIVERSAL)
    );
    assert_eq!(
        st.domain_label_at(super::super::state::DOMAIN_UNIVERSAL),
        "通用词库"
    );
}

// ── 中栏分组 ─────────────────────────────────────────

fn grouped(id: &str, group: &str) -> UDictInfo {
    UDictInfo {
        group: group.into(),
        ..dict(id)
    }
}

fn row_ids(rows: &[UNavRow]) -> Vec<String> {
    rows.iter()
        .map(|r| match r {
            UNavRow::Group { name, count } => format!("#{name}({count})"),
            UNavRow::Lib { d, indent } => format!("{}{}", if *indent { "  " } else { "" }, d.id),
        })
        .collect()
}

#[test]
fn parse_list_reads_group() {
    let l = parse_list(&json!([{ "id": "a", "group": " 成语 " }, { "id": "b" }]));
    assert_eq!((l[0].group.as_str(), l[1].group.as_str()), ("成语", ""));
}

#[test]
fn groups_sorted_by_name_keep_order_inside() {
    let list = [
        grouped("z1", "乙"),
        grouped("a1", "甲"),
        grouped("z2", "乙"),
    ];
    assert_eq!(
        row_ids(&nav_rows(&list, &Default::default())),
        ["#乙(2)", "  z1", "  z2", "#甲(1)", "  a1"]
    );
}

#[test]
fn ungrouped_come_last_without_indent() {
    let list = [dict("u1"), grouped("g1", "甲"), dict("u2")];
    assert_eq!(
        row_ids(&nav_rows(&list, &Default::default())),
        ["#甲(1)", "  g1", "u1", "u2"]
    );
}

#[test]
fn single_group_without_ungrouped_still_has_title() {
    let list = [grouped("g1", "甲")];
    assert_eq!(
        row_ids(&nav_rows(&list, &Default::default())),
        ["#甲(1)", "  g1"]
    );
}

#[test]
fn collapsing_hides_members_and_expanding_restores() {
    with_mock(|| {
        let st = state();
        let list = st.uni.list.get();
        let ids = |st: &DictManagerState| row_ids(&nav_rows(&list, &st.nav_collapsed.borrow()));
        let full = ids(&st);
        assert_eq!(full[0], "#语言文字(2)");
        st.toggle_nav_fold(&group_fold_key("语言文字"));
        assert_eq!(ids(&st), ["#语言文字(2)", "computer-terms"]);
        st.toggle_nav_fold(&group_fold_key("语言文字"));
        assert_eq!(ids(&st), full);
    });
}

#[test]
fn selection_survives_collapse_and_group_holds_it() {
    with_mock(|| {
        let st = state();
        st.select_universal("tangshi");
        st.toggle_nav_fold(&group_fold_key("语言文字"));
        assert_eq!(st.uni.current.get().as_deref(), Some("tangshi"));
        assert!(st.universal_group_holds_selection("语言文字"));
        assert!(!st.universal_group_holds_selection("别组"));
    });
}

#[test]
fn group_enable_writes_each_disabled_member() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        assert!(st.set_universal_group_enabled("语言文字", true));
        // tangshi 已启用，跳过
        assert_eq!(
            calls_of("universal.setEnabled"),
            [json!({"id": "chengyu", "enabled": true})]
        );
        assert!(st.set_universal_group_enabled("语言文字", false));
        assert_eq!(
            calls_of("universal.setEnabled"),
            [json!({"id": "tangshi", "enabled": false})]
        );
    });
}

#[test]
fn group_enable_stops_at_first_failure() {
    with_mock(|| {
        let st = state();
        crate::rpc::take_mock_calls();
        st.uni.list.set(vec![
            grouped("g1", "组"),
            grouped("g2", "组"),
            grouped("g3", "组"),
        ]);
        crate::rpc::force_mock_error("universal.setEnabled", Some("只读模式"));
        assert!(!st.set_universal_group_enabled("组", false));
        crate::rpc::force_mock_error("universal.setEnabled", None);
        assert_eq!(
            calls_of("universal.setEnabled"),
            [json!({"id": "g1", "enabled": false})],
            "第一个失败后不再继续"
        );
        let (_, msg) = st.feedback.get().unwrap();
        assert_eq!(msg, "操作失败：只读模式");
    });
}
