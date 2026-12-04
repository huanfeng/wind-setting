//! 通用词库的词条编辑：新增、修改、删除。保存一律「取全量 → 改 → 整写」（`universal.entries`
//! 取全部，`universal.saveEntries` 整体替换）。市场装的库首次编辑前提醒一次「在线更新会覆盖」，
//! 确认后本会话不再提醒。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use serde_json::{Value, json};
use windui::prelude::*;

use super::state::{DictManagerState, PendingAction};
use super::universal::{UEntry, parse_entries};
use crate::rpc;

/// 一次编辑。
#[derive(Clone, Debug, PartialEq)]
pub enum EntryEdit {
    Add(UEntry),
    Replace { orig: UEntry, new: UEntry },
    Remove(UEntry),
}

/// 市场词库的提醒确认后要做的事。
#[derive(Clone, Debug, PartialEq)]
pub enum AckNext {
    OpenAdd,
    OpenEdit(UEntry),
    Remove(UEntry),
}

/// 市场装的库首次编辑前的提醒。
pub(crate) const MARKET_EDIT_WARN: &str = "这是下载的词库，在线更新时会覆盖你的修改。";

/// 有坏行的库首次编辑前的提醒（整写会丢掉它们）。
pub(crate) fn bad_lines_warn(n: u64) -> String {
    format!("这个词库有 {n} 行格式不对，保存后这些行会被丢弃。")
}

/// 权重上限（与 §7 的相对档位一致）。
const WEIGHT_MAX: i64 = 9999;

/// 把编辑应用到全量词条上。修改 / 删除按原条目（文字、拼音、权重都相同）找第一条。
pub(crate) fn apply_edit(all: &mut Vec<UEntry>, edit: &EntryEdit) -> Result<(), String> {
    let gone = || "这条词条已不在文件里（可能在外面改过），请刷新后再试".to_string();
    match edit {
        EntryEdit::Add(e) => {
            if all.iter().any(|x| x.text == e.text && x.pinyin == e.pinyin) {
                return Err(format!("已有「{}」这一条", e.text));
            }
            all.push(e.clone());
        }
        EntryEdit::Replace { orig, new } => {
            let i = all.iter().position(|x| x == orig).ok_or_else(gone)?;
            let dup = all
                .iter()
                .enumerate()
                .any(|(j, x)| j != i && x.text == new.text && x.pinyin == new.pinyin);
            if dup {
                return Err(format!("已有「{}」这一条", new.text));
            }
            all[i] = new.clone();
        }
        EntryEdit::Remove(e) => {
            let i = all.iter().position(|x| x == e).ok_or_else(gone)?;
            all.remove(i);
        }
    }
    Ok(())
}

/// `universal.saveEntries` 的参数：缺省的拼音、权重不带。
pub(crate) fn save_payload(id: &str, all: &[UEntry]) -> Value {
    let entries: Vec<Value> = all
        .iter()
        .map(|e| {
            let mut v = json!({ "text": e.text });
            if let Some(p) = &e.pinyin {
                v["pinyin"] = json!(p);
            }
            if let Some(w) = e.weight {
                v["weight"] = json!(w);
            }
            v
        })
        .collect();
    json!({ "id": id, "entries": entries })
}

/// 对话框三个输入 → 词条。拼音归一成小写、单空格分隔；权重留空 = 缺省。
pub(crate) fn entry_from_form(text: &str, pinyin: &str, weight: &str) -> Result<UEntry, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("请输入文字".into());
    }
    if text.contains(['\t', '\n', '\r']) {
        return Err("文字里不能有制表符或换行".into());
    }
    let pinyin = pinyin.split_whitespace().collect::<Vec<_>>().join(" ");
    if !pinyin
        .chars()
        .all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '\'')
    {
        return Err("拼音只能是字母，音节之间用空格分开".into());
    }
    let weight = match weight.trim() {
        "" => None,
        w => match w.parse::<i64>() {
            Ok(n) if (0..=WEIGHT_MAX).contains(&n) => Some(n),
            _ => return Err(format!("权重是 0–{WEIGHT_MAX} 的整数，留空用默认")),
        },
    };
    Ok(UEntry {
        text: text.to_string(),
        pinyin: (!pinyin.is_empty()).then(|| pinyin.to_ascii_lowercase()),
        weight,
    })
}

