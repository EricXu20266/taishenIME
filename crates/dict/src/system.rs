//! 系统词库只读快照（`TSDICT06` 六表零拷贝容器 + 统一只读视图 + 内置兜底词表）。
//!
//! 本模块所有对外实例方法均只接受 `&self`（严格 H2 只读）；仅构造函数负责从容器/内存构建不可变快照。

use std::borrow::Cow;
#[cfg(feature = "sqlite")]
use std::collections::HashSet;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use protocol::Hash128;

use crate::hash::Sha256;
use crate::mapped::{
    self, Backing, ContainerView, EntriesIter, LazyEntries, LazyRangeFromIter, MappedIndex,
    MappedSuffixIndex, WordPoolBuilder,
};

/// 每个前缀索引最大词条数（避免单字母前缀命中数万词条导致去重过慢）。
pub const MAX_PREFIX_ENTRIES: usize = 400;

/// 词库拼音格式兼容：去掉 `'` 音节边界分隔符（`yu'an` → `yuan`）。
pub fn dict_pinyin(pinyin: &str) -> Cow<'_, str> {
    if pinyin.contains('\'') {
        Cow::Owned(pinyin.replace('\'', ""))
    } else {
        Cow::Borrowed(pinyin)
    }
}

/// 前缀候选排序：精确拼音匹配优先（`pinyin_len == key_len`），同组按词频降序，
/// 同频按词文本字典序全序决胜（跨进程确定性，不依赖输入顺序）。
pub fn sort_by_exact_then_freq(entries: &mut [(String, u32, usize)], key_len: usize) {
    entries.sort_by(|a, b| {
        let a_exact = u8::from(a.2 == key_len);
        let b_exact = u8::from(b.2 == key_len);
        b_exact
            .cmp(&a_exact)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
}

/// `BTreeMap` 完整拼音索引与 `MappedIndex` 的只读统一视图，避免查询路径重复写两份遍历逻辑。
#[derive(Clone, Copy)]
pub enum FullMapRef<'a> {
    BTree(&'a BTreeMap<String, Vec<(String, u32)>>),
    Mapped(&'a MappedIndex),
}

pub enum FullEntries<'a> {
    Slice(&'a [(String, u32)]),
    Lazy(LazyEntries<'a>),
}

impl<'a> IntoIterator for FullEntries<'a> {
    type Item = (&'a str, u32);
    type IntoIter = FullEntriesIter<'a>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        match self {
            Self::Slice(s) => FullEntriesIter::Slice(s.iter()),
            Self::Lazy(lazy) => FullEntriesIter::Mapped(lazy.entries().iter()),
        }
    }
}

pub enum FullEntriesIter<'a> {
    Slice(std::slice::Iter<'a, (String, u32)>),
    Mapped(EntriesIter<'a>),
}

impl<'a> Iterator for FullEntriesIter<'a> {
    type Item = (&'a str, u32);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Slice(it) => it.next().map(|(w, f)| (w.as_str(), *f)),
            Self::Mapped(it) => it.next().map(|e| (e.word, e.freq)),
        }
    }
}

pub enum FullRangeIter<'a> {
    BTree(std::collections::btree_map::Range<'a, String, Vec<(String, u32)>>),
    Mapped(LazyRangeFromIter<'a>),
}

impl<'a> Iterator for FullRangeIter<'a> {
    type Item = (&'a str, FullEntries<'a>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::BTree(it) => it
                .next()
                .map(|(k, v)| (k.as_str(), FullEntries::Slice(v.as_slice()))),
            Self::Mapped(it) => it.next().map(|(k, lazy)| (k, FullEntries::Lazy(lazy))),
        }
    }
}

impl<'a> FullMapRef<'a> {
    #[inline]
    pub fn get(self, key: &str) -> Option<FullEntriesIter<'a>> {
        match self {
            Self::BTree(m) => m.get(key).map(|v| FullEntriesIter::Slice(v.iter())),
            Self::Mapped(m) => m.get(key).map(|v| FullEntriesIter::Mapped(v.iter())),
        }
    }

    #[inline]
    pub fn range_from(self, from: &str) -> FullRangeIter<'a> {
        match self {
            Self::BTree(m) => FullRangeIter::BTree(m.range(from.to_string()..)),
            Self::Mapped(m) => FullRangeIter::Mapped(m.range_from_lazy(from)),
        }
    }

    #[inline]
    pub fn iter(self) -> FullRangeIter<'a> {
        match self {
            Self::BTree(m) => FullRangeIter::BTree(m.range::<str, _>(..)),
            Self::Mapped(m) => FullRangeIter::Mapped(m.range_from_lazy("")),
        }
    }
}

