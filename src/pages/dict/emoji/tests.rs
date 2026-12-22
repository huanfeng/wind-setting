//! 编辑器与词库窗口的行为测试。RPC 使用隔离的模拟数据。
use super::super::spec::WordCategory;
use super::super::state::{DOMAIN_EMOJI, DomainSlot, GLOBAL_DOMAINS, domain_slot};
use super::view::open_emoji_settings;
use super::{DictManagerState, EmojiUi, tables};
use crate::{rpc, state::AppState};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};
use windui::prelude::*;

#[test]
fn editor_undo_redo_stops_at_this_entry() {
    let mgr = DictManagerState::new();
    let u = mgr.emoji;
    u.revision.set("one".into());
    mgr.open_emoji("天气", "⛅ ☀️");
    u.shift(1, 0);
    u.append("🌦️");
    u.history_step(false);
    assert_eq!(u.symbols.get(), ["☀️", "⛅"]);
    u.history_step(false);
    assert_eq!(u.symbols.get(), ["⛅", "☀️"]);
    u.history_step(true);
    assert_eq!(u.symbols.get(), ["☀️", "⛅"]);
    u.append("🌧️");
    u.history_step(true);
    assert_eq!(u.symbols.get(), ["☀️", "⛅", "🌧️"]);
    u.cancel();
    mgr.open_emoji("测试", "🔎 📝");
    u.history_step(false);
    assert_eq!(u.symbols.get(), ["🔎", "📝"]);
}
#[test]
fn table_export_replaces_confirmed_destination_verbatim() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let out = std::env::temp_dir().join(format!("wind-emoji-export-{unique}.txt"));
    let source = "\u{feff}# 保留注释\r\n灵感\t💡 ✨\r\n";
    super::tables::export_to(&out, &"旧词表".repeat(20)).unwrap();
    super::tables::export_to(&out, source).unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), source);
}
fn user_tables(m: &DictManagerState) -> Vec<String> {
    let all = m.emoji.tables.get();
    let user = all.into_iter().filter(|t| t.editable);
    user.map(|t| t.id).collect()
}

fn labels(items: &[MenuItem]) -> Vec<String> {
    let shown = items.iter().filter(|i| !i.label.is_empty());
    shown.map(|i| i.label.clone()).collect()
}

/// 系统词表：能看能开关，不能改；切回用户词表恢复编辑。
#[test]
fn system_tables_are_read_only_but_can_be_toggled() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.apply_deep_link("emoji", None);
        m.reload();
        let epoch = m.table_epoch.get();
        m.select_emoji_table("frost_greek");
        assert_ne!(m.table_epoch.get(), epoch, "操作列去掉，整表重建");
        assert_eq!(m.pane_title.get(), "系统词表");
        assert_eq!(m.pane_subtitle.get(), "希腊字母（未启用）");
        assert!(m.domain_note.get().contains("只读"));
        assert_eq!(m.visible_rows().len(), 2);
        let ops = m.current_spec().ops;
        assert!(!ops.add && !ops.edit && !ops.remove);
        let row = m.display_row(0).unwrap();
        assert!(!super::super::spec::row_ops(WordCategory::Emoji, &row).remove);
        m.open_edit(&row.code, &row.text, 0, 0);
        m.request_delete_row(&row.code, &row.text);
        m.request_delete_emoji_table();
        assert!(!m.emoji.visible.get() && !m.confirm_visible.get());
        assert_eq!(labels(&m.emoji_table_menu_items("frost_greek")), ["启用"]);
        assert!(
            m.emoji_table_menu_items("emoji_word").is_empty(),
            "随总开关"
        );

        // 总开关关着时先说明它
        rpc::force_mock_reply(
            "emoji.tables",
            Some(json!({"enabled":false,"tables":[
                {"id":"猫猫","label":"猫猫","editable":true,"enabled":true,"count":3}
            ]})),
        );
        m.reload();
        assert_eq!(m.emoji.selected.get(), "猫猫", "选中的表没了就换一张");
        assert!(m.domain_note.get().contains("总开关未开"));
        assert!(m.current_spec().ops.edit && m.emoji.has_table());

        // 离开这个域，说明不留到别处
        m.apply_deep_link("quick", None);
        m.reload();
        assert_eq!(m.domain_note.get(), "");
        assert!(!m.emoji_readonly_pane());
    });
}

