//! 「常用按键功能」对话框：把用户常问的几个按键功能做成开关，一键写进自定义按键。
//!
//! 它**不是第三张表**，只是「全局自定义按键」（`keys.key_actions`）与「全局自定义输入中
//! 按键」（`keys.session_actions`）的快捷写入口：开关打开 = 往对应那张表里写一条绑定，关闭
//! = 把那条删掉。绑定落在同一份工作态里，保存与脏判定都走那两张表原有的通路，这里不另存
//! 任何东西；想改键或换功能，回那两个对话框改。
//!
//! # 开关状态从哪来
//!
//! 每次那两张表变化（含用户在别的对话框里手改）都从表里重算：某个功能的全部槽位
//! 与预期值**逐字相同**才算「已开启」。槽位上已有别的绑定时开关显示为关，并在下面提示
//! 「开启会改掉它」——不静默覆盖用户自己配的东西。
//!
//! 关闭只删**与预期值相同**的槽位：用户后来把那个键改成了别的功能，就不是本功能的了。
//!
//! # 加新功能
//!
//! 在 [`FEATURES`] 末尾加一项：标题、一句话说明、要写的槽位。槽位的功能值必须是对应表
//! 认得的值（守门测试 `feature_verbs_are_known_to_the_tables` 会查）。

use std::rc::Rc;

use windui::prelude::*;

use super::key_binding::{CMD_UNDO_COMMIT, command_verb_label, key_display, session_verb_label};
use super::schema_key_actions::KeyActionFields;
use super::session_actions::SessionActionFields;

const DIALOG_W: i32 = 640;
const DIALOG_H: i32 = 290;

/// 顶部说明。⛔ 单行字面量。
const INTRO: &str = "此页的配置只是辅助生成自定义按键的配置，具体的细节请在「全局自定义按键」「全局自定义输入中按键」中设置。";

/// 这个槽位写进哪张表。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Table {
    /// `keys.key_actions`：空闲与输入中都生效。
    Lead,
    /// `keys.session_actions`：只在有编码或候选时生效。
    Session,
}

/// 一条要写的绑定。
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub table: Table,
    pub key: &'static str,
    pub verb: &'static str,
}

/// 一个常用功能。
#[derive(Clone, Copy, Debug)]
pub struct Feature {
    pub title: &'static str,
    /// 一句话说明，写清楚「按什么键、发生什么、替掉了什么」。
    pub desc: &'static str,
    pub slots: &'static [Slot],
    /// 依赖「翻页时展开候选」（`ui.candidate.grid_expand`）：没开时功能写进去也不起作用，
    /// 对话框里据此给出指路提示。
    pub needs_grid_expand: bool,
}

/// 常用功能清单。以后要加，往后续。
pub const FEATURES: &[Feature] = &[
    Feature {
        title: "Shift + Backspace 撤销上次上屏",
        desc: "刚上屏的文字，按 Shift+Backspace 整段撤回，不用一个字一个字退格。",
        slots: &[Slot {
            table: Table::Lead,
            key: "shift+backspace",
            verb: CMD_UNDO_COMMIT,
        }],
        needs_grid_expand: false,
    },
    Feature {
        title: "输入时 Tab 键清空编码",
        desc: "正在打字时按 Tab 放弃这一段输入（同 Esc）；没有输入时 Tab 仍交给程序。会替掉 Tab 原有的高亮移动。",
        slots: &[Slot {
            table: Table::Session,
            key: "tab",
            verb: "cancel",
        }],
        needs_grid_expand: false,
    },
    Feature {
        title: "Ctrl 键显示 / 收起高亮项提示",
        desc: "输入时单按一下 Ctrl（左右都行），显示或收起当前高亮候选的悬停提示。",
        slots: &[
            Slot {
                table: Table::Session,
                key: "lctrl",
                verb: "toggle_tip",
            },
            Slot {
                table: Table::Session,
                key: "rctrl",
                verb: "toggle_tip",
            },
        ],
        needs_grid_expand: false,
    },
];

/// 「提示按键」下拉的一档：选中时要写进「自定义输入中按键」的按键槽位（动词恒为 `toggle_tip`）。
pub struct TipKeyOption {
    pub label: &'static str,
    pub slots: &'static [&'static str],
}

