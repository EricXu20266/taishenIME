//! `#![no_std] + alloc` 只读知识层契约（[`LexiconSnapshot`] 与共享只读数据结构）。
//!
//! 约束：
//! - **H2**：本模块及整个 `crates/dict` 不得出现会话瞬时态类型，不得提供任何写方法（全部 `&self`）。
//! - **N3 / S1-7**：关闭 `std` feature 后可被 `#![no_std]` 的 `core` 直接依赖消费。

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use protocol::{Hash128, LogProb};

/// 语言模型 Q20 定点尺度（`1.0 = 1 << 20 = 1_048_576`，与 `f32` 同精度且完全整数全序）。
pub const LM_Q_SHIFT: u32 = 20;
/// 语言模型 Q20 定点单位值 `1.0`。
pub const LM_Q_ONE: i64 = 1 << LM_Q_SHIFT;

/// 热门领域名单：冷启动初始热度为 1（用于静态构建 `TSDOM003` 与离线/在线领域上下文加权）。
pub fn is_hot_domain(name: &str) -> bool {
    matches!(
        name,
        "network_slang"
            | "conversation"
            | "modern"
            | "computer"
            | "computer_extra"
            | "sci_extra"
            | "idiom"
            | "food"
            | "economics"
            | "sport"
            | "thuocl_chengyu"
            | "thuocl_it"
            | "game"
    )
}

/// 惰性有序区间扫描动作（供 `scan_*_full_from` 零分配剪枝，等价于 `range_from_lazy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeAction {
    /// 展开当前键下的全部词条并逐条回调。
    Visit,
    /// 跳过当前键的词条展开，继续扫描下一键。
    Skip,
    /// 立即终止区间扫描。
    Stop,
}

/// 栈上定长 LM 词 ID 列表（零堆分配，最多容纳 4 个多音节点 ID）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LmSmallIds {
    pub buf: [u32; 4],
    pub len: u8,
}

impl LmSmallIds {
    pub const EMPTY: Self = Self {
        buf: [0; 4],
        len: 0,
    };

    #[inline]
    pub fn as_slice(&self) -> &[u32] {
        &self.buf[..usize::from(self.len).min(self.buf.len())]
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// 预解析的目标词 LM 只读句柄（零堆分配，Q20 定点）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LmWordKey {
    pub ids: LmSmallIds,
    /// `log10 P(word)` 的 Q20 定点值；`None` 表示 OOV。
    pub uni_log10_q20: Option<i32>,
    /// `ln P(word)` 的 Q20 定点值；`None` 表示 OOV。
    pub uni_nats_q20: Option<i32>,
    pub first_char_ids: LmSmallIds,
    pub first_char_uni_nats_q20: i32,
}

/// 预解析的前驱词 LM 只读句柄（零堆分配，Q20 定点）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LmContextKey {
    pub ids: LmSmallIds,
    /// `ln backoff(prev)` 的 Q20 定点值；`None` 表示 OOV。
    pub backoff_nats_q20: Option<i32>,
    pub suf2_ids: LmSmallIds,
    pub suf1_ids: LmSmallIds,
}

/// 单条转移边的 LM 定点查询结果（单位：Q20 nats）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LmEdgeQ20 {
    DirectProb(i32),
    AffixLift { bo: Option<i32>, lift: i32 },
    Miss { bo: Option<i32> },
}

/// 只读神经语言模型打分钩子（进程级不可变只读契约，直接输出 `protocol::LogProb` = `1/1024 nat`）。
pub trait NeuralScorer: Send + Sync {
    /// 神经模型是否已加载且启用。
    fn is_available(&self) -> bool;

