//! `HybridLexicon`：全拼路径走 `decode.bin` 静态图、其余路径全部委托 SQLite 的混合只读快照（D3）。
//!
//! 设计动机（见编排表第二轮 D2 回执 note）：[`StaticGraphLexicon`] 只承载 FullPinyin 信道，
//! 简拼 / 常用 / 领域 / bigram / 多音字 / LM / 神经重排等层仍由 SQLite 路径提供。因此 D3 不做
//! 「整快照替换」，而是分路径接入：
//! - **走图**（`decode.bin` 静态图，确定性、平台无关）：`lookup_full` / `exact_word_freq` /
//!   `for_each_full_entry` / `entry_count` / `content_hash128`；
//! - **委托 SQLite**（[`ReadOnlyLexicon`]）：其余全部 `LexiconSnapshot` 方法。
//!
//! 约束：
//! - **H2**：全部方法仅接受 `&self`，零写盘、零会话瞬时态（与整个 `crates/dict` 一致）。
//! - 本模块依赖 [`ReadOnlyLexicon`]（std 门控），故整体在 `feature = "std"` 下编译。
//!
//! # `content_hash128` 与 SQLite 哈希的差异（D4 Provenance 须体现）
//!
//! 本实现的 `content_hash128` 返回**静态图**的 `lexicon_hash`（由 D1 生成器在构建图时从
//! 源快照 `content_hash128` 带入），而 [`ReadOnlyLexicon::content_hash128`] 是 SQLite 六表
//! 容器字节的 SHA256 截断 128 位。两者**不是同一哈希**：图哈希只覆盖全拼信道词表，SQLite
//! 哈希覆盖系统 / 常用 / 领域 / bigram / 多音字全部已加载层。D4 端到端验证与 Provenance
//! 溯源必须显式记录这一差异，不得把二者当作可互换的内容指纹。

use alloc::string::String;
use alloc::vec::Vec;

use protocol::{Hash128, LogProb};

use crate::decode_graph_lexicon::StaticGraphLexicon;
use crate::lexicon::ReadOnlyLexicon;
use crate::snapshot::{
    LexiconEntry, LexiconSnapshot, LmContextKey, LmEdgeQ20, LmWordKey, PolyphoneEntry, RangeAction,
    SuffixLexiconEntry, WordEntry,
};

/// 混合只读词库快照：全拼路径走静态图，其余路径委托 SQLite。
///
/// 两个成员均为不可变只读快照，构造后进程级共享（严格 H2）。
#[derive(Debug, Clone)]
pub struct HybridLexicon {
    /// `decode.bin` 静态图（FullPinyin 信道）。
    graph: StaticGraphLexicon,
    /// SQLite 六表组合快照（承载简拼 / 常用 / 领域 / bigram / 多音字 / LM / 神经 / 拆字等全部其余层）。
    sqlite: ReadOnlyLexicon,
}

impl HybridLexicon {
    /// 组合静态图与 SQLite 快照为混合只读快照。
    pub fn new(graph: StaticGraphLexicon, sqlite: ReadOnlyLexicon) -> Self {
        Self { graph, sqlite }
    }

    /// 借用底层静态图（供 D4 读取 `lexicon_hash` / `syllables` 等）。
    #[inline]
    pub fn graph(&self) -> &StaticGraphLexicon {
        &self.graph
    }

    /// 借用底层 SQLite 快照（供 D4 读取常用 / 领域 / bigram 等层）。
    #[inline]
    pub fn sqlite(&self) -> &ReadOnlyLexicon {
        &self.sqlite
    }
}

impl LexiconSnapshot for HybridLexicon {
    // ===================== 走图（decode.bin 静态图）=====================

    /// 系统词库精确完整拼音词条总数（图 FullPinyin 信道词数）。
    fn entry_count(&self) -> usize {
        self.graph.entry_count()
    }

