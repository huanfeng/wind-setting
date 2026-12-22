//! 解释核心返回的显示规则。预览仅针对当前表，按首选词估算。
use super::EmojiUi;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DisplayMode {
    Off,
    After,
    Tail,
    Comment,
}

impl EmojiUi {
    pub(super) fn load_preview_settings(self, data: &Value) {
        // 注释走模板，和候选追加的 scope、maxHosts 无关。
        self.mode.set(if data["maxPerWord"] == 0 {
            DisplayMode::Off
        } else if data["showAs"] == "comment" {
            DisplayMode::Comment
        } else if data["scope"] == "off" || data["maxHosts"] == 0 {
            DisplayMode::Off
        } else if data["showAs"] == "tail" {
            DisplayMode::Tail
        } else {
            DisplayMode::After
        });
        self.min_chars
            .set(data["minChars"].as_u64().unwrap_or(2) as usize);
        self.limit
            .set(data["maxPerWord"].as_u64().unwrap_or(3) as usize);
    }

    pub(super) fn too_short(self) -> bool {
        let len = self.word.with(|s| s.trim().chars().count());
        len > 0 && len < self.min_chars.get()
    }

    pub(super) fn refresh_preview(self) {
        self.hint.set(if !self.module_on.get() {
            "此表未启用，仅供预览。".into()
        } else if !self.enabled.get() {
            "已启用此表，但 Emoji/OpenCC 总开关未开。".into()
        } else {
            "仅预览本表，假设此词为首选。拖动手柄可以排序。".into()
        });
        let word = self.word.get();
        let word = word.trim();
        let mode = self.mode.get();
        let text = if word.is_empty() {
            "输入候选词后预览".to_string()
        } else if self.too_short() {
            format!("「{word}」少于 {} 字，暂不显示符号", self.min_chars.get())
        } else if mode == DisplayMode::Off {
            "当前设置不追加符号".into()
        } else {
            let mut seen = std::collections::HashSet::new();
            let mut text = match mode {
                DisplayMode::Comment => format!("{word}  ·  灰色注释"),
                DisplayMode::Tail => format!("1  {word}    …    列表末尾（常用候选后）"),
                _ => format!("1  {word}"),
            };
            if mode != DisplayMode::Comment {
                seen.insert(word.replace('\u{fe0f}', ""));
            }
            // 仅显示时按核心的候选/注释规则拆分，草稿仍保留 OpenCC 原文。
            let symbols = self.symbols.get();
            for (i, s) in symbols
                .iter()
                .flat_map(|v| v.split_whitespace())
                .filter(|s| seen.insert(s.replace('\u{fe0f}', "")))
                .enumerate()
            {
                if i >= self.limit.get() {
                    text.push_str("    …（达到上限）");
                    break;
                }
                if mode == DisplayMode::After {
                    text.push_str(&format!("     {}  {}", i + 2, s));
                } else {
                    text.push_str("  ");
                    text.push_str(s);
                }
            }
            text
        };
        self.preview.set(text);
    }
}
