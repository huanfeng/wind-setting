//! 配置树里旧的类型级键（`schema.codetable|pinyin|mix|english.*`）的**读取点守门**。
//!
//! core 取消了类型级全局设置：这几段在配置树里只是默认基线，真正生效的是各方案自己的设置
//! （`schema.getSettings` 的 effective）。生产代码用 `cfg.get_bool("schema.codetable.x")`
//! 这类读法拿到的永远是默认值，用户在方案里改了也不会反映——配了不生效，且在没有方案级
//! 设置的开发机上复现不出来。
//!
//! 约束：`src/` 生产代码不得用 `get_path/get_str/get_bool/get_f64/get_u64/get_i64/
//! get_array/get_object` 以字面键读这四段。要生效值走方案设置快照；确需读基线的行尾写
//! `fold-gate:allow 原因`。
//!
//! 钉不住：键由变量或 `format!` 拼出来的读取；首个 `#[cfg(test)]` 之后的内容不计。

use std::path::{Path, PathBuf};

const ACCESSORS: [&str; 8] = [
    "get_path",
    "get_str",
    "get_bool",
    "get_f64",
    "get_u64",
    "get_i64",
    "get_array",
    "get_object",
];
const SEGMENTS: [&str; 4] = ["codetable", "pinyin", "mix", "english"];

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs")
            && !p.to_string_lossy().ends_with("_tests.rs")
        {
            out.push(p);
        }
    }
}

/// 文本里被守门的读取调用的起点：`get_x("schema.<段>.` 或 `get_x("schema.<段>"`。
fn gated_read_starts(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for acc in ACCESSORS {
        for seg in SEGMENTS {
            let head = format!("{acc}(\"schema.{seg}");
            for (i, _) in text.match_indices(&head) {
                if matches!(text[i + head.len()..].chars().next(), Some('.') | Some('"')) {
                    out.push(i);
                }
            }
        }
    }
    out
}

fn offenders(src: &str, file: &str) -> Vec<String> {
    let lines: Vec<&str> = src.lines().collect();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("#[cfg(test)]") {
            break;
        }
        // 豁免标记写在本行行尾，或单独占上一行（格式化器会把行尾注释挪到下一行）。
        let allowed = line.contains("fold-gate:allow")
            || i.checked_sub(1).is_some_and(|j| {
                lines[j].trim_start().starts_with("//") && lines[j].contains("fold-gate:allow")
            });
        if line.trim_start().starts_with("//") || allowed {
            continue;
        }
        // 与下一行并看：`get_object(\n    "schema.pinyin")` 这种折行也要抓到。
        let joined = match lines.get(i + 1) {
            Some(next) => format!("{} {}", line.trim_end(), next.trim()),
            None => line.to_string(),
        };
        let joined = joined.replace("( \"", "(\"");
        // 起点必须落在本行内，否则上一行的折行读取会连累下一行重复报。
        if gated_read_starts(&joined)
            .iter()
            .any(|&p| p < line.trim_end().len())
        {
            hits.push(format!("{file}:{}: {}", i + 1, line.trim()));
        }
    }
    hits
}

#[test]
fn no_production_code_reads_type_level_schema_keys_from_the_tree() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rs_files(&src_dir, &mut files);
    assert!(
        files.len() > 50,
        "只扫到 {} 个文件，路径可能不对",
        files.len()
    );
    let mut hits = Vec::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else {
            continue;
        };
        hits.extend(offenders(&src, &f.display().to_string()));
    }
    assert!(
        hits.is_empty(),
        "以下代码从配置树读了类型级旧键，拿到的是默认基线而不是方案的生效值；\
         请改用方案设置快照，确需读基线则行尾写 `fold-gate:allow 原因`：\n{}",
        hits.join("\n")
    );
}

/// 扫描器自检：抓真读取（含折行），不抓清单键查询 / 同前缀兄弟段 / 注释 / 豁免 / 测试段。
#[test]
fn scanner_flags_tree_reads_only() {
    let f = "x.rs";
    assert_eq!(
        offenders(
            "let v = cfg.get_bool(\"schema.codetable.top_code_commit\");\n",
            f
        )
        .len(),
        1
    );
    assert_eq!(
        offenders("let v = cfg.get_object(\n    \"schema.pinyin\");\n", f).len(),
        1
    );
    assert!(
        offenders("let a = cfg.get_array(\"schema.mix_modes\");\n", f).is_empty(),
        "兄弟键 mix_modes"
    );
    assert!(
        offenders("let it = m.get(\"schema.codetable.top_code_commit\");\n", f).is_empty(),
        "清单查询不是配置树读取"
    );
    assert!(offenders("// cfg.get_bool(\"schema.mix.x\")\n", f).is_empty());
    assert!(
        offenders(
            "cfg.get_object(\"schema.pinyin\"); // fold-gate:allow 基线\n",
            f
        )
        .is_empty()
    );
    assert!(
        offenders(
            "#[cfg(test)]\nmod t { fn a() { cfg.get_bool(\"schema.english.x\"); } }\n",
            f
        )
        .is_empty()
    );
}
