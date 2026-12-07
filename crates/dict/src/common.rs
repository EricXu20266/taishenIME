//! 常用词层只读快照（确定性 `BTreeMap` / `BTreeSet`，支持 `common.db` / `common_dict.txt` / 内置兜底）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use protocol::Hash128;

use crate::hash::Sha256;

/// 解析 `common_dict.txt`：`pinyin<TAB>word`，行首 `#` 注释，空行忽略，兼容 UTF-8 BOM。
pub fn parse_common_file(content: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in content.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split('\t');
        let py = it.next().unwrap_or("").trim().to_lowercase();
        let w = it.next().unwrap_or("").trim();
        if !py.is_empty() && !w.is_empty() {
            out.push((py, w.to_string()));
        }
    }
    out
}

/// 内置常用词兜底表（`common.db` 与 `common_dict.txt` 均缺失时降级使用）。
pub fn builtin_common() -> Vec<(String, String)> {
    vec![
        ("wo".into(), "我".into()),
        ("anxia".into(), "按下".into()),
        ("ni".into(), "你".into()),
        ("ta".into(), "他".into()),
        ("hao".into(), "好".into()),
        ("haode".into(), "好的".into()),
        ("zhege".into(), "这个".into()),
        ("name".into(), "那么".into()),
        ("en".into(), "嗯".into()),
        ("mei".into(), "没".into()),
        ("shi".into(), "是".into()),
        ("bu".into(), "不".into()),
        ("le".into(), "了".into()),
        ("zai".into(), "在".into()),
        ("you".into(), "有".into()),
        ("he".into(), "和".into()),
        ("jiu".into(), "就".into()),
        ("dou".into(), "都".into()),
        ("ye".into(), "也".into()),
        ("hen".into(), "很".into()),
        ("shuo".into(), "说".into()),
        ("de".into(), "的".into()),
        ("women".into(), "我们".into()),
        ("nimen".into(), "你们".into()),
        ("tamen".into(), "他们".into()),
        ("keyi".into(), "可以".into()),
        ("meiyou".into(), "没有".into()),
        ("shenme".into(), "什么".into()),
        ("zenme".into(), "怎么".into()),
        ("danshi".into(), "但是".into()),
        ("yinwei".into(), "因为".into()),
        ("suoyi".into(), "所以".into()),
        ("zhidao".into(), "知道".into()),
        ("xiexie".into(), "谢谢".into()),
    ]
}

