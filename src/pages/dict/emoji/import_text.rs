//! 手填时接受「词 → 符号」；已有 Tab 的标准 OpenCC 行、注释和行结束符原样保留。
pub(crate) fn opencc_text(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    for line in input.split_inclusive(['\r', '\n']) {
        let trimmed = line.trim_start_matches('\u{feff}').trim_start();
        if !line.contains('\t')
            && !trimmed.starts_with('#')
            && !trimmed.starts_with("---")
            && let Some((word, values)) = line.split_once(" → ")
        {
            text.push_str(word);
            text.push('\t');
            text.push_str(values);
        } else {
            text.push_str(line);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keep_opencc_bytes_and_convert_only_explicit_arrows() {
        let exact = "\u{feff}# 注释 → 原样\r\n方向\t← → ↑ ↓\r\n";
        assert_eq!(opencc_text(exact), exact);
        assert_eq!(
            opencc_text("温度 → ℃ ℉\n# x → y\n方向 → → ←\r\n"),
            "温度\t℃ ℉\n# x → y\n方向\t→ ←\r\n"
        );
        assert_eq!(opencc_text("温度℃ ℉"), "温度℃ ℉");
    }
}