    /// N6 溯源哈希：返回**静态图**的 `lexicon_hash`。
    ///
    /// 注意：与 [`ReadOnlyLexicon::content_hash128`]（SQLite 六表容器哈希）**不是同一哈希**，
    /// 差异须在 D4 Provenance 中体现（见模块文档）。
    fn content_hash128(&self) -> Hash128 {
        self.graph.content_hash128()
    }

    /// 完整拼音精确查询：走 FullPinyin trie（去 `'` 分隔符后匹配，词频降序）。
    fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        self.graph.lookup_full(pinyin, out)
    }

    /// 完整拼音下某词的精确词频：走图。
    fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.graph.exact_word_freq(pinyin, word)
    }

    /// 只读有序遍历 FullPinyin 信道全部 `(紧凑拼音, 词, 频次)`：走图。
    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        self.graph.for_each_full_entry(f)
    }

    // ===================== 委托 SQLite（其余全部方法）=====================

    fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_prefix(prefix, out)
    }

    fn for_each_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        self.sqlite.for_each_full(pinyin, f)
    }

    fn lookup_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_short(initials, out)
    }

    fn for_each_short(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        self.sqlite.for_each_short(initials, f)
    }

    fn lookup_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_short_full(initials, out)
    }

    fn for_each_short_full(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        self.sqlite.for_each_short_full(initials, f)
    }

    fn lookup_suffix(&self, suffix: &str, out: &mut Vec<SuffixLexiconEntry>) {
        self.sqlite.lookup_suffix(suffix, out)
    }

    fn for_each_suffix(&self, suffix: &str, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        self.sqlite.for_each_suffix(suffix, f)
    }

    fn lookup_trad(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_trad(prefix, out)
    }

    fn exact_word_freqs(&self, pinyin: &str, words: &[&str]) -> Vec<Option<u32>> {
        self.sqlite.exact_word_freqs(pinyin, words)
    }

    fn is_common_word(&self, word: &str) -> bool {
        self.sqlite.is_common_word(word)
    }

    fn common_rank(&self, word: &str) -> Option<u32> {
        self.sqlite.common_rank(word)
    }

    fn common_rank_for_pinyin(&self, pinyin: &str, is_complete: bool, word: &str) -> Option<u32> {
        self.sqlite
            .common_rank_for_pinyin(pinyin, is_complete, word)
    }

    fn lookup_common_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_common_prefix(prefix, out)
    }

    fn lookup_common_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_common_short(initials, out)
    }

    fn for_each_common_short(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        self.sqlite.for_each_common_short(initials, f)
    }

    fn lookup_common_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_common_short_full(initials, out)
    }

    fn for_each_common_short_full(
        &self,
        initials: &str,
        f: &mut dyn FnMut(&str, u32, usize) -> bool,
    ) {
        self.sqlite.for_each_common_short_full(initials, f)
    }

    fn lookup_common_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_common_full(pinyin, out)
    }

    fn for_each_common_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        self.sqlite.for_each_common_full(pinyin, f)
    }

    fn word_domain(&self, word: &str) -> Option<usize> {
        self.sqlite.word_domain(word)
    }

    fn domain_name(&self, id: usize) -> Option<&str> {
        self.sqlite.domain_name(id)
    }

    fn domain_count(&self) -> usize {
        self.sqlite.domain_count()
    }

    fn lookup_domain_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_domain_prefix(prefix, out)
    }

    fn lookup_domain_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_domain_full(pinyin, out)
    }

    fn for_each_domain_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        self.sqlite.for_each_domain_full(pinyin, f)
    }

    fn lookup_domain_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_domain_short(initials, out)
    }

    fn lookup_domain_exact_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        self.sqlite.lookup_domain_exact_short(initials, out)
    }

    fn bigram_available(&self) -> bool {
        self.sqlite.bigram_available()
    }

    fn bigram_score(&self, prev: &str, next: &str) -> u32 {
        self.sqlite.bigram_score(prev, next)
    }

    fn bigram_scores(&self, prev: &str, nexts: &[&str]) -> Vec<u32> {
        self.sqlite.bigram_scores(prev, nexts)
    }

    fn has_polyphone_misread(&self) -> bool {
        self.sqlite.has_polyphone_misread()
    }

    fn lookup_polyphone_misread(&self, key: &str, limit: usize) -> Vec<PolyphoneEntry> {
        self.sqlite.lookup_polyphone_misread(key, limit)
    }

    fn is_primary_reading(&self, key: &str, is_complete: bool, word: &str, freq: u32) -> bool {
        self.sqlite.is_primary_reading(key, is_complete, word, freq)
    }

    fn word_hints(
        &self,
        key: &str,
        is_complete: bool,
        word: &str,
        freq: u32,
    ) -> (bool, Option<u32>) {
        self.sqlite.word_hints(key, is_complete, word, freq)
    }

    fn word_hints_batch(
        &self,
        key: &str,
        is_complete: bool,
        items: &[(&str, u32)],
    ) -> Vec<(bool, Option<u32>)> {
        self.sqlite.word_hints_batch(key, is_complete, items)
    }

    fn canonical_pinyin_for_word(&self, word: &str) -> Option<String> {
        self.sqlite.canonical_pinyin_for_word(word)
    }

    fn for_each_bigram_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        self.sqlite.for_each_bigram_entry(f)
    }

    fn full_key_count(&self) -> usize {
        self.sqlite.full_key_count()
    }

    fn prefix_word_freq(&self, prefix: &str, word: &str) -> Option<u32> {
        self.sqlite.prefix_word_freq(prefix, word)
    }

    fn short_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        self.sqlite.short_word_freq(initials, word)
    }

    fn short_full_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        self.sqlite.short_full_word_freq(initials, word)
    }

    fn domain_full_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.sqlite.domain_full_word_freq(pinyin, word)
    }

    fn common_full_rank(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.sqlite.common_full_rank(pinyin, word)
    }

    fn common_prefix_has_word(&self, prefix: &str, word: &str) -> bool {
        self.sqlite.common_prefix_has_word(prefix, word)
    }

    fn lookup_trad_meta(&self, key: &str, out: &mut Vec<WordEntry>) {
        self.sqlite.lookup_trad_meta(key, out)
    }

    fn lookup_polyphone_misread_with_freq(
        &self,
        key: &str,
        limit: usize,
    ) -> Vec<(String, String, u32)> {
        self.sqlite.lookup_polyphone_misread_with_freq(key, limit)
    }

    fn scan_common_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        self.sqlite.scan_common_full_from(from, filter, on_entry)
    }

    fn scan_system_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        self.sqlite.scan_system_full_from(from, filter, on_entry)
    }

    fn scan_domain_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        self.sqlite.scan_domain_full_from(from, filter, on_entry)
    }

    fn lookup_english(&self, prefix: &str) -> Vec<String> {
        self.sqlite.lookup_english(prefix)
    }

    fn lookup_radical(&self, key: &str, out: &mut Vec<String>) {
        self.sqlite.lookup_radical(key, out)
    }

    fn is_strong_english_prefix(
        &self,
        input: &str,
        min_num: usize,
        min_den: usize,
        max_rank: u32,
    ) -> bool {
        self.sqlite
            .is_strong_english_prefix(input, min_num, min_den, max_rank)
    }

    fn lm_available(&self) -> bool {
        self.sqlite.lm_available()
    }

    fn lm_unigram_log10_q20(&self, word: &str) -> Option<i32> {
        self.sqlite.lm_unigram_log10_q20(word)
    }

    fn lm_unigram_nats_q20(&self, word: &str) -> Option<i32> {
        self.sqlite.lm_unigram_nats_q20(word)
    }

    fn lm_prepare_word(&self, word: &str) -> Option<LmWordKey> {
        self.sqlite.lm_prepare_word(word)
    }

    fn lm_prepare_context(&self, prev: &str) -> Option<LmContextKey> {
        self.sqlite.lm_prepare_context(prev)
    }

    fn lm_lookup_edge_q20(&self, ctx: &LmContextKey, wk: &LmWordKey) -> Option<LmEdgeQ20> {
        self.sqlite.lm_lookup_edge_q20(ctx, wk)
    }

    fn lm_lookup_bos_nats_q20(&self, wk: &LmWordKey) -> Option<i32> {
        self.sqlite.lm_lookup_bos_nats_q20(wk)
    }

    fn lm_backoff_bos_nats_q20(&self) -> Option<i32> {
        self.sqlite.lm_backoff_bos_nats_q20()
    }

    fn lm_direct_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        self.sqlite.lm_direct_bigram_lift_nats_q20(prev, curr)
    }

    fn lm_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        self.sqlite.lm_bigram_lift_nats_q20(prev, curr)
    }

    fn neural_lm_available(&self) -> bool {
        self.sqlite.neural_lm_available()
    }

    fn score_neural_candidates(
        &self,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<Vec<LogProb>> {
        self.sqlite
            .score_neural_candidates(context, candidates, max_trie_nodes)
    }
}