/// 以严格只读模式从 `common.db` 读取 `(pinyin, word)` 列表。
#[cfg(feature = "sqlite")]
pub fn load_common_entries_from_db_readonly(
    db_path: &Path,
) -> Result<Vec<(String, String)>, String> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(db_path, flags)
        .map_err(|e| format!("common.db 打开失败 {}: {e}", db_path.display()))?;
    let mut stmt = conn
        .prepare("SELECT pinyin, word FROM common_words ORDER BY rank")
        .map_err(|e| format!("common.db 查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| format!("common.db 遍历失败: {e}"))?;
    let mut entries: Vec<(String, String)> = Vec::new();
    for (py, w) in rows.flatten() {
        entries.push((py, w));
    }
    Ok(entries)
}

/// 不可变常用词层只读快照（全 `BTreeMap`/`BTreeSet`，遍历与哈希严格确定）。
#[derive(Debug)]
pub struct CommonLexicon {
    entry_count: usize,
    index: BTreeMap<String, Vec<(String, u32, usize)>>,
    short_index: BTreeMap<String, Vec<(String, u32, usize)>>,
    short_full_index: BTreeMap<String, Vec<(String, u32, usize)>>,
    full_index: BTreeMap<String, Vec<(String, u32)>>,
    words: BTreeSet<String>,
    ranks: BTreeMap<String, u32>,
    hash: OnceLock<Hash128>,
}

impl Default for CommonLexicon {
    fn default() -> Self {
        Self::empty()
    }
}

impl CommonLexicon {
    /// 空常用词层快照。
    pub fn empty() -> Self {
        Self {
            entry_count: 0,
            index: BTreeMap::new(),
            short_index: BTreeMap::new(),
            short_full_index: BTreeMap::new(),
            full_index: BTreeMap::new(),
            words: BTreeSet::new(),
            ranks: BTreeMap::new(),
            hash: OnceLock::new(),
        }
    }

    /// 由已构造好的各只读索引直接装配不可变快照（供合成测试与上层过渡构建使用）。
    pub fn from_parts(
        index: BTreeMap<String, Vec<(String, u32, usize)>>,
        short_index: BTreeMap<String, Vec<(String, u32, usize)>>,
        short_full_index: BTreeMap<String, Vec<(String, u32, usize)>>,
        full_index: BTreeMap<String, Vec<(String, u32)>>,
        words: BTreeSet<String>,
        ranks: BTreeMap<String, u32>,
    ) -> Self {
        let entry_count = ranks.len().max(words.len());
        Self {
            entry_count,
            index,
            short_index,
            short_full_index,
            full_index,
            words,
            ranks,
            hash: OnceLock::new(),
        }
    }

    /// 由 `(pinyin_raw, word)` 有序词条构建不可变常用词快照。
    ///
    /// `to_initial_compact` / `to_initial_full` 仅用于无 `'` 音节边界的条目；
    /// 带 `'` 边界的条目按显式边界切分声母。
    pub fn from_entries<FCompact, FFull>(
        entries: &[(String, String)],
        mut to_initial_compact: FCompact,
        mut to_initial_full: FFull,
    ) -> Self
    where
        FCompact: FnMut(&str) -> String,
        FFull: FnMut(&str) -> String,
    {
        let mut index: BTreeMap<String, Vec<(String, u32, usize)>> = BTreeMap::new();
        let mut short_index: BTreeMap<String, Vec<(String, u32, usize)>> = BTreeMap::new();
        let mut short_full_index: BTreeMap<String, Vec<(String, u32, usize)>> = BTreeMap::new();
        let mut full_index: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
        let mut words: BTreeSet<String> = BTreeSet::new();
        let mut ranks: BTreeMap<String, u32> = BTreeMap::new();

        for (rank, (pinyin_str, word)) in entries.iter().enumerate() {
            words.insert(word.clone());
            ranks.entry(word.clone()).or_insert(rank as u32);
            let clean = pinyin_str.replace('\'', "");
            let pinyin_len = clean.len();
            for i in 1..=pinyin_len {
                let prefix = &clean[..i];
                index.entry(prefix.to_string()).or_default().push((
                    word.clone(),
                    rank as u32,
                    pinyin_len,
                ));
            }
            let short = if pinyin_str.contains('\'') {
                pinyin_str
                    .split('\'')
                    .filter(|s| !s.is_empty())
                    .map(|syl| syl.chars().next().unwrap_or(' '))
                    .collect::<String>()
            } else {
                to_initial_compact(&clean)
            };
            if !short.is_empty() {
                for i in 1..=short.len() {
                    let prefix = &short[..i];
                    short_index.entry(prefix.to_string()).or_default().push((
                        word.clone(),
                        rank as u32,
                        pinyin_len,
                    ));
                }
            }
            let short_full = if pinyin_str.contains('\'') {
                pinyin_str
                    .split('\'')
                    .filter(|s| !s.is_empty())
                    .map(|syl| {
                        let b = syl.as_bytes();
                        if b.len() >= 2 && matches!(&b[..2], b"zh" | b"ch" | b"sh") {
                            syl[..2].to_string()
                        } else {
                            syl.chars().next().unwrap_or(' ').to_string()
                        }
                    })
                    .collect::<String>()
            } else {
                to_initial_full(&clean)
            };
            if !short_full.is_empty() && short_full != short {
                for i in 1..=short_full.len() {
                    let prefix = &short_full[..i];
                    short_full_index
                        .entry(prefix.to_string())
                        .or_default()
                        .push((word.clone(), rank as u32, short_full.len()));
                }
            }
            if clean.len() >= 2 || matches!(clean.as_str(), "a" | "o" | "e") {
                full_index
                    .entry(clean)
                    .or_default()
                    .push((word.clone(), rank as u32));
            }
        }
        for list in index.values_mut() {
            list.sort_by_key(|a| a.1);
        }
        for list in short_index.values_mut() {
            list.sort_by_key(|a| a.1);
        }
        for list in short_full_index.values_mut() {
            list.sort_by_key(|a| a.1);
        }

        Self {
            entry_count: entries.len(),
            index,
            short_index,
            short_full_index,
            full_index,
            words,
            ranks,
            hash: OnceLock::new(),
        }
    }

    /// 按目录优先级（`common.db` → `common_dict.txt` → 内置兜底）构建只读常用词快照。
    pub fn load_from_dir<FCompact, FFull>(
        dir: Option<&Path>,
        to_initial_compact: FCompact,
        to_initial_full: FFull,
    ) -> (Self, Option<String>)
    where
        FCompact: FnMut(&str) -> String,
        FFull: FnMut(&str) -> String,
    {
        #[cfg(feature = "sqlite")]
        let mut err_msg: Option<String> = None;
        #[cfg(not(feature = "sqlite"))]
        let err_msg: Option<String> = None;
        let entries: Vec<(String, String)> = match dir {
            Some(d) => {
                #[cfg(feature = "sqlite")]
                let from_db = {
                    let db_path = d.join("common.db");
                    if db_path.exists() {
                        match load_common_entries_from_db_readonly(&db_path) {
                            Ok(v) if !v.is_empty() => Some(v),
                            Ok(_) => Some(builtin_common()),
                            Err(e) => {
                                err_msg = Some(e);
                                Some(builtin_common())
                            }
                        }
                    } else {
                        None
                    }
                };
                #[cfg(not(feature = "sqlite"))]
                let from_db: Option<Vec<(String, String)>> = None;

                if let Some(v) = from_db {
                    v
                } else {
                    match std::fs::read_to_string(d.join("common_dict.txt")) {
                        Ok(s) => parse_common_file(&s),
                        Err(_) => builtin_common(),
                    }
                }
            }
            None => builtin_common(),
        };
        (
            Self::from_entries(&entries, to_initial_compact, to_initial_full),
            err_msg,
        )
    }

    #[inline]
    pub fn entry_count(&self) -> usize {
        self.entry_count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.index.is_empty()
    }

    #[inline]
    pub fn index(&self) -> &BTreeMap<String, Vec<(String, u32, usize)>> {
        &self.index
    }

    #[inline]
    pub fn short_index(&self) -> &BTreeMap<String, Vec<(String, u32, usize)>> {
        &self.short_index
    }

    #[inline]
    pub fn short_full_index(&self) -> &BTreeMap<String, Vec<(String, u32, usize)>> {
        &self.short_full_index
    }

    #[inline]
    pub fn full_index(&self) -> &BTreeMap<String, Vec<(String, u32)>> {
        &self.full_index
    }

    #[inline]
    pub fn words(&self) -> &BTreeSet<String> {
        &self.words
    }

    #[inline]
    pub fn ranks(&self) -> &BTreeMap<String, u32> {
        &self.ranks
    }

    #[inline]
    pub fn is_common_word(&self, word: &str) -> bool {
        self.words.contains(word)
    }

    #[inline]
    pub fn common_rank(&self, word: &str) -> Option<u32> {
        self.ranks.get(word).copied()
    }

    /// 读音敏感常用词排名（已规范化输入）。
    pub fn common_rank_for_pinyin_norm(
        &self,
        is_complete: bool,
        word: &str,
        common_for_key: Option<&Vec<(String, u32)>>,
    ) -> Option<u32> {
        if is_complete {
            if let Some(rank) =
                common_for_key.and_then(|es| es.iter().find(|(w, _)| w == word).map(|(_, r)| *r))
            {
                return Some(rank);
            }
            if word.chars().count() == 1 {
                return None;
            }
        }
        self.ranks.get(word).copied()
    }

    /// 惰性计算常用词层 128 位内容哈希（按 `BTreeMap` 严格有序遍历）。
    pub fn content_hash128(&self) -> Hash128 {
        *self.hash.get_or_init(|| {
            let mut h = Sha256::new();
            h.update(b"taishen.dict.common.v1");
            h.update(&(self.entry_count as u64).to_le_bytes());
            for (py, list) in &self.full_index {
                h.update_len_prefixed(py.as_bytes());
                h.update(&(list.len() as u64).to_le_bytes());
                for (w, rank) in list {
                    h.update_len_prefixed(w.as_bytes());
                    h.update(&rank.to_le_bytes());
                }
            }
            for (w, rank) in &self.ranks {
                h.update_len_prefixed(w.as_bytes());
                h.update(&rank.to_le_bytes());
            }
            h.finalize_trunc128()
        })
    }
}