/// 提示按键的动词。
pub const TIP_VERB: &str = "toggle_tip";

/// 提示按键下拉的选项，首项「无」。⚠️ 顺序即匹配优先级：「任一 Ctrl」在「左 Ctrl」之前，
/// 两键都绑了时才显示为「任一 Ctrl」。
pub const TIP_KEY_OPTIONS: &[TipKeyOption] = &[
    TipKeyOption {
        label: "无",
        slots: &[],
    },
    TipKeyOption {
        label: "任一 Ctrl",
        slots: &["lctrl", "rctrl"],
    },
    TipKeyOption {
        label: "左 Ctrl",
        slots: &["lctrl"],
    },
    TipKeyOption {
        label: "右 Ctrl",
        slots: &["rctrl"],
    },
    TipKeyOption {
        label: "Tab",
        slots: &["tab"],
    },
    TipKeyOption {
        label: "F1",
        slots: &["f1"],
    },
    TipKeyOption {
        label: "F2",
        slots: &["f2"],
    },
    TipKeyOption {
        label: "F3",
        slots: &["f3"],
    },
    TipKeyOption {
        label: "F4",
        slots: &["f4"],
    },
];

/// 按表里当前绑定算出下拉选中哪档：某档全部槽位都是 `toggle_tip` 才算，都不满足为「无」（0）。
pub fn tip_key_index(get: &dyn Fn(&str) -> Option<String>) -> usize {
    TIP_KEY_OPTIONS
        .iter()
        .position(|o| {
            !o.slots.is_empty() && o.slots.iter().all(|k| get(k).as_deref() == Some(TIP_VERB))
        })
        .unwrap_or(0)
}

/// 选中某档：先删掉所有候选键里值恰为 `toggle_tip` 的条目（绑成别的功能的不动），再写新档槽位。
pub fn apply_tip_key(
    idx: usize,
    get: &dyn Fn(&str) -> Option<String>,
    set: &dyn Fn(&str, Option<&str>),
) {
    for k in TIP_KEY_OPTIONS.iter().flat_map(|o| o.slots) {
        if get(k).as_deref() == Some(TIP_VERB) {
            set(k, None);
        }
    }
    if let Some(o) = TIP_KEY_OPTIONS.get(idx) {
        for k in o.slots {
            set(k, Some(TIP_VERB));
        }
    }
}

/// 「提示按键」下拉：不绑配置键，直接读写「自定义输入中按键」表的工作态，保存走那张表的 writer。
/// 表变化（含在别的对话框里改）时按表重算；用户选了新值时写回表。
pub fn build_tip_key_select(table: SessionActionFields) -> Element {
    use std::cell::Cell;

    let labels: Vec<&str> = TIP_KEY_OPTIONS.iter().map(|o| o.label).collect();
    let read = {
        let t = table.clone();
        move || tip_key_index(&|k| t.binding(k))
    };
    let init = read();
    let sig = signal(init);
    // 下拉信号与表已对齐的那一档：信号偏离它 = 用户刚选了新值；否则偏离的是表，信号要跟表走。
    let synced = Rc::new(Cell::new(init));

    let t = table.clone();
    let effect = crate::pages::dict::reactive::reactive_effect(
        move || {
            t.rows_version()
                .wrapping_mul(1_000_003)
                .wrapping_add(sig.version())
        },
        move || {
            if sig.get() != synced.get() {
                apply_tip_key(sig.get(), &|k| table.binding(k), &|k, v| {
                    table.set_binding(k, v)
                });
                synced.set(sig.get());
            } else {
                let want = read();
                if sig.get() != want {
                    sig.set(want);
                }
                synced.set(want);
            }
        },
    );
    Element::row()
        .cross(Align::Center)
        .child(Element::dropdown(labels, sig).min_width(crate::manifest::CTRL_W))
        .child(effect)
}

/// 一个功能此刻的状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeatureState {
    /// 所有槽位都与预期值相同。
    On,
    /// 没有任何槽位被占用。
    Off,
    /// 有槽位已被绑成别的功能：开关显示为关，开启会改掉它。内容是给人看的描述。
    Overrides(String),
}