    /// 使用前缀 Trie 批量打分；不可用或触发 `max_trie_nodes` 熔断时返回 `None`。
    fn score_candidates(
        &self,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<Vec<LogProb>>;
}

/// 只读拆字反查钩子（进程级不可变只读契约，供 `u` 拆字模式经 `LexiconSnapshot::lookup_radical` 查询）。
pub trait RadicalLookup: Send + Sync {
    /// 按已归一化（去 `'`、小写）的部件拼音串反查汉字列表。
    fn lookup_radical(&self, key: &str, out: &mut Vec<String>);
}

/// 带元数据的词库查询条目（只读查询输出，供排序与候选归约消费）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordEntry {
    pub word: String,
    /// 精确段为 `Some(key)`，补全段为完整拼音；普通前缀扩展段为 `None`（仅带 `pinyin_len`）。
    pub pinyin: Option<Arc<str>>,
    pub pinyin_len: usize,
    pub freq: u32,
    /// 0 = 热/温用户词，1 = 常用词，2 = 过期用户词，3 = 系统词，4 = 领域词
    pub layer: u8,
}

/// 简拼 / 混拼 / 缩写+全拼查询的带元数据条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComboMetaEntry {
    pub word: String,
    pub freq: u32,
    /// 仅当词条在「当前输入键对应的常用词索引」中命中时为 true（防止多音字跨读音盗取常用排名）。
    pub is_common_for_key: bool,
    pub is_user_for_key: bool,
    pub is_domain: bool,
}

/// 单条静态词库记录（用于 `LexiconSnapshot` 只读 trait 统一返回）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexiconEntry {
    pub word: String,
    pub freq: u32,
    pub pinyin_len: usize,
}

/// 混合简拼后缀索引记录（`suffix_pinyin -> (prefix_initials_full, word, freq)`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuffixLexiconEntry {
    pub prefix_initials: String,
    pub word: String,
    pub freq: u32,
}

/// 多音字误读表只读记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolyphoneEntry {
    pub word: String,
    pub correct_pinyin: Option<String>,
}

/// 进程级只读知识快照契约（L1 Knowledge）。
///
/// 设计约束：
/// - 全部方法只接受 `&self`（严格零写方法，满足 H2）；
/// - 对象安全（支持 `&dyn LexiconSnapshot`），便于 `core`、V1 WFST 与 Kani 桩实现共用；
/// - 不含任何用户记忆与可变领域热度（两者归 `runtime::UserMemory`，见架构 §3.10）。
pub trait LexiconSnapshot: Send + Sync {
    /// 系统词库精确完整拼音词条总数。
    fn entry_count(&self) -> usize;

    /// N6 溯源哈希：覆盖全部已加载只读知识（系统/常用/领域/Bigram/多音字误读）。
    fn content_hash128(&self) -> Hash128;