/// 词条对话框的状态。
#[derive(Clone)]
pub struct EntryDialog {
    pub visible: Signal<bool>,
    pub title: Signal<String>,
    pub text: Signal<String>,
    pub pinyin: Signal<String>,
    pub weight: Signal<String>,
    pub error: Signal<String>,
    /// 正在改的原条目；`None` = 新增。
    editing: Rc<RefCell<Option<UEntry>>>,
    /// 本会话已确认过提醒的市场词库。
    acked: Rc<RefCell<HashSet<String>>>,
}

impl EntryDialog {
    pub fn new() -> Self {
        Self {
            visible: signal(false),
            title: signal(String::new()),
            text: signal(String::new()),
            pinyin: signal(String::new()),
            weight: signal(String::new()),
            error: signal(String::new()),
            editing: Rc::new(RefCell::new(None)),
            acked: Rc::new(RefCell::new(HashSet::new())),
        }
    }
}

impl Default for EntryDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl DictManagerState {
    /// 选中的库要不要先提醒（市场装的、或有坏行，且本会话还没确认过）：返回 (库 id, 提醒文案)。
    fn universal_needs_ack(&self) -> Option<(String, String)> {
        let d = self.selected_universal()?;
        if self.uni.edit.acked.borrow().contains(&d.id) {
            return None;
        }
        let mut warn = String::new();
        if d.market().is_some() {
            warn.push_str(MARKET_EDIT_WARN);
        }
        if d.bad_lines > 0 {
            warn.push_str(&bad_lines_warn(d.bad_lines));
        }
        (!warn.is_empty()).then_some((d.id, warn))
    }

    /// 需要提醒就弹确认框（`extra` 接在提醒之后）并返回 `true`。
    fn ask_ack(&self, next: AckNext, extra: &str) -> bool {
        let Some((id, warn)) = self.universal_needs_ack() else {
            return false;
        };
        *self.pending.borrow_mut() = Some(PendingAction::UniversalEditAck(id, next));
        self.confirm_msg.set(format!("{warn}{extra}"));
        self.confirm_visible.set(true);
        true
    }

    /// 提醒确认后：记下本会话已确认，接着做原来要做的事。
    pub(crate) fn ack_universal_edit(&self, id: &str, next: AckNext) {
        self.uni.edit.acked.borrow_mut().insert(id.to_string());
        match next {
            AckNext::OpenAdd => self.open_universal_add(),
            AckNext::OpenEdit(e) => self.open_universal_edit(&e),
            AckNext::Remove(e) => {
                self.save_universal_edit(&EntryEdit::Remove(e));
            }
        }
    }

    pub fn open_universal_add(&self) {
        if self.uni.current.get().is_none() || self.ask_ack(AckNext::OpenAdd, "仍要添加吗？")
        {
            return;
        }
        self.fill_entry_dialog("添加词条", None);
    }

    pub fn open_universal_edit(&self, e: &UEntry) {
        if self.ask_ack(AckNext::OpenEdit(e.clone()), "仍要修改吗？") {
            return;
        }
        self.fill_entry_dialog("修改词条", Some(e.clone()));
    }

    /// 表格第 `row` 行（本页下标）的词条。
    pub(crate) fn universal_row(&self, row: usize) -> Option<UEntry> {
        self.uni.items.borrow().get(row).cloned()
    }

    fn fill_entry_dialog(&self, title: &str, e: Option<UEntry>) {
        let d = &self.uni.edit;
        let e2 = e.clone().unwrap_or_default();
        d.title.set(title.to_string());
        d.text.set(e2.text);
        d.pinyin.set(e2.pinyin.unwrap_or_default());
        d.weight
            .set(e2.weight.map(|w| w.to_string()).unwrap_or_default());
        d.error.set(String::new());
        *d.editing.borrow_mut() = e;
        d.visible.set(true);
    }

