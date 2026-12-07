//! 多音字误读表只读快照（精确键查询，确定性 `BTreeMap`，上限受控）。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use protocol::Hash128;

use crate::common::CommonLexicon;
use crate::hash::Sha256;
use crate::snapshot::PolyphoneEntry;
use crate::system::SystemLexicon;

/// 多音字误读表最大词条上限。
pub const POLYPHONE_MISREAD_MAX_ENTRIES: usize = 20_000;

/// 纯 ASCII 拼音 `v`/`u` 规范化（与 `engine::pinyin::normalize_v` 逐字一致）：
/// `jv/qv/xv/yv → ju/qu/xu/yu`，`lue/nue → lve/nve`。
pub fn normalize_v_key(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == 'v' && i > 0 && "jqxy".contains(chars[i - 1]) {
            out.push('u');
        } else if (c == 'l' || c == 'n')
            && i + 2 < chars.len()
            && chars[i + 1] == 'u'
            && chars[i + 2] == 'e'
        {
            out.push(c);
            out.push('v');
            i += 2;
            continue;
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

pub fn normalize_polyphone_key(raw: &str) -> String {
    let stripped: String = raw
        .trim()
        .bytes()
        .filter(|b| b.is_ascii_alphabetic())
        .map(|b| (b as char).to_ascii_lowercase())
        .collect();
    normalize_v_key(&stripped)
}

fn is_ascii_pinyin_col(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphabetic() || b == b'\'')
}

/// 不可变多音字误读表只读快照。
#[derive(Debug)]
pub struct PolyphoneMisreadTable {
    entries: BTreeMap<String, Vec<(String, Option<String>)>>,
    total_count: usize,
    hash: OnceLock<Hash128>,
}

impl Default for PolyphoneMisreadTable {
    fn default() -> Self {
        Self::empty()
    }
}

impl PolyphoneMisreadTable {
    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
            total_count: 0,
            hash: OnceLock::new(),
        }
    }

    /// 解析 `polyphone_misread.txt` 文本内容并构建不可变只读表。
    /// 兼容 `词\t误读拼音[\t正确拼音]` 与 `误读拼音\t词[\t正确拼音]` 两种列序。
    pub fn parse_str(content: &str) -> Self {
        let mut map: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
        let mut count = 0usize;
        for raw_line in content.lines() {
            if count >= POLYPHONE_MISREAD_MAX_ENTRIES {
                break;
            }
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
            if cols.len() < 2 {
                continue;
            }
            let (word, misread_raw, correct_raw) =
                if is_ascii_pinyin_col(cols[0]) && !is_ascii_pinyin_col(cols[1]) {
                    (cols[1], cols[0], cols.get(2).copied())
                } else if !is_ascii_pinyin_col(cols[0]) && is_ascii_pinyin_col(cols[1]) {
                    (cols[0], cols[1], cols.get(2).copied())
                } else {
                    continue;
                };
            let key = normalize_polyphone_key(misread_raw);
            if key.is_empty() || word.is_empty() {
                continue;
            }
            let correct = correct_raw
                .filter(|s| is_ascii_pinyin_col(s))
                .map(normalize_polyphone_key)
                .filter(|s| !s.is_empty() && s != &key);
            let bucket = map.entry(key).or_default();
            if !bucket.iter().any(|(w, _)| w == word) {
                bucket.push((word.to_string(), correct));
                count += 1;
            }
        }
        Self {
            entries: map,
            total_count: count,
            hash: OnceLock::new(),
        }
    }

    /// 从磁盘只读加载 `polyphone_misread.txt`；文件不可读返回 `Err`。
    pub fn load_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取 polyphone_misread 失败 {}: {e}", path.display()))?;
        Ok(Self::parse_str(&text))
    }

    /// 从 `(misread_pinyin, word, optional_correct_pinyin)` 列表构建不可变快照。
    pub fn from_entries(entries: Vec<(String, String, Option<String>)>) -> Self {
        let mut map: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
        let mut count = 0usize;
        for (misread, word, correct) in entries.into_iter().take(POLYPHONE_MISREAD_MAX_ENTRIES) {
            let key = normalize_polyphone_key(&misread);
            if key.is_empty() || word.is_empty() {
                continue;
            }
            let corr = correct
                .map(|s| normalize_polyphone_key(&s))
                .filter(|s| !s.is_empty() && s != &key);
            let bucket = map.entry(key).or_default();
            if !bucket.iter().any(|(w, _)| w == &word) {
                bucket.push((word, corr));
                count += 1;
            }
        }
        Self {
            entries: map,
            total_count: count,
            hash: OnceLock::new(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.total_count
    }

    /// 精确键查询多音字误读候选。
    pub fn lookup(&self, key: &str, limit: usize) -> Vec<PolyphoneEntry> {
        if limit == 0 || key.is_empty() || self.entries.is_empty() {
            return Vec::new();
        }
        let norm = normalize_polyphone_key(key);
        self.entries
            .get(&norm)
            .map(|list| {
                list.iter()
                    .take(limit)
                    .map(|(word, correct_pinyin)| PolyphoneEntry {
                        word: word.clone(),
                        correct_pinyin: correct_pinyin.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 整句词图多音字误读查询：仅保留 ≥2 字词，并用正确读音回查系统/常用词库词频。
    pub fn lookup_with_freq(
        &self,
        key: &str,
        limit: usize,
        system: Option<&SystemLexicon>,
        common: Option<&CommonLexicon>,
    ) -> Vec<(String, String, u32)> {
        if limit == 0 || key.is_empty() || self.entries.is_empty() {
            return Vec::new();
        }
        let norm = normalize_polyphone_key(key);
        let Some(list) = self.entries.get(&norm) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (word, correct_opt) in list
            .iter()
            .filter(|(w, _)| w.chars().count() >= 2)
            .take(limit)
        {
            let corr_py = correct_opt.clone().unwrap_or_else(|| norm.clone());
            let freq = match (system, common) {
                (Some(sys), Some(com)) => sys
                    .exact_word_freq(&corr_py, word)
                    .unwrap_or_else(|| if com.is_common_word(word) { 2400 } else { 1200 }),
                (Some(sys), None) => sys.exact_word_freq(&corr_py, word).unwrap_or(1200),
                _ => 1800,
            };
            out.push((word.clone(), corr_py, freq));
        }
        out
    }

    /// 惰性计算多音字误读表 128 位内容哈希。
    pub fn content_hash128(&self) -> Hash128 {
        *self.hash.get_or_init(|| {
            let mut h = Sha256::new();
            h.update(b"taishen.dict.polyphone.v1");
            for (k, list) in &self.entries {
                h.update_len_prefixed(k.as_bytes());
                h.update(&(list.len() as u64).to_le_bytes());
                for (word, corr) in list {
                    h.update_len_prefixed(word.as_bytes());
                    match corr {
                        Some(c) => {
                            h.update(&[1]);
                            h.update_len_prefixed(c.as_bytes());
                        }
                        None => h.update(&[0]),
                    }
                }
            }
            h.finalize_trunc128()
        })
    }
}
