use super::*;

const KEY: &str = "rvzs-5yal-4xrm-gn2s-q42g-dxzq-g4da-2sqx-qq22-zhsg-xxd4-5tob-m73a";

/// 开记录：`run_steps` 只记下发了什么、置 busy，不真发。
fn wired_ui(state: KeyState) -> SyncUi {
    super::super::SENT.with(|s| *s.borrow_mut() = Some(Vec::new()));
    let ui = SyncUi::new();
    ui.clip.key_state.set(state);
    ui
}

fn sent() -> Vec<(String, Vec<Step>)> {
    super::super::SENT.with(|s| s.borrow().clone().unwrap_or_default())
}

#[test]
fn clean_key_ignores_case_space_and_hyphens() {
    assert_eq!(
        clean_key(" RVZS-5yal \n4xrm\u{3000}gn2s－q42g—dxzq–g4da "),
        "rvzs5yal4xrmgn2sq42gdxzqg4da"
    );
}

#[test]
fn precheck_covers_empty_valid_short_long_and_bad_char() {
    assert_eq!(precheck("  \n "), KeyCheck::Empty);
    assert_eq!(precheck(KEY), KeyCheck::Valid);
    assert_eq!(
        precheck(&KEY.to_uppercase().replace('-', " ")),
        KeyCheck::Valid
    );
    assert_eq!(precheck("rvzs-5yal"), KeyCheck::Short(8));
    assert_eq!(precheck(&format!("{KEY}a")), KeyCheck::Long(53));
    assert_eq!(
        precheck("rvzs-1yal"),
        KeyCheck::BadChar('1'),
        "1 不在 base32 里"
    );
    assert_eq!(
        precheck("rvzs-8"),
        KeyCheck::BadChar('8'),
        "非法字符优先于长度"
    );
}

#[test]
fn precheck_hints_are_short_and_empty_when_fine() {
    assert_eq!(precheck_hint(&KeyCheck::Empty), "");
    assert_eq!(precheck_hint(&KeyCheck::Valid), "");
    assert_eq!(
        precheck_hint(&KeyCheck::Short(12)),
        "已输入 12 位，还差 40 位"
    );
    assert_eq!(
        precheck_hint(&KeyCheck::Long(55)),
        "已输入 55 位，多了 3 位"
    );
    assert_eq!(
        precheck_hint(&KeyCheck::BadChar('1')),
        "含无效字符「1」，只有字母与数字 2–7"
    );
}

#[test]
fn card_shows_when_sync_or_hub_on_or_key_exists() {
    assert!(!key_card_shown(false, false, KeyState::None));
    assert!(key_card_shown(true, false, KeyState::None));
    assert!(key_card_shown(false, true, KeyState::None));
    for s in [KeyState::Free, KeyState::Circle, KeyState::Locked] {
        assert!(key_card_shown(false, false, s), "{s:?} 有密钥就显示");
    }
}

#[test]
fn actions_per_state() {
    let a = |s| key_actions(s);
    assert_eq!(
        a(KeyState::None),
        KeyActions {
            show_key: false,
            generate: true,
            specify: true
        }
    );
    for s in [KeyState::Free, KeyState::Circle, KeyState::Locked] {
        assert_eq!(
            a(s),
            KeyActions {
                show_key: true,
                generate: false,
                specify: true
            },
            "{s:?}"
        );
    }
}

#[test]
fn set_plan_per_state() {
    assert_eq!(set_plan(KeyState::None), SetPlan::Direct);
    assert_eq!(set_plan(KeyState::Free), SetPlan::Direct);
    assert_eq!(set_plan(KeyState::Circle), SetPlan::ConfirmLeave);
    assert_eq!(set_plan(KeyState::Locked), SetPlan::GoReset);
    assert!(set_note(KeyState::Locked).contains("重置远端"));
    assert!(set_note(KeyState::Circle).contains("互联圈"));
    assert_eq!(set_note(KeyState::Free), "");
}

#[test]
fn core_error_substrings_map_to_actions() {
    let confirm = "设置后本机会离开当前互联圈，请确认（confirm_leave_circle）";
    let locked = "本机已在用同步库，请到「重置远端」里使用指定密钥，或先关闭文件同步";
    let weak = "这把密钥太规律，请用随机生成的";
    assert_eq!(classify_set_error(confirm), SetKeyErr::ConfirmLeave);
    assert_eq!(classify_set_error(locked), SetKeyErr::UseReset);
    assert_eq!(classify_set_error(weak), SetKeyErr::Weak(weak.into()));
    assert_eq!(
        classify_set_error("同步密钥长度不对"),
        SetKeyErr::Other("同步密钥长度不对".into())
    );
}

#[test]
fn set_key_command_carries_confirm_only_when_confirmed() {
    let plain = set_key_steps("  abc def \n", false);
    assert_eq!(
        plain[0].1,
        json!({ "op": "set_key", "args": { "key": "abc def" } })
    );
    let sure = set_key_steps("abc", true);
    assert_eq!(
        sure[0].1,
        json!({ "op": "set_key", "args": { "key": "abc", "confirm": true } })
    );
}

#[test]
fn reset_args_take_key_only_when_given() {
    let base = json!({ "confirm": true });
    assert_eq!(with_reset_key(base.clone(), "  "), base);
    assert_eq!(
        with_reset_key(base, " k-1 "),
        json!({ "confirm": true, "key": "k-1" })
    );
}