/// 按「查某表某键当前绑定」的函数算出功能状态。纯函数，便于测试。
pub fn feature_state(f: &Feature, get: &dyn Fn(Table, &str) -> Option<String>) -> FeatureState {
    let mut all_match = true;
    let mut taken: Vec<String> = Vec::new();
    for s in f.slots {
        match get(s.table, s.key) {
            Some(v) if v == s.verb => {}
            Some(v) => {
                all_match = false;
                taken.push(format!(
                    "{}（{}）",
                    key_display(s.key),
                    verb_text(s.table, &v)
                ));
            }
            None => all_match = false,
        }
    }
    if all_match {
        FeatureState::On
    } else if taken.is_empty() {
        FeatureState::Off
    } else {
        FeatureState::Overrides(taken.join("、"))
    }
}

/// 开 / 关一个功能。开：每个槽位写成预期值；关：只删与预期值相同的槽位。
pub fn apply_feature(
    f: &Feature,
    on: bool,
    get: &dyn Fn(Table, &str) -> Option<String>,
    set: &dyn Fn(Table, &str, Option<&str>),
) {
    for s in f.slots {
        if on {
            set(s.table, s.key, Some(s.verb));
        } else if get(s.table, s.key).as_deref() == Some(s.verb) {
            set(s.table, s.key, None);
        }
    }
}

/// 功能值 → 给人看的名字；认不出就原样显示。
fn verb_text(table: Table, verb: &str) -> String {
    match table {
        Table::Lead => command_verb_label(verb).unwrap_or_else(|| verb.to_string()),
        Table::Session => session_verb_label(verb).unwrap_or_else(|| verb.to_string()),
    }
}

/// 对话框的运行环境：两张表的工作态（可能被「定制版」隐藏而缺一张），以及展开开关的读取。
#[derive(Clone)]
pub struct CommonKeysEnv {
    pub key_actions: Option<KeyActionFields>,
    pub session_actions: Option<SessionActionFields>,
    /// 「翻页时展开候选」此刻是否开着。
    pub grid_expand_on: Rc<dyn Fn() -> bool>,
    /// 那一项在设置里的位置（`外观 › 候选窗`），用于指路。
    pub grid_expand_where: String,
}

impl CommonKeysEnv {
    fn get(&self, t: Table, key: &str) -> Option<String> {
        match t {
            Table::Lead => self.key_actions.as_ref()?.binding(key),
            Table::Session => self.session_actions.as_ref()?.binding(key),
        }
    }

    fn set(&self, t: Table, key: &str, verb: Option<&str>) {
        match t {
            Table::Lead => {
                if let Some(f) = &self.key_actions {
                    f.set_binding(key, verb);
                }
            }
            Table::Session => {
                if let Some(f) = &self.session_actions {
                    f.set_binding(key, verb);
                }
            }
        }
    }

    /// 两张表的行版本合并：任一变化就要重算开关。
    fn version(&self) -> u64 {
        let a = self.key_actions.as_ref().map_or(0, |f| f.rows_version());
        let b = self
            .session_actions
            .as_ref()
            .map_or(0, |f| f.rows_version());
        a.wrapping_mul(1_000_003).wrapping_add(b)
    }

    /// 这个功能要写的表都在（没被隐藏）才给。
    fn available(&self, f: &Feature) -> bool {
        f.slots.iter().all(|s| match s.table {
            Table::Lead => self.key_actions.is_some(),
            Table::Session => self.session_actions.is_some(),
        })
    }
}