    /// 系统词库：全拼前缀查询（精确优先 + 词频降序）。
    fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>);

    /// 系统词库：完整拼音精确查询（词频降序）。
    fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>);

    /// 零分配系统词库完整拼音遍历（回调 `(word, freq)`，返回 `false` 提前终止）。
    fn for_each_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        let mut buf = Vec::new();
        self.lookup_full(pinyin, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq) {
                break;
            }
        }
    }

    /// 系统词库：紧凑声母简拼查询（zh/ch/sh 归一为 z/c/s）。
    fn lookup_short(&self, initials: &str, out: &mut Vec<LexiconEntry>);

    /// 零分配系统词库紧凑声母遍历（回调 `(word, freq, pinyin_len)`）。
    fn for_each_short(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        let mut buf = Vec::new();
        self.lookup_short(initials, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq, e.pinyin_len) {
                break;
            }
        }
    }

    /// 系统词库：完整声母简拼查询（保留 zh/ch/sh）。
    fn lookup_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>);

    /// 零分配系统词库完整声母遍历（回调 `(word, freq, pinyin_len)`）。
    fn for_each_short_full(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        let mut buf = Vec::new();
        self.lookup_short_full(initials, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq, e.pinyin_len) {
                break;
            }
        }
    }

    /// 系统词库：混合简拼后缀查询。
    fn lookup_suffix(&self, suffix: &str, out: &mut Vec<SuffixLexiconEntry>);

    /// 零分配混合简拼后缀遍历（回调 `(prefix_initials, word, freq)`，返回 `false` 提前终止）。
    fn for_each_suffix(&self, suffix: &str, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        let mut buf = Vec::new();
        self.lookup_suffix(suffix, &mut buf);
        for e in &buf {
            if !f(&e.prefix_initials, &e.word, e.freq) {
                break;
            }
        }
    }

    /// 系统 + 领域繁体词库：全拼前缀查询（系统优先）。
    fn lookup_trad(&self, prefix: &str, out: &mut Vec<LexiconEntry>);

    /// 系统词库完整拼音下某词的精确词频（`None` 表示该读音下无此词）。
    fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32>;

    /// 批量精确词频查询。
    fn exact_word_freqs(&self, pinyin: &str, words: &[&str]) -> Vec<Option<u32>> {
        words
            .iter()
            .map(|&w| self.exact_word_freq(pinyin, w))
            .collect()
    }

    /// 常用词层只读查询。
    fn is_common_word(&self, word: &str) -> bool;
    fn common_rank(&self, word: &str) -> Option<u32>;
    fn common_rank_for_pinyin(&self, pinyin: &str, is_complete: bool, word: &str) -> Option<u32>;
    fn lookup_common_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>);
    fn lookup_common_short(&self, initials: &str, out: &mut Vec<LexiconEntry>);
    fn for_each_common_short(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        let mut buf = Vec::new();
        self.lookup_common_short(initials, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq, e.pinyin_len) {
                break;
            }
        }
    }
    fn lookup_common_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>);
    fn for_each_common_short_full(
        &self,
        initials: &str,
        f: &mut dyn FnMut(&str, u32, usize) -> bool,
    ) {
        let mut buf = Vec::new();
        self.lookup_common_short_full(initials, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq, e.pinyin_len) {
                break;
            }
        }
    }
    fn lookup_common_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>);
    fn for_each_common_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        let mut buf = Vec::new();
        self.lookup_common_full(pinyin, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq) {
                break;
            }
        }
    }

    /// 领域静态词库只读查询（不含可变运行期热度）。
    fn word_domain(&self, word: &str) -> Option<usize>;
    fn domain_name(&self, id: usize) -> Option<&str>;
    fn domain_count(&self) -> usize;
    fn lookup_domain_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>);
    fn lookup_domain_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>);
    fn for_each_domain_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        let mut buf = Vec::new();
        self.lookup_domain_full(pinyin, &mut buf);
        for e in &buf {
            if !f(&e.word, e.freq) {
                break;
            }
        }
    }
    fn lookup_domain_short(&self, initials: &str, out: &mut Vec<LexiconEntry>);
    fn lookup_domain_exact_short(&self, initials: &str, out: &mut Vec<LexiconEntry>);

    /// Bigram 静态共现表只读查询。
    fn bigram_available(&self) -> bool;
    fn bigram_score(&self, prev: &str, next: &str) -> u32;
    fn bigram_scores(&self, prev: &str, nexts: &[&str]) -> Vec<u32> {
        nexts
            .iter()
            .map(|&next| self.bigram_score(prev, next))
            .collect()
    }

    /// 多音字误读表只读精确键查询。
    fn has_polyphone_misread(&self) -> bool;
    fn lookup_polyphone_misread(&self, key: &str, limit: usize) -> Vec<PolyphoneEntry>;

    /// 纯静态读音主次判定与常用词排名提示（输入 `key` 应已完成小写与 `v→ü` 规范化）。
    fn is_primary_reading(&self, key: &str, is_complete: bool, word: &str, freq: u32) -> bool;
    fn word_hints(
        &self,
        key: &str,
        is_complete: bool,
        word: &str,
        freq: u32,
    ) -> (bool, Option<u32>);

    /// 批量读音主次判定与常用词排名提示（对同一 `key` 一次性查索引并 O(1) 判定主读音，避免 O(N²) 扫描）。
    fn word_hints_batch(
        &self,
        key: &str,
        is_complete: bool,
        items: &[(&str, u32)],
    ) -> Vec<(bool, Option<u32>)> {
        items
            .iter()
            .map(|&(w, f)| self.word_hints(key, is_complete, w, f))
            .collect()
    }

    /// 按词反查静态词库中的规范全拼（常用 → 领域 → 系统）。
    fn canonical_pinyin_for_word(&self, word: &str) -> Option<String>;

    /// 面向 V1 WFST 构建（S3-2）的只读有序遍历：系统完整拼音词表 `(pinyin, word, freq)`。
    /// 回调返回 `false` 时提前终止遍历。
    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool);

    /// 面向 V1 WFST 构建（S3-2）的只读有序遍历：Bigram 共现表 `(prev, next, count)`。
    /// 回调返回 `false` 时提前终止遍历。
    fn for_each_bigram_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool);

    /// 系统词库完整拼音索引的唯一拼音键数量（大词库就绪判据：`>= 1000`）。
    fn full_key_count(&self) -> usize {
        0
    }

    /// 系统词库前缀索引 `index[prefix]` 下指定词的词频（O(1) 零分配查询）。
    fn prefix_word_freq(&self, prefix: &str, word: &str) -> Option<u32> {
        let _ = (prefix, word);
        None
    }

    /// 系统词库紧凑简拼索引 `short_index[initials]` 下指定词的词频。
    fn short_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        let _ = (initials, word);
        None
    }

    /// 系统词库完整声母简拼索引 `short_index_full[initials]` 下指定词的词频。
    fn short_full_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        let _ = (initials, word);
        None
    }

    /// 领域词库完整拼音索引 `domain_full_index[pinyin]` 下指定词的词频。
    fn domain_full_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        let _ = (pinyin, word);
        None
    }

    /// 常用词库完整拼音索引 `common_full_index[pinyin]` 下指定词的行序排名。
    fn common_full_rank(&self, pinyin: &str, word: &str) -> Option<u32> {
        let _ = (pinyin, word);
        None
    }

    /// 常用词库前缀索引 `common_index[prefix]` 是否包含指定词。
    fn common_prefix_has_word(&self, prefix: &str, word: &str) -> bool {
        let _ = (prefix, word);
        false
    }

    /// 系统 + 领域繁体词库带元数据查询（精确优先于前缀扩展，去重）。
    fn lookup_trad_meta(&self, key: &str, out: &mut Vec<WordEntry>) {
        let _ = (key, out);
    }

    /// 整句词图多音字误读查询（带正确读音系统词频回查）：`(word, correct_pinyin, freq)`。
    fn lookup_polyphone_misread_with_freq(
        &self,
        key: &str,
        limit: usize,
    ) -> Vec<(String, String, u32)> {
        let _ = (key, limit);
        Vec::new()
    }

    /// 惰性区间扫描常用词完整拼音索引（`key >= from`，`filter` 返回 `Skip` 时零词条解码）。
    fn scan_common_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        let _ = (from, filter, on_entry);
    }

    /// 惰性区间扫描系统词完整拼音索引（`key >= from`，`filter` 返回 `Skip` 时零词条解码）。
    fn scan_system_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        let _ = (from, filter, on_entry);
    }

    /// 惰性区间扫描领域词完整拼音索引（`key >= from`，`filter` 返回 `Skip` 时零词条解码）。
    fn scan_domain_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        let _ = (from, filter, on_entry);
    }

    /// 只读英文词典前缀查询（精确优先 + 频次序，最多 8 项）。
    fn lookup_english(&self, prefix: &str) -> Vec<String> {
        let _ = prefix;
        Vec::new()
    }

    /// 拆字反查词库只读查询（`u + 部件拼音`，按频次降序返回汉字列表；默认空实现）。
    fn lookup_radical(&self, key: &str, out: &mut Vec<String>) {
        let _ = (key, out);
    }

    /// 只读英文强前缀判定（整数比例：`len(input) * min_den >= len(word) * min_num`）。
    fn is_strong_english_prefix(
        &self,
        input: &str,
        min_num: usize,
        min_den: usize,
        max_rank: u32,
    ) -> bool {
        let _ = (input, min_num, min_den, max_rank);
        false
    }

    /// n-gram 语言模型只读查询（Q20 定点）。
    fn lm_available(&self) -> bool {
        false
    }
    fn lm_unigram_log10_q20(&self, word: &str) -> Option<i32> {
        let _ = word;
        None
    }
    fn lm_unigram_nats_q20(&self, word: &str) -> Option<i32> {
        let _ = word;
        None
    }
    fn lm_prepare_word(&self, word: &str) -> Option<LmWordKey> {
        let _ = word;
        None
    }
    fn lm_prepare_context(&self, prev: &str) -> Option<LmContextKey> {
        let _ = prev;
        None
    }
    fn lm_lookup_edge_q20(&self, ctx: &LmContextKey, wk: &LmWordKey) -> Option<LmEdgeQ20> {
        let _ = (ctx, wk);
        None
    }
    fn lm_lookup_bos_nats_q20(&self, wk: &LmWordKey) -> Option<i32> {
        let _ = wk;
        None
    }
    fn lm_backoff_bos_nats_q20(&self) -> Option<i32> {
        None
    }
    fn lm_direct_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        let _ = (prev, curr);
        None
    }
    fn lm_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        let _ = (prev, curr);
        None
    }

    /// 只读神经语言模型重排钩子（直接返回 `protocol::LogProb` = `1/1024 nat`）。
    fn neural_lm_available(&self) -> bool {
        false
    }
    fn score_neural_candidates(
        &self,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<Vec<LogProb>> {
        let _ = (context, candidates, max_trie_nodes);
        None
    }
}

