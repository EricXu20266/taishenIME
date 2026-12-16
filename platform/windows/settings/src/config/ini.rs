//! `config.ini` 行级文档模型与 canonical 布局输出。
//!
//! `CANONICAL_LAYOUT` 是 `platform/windows/src/config_reader.cpp` 的
//! `SaveConfig` 的逐行镜像：键顺序、注释头、空行分节完全一致。
//! `render_canonical` 对新建文件逐字节复刻它。
//!
//! 已有文件走 `render_updated`：已知键就地改值，未知键 / 注释 / 空行
//! 原样保留，已迁移键删除。
//!
//! # 行尾
//!
//! 现有 `config.ini` 实测为 LF（`SaveConfig` 以 `std::ios::binary` 打开，
//! `"\n"` 不做转换）。本层统一写 [`LINE_ENDING`]，与 C++ 产物逐字节一致。

use std::collections::{BTreeMap, BTreeSet};

/// 行尾：与 `SaveConfig` 的 binary 写出一致（LF）。
pub const LINE_ENDING: &str = "\n";

/// canonical 布局的一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutLine {
    Comment(&'static str),
    Blank,
    Key(&'static str),
}

/// `SaveConfig` 的逐行镜像（73 个键）。
///
/// 单一真源：`crates/schema/ini_layout.toml`，由 `cargo run -p xtask -- codegen`
/// 生成 [`super::generated_layout`]；xtask 校验键集合与 `settings.toml` /
/// `config_reader.cpp` 同源不漂移。
pub use super::generated_layout::CANONICAL_LAYOUT;

/// 文档中的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// 空行。
    Blank,
    /// 注释行（保留原始行文本，含缩进）。
    Comment(String),
    /// `key=value`（`raw` 为原始行，未改动时原样回写）。
    Entry {
        raw: String,
        key: String,
        value: String,
    },
    /// 无法解析的行（无 `=`、空键等），原样回写。
    Raw(String),
}

impl Line {
    pub fn render(&self) -> String {
        match self {
            Line::Blank => String::new(),
            Line::Comment(raw) | Line::Raw(raw) => raw.clone(),
            Line::Entry { raw, .. } => raw.clone(),
        }
    }
}

/// `config.ini` 行级文档。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    lines: Vec<Line>,
}

impl Document {
    /// 按行解析（`\n` 分隔，容忍 `\r\n`）。
    pub fn parse(text: &str) -> Self {
        let mut parts: Vec<&str> = text.split('\n').collect();
        // 文件末尾的换行不产生额外空行。
        if parts.last() == Some(&"") {
            parts.pop();
        }
        let lines = parts
            .into_iter()
            .map(|raw| {
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    Line::Blank
                } else if trimmed.starts_with('#') {
                    Line::Comment(line.to_string())
                } else if let Some((left, right)) = trimmed.split_once('=') {
                    let key = left.trim();
                    if key.is_empty() {
                        Line::Raw(line.to_string())
                    } else {
                        Line::Entry {
                            raw: line.to_string(),
                            key: key.to_string(),
                            value: right.trim().to_string(),
                        }
                    }
                } else {
                    Line::Raw(line.to_string())
                }
            })
            .collect();
        Self { lines }
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// 取键值：多处出现时取最后一处（`LoadConfig` 顺序覆盖语义）。
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                Line::Entry { key: k, value, .. } if k == key => Some(value.as_str()),
                _ => None,
            })
            .next_back()
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