/// 不可变系统词库六表只读快照（共享 `TSDICT06` 词池与零拷贝底层）。
#[derive(Debug)]
pub struct SystemLexicon {
    index: MappedIndex,
    full_index: MappedIndex,
    suffix_index: MappedSuffixIndex,
    short_index: MappedIndex,
    short_index_full: MappedIndex,
    trad_index: MappedIndex,
    hash: OnceLock<Hash128>,
}

impl Default for SystemLexicon {
    fn default() -> Self {
        Self::empty()
    }
}

impl SystemLexicon {
    /// 构造空系统词库快照。
    pub fn empty() -> Self {
        Self {
            index: MappedIndex::empty(),
            full_index: MappedIndex::empty(),
            suffix_index: MappedSuffixIndex::empty(),
            short_index: MappedIndex::empty(),
            short_index_full: MappedIndex::empty(),
            trad_index: MappedIndex::empty(),
            hash: OnceLock::new(),
        }
    }

    /// 由六个已构造的平坦索引直接装配只读快照。
    pub fn from_parts(
        index: MappedIndex,
        full_index: MappedIndex,
        suffix_index: MappedSuffixIndex,
        short_index: MappedIndex,
        short_index_full: MappedIndex,
        trad_index: MappedIndex,
    ) -> Self {
        Self {
            index,
            full_index,
            suffix_index,
            short_index,
            short_index_full,
            trad_index,
            hash: OnceLock::new(),
        }
    }