    pub fn cancel_universal_edit(&self) {
        *self.uni.edit.editing.borrow_mut() = None;
        self.uni.edit.visible.set(false);
    }

    /// 对话框「确定」：校验后保存，成功关对话框；失败把原因写在对话框里。
    pub fn submit_universal_edit(&self) {
        let d = &self.uni.edit;
        let new = match entry_from_form(&d.text.get(), &d.pinyin.get(), &d.weight.get()) {
            Ok(e) => e,
            Err(e) => {
                d.error.set(e);
                return;
            }
        };
        let orig = d.editing.borrow().clone();
        let edit = match orig {
            Some(orig) if orig == new => {
                self.cancel_universal_edit();
                return;
            }
            Some(orig) => EntryEdit::Replace { orig, new },
            None => EntryEdit::Add(new),
        };
        match self.run_universal_edit(&edit) {
            Ok(()) => self.cancel_universal_edit(),
            Err(e) => d.error.set(e),
        }
    }

    /// 删除一条（先确认；市场词库的提醒并在同一个确认框里）。
    pub fn request_delete_universal_entry(&self, e: &UEntry) {
        let ask = format!("删除「{}」？", e.text);
        if self.ask_ack(AckNext::Remove(e.clone()), &ask) {
            return;
        }
        let Some(id) = self.uni.current.get() else {
            return;
        };
        // 已确认过提醒的市场词库与本地词库：普通删除确认。
        *self.pending.borrow_mut() = Some(PendingAction::UniversalEditAck(
            id,
            AckNext::Remove(e.clone()),
        ));
        self.confirm_msg
            .set(format!("确定删除「{}」？此操作不可恢复。", e.text));
        self.confirm_visible.set(true);
    }

    /// 保存一次编辑并提示结果。返回是否成功。
    pub(crate) fn save_universal_edit(&self, edit: &EntryEdit) -> bool {
        match self.run_universal_edit(edit) {
            Ok(()) => true,
            Err(e) => {
                self.notify_err(&e);
                false
            }
        }
    }