/// 构建对话框。内容是即时生效的开关，底部只有「关闭」。
pub fn build_dialog(visible: Signal<bool>, env: CommonKeysEnv) -> Element {
    let mut rows = Element::col().width_match();
    let mut first = true;
    let mut syncs: Vec<Rc<dyn Fn()>> = Vec::new();

    for f in FEATURES.iter().filter(|f| env.available(f)) {
        let on = signal(false);
        let desc = signal(f.desc.to_string());

        let (e_sync, f_sync) = (env.clone(), *f);
        syncs.push(Rc::new(move || {
            let state = feature_state(&f_sync, &|t, k| e_sync.get(t, k));
            let mut text = f_sync.desc.to_string();
            if let FeatureState::Overrides(what) = &state {
                text.push_str(&format!(" 目前 {what} 已有设置，开启会改成本功能。"));
            }
            if f_sync.needs_grid_expand && !(e_sync.grid_expand_on)() {
                text.push_str(&format!(
                    " 还需要在「{}」里打开「翻页时展开候选」，否则按 ↓ 只会翻页。",
                    e_sync.grid_expand_where
                ));
            }
            let want = state == FeatureState::On;
            if on.get() != want {
                on.set(want);
            }
            if desc.get() != text {
                desc.set(text);
            }
        }));

        let (e_get, e_set, f_apply) = (env.clone(), env.clone(), *f);
        let switch = Element::switch(on).on_switch_change(move |_ctx, want| {
            apply_feature(&f_apply, want, &|t, k| e_get.get(t, k), &|t, k, v| {
                e_set.set(t, k, v)
            });
        });

        if !first {
            rows = rows.child(crate::widgets::row_divider());
        }
        first = false;
        rows = rows.child(crate::widgets::card_pad(
            crate::widgets::setting_row_desc_signal(f.title, desc, switch),
        ));
    }

    // 表变化（含别处改动）与每次打开对话框时重算：展开开关在别的页改了，这里也要跟上。
    let (e_ver, vis) = (env.clone(), visible);
    let effect = crate::pages::dict::reactive::reactive_effect(
        move || e_ver.version().wrapping_add(vis.version()),
        move || {
            for s in &syncs {
                s();
            }
        },
    );

    let content = Element::col()
        .width_match()
        .padding_xy(0, 2)
        .child(crate::widgets::card_pad(
            crate::manifest::dialog_notice_row(signal(INTRO.to_string())),
        ))
        .child(crate::widgets::row_divider())
        .child(rows)
        .child(effect);

    crate::dialogs::field_dialogs::build_group_dialog_shell_dyn_sized(
        visible,
        signal("常用按键功能".to_string()),
        content,
        Vec::new(),
        DIALOG_W,
        DIALOG_H,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// 假的两张表：`(表, 键) → 功能值`。
    #[derive(Default)]
    struct Fake(RefCell<HashMap<(u8, String), String>>);

    fn t(t: Table) -> u8 {
        match t {
            Table::Lead => 0,
            Table::Session => 1,
        }
    }

    impl Fake {
        fn get(&self, tb: Table, k: &str) -> Option<String> {
            self.0.borrow().get(&(t(tb), k.to_string())).cloned()
        }
        fn set(&self, tb: Table, k: &str, v: Option<&str>) {
            let key = (t(tb), k.to_string());
            match v {
                Some(v) => {
                    self.0.borrow_mut().insert(key, v.to_string());
                }
                None => {
                    self.0.borrow_mut().remove(&key);
                }
            }
        }
    }

    fn feature(title: &str) -> &'static Feature {
        FEATURES
            .iter()
            .find(|f| f.title.contains(title))
            .expect(title)
    }

    /// 开启写全部槽位，关闭删全部槽位，状态随之翻转。
    #[test]
    fn toggle_writes_and_removes_every_slot() {
        let fake = Fake::default();
        let f = feature("Ctrl 键");
        let (g, s) = (
            |t: Table, k: &str| fake.get(t, k),
            |t: Table, k: &str, v: Option<&str>| fake.set(t, k, v),
        );
        assert_eq!(feature_state(f, &g), FeatureState::Off);
        apply_feature(f, true, &g, &s);
        assert_eq!(
            fake.get(Table::Session, "lctrl").as_deref(),
            Some("toggle_tip")
        );
        assert_eq!(
            fake.get(Table::Session, "rctrl").as_deref(),
            Some("toggle_tip")
        );
        assert_eq!(feature_state(f, &g), FeatureState::On);
        apply_feature(f, false, &g, &s);
        assert_eq!(feature_state(f, &g), FeatureState::Off);
        assert!(fake.0.borrow().is_empty());
    }

    /// ★ 槽位上已有别的绑定：显示为「会覆盖」而不是已开启；关闭时不删用户自己配的。
    #[test]
    fn foreign_binding_is_reported_and_not_removed_on_off() {
        let fake = Fake::default();
        let f = feature("Tab 键");
        fake.set(Table::Session, "tab", Some("page_next"));
        let (g, s) = (
            |t: Table, k: &str| fake.get(t, k),
            |t: Table, k: &str, v: Option<&str>| fake.set(t, k, v),
        );
        match feature_state(f, &g) {
            FeatureState::Overrides(w) => assert!(w.contains("下一页"), "{w}"),
            other => panic!("应提示覆盖，实际 {other:?}"),
        }
        apply_feature(f, false, &g, &s);
        assert_eq!(
            fake.get(Table::Session, "tab").as_deref(),
            Some("page_next"),
            "关闭不能删掉不是本功能写的绑定"
        );
        apply_feature(f, true, &g, &s);
        assert_eq!(feature_state(f, &g), FeatureState::On, "开启会改成本功能");
    }

    /// 只配了双槽位功能的一半（如只有左 Ctrl）：不算开启，也不算被占用。
    #[test]
    fn half_configured_feature_is_off() {
        let fake = Fake::default();
        let f = feature("Ctrl 键");
        fake.set(Table::Session, "lctrl", Some("toggle_tip"));
        let g = |t: Table, k: &str| fake.get(t, k);
        assert_eq!(feature_state(f, &g), FeatureState::Off);
    }

    /// 守门：清单里的功能值必须是两张表认得的值，键名必须是该表的合法键。
    /// 拼错了配上也不生效，而 core 只在日志里 warn 一句。
    #[test]
    fn feature_verbs_are_known_to_the_tables() {
        for f in FEATURES {
            assert!(
                !f.title.is_empty() && !f.desc.is_empty(),
                "{} 要有说明",
                f.title
            );
            for s in f.slots {
                match s.table {
                    Table::Lead => {
                        assert!(
                            super::super::key_binding::is_command(s.verb),
                            "{}：Lead 槽位这里只放命令，实际 {}",
                            f.title,
                            s.verb
                        );
                        assert!(
                            command_verb_label(s.verb).is_some(),
                            "{} 的命令要有名字",
                            f.title
                        );
                    }
                    Table::Session => {
                        assert!(
                            session_verb_label(s.verb).is_some(),
                            "{}：会话动词 {} 不在选择器值域里",
                            f.title,
                            s.verb
                        );
                    }
                }
            }
        }
    }

    /// 提示按键：选任一 Ctrl 写两条；换档先清掉旧的 toggle_tip，别的功能的绑定不动。
    #[test]
    fn tip_key_select_writes_and_clears_only_toggle_tip() {
        let fake = Fake::default();
        let g = |k: &str| fake.get(Table::Session, k);
        let s = |k: &str, v: Option<&str>| fake.set(Table::Session, k, v);
        let idx = |label: &str| {
            TIP_KEY_OPTIONS
                .iter()
                .position(|o| o.label == label)
                .unwrap()
        };
        assert_eq!(tip_key_index(&g), 0);
        fake.set(Table::Session, "tab", Some("page_next"));
        apply_tip_key(idx("任一 Ctrl"), &g, &s);
        assert_eq!(tip_key_index(&g), idx("任一 Ctrl"));
        apply_tip_key(idx("右 Ctrl"), &g, &s);
        assert_eq!(fake.get(Table::Session, "lctrl"), None);
        assert_eq!(tip_key_index(&g), idx("右 Ctrl"));
        // 目标键被别的功能占着：覆盖；选「无」只删 toggle_tip。
        apply_tip_key(idx("Tab"), &g, &s);
        assert_eq!(fake.get(Table::Session, "rctrl"), None);
        assert_eq!(tip_key_index(&g), idx("Tab"));
        apply_tip_key(0, &g, &s);
        assert_eq!(tip_key_index(&g), 0);
        assert!(fake.get(Table::Session, "tab").is_none());
        // 半配（仅 lctrl）= 左 Ctrl；别的功能绑在 f1 上不算。
        fake.set(Table::Session, "lctrl", Some(TIP_VERB));
        fake.set(Table::Session, "f1", Some("cancel"));
        assert_eq!(tip_key_index(&g), idx("左 Ctrl"));
        apply_tip_key(0, &g, &s);
        assert_eq!(fake.get(Table::Session, "f1").as_deref(), Some("cancel"));
    }
}