    /// 从已打开的 `TSDICT06` 容器视图装配六表只读句柄。
    pub fn from_container(view: &ContainerView) -> Result<Self, String> {
        let b = view.backing();
        let wp_range = view
            .section_range(mapped::SEC_WORD_POOL)
            .ok_or_else(|| "v6 索引缺少词池段".to_string())?;
        let main_range = view
            .section_range(mapped::SEC_INDEX_MAIN)
            .ok_or_else(|| "v6 索引缺少主索引段".to_string())?;
        let full_range = view
            .section_range(mapped::SEC_FULL_INDEX)
            .ok_or_else(|| "v6 索引缺少完整拼音索引段".to_string())?;
        let pfx_range = view
            .section_range(mapped::SEC_SUFFIX_PREFIX_POOL)
            .ok_or_else(|| "v6 索引缺少后缀声母池段".to_string())?;
        let sfx_range = view
            .section_range(mapped::SEC_SUFFIX_INDEX)
            .ok_or_else(|| "v6 索引缺少后缀索引段".to_string())?;
        let short_range = view
            .section_range(mapped::SEC_SHORT_INDEX)
            .ok_or_else(|| "v6 索引缺少简拼索引段".to_string())?;
        let short_full_range = view
            .section_range(mapped::SEC_SHORT_FULL_INDEX)
            .ok_or_else(|| "v6 索引缺少完整声母索引段".to_string())?;
        let trad_range = view
            .section_range(mapped::SEC_TRAD_INDEX)
            .ok_or_else(|| "v6 索引缺少繁体索引段".to_string())?;

        Ok(Self::from_parts(
            MappedIndex::from_container(Arc::clone(b), wp_range, main_range)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, full_range)?,
            MappedSuffixIndex::from_container(Arc::clone(b), wp_range, pfx_range, sfx_range)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, short_range)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, short_full_range)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, trad_range)?,
        ))
    }

    /// 以只读 mmap 打开 `TSDICT06` `.bin` 容器并返回 `(SystemLexicon, 容器字节数)`。
    pub fn open_bin(path: &Path) -> Result<(Self, usize), String> {
        let view = ContainerView::open(path)?;
        let file_bytes = view.backing().len();
        let sys = Self::from_container(&view)?;
        Ok((sys, file_bytes))
    }

    /// 从任意只读 `Backing` 解析 `TSDICT06` 容器。
    pub fn from_backing(backing: Arc<Backing>) -> Result<Self, String> {
        let view = ContainerView::parse(backing)?;
        Self::from_container(&view)
    }

    /// 从六张内存映射表构建共享词池的不可变 `TSDICT06` 只读快照。
    pub fn from_maps(
        index_map: &HashMap<String, Vec<(String, u32, usize)>>,
        full_map: &BTreeMap<String, Vec<(String, u32)>>,
        suffix_map: &HashMap<String, Vec<(String, String, u32)>>,
        short_map: &HashMap<String, Vec<(String, u32, usize)>>,
        short_full_map: &HashMap<String, Vec<(String, u32, usize)>>,
        trad_map: &HashMap<String, Vec<(String, u32, usize)>>,
    ) -> Result<Self, String> {
        let mut word_pool =
            WordPoolBuilder::with_capacity(full_map.len().max(16), full_map.len().max(16) * 10);
        let main_sec = mapped::build_index_section_triples(index_map, &mut word_pool)?;
        let full_sec = mapped::build_index_section_pairs(full_map, &mut word_pool)?;
        let (pfx_sec, sfx_sec) = mapped::build_suffix_sections(suffix_map, &mut word_pool)?;
        let short_sec = mapped::build_index_section_triples(short_map, &mut word_pool)?;
        let short_full_sec = mapped::build_index_section_triples(short_full_map, &mut word_pool)?;
        let trad_sec = mapped::build_index_section_triples(trad_map, &mut word_pool)?;
        let wp_sec = word_pool.finish();

        let container_bytes = mapped::build_container(&[
            (mapped::SEC_WORD_POOL, &wp_sec),
            (mapped::SEC_INDEX_MAIN, &main_sec),
            (mapped::SEC_FULL_INDEX, &full_sec),
            (mapped::SEC_SUFFIX_PREFIX_POOL, &pfx_sec),
            (mapped::SEC_SUFFIX_INDEX, &sfx_sec),
            (mapped::SEC_SHORT_INDEX, &short_sec),
            (mapped::SEC_SHORT_FULL_INDEX, &short_full_sec),
            (mapped::SEC_TRAD_INDEX, &trad_sec),
        ]);
        Self::from_backing(Backing::from_vec(container_bytes))
    }

    /// 导出只读快照为 `TSDICT06` 容器字节流（纯内存序列化，不写盘）。
    pub fn to_container_bytes(&self) -> Result<Vec<u8>, String> {
        let b0 = self.index.backing();
        let wp0 = self.index.wp_range();
        let shared = self.full_index.shares_word_pool(b0, wp0)
            && self.short_index.shares_word_pool(b0, wp0)
            && self.short_index_full.shares_word_pool(b0, wp0)
            && self.trad_index.shares_word_pool(b0, wp0)
            && Arc::ptr_eq(self.suffix_index.backing(), b0)
            && self.suffix_index.wp_range() == wp0;

        if shared {
            return Ok(mapped::build_container(&[
                (mapped::SEC_WORD_POOL, self.index.raw_word_pool_bytes()),
                (mapped::SEC_INDEX_MAIN, self.index.raw_index_bytes()),
                (mapped::SEC_FULL_INDEX, self.full_index.raw_index_bytes()),
                (
                    mapped::SEC_SUFFIX_PREFIX_POOL,
                    self.suffix_index.raw_prefix_pool_bytes(),
                ),
                (
                    mapped::SEC_SUFFIX_INDEX,
                    self.suffix_index.raw_index_bytes(),
                ),
                (mapped::SEC_SHORT_INDEX, self.short_index.raw_index_bytes()),
                (
                    mapped::SEC_SHORT_FULL_INDEX,
                    self.short_index_full.raw_index_bytes(),
                ),
                (mapped::SEC_TRAD_INDEX, self.trad_index.raw_index_bytes()),
            ]));
        }

        let index_map = collect_mapped_triples(&self.index);
        let short_map = collect_mapped_triples(&self.short_index);
        let short_full_map = collect_mapped_triples(&self.short_index_full);
        let trad_map = collect_mapped_triples(&self.trad_index);
        let full_map = collect_mapped_pairs(&self.full_index);
        let mut suffix_map: HashMap<String, Vec<(String, String, u32)>> =
            HashMap::with_capacity(self.suffix_index.len());
        for (k, view) in self.suffix_index.iter() {
            suffix_map.insert(
                k.to_string(),
                view.iter()
                    .map(|e| (e.prefix_initials.to_string(), e.word.to_string(), e.freq))
                    .collect(),
            );
        }

        let mut pool = WordPoolBuilder::new();
        let main_sec = mapped::build_index_section_triples(&index_map, &mut pool)?;
        let full_sec = mapped::build_index_section_pairs(&full_map, &mut pool)?;
        let (pfx_sec, sfx_sec) = mapped::build_suffix_sections(&suffix_map, &mut pool)?;
        let short_sec = mapped::build_index_section_triples(&short_map, &mut pool)?;
        let short_full_sec = mapped::build_index_section_triples(&short_full_map, &mut pool)?;
        let trad_sec = mapped::build_index_section_triples(&trad_map, &mut pool)?;
        let wp_sec = pool.finish();

        Ok(mapped::build_container(&[
            (mapped::SEC_WORD_POOL, &wp_sec),
            (mapped::SEC_INDEX_MAIN, &main_sec),
            (mapped::SEC_FULL_INDEX, &full_sec),
            (mapped::SEC_SUFFIX_PREFIX_POOL, &pfx_sec),
            (mapped::SEC_SUFFIX_INDEX, &sfx_sec),
            (mapped::SEC_SHORT_INDEX, &short_sec),
            (mapped::SEC_SHORT_FULL_INDEX, &short_full_sec),
            (mapped::SEC_TRAD_INDEX, &trad_sec),
        ]))
    }

    /// 替换扩展索引后返回新的只读快照（兼容旧容器补建 `short_index_full` / `suffix_index`）。
    pub fn with_extended_indexes(
        &self,
        short_index_full: MappedIndex,
        suffix_index: MappedSuffixIndex,
    ) -> Self {
        Self::from_parts(
            self.index.clone(),
            self.full_index.clone(),
            suffix_index,
            self.short_index.clone(),
            short_index_full,
            self.trad_index.clone(),
        )
    }

    /// 以严格只读模式从 SQLite `system_dict.db` 构建不可变系统词库快照。
    #[cfg(feature = "sqlite")]
    pub fn from_sqlite_readonly<FSimp, FInit, FSyl, FInitFull>(
        path: &Path,
        mut to_simplified: FSimp,
        mut dict_initials: FInit,
        mut dict_syllables: FSyl,
        mut to_initial_full: FInitFull,
    ) -> Result<(Self, usize), String>
    where
        FSimp: FnMut(&str) -> String,
        FInit: FnMut(&str, &str) -> (String, String),
        FSyl: FnMut(&str, &str) -> Vec<String>,
        FInitFull: FnMut(&str) -> String,
    {
        if !path.exists() {
            return Err(format!("词库文件不存在: {}", path.display()));
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = rusqlite::Connection::open_with_flags(path, flags)
            .map_err(|e| format!("打开词库失败: {e}"))?;

        let mut stmt = conn
            .prepare(
                "SELECT pinyin, word, frequency FROM system_dict ORDER BY pinyin, frequency DESC",
            )
            .map_err(|e| format!("查询词库失败: {e}"))?;

        let mut index_map: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
        let mut short_index: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
        let mut short_index_full: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
        let mut suffix_map: HashMap<String, Vec<(String, String, u32)>> = HashMap::new();
        let mut full_map: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();

        let rows = stmt
            .query_map([], |row| {
                let pinyin: String = row.get(0)?;
                let word: String = row.get(1)?;
                let frequency: u32 = row.get(2)?;
                Ok((pinyin, word, frequency))
            })
            .map_err(|e| format!("读取词库失败: {e}"))?;

        let mut seen: HashSet<(String, String)> = HashSet::with_capacity(4096);
        for row in rows {
            let (pinyin_raw, word, frequency) = row.map_err(|e| format!("解析词条失败: {e}"))?;
            let pinyin_str = dict_pinyin(&pinyin_raw).into_owned();
            let word = to_simplified(&word);
            if !seen.insert((pinyin_str.clone(), word.clone())) {
                continue;
            }
            full_map
                .entry(pinyin_str.clone())
                .or_default()
                .push((word.clone(), frequency));
            for i in 1..=pinyin_str.len() {
                let prefix = &pinyin_str[..i];
                index_map.entry(prefix.to_string()).or_default().push((
                    word.clone(),
                    frequency,
                    pinyin_str.len(),
                ));
            }
            let (short, short_full) = dict_initials(&pinyin_raw, &pinyin_str);
            if !short.is_empty() {
                for i in 1..=short.len() {
                    let prefix = &short[..i];
                    short_index.entry(prefix.to_string()).or_default().push((
                        word.clone(),
                        frequency,
                        pinyin_str.len(),
                    ));
                }
            }
            if !short_full.is_empty() && short_full != short {
                for i in 1..=short_full.len() {
                    let prefix = &short_full[..i];
                    short_index_full
                        .entry(prefix.to_string())
                        .or_default()
                        .push((word.clone(), frequency, short_full.len()));
                }
            }
            let syls = dict_syllables(&pinyin_raw, &pinyin_str);
            if syls.len() >= 2 {
                let mut prefix_acc = String::new();
                for k in 0..syls.len() {
                    prefix_acc.push_str(&to_initial_full(&syls[k]));
                    if k + 1 < syls.len() {
                        let suffix = syls[k + 1..].join("");
                        suffix_map.entry(suffix).or_default().push((
                            prefix_acc.clone(),
                            word.clone(),
                            frequency,
                        ));
                    }
                }
            }
        }

        for (prefix, entries) in index_map.iter_mut() {
            sort_by_exact_then_freq(entries, prefix.len());
            entries.truncate(MAX_PREFIX_ENTRIES);
        }
        for (prefix, entries) in short_index.iter_mut() {
            sort_by_exact_then_freq(entries, prefix.len());
            entries.truncate(MAX_PREFIX_ENTRIES);
        }
        for (prefix, entries) in short_index_full.iter_mut() {
            sort_by_exact_then_freq(entries, prefix.len());
            entries.truncate(MAX_PREFIX_ENTRIES);
        }
        for entries in suffix_map.values_mut() {
            entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
            entries.truncate(MAX_PREFIX_ENTRIES);
        }
        for words in full_map.values_mut() {
            words.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            words.truncate(MAX_PREFIX_ENTRIES);
        }

        let (trad_map, trad_count) = load_trad_map_from_conn_readonly(&conn);
        let sys = Self::from_maps(
            &index_map,
            &full_map,
            &suffix_map,
            &short_index,
            &short_index_full,
            &trad_map,
        )?;
        Ok((sys, trad_count))
    }

    #[inline]
    pub fn index(&self) -> &MappedIndex {
        &self.index
    }

    #[inline]
    pub fn full_index(&self) -> &MappedIndex {
        &self.full_index
    }

    #[inline]
    pub fn suffix_index(&self) -> &MappedSuffixIndex {
        &self.suffix_index
    }

    #[inline]
    pub fn short_index(&self) -> &MappedIndex {
        &self.short_index
    }

    #[inline]
    pub fn short_index_full(&self) -> &MappedIndex {
        &self.short_index_full
    }

    #[inline]
    pub fn trad_index(&self) -> &MappedIndex {
        &self.trad_index
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty() && self.full_index.is_empty()
    }

    /// 精确完整拼音词条总数。
    #[inline]
    pub fn full_entry_count(&self) -> usize {
        self.full_index.entry_count()
    }

    /// 精确键词频查询（输入 `norm_pinyin` 须已完成小写与 `v` 规范化）。
    #[inline]
    pub fn exact_word_freq(&self, norm_pinyin: &str, word: &str) -> Option<u32> {
        self.full_index
            .get(norm_pinyin)
            .and_then(|entries| entries.find_word_freq(word))
    }

    /// 批量精确键词频查询。
    pub fn exact_word_freqs(&self, norm_pinyin: &str, words: &[&str]) -> Vec<Option<u32>> {
        let Some(entries) = self.full_index.get(norm_pinyin) else {
            return vec![None; words.len()];
        };
        words.iter().map(|&w| entries.find_word_freq(w)).collect()
    }

    /// 按键字典序遍历完整拼音词表 `(pinyin, word, freq)`（面向 V1 WFST 构建）。
    pub fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        for (py, entries) in self.full_index.iter() {
            for e in entries.iter() {
                if !f(py, e.word, e.freq) {
                    return;
                }
            }
        }
    }

    /// 惰性计算系统六表的 128 位内容哈希（零启动开销）。
    pub fn content_hash128(&self) -> Hash128 {
        *self.hash.get_or_init(|| {
            let mut h = Sha256::new();
            h.update(b"taishen.dict.system.v1");
            h.update_len_prefixed(self.index.raw_word_pool_bytes());
            h.update_len_prefixed(self.index.raw_index_bytes());
            h.update_len_prefixed(self.full_index.raw_word_pool_bytes());
            h.update_len_prefixed(self.full_index.raw_index_bytes());
            h.update_len_prefixed(self.suffix_index.raw_word_pool_bytes());
            h.update_len_prefixed(self.suffix_index.raw_prefix_pool_bytes());
            h.update_len_prefixed(self.suffix_index.raw_index_bytes());
            h.update_len_prefixed(self.short_index.raw_index_bytes());
            h.update_len_prefixed(self.short_index_full.raw_index_bytes());
            h.update_len_prefixed(self.trad_index.raw_index_bytes());
            h.finalize_trunc128()
        })
    }
}