// ============================================================================
// 等价性验证（D3 批次核心）：全拼路径走图 vs 委托 SQLite，必须用真实词库数据。
// 需要 resources/system_dict.db 与 tmp/decode-d1.bin；sqlite feature 提供
// rusqlite 只读连接与 SystemLexicon::from_sqlite_readonly。
// ============================================================================
#[cfg(all(test, feature = "std", feature = "sqlite"))]
mod equivalence_tests {
    use super::*;
    use alloc::string::ToString;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::bigram::BigramLexicon;
    use crate::common::CommonLexicon;
    use crate::domain::DomainLexicon;
    use crate::polyphone::PolyphoneMisreadTable;
    use crate::system::SystemLexicon;
    use crate::trad::to_simplified;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn graph_path() -> PathBuf {
        repo_root().join("tmp/decode-d1.bin")
    }

    fn db_path() -> PathBuf {
        repo_root().join("resources/system_dict.db")
    }

    /// 加载 `tmp/decode-d1.bin` 静态图；缺失即 panic 并提示生成命令。
    fn require_graph() -> StaticGraphLexicon {
        let path = graph_path();
        assert!(
            path.is_file(),
            "缺少 {}，请先运行: cargo run --release -p compiler -- decode --out tmp/decode-d1.bin",
            path.display()
        );
        StaticGraphLexicon::load(&path).expect("加载 decode-d1.bin 失败")
    }