/// 删整张词表：确认框写明条数，按打开时的版本提交；坏文件不带版本也能删。
#[test]
fn deleting_a_table_confirms_and_keeps_the_seen_revision() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.apply_deep_link("emoji", None);
        m.reload();
        assert_eq!(
            labels(&m.emoji_table_menu_items("猫猫")),
            ["启用", "导出…", "打开词表目录", "删除词表…"]
        );
        m.request_delete_emoji_table();
        assert!(m.confirm_msg.get().contains("猫猫") && m.confirm_msg.get().contains("3 条"));
        m.emoji.revision.set("changed".into());
        rpc::take_mock_calls();
        rpc::force_mock_reply("emoji.deleteTable", Some(json!({"deleted":true})));
        m.confirm_pending();
        assert_eq!(
            rpc::take_mock_calls()[0],
            (
                "emoji.deleteTable".to_string(),
                json!({"id":"猫猫","revision":"demo"})
            )
        );
        assert_eq!(m.feedback.get().unwrap().0, ToastKind::Success);

        rpc::force_mock_reply("emoji.readTable", Some(json!({})));
        m.reload();
        assert!(!m.emoji.has_table());
        m.request_delete_emoji_table();
        rpc::take_mock_calls();
        m.confirm_pending();
        assert_eq!(rpc::take_mock_calls()[0].1["revision"], json!(null));
    });
}

fn with_mock(f: impl FnOnce()) {
    let _guard = rpc::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("WIND_RPC_MOCK");
    // SAFETY: 同设置端其余 RPC 测试，在 ENV_LOCK 下切换与恢复。
    unsafe {
        std::env::set_var("WIND_RPC_MOCK", "1");
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    for method in [
        "emoji.tables",
        "emoji.deleteTable",
        "emoji.saveEntry",
        "emoji.deleteEntry",
        "config.setEmojiModule",
        "emoji.readTable",
    ] {
        rpc::force_mock_reply(method, None);
    }
    rpc::take_mock_calls();
    // SAFETY: 恢复环境时仍持有 ENV_LOCK。
    unsafe {
        match previous {
            Some(v) => std::env::set_var("WIND_RPC_MOCK", v),
            None => std::env::remove_var("WIND_RPC_MOCK"),
        }
    }
    if let Err(e) = outcome {
        std::panic::resume_unwind(e);
    }
}

// 切换到符号表后，上一个列表尚未销毁的按钮不能把旧行带入本表。
#[test]
fn emoji_rejects_stale_row_actions() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.apply_deep_link("emoji", None);
        m.reload();
        rpc::take_mock_calls();
        for (code, text) in [("rq", "$date"), ("测试", "旧符号")] {
            m.open_edit(code, text, 0, 0);
            assert!(!m.emoji.visible.get());
            m.request_delete_row(code, text);
            assert!(!m.confirm_visible.get());
        }
        assert!(rpc::take_mock_calls().is_empty());
    });
}