/// 从 `MappedIndex` 导出 `(word, freq, pinyin_len)` 映射（供兜底重打包与增量构建使用）。
pub fn collect_mapped_triples(idx: &MappedIndex) -> HashMap<String, Vec<(String, u32, usize)>> {
    let mut out = HashMap::with_capacity(idx.len());
    for (k, view) in idx.iter() {
        out.insert(
            k.to_string(),
            view.iter()
                .map(|e| (e.word.to_string(), e.freq, e.pinyin_len))
                .collect(),
        );
    }
    out
}

/// 从 `MappedIndex` 导出 `(word, freq)` 有序映射。
pub fn collect_mapped_pairs(idx: &MappedIndex) -> BTreeMap<String, Vec<(String, u32)>> {
    let mut out = BTreeMap::new();
    for (k, view) in idx.iter() {
        out.insert(
            k.to_string(),
            view.iter().map(|e| (e.word.to_string(), e.freq)).collect(),
        );
    }
    out
}

#[cfg(feature = "sqlite")]
type TripleIndexMap = HashMap<String, Vec<(String, u32, usize)>>;

#[cfg(feature = "sqlite")]
fn load_trad_map_from_conn_readonly(conn: &rusqlite::Connection) -> (TripleIndexMap, usize) {
    let mut map: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let has_trad_table = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='system_dict_trad'")
        .map(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))
                .map(|rows| rows.count() > 0)
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !has_trad_table {
        return (map, 0);
    }
    let Ok(mut stmt) = conn
        .prepare("SELECT pinyin, word, frequency FROM system_dict_trad ORDER BY frequency DESC")
    else {
        return (map, 0);
    };
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
            ))
        })
        .map(|r| r.filter_map(|x| x.ok()).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut n = 0usize;
    for (pinyin_raw, word, frequency) in rows {
        let pinyin_str = dict_pinyin(&pinyin_raw).into_owned();
        for i in 1..=pinyin_str.len() {
            let prefix = &pinyin_str[..i];
            map.entry(prefix.to_string()).or_default().push((
                word.clone(),
                frequency,
                pinyin_str.len(),
            ));
        }
        n += 1;
    }
    for entries in map.values_mut() {
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        entries.truncate(MAX_PREFIX_ENTRIES);
    }
    (map, n)
}