    /// 取全量、改、整写，成功后重取列表与词条。
    fn run_universal_edit(&self, edit: &EntryEdit) -> Result<(), String> {
        let id = self.uni.current.get().ok_or("没有选中的通用词库")?;
        let v = rpc::call_core(
            "universal.entries",
            &json!({ "id": id, "offset": 0, "limit": u32::MAX }),
        )
        .map_err(|e| format!("读取词条失败：{e}"))?;
        let (mut all, _) = parse_entries(&v);
        apply_edit(&mut all, edit)?;
        if all.is_empty() {
            return Err("这是最后一条，词库不能为空；不要这个库可以在中栏删除它".into());
        }
        rpc::call_core("universal.saveEntries", &save_payload(&id, &all))
            .map_err(|e| format!("保存失败：{e}"))?;
        self.notify_ok(match edit {
            EntryEdit::Add(_) => "已添加",
            EntryEdit::Replace { .. } => "已保存",
            EntryEdit::Remove(_) => "已删除",
        });
        self.reload();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SchemaInfo;

    fn e(text: &str, pinyin: Option<&str>, weight: Option<i64>) -> UEntry {
        UEntry {
            text: text.into(),
            pinyin: pinyin.map(str::to_string),
            weight,
        }
    }

    #[test]
    fn form_normalizes_pinyin_and_optional_weight() {
        assert_eq!(
            entry_from_form(" 深度求索 ", "  Shen  du qiu suo ", ""),
            Ok(e("深度求索", Some("shen du qiu suo"), None))
        );
        assert_eq!(
            entry_from_form("强依赖", "", "3000"),
            Ok(e("强依赖", None, Some(3000)))
        );
        assert_eq!(entry_from_form(" ", "", "").unwrap_err(), "请输入文字");
        assert_eq!(
            entry_from_form("a\tb", "", "").unwrap_err(),
            "文字里不能有制表符或换行"
        );
        assert_eq!(
            entry_from_form("词", "ci2", "").unwrap_err(),
            "拼音只能是字母，音节之间用空格分开"
        );
        for bad in ["-1", "10000", "x"] {
            assert_eq!(
                entry_from_form("词", "", bad).unwrap_err(),
                "权重是 0–9999 的整数，留空用默认"
            );
        }
    }

    #[test]
    fn apply_edit_adds_replaces_and_removes() {
        let mut all = vec![e("甲", Some("jia"), None), e("乙", None, Some(5))];
        apply_edit(&mut all, &EntryEdit::Add(e("丙", None, None))).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(
            apply_edit(&mut all, &EntryEdit::Add(e("甲", Some("jia"), Some(1)))).unwrap_err(),
            "已有「甲」这一条"
        );
        apply_edit(
            &mut all,
            &EntryEdit::Replace {
                orig: e("乙", None, Some(5)),
                new: e("乙", Some("yi"), Some(9)),
            },
        )
        .unwrap();
        assert_eq!(all[1], e("乙", Some("yi"), Some(9)));
        apply_edit(&mut all, &EntryEdit::Remove(e("甲", Some("jia"), None))).unwrap();
        assert_eq!(all[0].text, "乙");
        assert!(
            apply_edit(&mut all, &EntryEdit::Remove(e("甲", Some("jia"), None)))
                .unwrap_err()
                .contains("请刷新"),
        );
    }

    #[test]
    fn save_payload_omits_missing_fields() {
        let all = [e("甲", Some("jia"), Some(3)), e("乙", None, None)];
        assert_eq!(
            save_payload("terms", &all),
            json!({ "id": "terms", "entries": [
                { "text": "甲", "pinyin": "jia", "weight": 3 },
                { "text": "乙" }
            ]})
        );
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

    /// 停在「通用词库」域，选中本地的 computer-terms（mock 词条三条）。
    fn state() -> DictManagerState {
        let st = DictManagerState::new();
        *st.schemas.borrow_mut() = vec![SchemaInfo {
            id: "wubi86".into(),
            name: "五笔86".into(),
            kind: "codetable".into(),
            ..Default::default()
        }];
        st.domain.set(super::super::state::DOMAIN_UNIVERSAL);
        st.on_nav_changed();
        st
    }

    #[test]
    fn adding_saves_the_whole_list_plus_the_new_entry() {
        with_mock(|| {
            let st = state();
            st.open_universal_add();
            assert!(st.uni.edit.visible.get(), "本地库不提醒");
            st.uni.edit.text.set("大模型".into());
            st.uni.edit.pinyin.set("da mo xing".into());
            st.uni.edit.weight.set("5000".into());
            crate::rpc::take_mock_calls();
            st.submit_universal_edit();
            let calls = crate::rpc::take_mock_calls();
            let all: Vec<&Value> = calls
                .iter()
                .filter(|(m, _)| m == "universal.entries")
                .map(|(_, p)| p)
                .collect();
            assert_eq!(
                all[0],
                &json!({"id": "computer-terms", "offset": 0, "limit": u32::MAX}),
                "先取全量"
            );
            let save: Vec<&Value> = calls
                .iter()
                .filter(|(m, _)| m == "universal.saveEntries")
                .map(|(_, p)| p)
                .collect();
            assert_eq!(
                save,
                [&json!({"id": "computer-terms", "entries": [
                    { "text": "深度求索", "pinyin": "shen du qiu suo", "weight": 6000 },
                    { "text": "强依赖", "weight": 3000 },
                    { "text": "训练集" },
                    { "text": "大模型", "pinyin": "da mo xing", "weight": 5000 },
                ]})]
            );
            assert!(!st.uni.edit.visible.get());
            assert!(
                calls.iter().any(|(m, _)| m == "universal.list"),
                "保存后重取列表"
            );
        });
    }

    #[test]
    fn editing_replaces_weight_and_pinyin() {
        with_mock(|| {
            let st = state();
            let row = st.universal_row(1).unwrap();
            st.open_universal_edit(&row);
            assert_eq!(st.uni.edit.text.get(), "强依赖");
            assert_eq!(st.uni.edit.weight.get(), "3000");
            st.uni.edit.pinyin.set("qiang yi lai".into());
            st.uni.edit.weight.set("".into());
            crate::rpc::take_mock_calls();
            st.submit_universal_edit();
            let save = calls_of("universal.saveEntries");
            assert_eq!(
                save[0]["entries"][1],
                json!({ "text": "强依赖", "pinyin": "qiang yi lai" })
            );
        });
    }

    #[test]
    fn invalid_form_stays_open_with_the_reason() {
        with_mock(|| {
            let st = state();
            st.open_universal_add();
            st.uni.edit.text.set("深度求索".into());
            st.uni.edit.pinyin.set("shen du qiu suo".into());
            crate::rpc::take_mock_calls();
            st.submit_universal_edit();
            assert!(st.uni.edit.visible.get());
            assert_eq!(st.uni.edit.error.get(), "已有「深度求索」这一条");
            assert!(calls_of("universal.saveEntries").is_empty());
        });
    }

    #[test]
    fn deleting_asks_then_saves_without_the_entry() {
        with_mock(|| {
            let st = state();
            let row = st.universal_row(2).unwrap();
            st.request_delete_universal_entry(&row);
            assert_eq!(st.confirm_msg.get(), "确定删除「训练集」？此操作不可恢复。");
            crate::rpc::take_mock_calls();
            st.confirm_pending();
            let save = calls_of("universal.saveEntries");
            assert_eq!(save[0]["entries"].as_array().unwrap().len(), 2);
        });
    }

    /// 市场装的库：首次编辑先提醒，确认后才打开对话框；本会话之后不再提醒。
    #[test]
    fn market_dict_warns_once_per_session() {
        with_mock(|| {
            let st = state();
            st.select_universal("chengyu");
            st.open_universal_add();
            assert!(!st.uni.edit.visible.get());
            assert!(st.confirm_visible.get());
            assert_eq!(
                st.confirm_msg.get(),
                format!("{MARKET_EDIT_WARN}仍要添加吗？")
            );
            st.confirm_pending();
            assert!(st.uni.edit.visible.get(), "确认后打开对话框");
            st.cancel_universal_edit();
            let row = st.universal_row(0).unwrap();
            st.open_universal_edit(&row);
            assert!(st.uni.edit.visible.get(), "同一会话不再提醒");
        });
    }

    /// 有坏行的本地库：首次编辑先提醒会丢行，同会话只提醒一次。
    #[test]
    fn dict_with_bad_lines_warns_once_per_session() {
        with_mock(|| {
            let st = state();
            let mut l = st.uni.list.get();
            l.iter_mut()
                .find(|d| d.id == "computer-terms")
                .unwrap()
                .bad_lines = 3;
            st.uni.list.set(l);
            st.open_universal_add();
            assert!(!st.uni.edit.visible.get());
            assert_eq!(
                st.confirm_msg.get(),
                "这个词库有 3 行格式不对，保存后这些行会被丢弃。仍要添加吗？"
            );
            st.confirm_pending();
            assert!(st.uni.edit.visible.get(), "确认后打开对话框");
            st.cancel_universal_edit();
            st.open_universal_add();
            assert!(st.uni.edit.visible.get(), "同一会话不再提醒");
        });
    }

    #[test]
    fn market_dict_delete_folds_the_warning_into_one_confirm() {
        with_mock(|| {
            let st = state();
            st.select_universal("chengyu");
            let row = st.universal_row(0).unwrap();
            st.request_delete_universal_entry(&row);
            assert_eq!(
                st.confirm_msg.get(),
                format!("{MARKET_EDIT_WARN}删除「深度求索」？")
            );
            crate::rpc::take_mock_calls();
            st.confirm_pending();
            assert_eq!(calls_of("universal.saveEntries").len(), 1);
        });
    }

    #[test]
    fn cancelling_the_warning_does_nothing() {
        with_mock(|| {
            let st = state();
            st.select_universal("chengyu");
            st.open_universal_add();
            st.cancel_confirm();
            assert!(!st.uni.edit.visible.get());
            st.open_universal_add();
            assert!(st.confirm_visible.get(), "没确认过就还要提醒");
        });
    }
}