#[test]
fn emoji_delete_confirms_the_original_table_word_and_revision() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.apply_deep_link("emoji", None);
        m.reload();
        assert!(m.current_spec().ops.remove);
        assert!(!m.io_entry_visible() && !m.io_entry_enabled());
        rpc::take_mock_calls();
        m.request_delete_row("测试", "🔎 📝");
        assert!(m.confirm_visible.get());
        assert!(m.confirm_msg.get().contains("猫猫"));
        assert!(m.confirm_msg.get().contains("测试"));
        m.cancel_confirm();
        m.confirm_pending();
        assert!(rpc::take_mock_calls().is_empty());

        m.request_delete_row("测试", "🔎 📝");
        // 确认期间词表版本变化，不得把请求升级到用户未看过的新版本。
        m.emoji.revision.set("changed".into());
        m.confirm_pending();
        assert_eq!(
            rpc::take_mock_calls()[0],
            (
                "emoji.deleteEntry".to_string(),
                json!({"id":"猫猫","word":"测试","revision":"demo"})
            )
        );
        assert_eq!(m.feedback.get().unwrap().0, ToastKind::Error);

        // 最后一条删完，空表没有索引可挂载，不应报重载失败。
        rpc::force_mock_reply(
            "emoji.deleteEntry",
            Some(json!({
                "revision":"r2","enabled":true,"reloaded":false,"empty":true
            })),
        );
        rpc::force_mock_reply(
            "emoji.readTable",
            Some(json!({
                "revision":"r2","items":[],"enabled":true,"moduleEnabled":true
            })),
        );
        m.request_delete_row("测试", "🔎 📝");
        m.confirm_pending();
        assert_eq!(m.feedback.get().unwrap().0, ToastKind::Success);
        assert!(m.visible_rows().is_empty());
        assert_eq!(m.emoji.revision.get(), "r2");
        assert!(m.emoji.has_table());
    });
}

#[test]
fn emoji_global_navigation_and_draft() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.set_schemas_no_reload(&[]);
        assert_eq!(domain_slot(GLOBAL_DOMAINS), DomainSlot::Schema(0));
        assert_eq!(domain_slot(DOMAIN_EMOJI), DomainSlot::Emoji);
        assert_eq!(m.apply_deep_link("emoji", None), None);
        m.reload();
        assert_eq!(m.current_category(), WordCategory::Emoji);
        assert_eq!(m.current_schema_id(), None);
        assert_eq!(user_tables(&m), ["猫猫"], "默认先看自己的词表");
        assert_eq!(m.emoji.selected.get(), "猫猫");
        assert_eq!(m.visible_rows().len(), 3);
        // 旧核心没有这个接口：说明要升级，也不去读词表。
        rpc::force_mock_reply("emoji.tables", Some(json!({"modules":[]})));
        rpc::take_mock_calls();
        m.reload();
        assert!(m.emoji.tables.get().is_empty());
        assert!(!m.emoji.has_table());
        assert!(m.empty_msg.get().contains("升级"));
        assert!(
            rpc::take_mock_calls()
                .iter()
                .all(|(method, _)| method != "emoji.readTable")
        );
        rpc::force_mock_reply("emoji.tables", None);
        m.reload();
        m.search.set("📝".into());
        assert_eq!(m.visible_rows()[0].code, "测试");
        rpc::take_mock_calls();
        // 模拟模式拒绝写入。失败也不能退回到整表覆盖。
        assert!(tables::set_enabled(&m, "猫猫", true).is_err());
        let calls = rpc::take_mock_calls();
        assert!(
            calls
                .iter()
                .any(|(method, args)| method == "config.setEmojiModule"
                    && args == &json!({"id":"猫猫","expected":false,"enabled":true}))
        );
        assert!(!calls.iter().any(|(method, _)| method == "config.setItems"));
        // 打开后直接保存、调整后撤销，都不该改写原文。
        for undo in [false, true] {
            m.open_emoji("测试", "甲　乙 丙");
            if undo {
                m.emoji.shift(1, 0);
                m.emoji.history_step(false);
            }
            rpc::take_mock_calls();
            m.save_emoji();
            assert!(!m.emoji.visible.get());
            assert!(
                !rpc::take_mock_calls()
                    .iter()
                    .any(|(m, _)| m == "emoji.saveEntry")
            );
            assert_eq!(m.emoji.symbols.get(), ["甲　乙", "丙"]);
        }
        m.open_edit("测试", "🔎 📝", 0, 0);
        let u = m.emoji;
        u.shift(1, 0);
        u.append("👨‍👩‍👧‍👦 🔎");
        assert_eq!(u.symbols.get(), ["📝", "🔎", "👨‍👩‍👧‍👦"]);
        u.refresh_preview();
        assert!(u.preview.get().contains("2  📝"));
        u.word.set("一".to_owned());
        u.refresh_preview();
        assert!(u.preview.get().contains("少于 2 字"));
        u.word.set("测试".to_owned());
        rpc::take_mock_calls();
        rpc::force_mock_reply(
            "emoji.saveEntry",
            Some(json!({"enabled":true,"reloaded":true,"revision":"r2"})),
        );
        m.save_emoji();
        let calls = rpc::take_mock_calls();
        let (_, params) = calls
            .iter()
            .find(|(method, _)| method == "emoji.saveEntry")
            .unwrap();
        assert_eq!(params["symbols"], "📝 🔎 👨‍👩‍👧‍👦");
        assert_eq!(params["id"], "猫猫");
        assert_eq!(params["revision"], "demo");
        assert_eq!(params["original"], "测试");
        assert!(!u.visible.get());
        assert!(!calls.iter().any(|(m, _)| m.starts_with("config.")));
    });
}

