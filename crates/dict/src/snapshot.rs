//! `#![no_std] + alloc` 只读知识层契约（[`LexiconSnapshot`] 与共享只读数据结构）。
//!
//! 约束：
//! - **H2**：本模块及整个 `crates/dict` 不得出现会话瞬时态类型，不得提供任何写方法（全部 `&self`）。
//! - **N3 / S1-7**：关闭 `std` feature 后可被 `#![no_std]` 的 `core` 直接依赖消费。

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use protocol::Hash128;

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

    /// 系统词库：紧凑声母简拼查询（zh/ch/sh 归一为 z/c/s）。
    fn lookup_short(&self, initials: &str, out: &mut Vec<LexiconEntry>);

    /// 系统词库：完整声母简拼查询（保留 zh/ch/sh）。
    fn lookup_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>);

    /// 系统词库：混合简拼后缀查询。
    fn lookup_suffix(&self, suffix: &str, out: &mut Vec<SuffixLexiconEntry>);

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
    fn lookup_common_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>);
    fn lookup_common_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>);

    /// 领域静态词库只读查询（不含可变运行期热度）。
    fn word_domain(&self, word: &str) -> Option<usize>;
    fn domain_name(&self, id: usize) -> Option<&str>;
    fn domain_count(&self) -> usize;
    fn lookup_domain_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>);
    fn lookup_domain_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>);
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

    /// 按词反查静态词库中的规范全拼（常用 → 领域 → 系统）。
    fn canonical_pinyin_for_word(&self, word: &str) -> Option<String>;

    /// 面向 V1 WFST 构建（S3-2）的只读有序遍历：系统完整拼音词表 `(pinyin, word, freq)`。
    /// 回调返回 `false` 时提前终止遍历。
    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool);

    /// 面向 V1 WFST 构建（S3-2）的只读有序遍历：Bigram 共现表 `(prev, next, count)`。
    /// 回调返回 `false` 时提前终止遍历。
    fn for_each_bigram_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool);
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