/// 空只读知识快照（用于 `#![no_std]` 单测、Kani 与无词库降级场景）。
#[derive(Debug, Default, Clone, Copy)]
pub struct EmptyLexicon;

impl LexiconSnapshot for EmptyLexicon {
    fn entry_count(&self) -> usize {
        0
    }

    fn content_hash128(&self) -> Hash128 {
        crate::hash::combine_lexicon_provenance(None, None, None, None, None)
    }

    fn lookup_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_suffix(&self, _suffix: &str, _out: &mut Vec<SuffixLexiconEntry>) {}
    fn lookup_trad(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}

    fn exact_word_freq(&self, _pinyin: &str, _word: &str) -> Option<u32> {
        None
    }

    fn is_common_word(&self, _word: &str) -> bool {
        false
    }

    fn common_rank(&self, _word: &str) -> Option<u32> {
        None
    }

    fn common_rank_for_pinyin(
        &self,
        _pinyin: &str,
        _is_complete: bool,
        _word: &str,
    ) -> Option<u32> {
        None
    }

    fn lookup_common_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}

    fn word_domain(&self, _word: &str) -> Option<usize> {
        None
    }

    fn domain_name(&self, _id: usize) -> Option<&str> {
        None
    }

    fn domain_count(&self) -> usize {
        0
    }

    fn lookup_domain_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_exact_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}

    fn bigram_available(&self) -> bool {
        false
    }

    fn bigram_score(&self, _prev: &str, _next: &str) -> u32 {
        0
    }

    fn has_polyphone_misread(&self) -> bool {
        false
    }

    fn lookup_polyphone_misread(&self, _key: &str, _limit: usize) -> Vec<PolyphoneEntry> {
        Vec::new()
    }

    fn is_primary_reading(&self, _key: &str, _is_complete: bool, _word: &str, _freq: u32) -> bool {
        true
    }

    fn word_hints(
        &self,
        _key: &str,
        _is_complete: bool,
        _word: &str,
        _freq: u32,
    ) -> (bool, Option<u32>) {
        (true, None)
    }

    fn canonical_pinyin_for_word(&self, _word: &str) -> Option<String> {
        None
    }

    fn for_each_full_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
    fn for_each_bigram_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
}