/// 全量 canonical 输出（新建文件路径）：逐字节复刻 `SaveConfig`。
pub fn render_canonical(entries: &[(&'static str, String)]) -> String {
    let values: BTreeMap<&str, &str> = entries
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let mut out = String::new();
    for line in CANONICAL_LAYOUT {
        match line {
            LayoutLine::Comment(text) => {
                out.push_str(text);
                out.push_str(LINE_ENDING);
            }
            LayoutLine::Blank => out.push_str(LINE_ENDING),
            LayoutLine::Key(key) => {
                out.push_str(key);
                out.push('=');
                out.push_str(values.get(key).copied().unwrap_or(""));
                out.push_str(LINE_ENDING);
            }
        }
    }
    out
}

/// 就地更新输出：已知键改值，未知键 / 注释 / 空行原样保留，已迁移键删除。
///
/// 文件缺某个 canonical 键时，插到它在 canonical 顺序中前驱键的下一行；
/// 没有前驱时插到首个键行之前。
pub fn render_updated(doc: &Document, entries: &[(&'static str, String)]) -> String {
    let values: BTreeMap<&str, &str> = entries
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();

    let mut out: Vec<Option<String>> = Vec::with_capacity(doc.lines.len());
    // canonical 键 → out 中的行号
    let mut index_of: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();

    for line in &doc.lines {
        match line {
            Line::Entry { key, raw, .. } => {
                if let Some((canonical_key, value)) = values.get_key_value(key.as_str()) {
                    index_of.insert(*canonical_key, out.len());
                    seen.insert(*canonical_key);
                    out.push(Some(format!("{canonical_key}={value}")));
                } else if super::keys::is_retired_ini_key(key) {
                    // 已迁移键：删除（写盘只保留新格式）。
                } else {
                    out.push(Some(raw.clone()));
                }
            }
            other => out.push(Some(other.render())),
        }
    }

    // 缺失键按 canonical 顺序插入。
    let canonical_keys: Vec<&'static str> = CANONICAL_LAYOUT
        .iter()
        .filter_map(|line| match line {
            LayoutLine::Key(key) => Some(*key),
            _ => None,
        })
        .collect();

    for (idx, key) in canonical_keys.iter().enumerate() {
        if seen.contains(key) {
            continue;
        }
        let pos = match idx.checked_sub(1) {
            Some(prev_idx) => canonical_keys[..=prev_idx]
                .iter()
                .rev()
                .find_map(|prev| index_of.get(prev).copied())
                .map(|p| p + 1),
            None => None,
        };
        let pos = pos.unwrap_or_else(|| first_entry_position(&out));
        insert_at(
            &mut out,
            &mut index_of,
            pos,
            key,
            values.get(key).copied().unwrap_or(""),
        );
        seen.insert(key);
    }

    let mut text = String::new();
    for line in out.into_iter().flatten() {
        text.push_str(&line);
        text.push_str(LINE_ENDING);
    }
    text
}

fn first_entry_position(out: &[Option<String>]) -> usize {
    out.iter()
        .position(|line| {
            line.as_deref()
                .map(|text| {
                    let trimmed = text.trim();
                    !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed.contains('=')
                })
                .unwrap_or(false)
        })
        .unwrap_or(out.len())
}

fn insert_at(
    out: &mut Vec<Option<String>>,
    index_of: &mut BTreeMap<&'static str, usize>,
    pos: usize,
    key: &'static str,
    value: &str,
) {
    for idx in index_of.values_mut() {
        if *idx >= pos {
            *idx += 1;
        }
    }
    out.insert(pos, Some(format!("{key}={value}")));
    index_of.insert(key, pos);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_layout_has_73_keys() {
        let keys: Vec<&str> = CANONICAL_LAYOUT
            .iter()
            .filter_map(|line| match line {
                LayoutLine::Key(key) => Some(*key),
                _ => None,
            })
            .collect();
        assert_eq!(keys.len(), 73);
        let unique: BTreeSet<&str> = keys.iter().copied().collect();
        assert_eq!(unique.len(), 73, "canonical 键重复");
    }

    #[test]
    fn parse_keeps_unknown_and_comment_lines() {
        let text = "# head\n\nfoo_bar=123\ncandidate_count = 9\n";
        let doc = Document::parse(text);
        assert_eq!(doc.lines().len(), 4);
        assert_eq!(doc.get("foo_bar"), Some("123"));
        assert_eq!(doc.get("candidate_count"), Some("9"));
    }

    #[test]
    fn duplicate_key_takes_last_value() {
        let doc = Document::parse("candidate_count=3\ncandidate_count=11\n");
        assert_eq!(doc.get("candidate_count"), Some("11"));
    }

    #[test]
    fn crlf_is_normalized_on_parse() {
        let doc = Document::parse("# c\r\ncandidate_count=5\r\n");
        assert_eq!(doc.lines().len(), 2);
        assert_eq!(doc.get("candidate_count"), Some("5"));
    }

    #[test]
    fn render_preserves_unknown_entry_raw_format() {
        let doc = Document::parse("foo_bar = 123\n");
        let entries = vec![("candidate_count", "7".to_string())]
            .into_iter()
            .map(|(k, v)| (k, v))
            .collect::<Vec<_>>();
        let text = render_updated(&doc, &entries);
        assert!(text.contains("foo_bar = 123"), "未知键原样保留：{text}");
    }
}