// 检查词库窗实际渲染的入口，避免只验证操作声明却没有可点击按钮。
#[test]
fn emoji_window_hides_add_until_a_table_is_loaded_and_confirms_delete() {
    use windui::core::Tree;
    use windui::event::{MouseButton, PointerEvent, PointerKind};
    use windui::geometry::{Point, Size};

    with_mock(|| {
        let app = Rc::new(RefCell::new(AppState::empty()));
        let m = app.borrow().dict_mgr.clone();
        m.apply_deep_link("emoji", None);
        rpc::force_mock_reply("emoji.tables", Some(json!({"enabled":true,"tables":[]})));
        m.reload();
        let mut tree = Tree::new();
        let root = crate::dict_window::build_content(app)
            .width(1100)
            .height(720)
            .build(&mut tree);
        tree.root = Some(root);
        let layout = |tree: &mut Tree| {
            tree.layout_root(Size::new(1100, 720), &mut windui::text::NullTextEngine);
        };
        layout(&mut tree);
        let visible = |tree: &Tree, label: &str| {
            tree.accessibility_snapshot()
                .nodes
                .into_iter()
                .find(|n| n.name == label)
                .map(|n| n.bounds)
        };
        assert!(visible(&tree, "+ 添加").is_none());
        rpc::force_mock_reply("emoji.tables", None);
        m.reload();
        layout(&mut tree);
        layout(&mut tree);
        assert!(visible(&tree, "+ 添加").is_some());
        let b = visible(&tree, "删除").expect("操作列应有删除按钮");
        let at = Point::new(b.x + b.w / 2, b.y + b.h / 2);
        let (mut hover, mut capture) = (None, None);
        rpc::take_mock_calls();
        for kind in [PointerKind::Down, PointerKind::Up] {
            tree.dispatch_pointer(
                PointerEvent::single(kind, at, MouseButton::Left),
                &mut hover,
                &mut capture,
            );
        }
        assert!(m.confirm_visible.get());
        assert!(rpc::take_mock_calls().is_empty());
        m.cancel_confirm();
        m.open_edit("一", "① ⑴ 1️⃣", 0, 0);
        layout(&mut tree);
        layout(&mut tree);
        assert!(visible(&tree, "去设置").is_some());
        assert!(visible(&tree, "移出").is_some());
        for removed in [
            "上移",
            "下移",
            "允许单字",
            "放宽字数",
            "仅限多字",
            "撤销调整",
        ] {
            assert!(visible(&tree, removed).is_none());
        }
    });
}