/// 内置最小词库条目（SQLite / `.bin` 不可用时的降级词表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinEntry {
    pub pinyin: String,
    pub word: String,
    pub frequency: u32,
}

fn entry(pinyin: &str, word: &str, frequency: u32) -> BuiltinEntry {
    BuiltinEntry {
        pinyin: pinyin.to_string(),
        word: word.to_string(),
        frequency,
    }
}

/// 返回内置最小降级词表（全静态只读）。
pub fn builtin_entries() -> Vec<BuiltinEntry> {
    vec![
        entry("de", "的", 1000),
        entry("yi", "一", 900),
        entry("shi", "是", 850),
        entry("bu", "不", 800),
        entry("le", "了", 750),
        entry("ren", "人", 700),
        entry("wo", "我", 680),
        entry("zai", "在", 660),
        entry("you", "有", 640),
        entry("ta", "他", 620),
        entry("zhe", "这", 600),
        entry("wei", "为", 580),
        entry("da", "大", 560),
        entry("lai", "来", 540),
        entry("shang", "上", 520),
        entry("ge", "个", 500),
        entry("men", "们", 480),
        entry("dao", "到", 460),
        entry("shuo", "说", 440),
        entry("zi", "子", 420),
        entry("jiu", "就", 400),
        entry("ye", "也", 390),
        entry("he", "和", 380),
        entry("xia", "下", 370),
        entry("yao", "要", 360),
        entry("hui", "会", 350),
        entry("neng", "能", 340),
        entry("zhong", "中", 330),
        entry("guo", "国", 320),
        entry("hao", "好", 310),
        entry("sheng", "生", 300),
        entry("nian", "年", 290),
        entry("xue", "学", 280),
        entry("gong", "工", 270),
        entry("tian", "天", 260),
        entry("di", "地", 250),
        entry("xin", "心", 240),
        entry("qian", "前", 230),
        entry("hou", "后", 220),
        entry("jia", "家", 210),
        entry("shi", "时", 200),
        entry("duo", "多", 195),
        entry("shao", "少", 190),
        entry("ming", "名", 185),
        entry("wen", "文", 180),
        entry("gao", "高", 175),
        entry("er", "而", 170),
        entry("fa", "发", 165),
        entry("ru", "如", 160),
        entry("zhongguo", "中国", 500),
        entry("women", "我们", 450),
        entry("tamen", "他们", 440),
        entry("yige", "一个", 420),
        entry("renwei", "认为", 400),
        entry("yinwei", "因为", 390),
        entry("suoyi", "所以", 380),
        entry("keshi", "可是", 370),
        entry("gongzuo", "工作", 300),
        entry("xuexiao", "学校", 290),
        entry("wentiti", "问题", 280),
        entry("fangfa", "方法", 270),
        entry("shijian", "时间", 260),
        entry("shenghuo", "生活", 250),
        entry("kaifa", "开发", 240),
        entry("chengxu", "程序", 230),
        entry("shuru", "输入", 220),
        entry("shuchu", "输出", 210),
        entry("bianma", "编码", 200),
        entry("xitong", "系统", 190),
        entry("jisuan", "计算", 180),
        entry("shuju", "数据", 170),
        entry("wangluo", "网络", 160),
        entry("ruanjian", "软件", 155),
        entry("yingjian", "硬件", 150),
        entry("sudu", "速度", 135),
        entry("anquan", "安全", 130),
        entry("fuwu", "服务", 125),
        entry("yonghu", "用户", 115),
        entry("jieguo", "结果", 110),
        entry("guocheng", "过程", 105),
        entry("yanjiu", "研究", 100),
        entry("nihao", "你好", 300),
        entry("xiexie", "谢谢", 290),
        entry("zaijian", "再见", 280),
        entry("duibuqi", "对不起", 270),
        entry("meiguanxi", "没关系", 260),
        entry("bangzhu", "帮助", 240),
        entry("lianxi", "联系", 230),
        entry("huanying", "欢迎", 220),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确定性伪随机置换（LCG + Fisher-Yates），用于排列不变性测试。
    fn shuffled<T: Clone>(base: &[T], seed: &mut u32) -> Vec<T> {
        let mut out = base.to_vec();
        for i in (1..out.len()).rev() {
            *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let j = (*seed >> 8) as usize % (i + 1);
            out.swap(i, j);
        }
        out
    }

    /// A1 不变量：同频词条任意输入顺序下，`sort_by_exact_then_freq` 输出完全一致
    /// （全序 tie-break = 词文本字典序，跨进程确定性）。
    #[test]
    fn sort_by_exact_then_freq_is_permutation_invariant() {
        let base: Vec<(String, u32, usize)> = vec![
            ("你".into(), 1000, 2),
            ("泥".into(), 1000, 2),
            ("尼".into(), 1000, 2),
            ("拟".into(), 1000, 2),
            ("妮".into(), 1000, 2),
            ("逆".into(), 500, 3),
            ("宜".into(), 3000, 3),
        ];
        let key_len = 2;
        let mut expected = base.clone();
        sort_by_exact_then_freq(&mut expected, key_len);

        let mut seed = 0x1234_5678u32;
        for round in 0..20 {
            let mut actual = shuffled(&base, &mut seed);
            sort_by_exact_then_freq(&mut actual, key_len);
            assert_eq!(
                actual, expected,
                "round {round}: 排序输出必须与输入顺序无关"
            );
        }
    }

    /// A1 不变量：同频截断边界确定性——超过 MAX_PREFIX_ENTRIES 的同频词条，
    /// 任意输入顺序下 truncate 保留的词条集合一致。
    #[test]
    fn prefix_truncate_is_permutation_invariant() {
        // 构造 450 个同频同长词条（超过 MAX_PREFIX_ENTRIES=400），词文本唯一
        let base: Vec<(String, u32, usize)> = (0..450)
            .map(|i| {
                let word = format!("词{:04}", i);
                (word, 1000, 2)
            })
            .collect();
        let key_len = 2;
        let mut expected = base.clone();
        sort_by_exact_then_freq(&mut expected, key_len);
        expected.truncate(MAX_PREFIX_ENTRIES);

        let mut seed = 0xDEAD_BEEFu32;
        for round in 0..10 {
            let mut actual = shuffled(&base, &mut seed);
            sort_by_exact_then_freq(&mut actual, key_len);
            actual.truncate(MAX_PREFIX_ENTRIES);
            assert_eq!(
                actual, expected,
                "round {round}: 截断结果必须与输入顺序无关"
            );
        }
    }
}