#[test]
fn locked_state_never_calls_set_key_but_goes_to_reset_with_the_key() {
    let ui = wired_ui(KeyState::Locked);
    ui.open_key_dialog();
    ui.key_set_input.set(KEY.into());
    ui.submit_key_set();
    assert!(sent().is_empty() && !ui.busy.get(), "锁定态不发 set_key");
    assert!(!ui.key_set_dialog.get() && ui.reset_dialog.get());
    assert_eq!(ui.reset_key_input.get(), KEY, "密钥带进重置远端的输入框");
    assert!(ui.reset_guard.take().is_some(), "重置远端的确认闸已上");
}

#[test]
fn free_state_sends_set_key_directly() {
    let ui = wired_ui(KeyState::Free);
    ui.open_key_dialog();
    ui.key_set_input.set(KEY.into());
    ui.submit_key_set();
    assert_eq!(sent().len(), 1, "已发出命令");
    assert_eq!(sent()[0].0, "set_key");
    assert_eq!(
        sent()[0].1[0].1["args"],
        json!({ "key": KEY }),
        "没带 confirm"
    );
    assert!(!ui.key_leave_dialog.get());
}

#[test]
fn circle_state_asks_before_sending() {
    let ui = wired_ui(KeyState::Circle);
    ui.open_key_dialog();
    ui.key_set_input.set(KEY.into());
    ui.submit_key_set();
    assert!(ui.key_leave_dialog.get() && !ui.busy.get(), "先确认，不发");
    assert!(sent().is_empty());
    ui.confirm_key_leave();
    assert_eq!(sent()[0].1[0].1["args"]["confirm"], json!(true));
    assert!(!ui.key_leave_dialog.get());
}

#[test]
fn empty_input_is_not_submitted() {
    let ui = wired_ui(KeyState::Free);
    ui.open_key_dialog();
    ui.key_set_input.set("  \n".into());
    ui.submit_key_set();
    assert!(sent().is_empty());
}

#[test]
fn core_errors_drive_the_dialogs() {
    let ui = wired_ui(KeyState::Free);
    ui.open_key_dialog();
    ui.on_key_set_failed("设置后本机会离开当前互联圈，请确认（confirm_leave_circle）");
    assert!(ui.key_leave_dialog.get(), "状态过期时由核心的文案触发确认");
    ui.on_key_set_failed("这把密钥太规律，请用随机生成的");
    assert!(!ui.key_leave_dialog.get());
    assert_eq!(ui.key_set_err.get(), "这把密钥太规律，请用随机生成的");
    ui.on_key_set_failed("本机已在用同步库，请到「重置远端」里使用指定密钥，或先关闭文件同步");
    assert!(ui.key_set_err.get().contains("重置远端"));
    assert_eq!(ui.key_set_note.get(), SET_NOTE_LOCKED);
}

#[test]
fn typing_updates_hint_and_clears_core_error() {
    let ui = SyncUi::new();
    ui.key_set_err.set("旧错误".into());
    ui.key_set_input.set("abcd".into());
    ui.on_key_set_input();
    assert_eq!(ui.key_set_hint.get(), "已输入 4 位，还差 48 位");
    assert_eq!(ui.key_set_err.get(), "");
}

#[test]
fn key_card_keeps_raw_key_and_clears() {
    let ui = SyncUi::new();
    ui.on_key_exported(Some(KEY.into()));
    assert_eq!(ui.key_card.get(), KEY);
    ui.on_key_exported(None);
    assert_eq!(ui.key_card.get(), "");
}

#[test]
fn status_without_key_clears_the_card() {
    let ui = SyncUi::new();
    ui.on_key_exported(Some(KEY.into()));
    *ui.last_status.borrow_mut() = StatusView::parse(&json!({ "key_state": "none" }));
    ui.update_key_card();
    assert_eq!(ui.key_card.get(), "");
}

#[test]
fn generate_in_none_state_runs_create_key_local() {
    let ui = wired_ui(KeyState::None);
    assert!(key_actions(ui.clip.key_state.get()).generate);
    ui.generate_key();
    assert_eq!(sent()[0].0, "create_key_local");
}

/// 服务器卡里的密钥行：没配存储也能显示（设备互联开着，或本机已有密钥）。
#[test]
fn server_card_key_row_shows_without_storage() {
    let ui = SyncUi::new();
    let shown = row_vis(&ui);
    assert!(!shown(), "没存储、没互联、没密钥：不显示");
    ui.clip.key_state.set(KeyState::Circle);
    assert!(!ui.configured.get() && shown(), "没配存储，有密钥也显示");
    ui.clip.key_state.set(KeyState::None);
    ui.clip.enabled.set(true);
    assert!(shown(), "设备互联开着也显示（可生成）");
}

/// 对话框开关：打开与关闭都不动密钥原串。
#[test]
fn key_dialog_open_close_keeps_raw_key() {
    let ui = wired_ui(KeyState::Free);
    ui.on_key_exported(Some(KEY.into()));
    ui.open_key_dialog();
    assert!(ui.key_set_dialog.get());
    ui.close_key_set();
    assert!(!ui.key_set_dialog.get());
    assert_eq!(ui.key_card.get(), KEY);
}

/// 重置远端与指定密钥在途时，转圈旁有提示；重置的那句说明可能较慢。
#[test]
fn slow_commands_show_a_busy_line() {
    let ui = wired_ui(KeyState::Free);
    ui.run_steps("reset_remote", Vec::new());
    assert!(ui.busy.get());
    assert!(ui.busy_text.get().contains("较慢"));
    let ui = wired_ui(KeyState::Free);
    ui.run_steps("set_key", set_key_steps(KEY, false));
    assert_eq!(ui.busy_text.get(), "正在设置同步密钥…");
}