#[test]
fn emoji_short_word_opens_global_settings_without_discarding_the_draft() {
    with_mock(|| {
        let app = Rc::new(RefCell::new(AppState::empty()));
        *app.borrow().theme_handle.borrow_mut() = Some(ThemeHandle::detached(Theme::default()));
        app.borrow_mut()
            .current_config
            .set_path("input.emoji.enabled", json!(true));
        let m = app.borrow().dict_mgr.clone();
        m.apply_deep_link("emoji", None);
        m.reload();
        m.open_emoji("一", "①");
        let ui = m.emoji;
        ui.append("⑴");
        assert!(ui.too_short());
        rpc::take_mock_calls();
        let res = windui::testing::run_with_ctx(|ctx| open_emoji_settings(ctx, &app));
        assert_eq!(res.open_windows.len(), 1);
        let target = app.borrow().jump.get().expect("应定位到最少字数").target;
        assert_eq!(target.tab(), crate::cli::page_to_index("input").unwrap());
        assert!(
            matches!(target, crate::search::JumpTarget::RowInDialog {anchor, ..}
            if anchor == crate::search::index::in_dialog_anchor("input.emoji.min_word_chars"))
        );
        assert!(rpc::take_mock_calls().is_empty());
        assert!(ui.visible.get());

        // 词库窗关着时，设置里的保存不该在后台重载词库列表。
        let unrelated = rpc::CoreEvent {
            event: "config.changed".into(),
            data: json!({"reason":"setItems","needsRestart":false}),
        };
        windui::testing::run_with_ctx(|ctx| app.borrow_mut().on_core_event(ctx, &unrelated));
        assert!(
            !rpc::take_mock_calls()
                .iter()
                .any(|(method, _)| method == "emoji.readTable")
        );
        m.window_open.set(true);

        // 在设置窗口保存后刷新提示；词条草稿仍基于打开时的版本。
        rpc::force_mock_reply(
            "emoji.readTable",
            Some(json!({
                "revision":"updated","items":[],"enabled":true,"moduleEnabled":true,"minChars":1
            })),
        );
        let event = rpc::CoreEvent {
            event: "config.changed".into(),
            data: json!({"key":"input.emoji.min_word_chars","value":1}),
        };
        windui::testing::run_with_ctx(|ctx| app.borrow_mut().on_core_event(ctx, &event));
        assert!(!ui.too_short());
        assert_eq!(ui.draft_revision.get(), "demo");
        assert_eq!(ui.symbols.get(), ["①", "⑴"]);
        assert!(ui.preview.get().contains("2  ①"));

        // 整份重载广播没有 key，也应刷新规则且不覆盖草稿。
        rpc::force_mock_reply("emoji.readTable", None);
        let reload = rpc::CoreEvent {
            event: "config.changed".into(),
            data: json!({"reason":"setItems","needsRestart":false}),
        };
        windui::testing::run_with_ctx(|ctx| app.borrow_mut().on_core_event(ctx, &reload));
        assert!(ui.too_short());
        assert!(ui.visible.get());
        assert_eq!(ui.symbols.get(), ["①", "⑴"]);
        app.borrow_mut()
            .current_config
            .set_path("input.emoji.enabled", json!(false));
        windui::testing::run_with_ctx(|ctx| open_emoji_settings(ctx, &app));
        assert!(matches!(app.borrow().jump.get().unwrap().target,
            crate::search::JumpTarget::Row {anchor, ..} if anchor == "input.emoji.enabled"));
        app.borrow().search.set_filter(Rc::new(|_| false));
        let res = windui::testing::run_with_ctx(|ctx| open_emoji_settings(ctx, &app));
        assert!(res.open_windows.is_empty());
        assert!(ui.feedback.get().contains("隐藏"));
    });
}