    /// 从 `resources/system_dict.db` 构建 SQLite 侧 [`ReadOnlyLexicon`]。
    ///
    /// 闭包与 compiler `load_lexicon_from_sqlite` 完全一致（D1 只消费全拼信道，
    /// 简拼 / 音节闭包置空），保证测试侧快照与建图侧快照同源同管线。
    fn require_sqlite_lexicon() -> ReadOnlyLexicon {
        let db = db_path();
        assert!(db.is_file(), "缺少 {}（系统词库）", db.display());
        let (system, _trad_count) = SystemLexicon::from_sqlite_readonly(
            &db,
            to_simplified,
            |_, _| (String::new(), String::new()),
            |_, _| Vec::new(),
            |s| s.to_string(),
        )
        .expect("从 system_dict.db 构建 SystemLexicon 失败");
        ReadOnlyLexicon::new(
            Arc::new(system),
            Arc::new(CommonLexicon::empty()),
            Arc::new(DomainLexicon::empty()),
            Arc::new(BigramLexicon::empty()),
            Arc::new(PolyphoneMisreadTable::empty()),
        )
    }

    /// 直接用 rusqlite 只读查询原始 `(归一化拼音, 词)` 全集（未经繁转简 / 去重）。
    fn query_raw_set(db: &Path) -> BTreeSet<(String, String)> {
        let conn = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .expect("只读打开 system_dict.db");
        let mut stmt = conn
            .prepare("SELECT pinyin, word FROM system_dict")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| {
                let py: String = row.get(0)?;
                let w: String = row.get(1)?;
                Ok((py, w))
            })
            .expect("query_map");
        let mut set = BTreeSet::new();
        for r in rows {
            let (py, w) = r.expect("row");
            set.insert((py.replace('\'', ""), w));
        }
        set
    }

    /// 按 rowid 降序取前 `limit` 个唯一拼音（原始形态），返回归一化（去 `'`）后的序列。
    fn sample_pinyins_desc_rowid(db: &Path, limit: usize) -> Vec<String> {
        let conn = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .expect("只读打开 system_dict.db");
        let mut stmt = conn
            .prepare("SELECT pinyin FROM system_dict ORDER BY rowid DESC")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query_map");
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for r in rows {
            let py = r.expect("row");
            let norm = py.replace('\'', "");
            if seen.insert(norm.clone()) {
                out.push(norm);
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// 全量词集对比：图集合 vs SQLite 集合（ReadOnlyLexicon）vs 原始 db 集合。
    #[test]
    fn full_word_set_equivalence() {
        let graph = require_graph();
        let sqlite = require_sqlite_lexicon();
        let db = db_path();

        let mut graph_set: BTreeSet<(String, String)> = BTreeSet::new();
        graph.for_each_full_entry(&mut |py, w, _f| {
            graph_set.insert((py.to_string(), w.to_string()));
            true
        });
        let mut lex_set: BTreeSet<(String, String)> = BTreeSet::new();
        sqlite.for_each_full_entry(&mut |py, w, _f| {
            lex_set.insert((py.to_string(), w.to_string()));
            true
        });
        let raw_set = query_raw_set(&db);

        // ---- 核心等价性：图集合 == SQLite 快照集合（同一管线，应严格相等）----
        // 这是 D3 要验证的真命题：decode.bin 全拼信道忠实承载 ReadOnlyLexicon 的全拼词表。
        let graph_not_in_lex: Vec<&(String, String)> = graph_set.difference(&lex_set).collect();
        let lex_not_in_graph: Vec<&(String, String)> = lex_set.difference(&graph_set).collect();
        println!(
            "[full_set] graph={} lex(sqlite)={} raw(db)={}",
            graph_set.len(),
            lex_set.len(),
            raw_set.len()
        );
        println!(
            "[full_set] graph\\lex={} lex\\graph={}",
            graph_not_in_lex.len(),
            lex_not_in_graph.len()
        );
        for (py, w) in graph_not_in_lex.iter().take(40) {
            println!("[full_set]   graph\\lex: ({py}, {w})");
        }
        for (py, w) in lex_not_in_graph.iter().take(40) {
            println!("[full_set]   lex\\graph: ({py}, {w})");
        }
        assert!(
            graph_not_in_lex.is_empty(),
            "图集合不是 SQLite 快照集合子集，缺失 {} 条",
            graph_not_in_lex.len()
        );
        assert!(
            lex_not_in_graph.is_empty(),
            "SQLite 快照集合有 {} 条词未进入图",
            lex_not_in_graph.len()
        );

        // ---- 原始 db 对照（诊断，非等价性命题）----
        // 原始 db 未经繁转简 / 去重：计数差 |raw| - |graph| = 17（与 D1 台账「差 17 条」一致）。
        // 集合差 raw\graph（繁体词）与 graph\raw（简体词）是 dict 管线繁转简的产物，逐条打印备查。
        let count_diff = raw_set.len().abs_diff(graph_set.len());
        let raw_not_in_graph: Vec<&(String, String)> = raw_set.difference(&graph_set).collect();
        let graph_not_in_raw: Vec<&(String, String)> = graph_set.difference(&raw_set).collect();
        println!(
            "[full_set] 计数差 raw-graph={} | raw\\graph={} graph\\raw={}",
            count_diff,
            raw_not_in_graph.len(),
            graph_not_in_raw.len()
        );
        for (py, w) in raw_not_in_graph.iter() {
            println!("[full_set]   raw\\graph(繁体): ({py}, {w})");
        }
        for (py, w) in graph_not_in_raw.iter() {
            println!("[full_set]   graph\\raw(简体): ({py}, {w})");
        }
        assert!(
            count_diff <= 20,
            "原始 db 与图计数差 {} 条 > 20（预期 17）",
            count_diff
        );
    }

    /// 查询等价性：500 条确定性抽样拼音，逐条比较 Hybrid vs SQLite 的 lookup_full。
    #[test]
    fn lookup_full_query_equivalence_500() {
        let graph = require_graph();
        let sqlite = require_sqlite_lexicon();
        let db = db_path();
        let hybrid = HybridLexicon::new(graph, sqlite);

        let samples = sample_pinyins_desc_rowid(&db, 500);
        assert_eq!(samples.len(), 500, "抽样拼音不足 500 条");

        let mut tie_order_divergence = 0usize;
        let mut content_divergence = 0usize;
        for py in &samples {
            let mut h_out = Vec::new();
            let mut s_out = Vec::new();
            hybrid.lookup_full(py, &mut h_out);
            // 直接走 SQLite 快照（绕过 hybrid 的走图 lookup_full）
            let sqlite_snap: &dyn LexiconSnapshot = hybrid.sqlite();
            sqlite_snap.lookup_full(py, &mut s_out);

            // 1) 包含性：Hybrid 的每个 (word, freq) 都在 SQLite 结果中
            for h in &h_out {
                assert!(
                    s_out.iter().any(|s| s.word == h.word && s.freq == h.freq),
                    "拼音 {py}: Hybrid 词 ({}, {}) 不在 SQLite 结果中",
                    h.word,
                    h.freq
                );
            }

            // 2) 内容等价：除差集词外，词 + 频次集合一致
            let h_words: BTreeSet<(&str, u32)> =
                h_out.iter().map(|e| (e.word.as_str(), e.freq)).collect();
            let s_words: BTreeSet<(&str, u32)> =
                s_out.iter().map(|e| (e.word.as_str(), e.freq)).collect();
            if h_words != s_words {
                content_divergence += 1;
                println!(
                    "[eq500] 内容分歧 {py}: hybrid={:?} sqlite={:?}",
                    h_words, s_words
                );
            }

            // 3) 顺序等价：词频降序序列必须逐位一致（lookup_full 契约序）。
            //    同频并列内词序允许分歧：图为（词频降序, 词升序）确定性排序（D1 显式排序），
            //    SQLite 为（词频降序, rowid）序；分歧计数并设上限防回归。
            if h_out.len() != s_out.len() {
                continue;
            }
            let freq_seq_h: Vec<u32> = h_out.iter().map(|e| e.freq).collect();
            let freq_seq_s: Vec<u32> = s_out.iter().map(|e| e.freq).collect();
            assert_eq!(
                freq_seq_h, freq_seq_s,
                "拼音 {py}: 词频序列不一致（契约序破坏）"
            );
            // 词频序一致 → 逐位比较词；不同即为同频并列序分歧
            for (h, s) in h_out.iter().zip(s_out.iter()) {
                if h.word != s.word {
                    tie_order_divergence += 1;
                    println!(
                        "[eq500] 并列序分歧 {py}: hybrid 序 {:?} vs sqlite 序 {:?}",
                        h_out.iter().map(|e| e.word.as_str()).collect::<Vec<_>>(),
                        s_out.iter().map(|e| e.word.as_str()).collect::<Vec<_>>()
                    );
                    break;
                }
            }
        }

        println!(
            "[eq500] 样本={} 内容分歧={} 并列序分歧={}",
            samples.len(),
            content_divergence,
            tie_order_divergence
        );
        assert_eq!(content_divergence, 0, "存在内容分歧的拼音");
        // 同频并列序分歧为 D1 确定性排序的设计内差异（实测 3/500），上限防回归。
        assert!(
            tie_order_divergence <= 10,
            "同频并列序分歧 {tie_order_divergence} 条 > 10"
        );
    }
}