#[test]
fn emoji_append_keeps_full_width_spaces_on_save() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.apply_deep_link("emoji", None);
        m.reload();
        m.open_add();
        m.emoji.word.set("测试".into());
        m.emoji.append("　");
        assert!(m.emoji.symbols.get().is_empty(), "纯空白不能作为一项");
        m.emoji.append("甲　乙  丙 甲　乙");
        assert_eq!(m.emoji.symbols.get(), ["甲　乙", "丙"]);
        rpc::take_mock_calls();
        m.save_emoji();
        let calls = rpc::take_mock_calls();
        assert!(calls.iter().any(
            |(method, args)| method == "emoji.saveEntry" && args["symbols"] == "甲　乙 丙"
        ));
    });
}

#[test]
fn emoji_preview_respects_display_mode() {
    with_mock(|| {
        let m = DictManagerState::new();
        m.apply_deep_link("emoji", None);
        for (mode, scope, hosts, expected) in [
            ("comment", "off", 0, "灰色注释"),
            ("tail", "exact", 1, "列表末尾"),
            ("tail", "off", 1, "不追加"),
            ("after", "exact", 1, "2  🔎"),
        ] {
            rpc::force_mock_reply(
                "emoji.readTable",
                Some(json!({
                    "revision":"r1", "items":[], "enabled":true, "showAs":mode,
                    "scope":scope, "maxHosts":hosts, "maxPerWord":2, "minChars":2
                })),
            );
            m.reload();
            m.open_emoji("测试", "🔎 📝 💡");
            let text = m.emoji.preview.get();
            assert!(text.contains(expected), "{mode}: {text}");
            assert!(!text.contains("💡"));
            assert_eq!(text.contains("2  🔎"), mode == "after");
            assert_eq!(text.contains("📝"), scope != "off" || mode == "comment");
            m.emoji.cancel();
        }
    });
}

#[test]
fn emoji_preview_splits_unicode_spaces_before_dedup_and_limit() {
    let m = DictManagerState::new();
    let ui = m.emoji;
    ui.revision.set("test".into());
    ui.limit.set(2);
    m.open_emoji("测试", "甲　甲　乙 丙");
    assert_eq!(
        ui.preview.get(),
        "1  测试     2  甲     3  乙    …（达到上限）"
    );
    assert_eq!(ui.symbols.get(), ["甲　甲　乙", "丙"]);
    assert_eq!(ui.base_symbols.get(), ui.symbols.get());
    ui.limit.set(3);
    ui.refresh_preview();
    assert_eq!(ui.preview.get(), "1  测试     2  甲     3  乙     4  丙");
}

#[test]
fn emoji_preview_deduplicates_display_variants_only() {
    let ui = EmojiUi::new();
    ui.word.set("爱心".into());
    ui.limit.set(2);
    ui.append("❤ ❤️ 💛 💜");
    ui.refresh_preview();
    assert!(ui.preview.get().contains("3  💛"));
    assert!(ui.preview.get().contains("达到上限"));
    assert_eq!(ui.symbols.get(), ["❤", "❤️", "💛", "💜"]);
}

// 每次操作保存一份快照，超过上限只保留最近 32 步。重复移出不应打断重做。
#[test]
fn emoji_history_keeps_the_last_32_changes_and_ignores_noops() {
    let mgr = DictManagerState::new();
    let ui = mgr.emoji;
    ui.revision.set("v1".into());
    mgr.open_emoji("数字", "零");
    for n in 1..=33 {
        ui.append(&n.to_string());
    }
    for _ in 0..32 {
        ui.history_step(false);
    }
    assert_eq!(ui.symbols.get(), ["零", "1"]);
    assert!(!ui.history.can_undo());
    ui.remove_symbol("不存在");
    assert!(ui.history.can_redo());
    ui.history_step(true);
    assert_eq!(ui.symbols.get(), ["零", "1", "2"]);
    ui.remove_symbol("1");
    assert_eq!(ui.symbols.get(), ["零", "2"]);
    assert!(!ui.history.can_redo());
    ui.history_step(false);
    assert_eq!(ui.symbols.get(), ["零", "1", "2"]);
    mgr.open_emoji("新词", "⭐");
    assert!(!ui.history.can_undo() && !ui.history.can_redo());
}
