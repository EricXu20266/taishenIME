//! `#![no_std] + alloc` 候选排序架构 v2 核心纯计算模块（零 `HashMap` / 零浮点 / 全整数全序）。

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::pinyin;

/// 候选来源（与 `engine/src/lib.rs::Source` 语义严格一致）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Source {
    Dictionary,
    Phrase,
    Datetime,
    English,
    Emoji,
    Correction,
    Combo,
    Fuzzy,
    Mode,
    Voice,
    Sentence,
    Completion,
    Symbol,
}

impl Source {
    /// 来源的稳定字符串名（考试/诊断断言用，对外契约不可改名）。
    #[allow(dead_code)]
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::Dictionary => "Dictionary",
            Source::Phrase => "Phrase",
            Source::Datetime => "Datetime",
            Source::English => "English",
            Source::Emoji => "Emoji",
            Source::Correction => "Correction",
            Source::Combo => "Combo",
            Source::Fuzzy => "Fuzzy",
            Source::Mode => "Mode",
            Source::Voice => "Voice",
            Source::Sentence => "Sentence",
            Source::Completion => "Completion",
            Source::Symbol => "Symbol",
        }
    }
}

/// 精确键可信词频默认门槛（与 `engine::CREDIBLE_EXACT_FREQ` 一致）。
pub const CREDIBLE_EXACT_FREQ: u32 = 1600;

/// 单字高频可信门槛。
pub const CREDIBLE_SINGLE_CHAR_FREQ: u32 = 2500;

/// 多字精确词与前缀扩展的低频降权门槛。
pub const LOW_FREQ_EXACT_WORD_THRESHOLD: u32 = 500;

/// 候选裁决理由位标。
#[allow(dead_code)]
pub mod reason {
    pub const EXACT_PINYIN: u32 = 1 << 0;
    pub const USER_WORD: u32 = 1 << 1;
    pub const COMMON_WORD: u32 = 1 << 2;
    pub const HIGH_FREQ: u32 = 1 << 3;
    pub const CREDIBLE: u32 = 1 << 4;
    pub const CONTEXT_BOOST: u32 = 1 << 5;
    pub const AMBIG_SPLIT: u32 = 1 << 6;
    pub const COMPLETION: u32 = 1 << 7;
    pub const PINNED: u32 = 1 << 8;
    pub const DEMOTED: u32 = 1 << 9;
    pub const RARE_CHAR: u32 = 1 << 10;
    pub const USER_PHRASE: u32 = 1 << 11;
    pub const ENG_EXACT_TOP: u32 = 1 << 12;
    pub const CORR_PROMOTED: u32 = 1 << 13;
    pub const PREFIX_WORD: u32 = 1 << 14;
    pub const PREFIX_EXT: u32 = 1 << 15;
    pub const STITCHED: u32 = 1 << 16;
    pub const PREFIX_CHAR: u32 = 1 << 17;
    pub const POLYPHONE: u32 = 1 << 18;
}

/// 匹配关系（全序，越小越优）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Match {
    Exact = 0,
    Shape = 1,
    Extension = 2,
    Truncation = 3,
    Inferred = 4,
    Composed = 5,
    Foreign = 6,
}

impl Match {
    #[inline]
    #[allow(dead_code)]
    pub const fn rank(self) -> u8 {
        self as u8
    }

    #[inline]
    #[allow(dead_code)]
    pub const fn from_rank(r: u8) -> Option<Self> {
        match r {
            0 => Some(Match::Exact),
            1 => Some(Match::Shape),
            2 => Some(Match::Extension),
            3 => Some(Match::Truncation),
            4 => Some(Match::Inferred),
            5 => Some(Match::Composed),
            6 => Some(Match::Foreign),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Match::Exact => "L1:Exact",
            Match::Shape => "L2:Shape",
            Match::Extension => "L3:Extension",
            Match::Truncation => "L4:Truncation",
            Match::Inferred => "L5:Inferred",
            Match::Composed => "L6:Composed",
            Match::Foreign => "L7:Foreign",
        }
    }
}

/// 候选形态（簇内排序用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[allow(dead_code)]
pub enum Form {
    #[default]
    Text = 0,
    Emoji = 1,
    Symbol = 2,
}

impl Form {
    #[inline]
    pub const fn rank(self) -> u8 {
        self as u8
    }

    #[inline]
    #[allow(dead_code)]
    pub const fn from_rank(r: u8) -> Option<Self> {
        match r {
            0 => Some(Form::Text),
            1 => Some(Form::Emoji),
            2 => Some(Form::Symbol),
            _ => None,
        }
    }

    #[inline]
    #[allow(dead_code)]
    pub const fn as_str(self) -> &'static str {
        match self {
            Form::Text => "Text",
            Form::Emoji => "Emoji",
            Form::Symbol => "Symbol",
        }
    }
}

/// 显式意图子级（越小越优先，4 表示普通自然候选）。
pub mod explicit {
    pub const DATETIME: u8 = 0;
    pub const PHRASE: u8 = 1;
    pub const PINNED: u8 = 2;
    pub const PROMOTED: u8 = 3;
    pub const NATURAL: u8 = 4;
}

/// 输入形态特征：一次性构造，全部阶段只读。
#[derive(Debug, Clone)]
pub struct InputShape {
    #[allow(dead_code)]
    pub raw: String,
    pub norm: String,
    pub splits_clean: bool,
    pub best_split: Vec<String>,
    #[allow(dead_code)]
    pub tail: String,
    #[allow(dead_code)]
    pub all_splits: Vec<Vec<String>>,
    pub target_lens: Vec<usize>,
    pub syllable_count: usize,
}

impl InputShape {
    pub fn build(raw: &str) -> Self {
        let lower = raw.to_lowercase();
        let (stripped, boundaries) = pinyin::parse_delimited(&lower);
        let norm = pinyin::normalize_v(&stripped);
        let has_delims = !boundaries.is_empty();

        let all_splits = if has_delims {
            pinyin::split_variants_with_boundaries(&norm, &boundaries, 256)
        } else if pinyin::is_complete_pinyin(&norm) {
            filtered_complete_splits(&norm)
        } else {
            Vec::new()
        };
        let splits_clean = if has_delims {
            !all_splits.is_empty()
        } else {
            pinyin::is_complete_pinyin(&norm)
        };

        let (best_split, tail) = if splits_clean {
            let best = all_splits
                .iter()
                .min_by_key(|p| p.len())
                .cloned()
                .unwrap_or_else(|| greedy_split(&norm).0);
            (best, String::new())
        } else {
            greedy_split(&norm)
        };

        let target_lens: Vec<usize> = if !all_splits.is_empty() {
            let mut counts: Vec<usize> = all_splits.iter().map(|p| p.len()).collect();
            counts.sort_unstable();
            counts.dedup();
            counts
        } else if let Some(n) = pinyin::mixed_syllable_count(&norm) {
            vec![n]
        } else if let Some(n) = pinyin::short_pinyin_word_len(&norm) {
            vec![n]
        } else if norm.len() == 1 && norm.bytes().all(|b| b.is_ascii_lowercase()) {
            vec![1]
        } else {
            Vec::new()
        };

        let syllable_count = target_lens.first().copied().unwrap_or(best_split.len());

        Self {
            raw: raw.to_string(),
            norm,
            splits_clean,
            best_split,
            tail,
            all_splits,
            target_lens,
            syllable_count,
        }
    }

    #[inline]
    pub fn accepts_len(&self, chars: usize) -> bool {
        self.target_lens.contains(&chars)
    }

    #[inline]
    #[allow(dead_code)]
    pub fn split_eq(&self, cand: &[String]) -> bool {
        self.splits_clean && self.all_splits.iter().any(|s| s.as_slice() == cand)
    }

    #[inline]
    #[allow(dead_code)]
    pub fn is_prefix_of(&self, cand: &[String]) -> bool {
        self.splits_clean
            && self
                .all_splits
                .iter()
                .any(|s| cand.len() > s.len() && cand[..s.len()] == s[..])
    }

    #[inline]
    #[allow(dead_code)]
    pub fn starts_with(&self, cand: &[String]) -> bool {
        !cand.is_empty()
            && cand.len() < self.best_split.len()
            && self.best_split[..cand.len()] == cand[..]
    }
}

fn filtered_complete_splits(norm: &str) -> Vec<Vec<String>> {
    let variants = pinyin::syllable_split_variants(norm, 256);
    if variants.is_empty() {
        return Vec::new();
    }
    let input_is_single_syllable =
        pinyin::split_first_syllable(norm).is_some_and(|(_, rest)| rest.is_empty());
    let filtered: Vec<Vec<String>> = variants
        .iter()
        .filter(|p| {
            let true_glide =
                input_is_single_syllable && p.len() == 2 && p[1] == "e" && p[0].chars().count() > 1;
            true_glide || p.len() < 2 || p.iter().all(|s| s.chars().count() > 1)
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        variants
    } else {
        filtered
    }
}

pub fn greedy_split(norm: &str) -> (Vec<String>, String) {
    let mut syls = Vec::new();
    let mut rest = norm;
    while !rest.is_empty() {
        match pinyin::split_first_syllable(rest) {
            Some((s, rem)) => {
                syls.push(s.to_string());
                rest = rem;
            }
            None => break,
        }
    }
    (syls, rest.to_string())
}

#[derive(Debug, Clone, Copy)]
pub struct MatchInput<'a> {
    pub source: Source,
    pub reasons: u32,
    pub pinyin: Option<&'a str>,
    pub pinyin_len: usize,
    pub char_count: usize,
    pub total_chars: usize,
    pub clean_coverage: bool,
    pub is_loose_combo: bool,
}

pub fn match_of(input: &InputShape, cand: &MatchInput<'_>) -> Match {
    if cand.source == Source::Sentence {
        return if cand.clean_coverage {
            Match::Exact
        } else {
            Match::Composed
        };
    }
    if matches!(cand.source, Source::English | Source::Emoji) {
        return Match::Foreign;
    }
    if matches!(
        cand.source,
        Source::Datetime | Source::Phrase | Source::Mode | Source::Voice
    ) {
        return Match::Exact;
    }
    if cand.reasons & (reason::PREFIX_WORD | reason::PREFIX_CHAR) != 0 {
        return Match::Truncation;
    }
    if matches!(cand.source, Source::Fuzzy | Source::Correction) {
        if let Some(cp) = cand.pinyin
            && !cp.is_empty()
            && cp.len() < input.norm.len()
            && input.norm.starts_with(cp)
        {
            return Match::Truncation;
        }
        return Match::Inferred;
    }
    if cand.source == Source::Combo
        && ((cand.reasons & reason::STITCHED != 0) || cand.is_loose_combo)
    {
        return Match::Composed;
    }
    if cand.source == Source::Completion {
        return Match::Extension;
    }
    if let Some(cp) = cand.pinyin {
        if cp == input.norm {
            if cand.char_count == 0 {
                return Match::Foreign;
            }
            if input.splits_clean && cand.char_count == input.best_split.len() {
                return Match::Exact;
            }
            if input.accepts_len(cand.char_count) {
                return Match::Shape;
            }
            if !input.splits_clean {
                return Match::Extension;
            }
            return Match::Exact;
        }
        if !input.splits_clean && cand.source == Source::Combo && input.accepts_len(cand.char_count)
        {
            return Match::Shape;
        }
        if cp.len() > input.norm.len() && cp.starts_with(&input.norm) {
            if input.norm.len() == 1 && !input.splits_clean {
                if cand.char_count == 1 && cand.total_chars == 1 {
                    return Match::Shape;
                }
                return Match::Extension;
            }
            if !input.splits_clean && input.accepts_len(cand.char_count) {
                return Match::Shape;
            }
            return Match::Extension;
        }
        if !cp.is_empty() && cp.len() < input.norm.len() && input.norm.starts_with(cp) {
            return Match::Truncation;
        }
        if cand.source == Source::Combo {
            return Match::Composed;
        }
        return Match::Foreign;
    }

    if cand.source == Source::Dictionary && (cand.reasons & reason::PREFIX_EXT != 0) {
        if input.norm.len() == 1 && !input.splits_clean {
            if cand.char_count == 1 && cand.total_chars == 1 {
                return Match::Shape;
            }
            return Match::Extension;
        }
        if !input.splits_clean && input.accepts_len(cand.char_count) {
            return Match::Shape;
        }
        return Match::Extension;
    }

    if cand.source == Source::Dictionary && (cand.reasons & reason::EXACT_PINYIN != 0) {
        if cand.char_count == 0 {
            return Match::Foreign;
        }
        if input.splits_clean && cand.char_count == input.best_split.len() {
            return Match::Exact;
        }
        if input.accepts_len(cand.char_count) {
            return Match::Shape;
        }
        if !input.splits_clean {
            return Match::Extension;
        }
        return Match::Exact;
    }

    if !input.splits_clean && cand.source == Source::Combo {
        if input.accepts_len(cand.char_count) {
            return Match::Shape;
        }
        return Match::Composed;
    }

    if cand.source == Source::Combo {
        return Match::Composed;
    }

    Match::Foreign
}

pub fn extent_of(input: &InputShape, cand: &MatchInput<'_>, level: Match) -> u8 {
    match level {
        Match::Extension => {
            if cand.source == Source::Completion {
                return 1;
            }
            if let Some(cp) = cand.pinyin
                && let Some(rest) = cp.strip_prefix(&input.norm)
                && !rest.is_empty()
            {
                if !input.splits_clean {
                    return cand
                        .char_count
                        .saturating_sub(input.syllable_count)
                        .clamp(1, 50) as u8;
                }
                if pinyin::is_complete_pinyin(rest) {
                    let extra_syls = greedy_split(rest).0.len();
                    return extra_syls.clamp(1, 50) as u8;
                }
                return (100usize.saturating_add(rest.len())).min(u8::MAX as usize) as u8;
            }
            if !input.splits_clean || cand.char_count > input.syllable_count {
                cand.char_count
                    .saturating_sub(input.syllable_count)
                    .clamp(1, 50) as u8
            } else {
                let extra_bytes = cand.pinyin_len.saturating_sub(input.norm.len());
                (100usize.saturating_add(extra_bytes)).min(u8::MAX as usize) as u8
            }
        }
        Match::Truncation => {
            if let Some(cp) = cand.pinyin {
                let byte_diff = input.norm.len().saturating_sub(cp.len());
                let syl_diff = input.best_split.len().saturating_sub(cand.char_count);
                let d = if syl_diff > 0 { syl_diff } else { byte_diff };
                d.clamp(1, u8::MAX as usize) as u8
            } else {
                input
                    .syllable_count
                    .saturating_sub(cand.char_count)
                    .clamp(1, u8::MAX as usize) as u8
            }
        }
        Match::Composed if input.syllable_count > 0 && cand.char_count > 0 => {
            if cand.source == Source::Sentence
                && pinyin::is_pure_initials(&input.norm)
                && (input.syllable_count..=input.norm.len()).contains(&cand.char_count)
            {
                return 0;
            }
            cand.char_count
                .abs_diff(input.syllable_count)
                .min(u8::MAX as usize) as u8
        }
        _ => 0,
    }
}

/// 排序键 13 元组（纯整数全序，N5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RankKey(
    pub u8,  // 0: explicit_rank
    pub u8,  // 1: demoted
    pub u8,  // 2: rare_rank
    pub u8,  // 3: effective_match_tier
    pub u32, // 4: neural_short_rank（Q2b；`u32::MAX` = 无分，tier 内按神经分重排）
    pub u8,  // 5: pref_rank
    pub u8,  // 6: extent_rank
    pub u8,  // 7: user_tier
    pub u32, // 8: user_freq_rank
    pub u8,  // 9: segment_count
    pub u8,  // 10: context_rank
    pub u32, // 11: common_order
    pub u32, // 12: freq_rank
    pub u8,  // 13: form_rank
);

/// 排序键前缀（第 0..=12 槽，不含 `form_rank`）。
///
/// Why: 标准库元组的 `Ord` 只实现到 12 元，Q2b 新增一级后必须改用结构体；
/// 派生 `Ord` 按声明顺序逐字段比较，与原元组语义等价。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RankKeyPrefix(
    pub u8,
    pub u8,
    pub u8,
    pub u8,
    pub u32,
    pub u8,
    pub u8,
    pub u8,
    pub u32,
    pub u8,
    pub u8,
    pub u32,
    pub u32,
);

#[inline]
pub const fn rank_key_prefix(k: &RankKey) -> RankKeyPrefix {
    RankKeyPrefix(
        k.0, k.1, k.2, k.3, k.4, k.5, k.6, k.7, k.8, k.9, k.10, k.11, k.12,
    )
}

/// 纯函数单次簇感知排序（零 `HashMap`，使用确定性 `BTreeMap`）。
pub fn cluster_sort_order<'a, F>(len: usize, has_clusters: bool, item: F) -> Vec<usize>
where
    F: Fn(usize) -> (&'a str, &'a str, Form, RankKey),
{
    let mut order: Vec<usize> = (0..len).collect();
    if len <= 1 {
        return order;
    }
    if !has_clusters {
        let keys: Vec<RankKey> = (0..len).map(|i| item(i).3).collect();
        order.sort_by(|&a, &b| keys[a].cmp(&keys[b]).then_with(|| item(a).0.cmp(item(b).0)));
        return order;
    }
    let mut anchors: BTreeMap<&'a str, (bool, RankKeyPrefix)> = BTreeMap::new();
    let mut rows: Vec<(&'a str, &'a str, Form, RankKey)> = Vec::with_capacity(len);
    for i in 0..len {
        let row = item(i);
        let is_non_text = row.2 != Form::Text;
        let prefix = rank_key_prefix(&row.3);
        anchors
            .entry(row.1)
            .and_modify(|cur| {
                if (is_non_text, prefix) < *cur {
                    *cur = (is_non_text, prefix);
                }
            })
            .or_insert((is_non_text, prefix));
        rows.push(row);
    }
    order.sort_by(|&a, &b| {
        let (ta, ca, fa, ka) = rows[a];
        let (tb, cb, fb, kb) = rows[b];
        let pa = anchors[ca].1;
        let pb = anchors[cb].1;
        pa.cmp(&pb)
            .then_with(|| ca.cmp(cb))
            .then_with(|| fa.rank().cmp(&fb.rank()))
            .then_with(|| ka.12.cmp(&kb.12))
            .then_with(|| ta.cmp(tb))
    });
    order
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attestation {
    pub match_level: Match,
    pub extent_rank: u8,
    pub segment_count: u8,
    pub char_count: usize,
    pub freq: Option<u32>,
    pub user_tier: u8,
    pub user_freq: u32,
    pub common_order: Option<u32>,
    pub is_user: bool,
    pub user_boosted: bool,
    pub is_common: bool,
    pub has_rare: bool,
    pub context_lift: u8,
    pub explicit_rank: u8,
    pub demoted: bool,
    pub is_variant: bool,
    pub is_variant_prefix: bool,
    pub is_completion: bool,
    pub is_trailing_initial_trunc: bool,
    pub is_phrase_group: bool,
    pub is_prefix_word: bool,
    pub is_prefix_char: bool,
    pub is_sentence: bool,
    pub is_secondary_sentence: bool,
    pub has_exact_word: bool,
    pub has_clean_sentence: bool,
    pub has_credible_shape: bool,
    pub is_polyphone: bool,
    pub is_exact_spelling_single: bool,
    pub is_two_letter_typo: bool,
    /// Q2b：单字神经前置分排序键（默认 0 = 无分）。
    pub neural_short_rank: u32,
}

impl Default for Attestation {
    fn default() -> Self {
        Self {
            match_level: Match::Foreign,
            extent_rank: 0,
            segment_count: 1,
            char_count: 0,
            freq: None,
            user_tier: 3,
            user_freq: 0,
            common_order: None,
            is_user: false,
            user_boosted: false,
            is_common: false,
            has_rare: false,
            context_lift: 0,
            explicit_rank: explicit::NATURAL,
            demoted: false,
            is_variant: false,
            is_variant_prefix: false,
            is_completion: false,
            is_trailing_initial_trunc: false,
            is_phrase_group: false,
            is_prefix_word: false,
            is_prefix_char: false,
            is_sentence: false,
            is_secondary_sentence: false,
            has_exact_word: false,
            has_clean_sentence: false,
            has_credible_shape: false,
            is_polyphone: false,
            is_exact_spelling_single: false,
            is_two_letter_typo: false,
            neural_short_rank: 0,
        }
    }
}

impl Attestation {
    #[inline]
    #[allow(dead_code)]
    pub fn credible(&self) -> bool {
        self.credible_with(CREDIBLE_EXACT_FREQ)
    }

    #[inline]
    pub fn credible_with(&self, credible_exact_freq: u32) -> bool {
        !self.is_sentence
            && (self.user_boosted
                || self.is_common
                || self.freq.is_some_and(|f| f >= credible_exact_freq))
    }

    #[inline]
    #[allow(dead_code)]
    pub fn effective_match_tier(&self, exact_has_credible: bool) -> u8 {
        self.effective_match_tier_with(exact_has_credible, CREDIBLE_EXACT_FREQ)
    }

    #[inline]
    pub fn high_freq_single_char(&self) -> bool {
        self.char_count == 1 && self.freq.is_some_and(|f| f >= CREDIBLE_SINGLE_CHAR_FREQ)
    }

    #[inline]
    pub fn rare_demoted(&self) -> bool {
        self.has_rare && !self.is_user && !self.is_common && self.explicit_rank == explicit::NATURAL
    }

    #[inline]
    pub fn effective_match_tier_with(
        &self,
        exact_has_credible: bool,
        credible_exact_freq: u32,
    ) -> u8 {
        let cred = self.credible_with(credible_exact_freq);
        match self.match_level {
            Match::Exact => {
                if self.is_sentence {
                    if self.is_secondary_sentence {
                        if exact_has_credible { 6 } else { 5 }
                    } else {
                        4
                    }
                } else if self.user_boosted || self.is_common || self.context_lift >= 2 {
                    0
                } else if self.char_count >= 2 && cred {
                    1
                } else if self.high_freq_single_char() {
                    2
                } else if exact_has_credible
                    && self.char_count >= 2
                    && self.freq.is_some_and(|f| f < LOW_FREQ_EXACT_WORD_THRESHOLD)
                {
                    6
                } else {
                    4
                }
            }
            Match::Shape => {
                if cred {
                    1
                } else {
                    5
                }
            }
            Match::Extension => {
                if self.is_completion && (self.user_boosted || self.is_common) {
                    if !self.has_exact_word && self.has_clean_sentence {
                        4
                    } else {
                        3
                    }
                } else if (exact_has_credible
                    && self.context_lift < 2
                    && (!cred
                        || (self.extent_rank >= 100 && !self.user_boosted && !self.is_common)))
                    || ((self.has_exact_word || self.has_clean_sentence)
                        && self.context_lift < 2
                        && !self.user_boosted
                        && !self.is_common
                        && self.char_count >= 4
                        && self.freq.is_some_and(|f| f < LOW_FREQ_EXACT_WORD_THRESHOLD))
                {
                    6
                } else {
                    5
                }
            }
            Match::Truncation => {
                let variant_ok = if self.has_exact_word {
                    self.is_common || self.user_boosted
                } else {
                    cred
                };
                if !exact_has_credible
                    && !self.has_credible_shape
                    && self.is_variant
                    && !self.is_variant_prefix
                    && variant_ok
                    && self.char_count >= 2
                    && !self.is_trailing_initial_trunc
                {
                    0
                } else if self.is_prefix_word {
                    if exact_has_credible { 6 } else { 5 }
                } else if self.is_prefix_char || self.is_trailing_initial_trunc {
                    8
                } else {
                    6
                }
            }
            Match::Inferred => {
                if self.is_polyphone {
                    return 7;
                }
                if self.is_two_letter_typo {
                    return 4;
                }
                let variant_ok = if self.has_exact_word {
                    !self.is_variant_prefix && (self.is_common || self.user_boosted)
                } else {
                    cred
                };
                if self.is_trailing_initial_trunc {
                    8
                } else if !exact_has_credible
                    && !self.has_credible_shape
                    && self.is_variant
                    && variant_ok
                    && (self.char_count >= 2
                        || (self.is_exact_spelling_single
                            && !self.is_variant_prefix
                            && !self.has_exact_word
                            && !self.has_clean_sentence
                            && (self.is_common
                                || self.user_boosted
                                || self.high_freq_single_char())))
                {
                    if self.is_variant_prefix {
                        if !self.has_clean_sentence
                            || (!self.has_exact_word && (self.is_common || self.user_boosted))
                        {
                            4
                        } else {
                            7
                        }
                    } else if !self.has_clean_sentence {
                        0
                    } else {
                        7
                    }
                } else {
                    7
                }
            }
            Match::Composed => {
                if self.is_sentence || (self.is_phrase_group && self.extent_rank == 0) {
                    5
                } else {
                    8
                }
            }
            Match::Foreign => 9,
        }
    }

    #[inline]
    #[allow(dead_code)]
    pub fn rank_key(&self, pref_rank: u8, form: Form, exact_has_credible: bool) -> RankKey {
        self.rank_key_with(pref_rank, form, exact_has_credible, CREDIBLE_EXACT_FREQ)
    }

    #[inline]
    pub fn rank_key_with(
        &self,
        pref_rank: u8,
        form: Form,
        exact_has_credible: bool,
        credible_exact_freq: u32,
    ) -> RankKey {
        RankKey(
            self.explicit_rank,
            u8::from(self.demoted),
            u8::from(self.rare_demoted()),
            self.effective_match_tier_with(exact_has_credible, credible_exact_freq),
            u32::MAX.saturating_sub(self.neural_short_rank),
            pref_rank,
            self.extent_rank,
            self.user_tier,
            u32::MAX.saturating_sub(self.user_freq),
            self.segment_count,
            u8::MAX.saturating_sub(self.context_lift),
            self.common_order.unwrap_or(u32::MAX),
            u32::MAX.saturating_sub(self.freq.unwrap_or(0)),
            form.rank(),
        )
    }
}

#[inline]
pub fn pref_rank(sort_mode: u8, char_count: usize, is_english: bool) -> u8 {
    if sort_mode == 0 {
        return 0;
    }
    if is_english {
        return 2;
    }
    let single = char_count == 1;
    match sort_mode {
        1 => u8::from(!single),
        2 => u8::from(single),
        _ => 0,
    }
}

#[allow(dead_code)]
pub fn explain_pair(
    winner_text: &str,
    winner_key: &RankKey,
    winner_match: Match,
    loser_text: &str,
    loser_key: &RankKey,
    loser_match: Match,
) -> String {
    if winner_key.0 != loser_key.0 {
        return format!(
            "explicit: {winner_text}({}) < {loser_text}({})",
            winner_key.0, loser_key.0
        );
    }
    if winner_key.1 != loser_key.1 {
        return format!(
            "demoted: {winner_text}({}) < {loser_text}({})",
            winner_key.1, loser_key.1
        );
    }
    if winner_key.2 != loser_key.2 {
        return format!(
            "rare: {winner_text}({}) < {loser_text}({})",
            winner_key.2, loser_key.2
        );
    }
    if winner_key.3 != loser_key.3 {
        return format!(
            "match_tier: {winner_text}({}:{}) < {loser_text}({}:{})",
            winner_match.as_str(),
            winner_key.3,
            loser_match.as_str(),
            loser_key.3
        );
    }
    if winner_key.4 != loser_key.4 {
        return format!(
            "neural_short: {winner_text}({}) > {loser_text}({})",
            u32::MAX - winner_key.4,
            u32::MAX - loser_key.4
        );
    }
    if winner_key.5 != loser_key.5 {
        return format!(
            "pref: {winner_text}({}) < {loser_text}({})",
            winner_key.5, loser_key.5
        );
    }
    if winner_key.6 != loser_key.6 {
        return format!(
            "extent: {winner_text}({}) < {loser_text}({})",
            winner_key.6, loser_key.6
        );
    }
    if winner_key.7 != loser_key.7 {
        return format!(
            "user_tier: {winner_text}({}) < {loser_text}({})",
            winner_key.7, loser_key.7
        );
    }
    if winner_key.8 != loser_key.8 {
        return format!(
            "user_freq: {winner_text}({}) > {loser_text}({})",
            u32::MAX - winner_key.8,
            u32::MAX - loser_key.8
        );
    }
    if winner_key.9 != loser_key.9 {
        return format!(
            "segment: {winner_text}({}) < {loser_text}({})",
            winner_key.9, loser_key.9
        );
    }
    if winner_key.10 != loser_key.10 {
        return format!(
            "context: {winner_text}(lift={}) > {loser_text}(lift={})",
            u8::MAX - winner_key.10,
            u8::MAX - loser_key.10
        );
    }
    if winner_key.11 != loser_key.11 {
        return format!(
            "common_order: {winner_text}({}) < {loser_text}({})",
            winner_key.11, loser_key.11
        );
    }
    if winner_key.12 != loser_key.12 {
        return format!(
            "freq: {winner_text}({}) > {loser_text}({})",
            u32::MAX - winner_key.12,
            u32::MAX - loser_key.12
        );
    }
    if winner_key.13 != loser_key.13 {
        return format!(
            "form: {winner_text}({}) < {loser_text}({})",
            winner_key.13, loser_key.13
        );
    }
    format!("tiebreak(text): {winner_text} < {loser_text}")
}

/// 影子模式产物：新旧两套顺序 + 逐条差异归因。
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct RankDiff {
    pub input: String,
    pub old_order: Vec<String>,
    pub new_order: Vec<String>,
    pub changed: Vec<(String, usize, usize)>,
    pub explanation: Vec<String>,
}

#[allow(dead_code)]
impl RankDiff {
    #[inline]
    pub fn top1_changed(&self) -> bool {
        self.old_order.first() != self.new_order.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn match_and_form_rank_roundtrip() {
        let matches = [
            Match::Exact,
            Match::Shape,
            Match::Extension,
            Match::Truncation,
            Match::Inferred,
            Match::Composed,
            Match::Foreign,
        ];
        for (i, m) in matches.iter().enumerate() {
            assert_eq!(m.rank(), i as u8);
            assert_eq!(Match::from_rank(i as u8), Some(*m));
            assert!(!m.as_str().is_empty());
        }
        assert_eq!(Match::from_rank(7), None);

        for (i, f) in [Form::Text, Form::Emoji, Form::Symbol].iter().enumerate() {
            assert_eq!(f.rank(), i as u8);
            assert_eq!(Form::from_rank(i as u8), Some(*f));
            assert!(!f.as_str().is_empty());
        }
        assert_eq!(Form::from_rank(3), None);
    }

    #[test]
    fn input_shape_covers_complete_ambiguous_delimited_short_mixed_and_typo() {
        let nihao = InputShape::build("NiHao");
        assert_eq!(nihao.norm, "nihao");
        assert!(nihao.splits_clean);
        assert_eq!(nihao.best_split, sv(&["ni", "hao"]));
        assert!(nihao.tail.is_empty());
        assert!(nihao.accepts_len(2));
        assert!(!nihao.accepts_len(3));
        assert!(nihao.split_eq(&sv(&["ni", "hao"])));
        assert!(!nihao.split_eq(&sv(&["ni"])));
        assert!(nihao.is_prefix_of(&sv(&["ni", "hao", "ma"])));
        assert!(!nihao.is_prefix_of(&sv(&["ni", "hao"])));
        assert!(nihao.starts_with(&sv(&["ni"])));
        assert!(!nihao.starts_with(&sv(&["ni", "hao"])));

        // 隔音歧义：yuan 可为 1 音节 (yuan) 或 2 音节 (yu+an)
        let yuan = InputShape::build("yuan");
        assert!(yuan.splits_clean);
        assert!(yuan.accepts_len(1) && yuan.accepts_len(2));

        // 显式隔音符：xi'an 锁定 2 音节
        let xian = InputShape::build("xi'an");
        assert!(xian.splits_clean);
        assert_eq!(xian.target_lens, vec![2]);
        assert!(xian.split_eq(&sv(&["xi", "an"])));

        // 简拼与混拼
        let zg = InputShape::build("zg");
        assert!(!zg.splits_clean);
        assert_eq!(zg.target_lens, vec![2]);

        let shurf = InputShape::build("shurf");
        assert!(!shurf.splits_clean);
        assert_eq!(shurf.target_lens, vec![3]);

        // 英文/错拼残尾
        let hello = InputShape::build("hello");
        assert!(!hello.splits_clean);
        assert_eq!(hello.tail, "llo");
    }

    #[test]
    fn match_of_covers_all_seven_levels() {
        let sh = InputShape::build("nihao");
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::Dictionary,
                    reasons: reason::EXACT_PINYIN,
                    pinyin: Some("nihao"),
                    pinyin_len: 5,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Exact
        );
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::Sentence,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: true,
                    is_loose_combo: false,
                }
            ),
            Match::Exact
        );
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::Sentence,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Composed
        );
        let sh_zg = InputShape::build("zg");
        assert_eq!(
            match_of(
                &sh_zg,
                &MatchInput {
                    source: Source::Combo,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Shape
        );
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::Completion,
                    reasons: reason::COMPLETION,
                    pinyin: Some("nihaoma"),
                    pinyin_len: 7,
                    char_count: 3,
                    total_chars: 3,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Extension
        );
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::Dictionary,
                    reasons: reason::PREFIX_WORD,
                    pinyin: Some("ni"),
                    pinyin_len: 2,
                    char_count: 1,
                    total_chars: 1,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Truncation
        );
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::Correction,
                    reasons: 0,
                    pinyin: Some("nihao"),
                    pinyin_len: 5,
                    char_count: 2,
                    total_chars: 2,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Inferred
        );
        assert_eq!(
            match_of(
                &sh,
                &MatchInput {
                    source: Source::English,
                    reasons: 0,
                    pinyin: None,
                    pinyin_len: 0,
                    char_count: 0,
                    total_chars: 5,
                    clean_coverage: false,
                    is_loose_combo: false,
                }
            ),
            Match::Foreign
        );
    }

    #[test]
    fn extent_of_distinguishes_exact_syllable_boundary_and_char_prefix() {
        let sh = InputShape::build("lian");
        let exact_in = MatchInput {
            source: Source::Dictionary,
            reasons: reason::EXACT_PINYIN,
            pinyin: Some("lian"),
            pinyin_len: 4,
            char_count: 1,
            total_chars: 1,
            clean_coverage: false,
            is_loose_combo: false,
        };
        assert_eq!(extent_of(&sh, &exact_in, Match::Exact), 0);

        // lianxi 在音节边界多 1 音节，落入低桶 (< 100)
        let ext_syl = extent_of(
            &sh,
            &MatchInput {
                source: Source::Dictionary,
                reasons: reason::PREFIX_EXT,
                pinyin: Some("lianxi"),
                pinyin_len: 6,
                char_count: 2,
                total_chars: 2,
                clean_coverage: false,
                is_loose_combo: false,
            },
            Match::Extension,
        );
        assert!(ext_syl < 100, "音节边界补全应 < 100，实际 {ext_syl}");

        // liang 是字符前缀非音节边界，落入 >= 100 高桶
        let ext_char = extent_of(
            &sh,
            &MatchInput {
                source: Source::Dictionary,
                reasons: reason::PREFIX_EXT,
                pinyin: Some("liang"),
                pinyin_len: 5,
                char_count: 1,
                total_chars: 1,
                clean_coverage: false,
                is_loose_combo: false,
            },
            Match::Extension,
        );
        assert!(
            ext_char >= 100,
            "非音节边界字符前缀应 >= 100，实际 {ext_char}"
        );
    }

    #[test]
    fn effective_match_tier_handles_low_freq_exact_and_polyphone_and_typo() {
        let base_exact = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(2000),
            ..Default::default()
        };
        assert_eq!(base_exact.effective_match_tier(true), 1);

        // 存在可信精确词时，低频精确词 (< 500) 落入 6 桶，低于高可信精确词 (1 桶)
        let low_exact = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(300),
            ..Default::default()
        };
        assert_eq!(low_exact.effective_match_tier(true), 6);
        assert!(low_exact.effective_match_tier(true) > base_exact.effective_match_tier(true));

        // 无可信精确词时，高可信常用纠错（is_variant=true）优先于低频精确撞词
        let inferred = Attestation {
            match_level: Match::Inferred,
            char_count: 2,
            freq: Some(2500),
            is_common: true,
            is_variant: true,
            ..Default::default()
        };
        assert!(
            low_exact.effective_match_tier(false) > inferred.effective_match_tier(false),
            "低频精确撞词应排在高可信纠错之后"
        );

        // 多音字误读归入末尾桶，不得抢占精确主读
        let poly = Attestation {
            match_level: Match::Inferred,
            char_count: 2,
            is_polyphone: true,
            ..Default::default()
        };
        assert!(poly.effective_match_tier(true) > base_exact.effective_match_tier(true));
    }

    #[test]
    fn rank_key_strict_total_order_and_pref_rank() {
        assert_eq!(pref_rank(0, 1, false), 0);
        assert!(pref_rank(1, 1, false) < pref_rank(1, 2, false));
        assert!(pref_rank(2, 3, false) < pref_rank(2, 1, false));
        assert!(pref_rank(1, 5, true) >= pref_rank(1, 1, false));

        let items = [
            Attestation {
                explicit_rank: explicit::PINNED,
                match_level: Match::Exact,
                char_count: 2,
                freq: Some(100),
                ..Default::default()
            },
            Attestation {
                explicit_rank: explicit::NATURAL,
                match_level: Match::Exact,
                char_count: 2,
                is_user: true,
                user_boosted: true,
                user_tier: 0,
                user_freq: 500,
                freq: Some(2000),
                ..Default::default()
            },
            Attestation {
                explicit_rank: explicit::NATURAL,
                match_level: Match::Exact,
                char_count: 2,
                is_common: true,
                common_order: Some(10),
                freq: Some(1800),
                ..Default::default()
            },
            Attestation {
                explicit_rank: explicit::NATURAL,
                match_level: Match::Extension,
                char_count: 3,
                is_completion: true,
                freq: Some(2500),
                ..Default::default()
            },
            Attestation {
                explicit_rank: explicit::NATURAL,
                match_level: Match::Exact,
                char_count: 2,
                demoted: true,
                freq: Some(9999),
                ..Default::default()
            },
        ];
        let keys: Vec<RankKey> = items
            .iter()
            .map(|a| a.rank_key(0, Form::Text, true))
            .collect();
        // 严格单调递增且满足传递性与反对称性
        for i in 0..keys.len() {
            assert_eq!(keys[i].cmp(&keys[i]), core::cmp::Ordering::Equal);
            for j in (i + 1)..keys.len() {
                assert!(keys[i] < keys[j], "keys[{i}] 应严格优于 keys[{j}]");
                assert!(keys[j] > keys[i]);
            }
        }
        let reason_str = explain_pair(
            "置顶词",
            &keys[0],
            Match::Exact,
            "用户词",
            &keys[1],
            Match::Exact,
        );
        assert!(
            reason_str.contains("explicit"),
            "explain_pair 应定位首个差异维度: {reason_str}"
        );
        let demote_str = explain_pair(
            "用户词",
            &keys[1],
            Match::Exact,
            "降权词",
            &keys[4],
            Match::Exact,
        );
        assert!(
            demote_str.contains("demoted"),
            "explain_pair 应识别降权: {demote_str}"
        );
    }

    #[test]
    fn cluster_sort_order_anchors_emoji_after_base_and_is_shuffle_invariant() {
        let base_a = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(3000),
            ..Default::default()
        };
        let base_b = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(2000),
            ..Default::default()
        };
        let emoji_a = Attestation {
            match_level: Match::Exact,
            char_count: 2,
            freq: Some(100),
            ..Default::default()
        };
        let cands = [
            (
                "谢谢🙏",
                "谢谢",
                Form::Emoji,
                emoji_a.rank_key(0, Form::Emoji, true),
            ),
            (
                "写写",
                "写写",
                Form::Text,
                base_b.rank_key(0, Form::Text, true),
            ),
            (
                "谢谢",
                "谢谢",
                Form::Text,
                base_a.rank_key(0, Form::Text, true),
            ),
        ];
        let order1 = cluster_sort_order(cands.len(), true, |i| cands[i]);
        let texts1: Vec<&str> = order1.iter().map(|&i| cands[i].0).collect();
        assert_eq!(texts1, vec!["谢谢", "谢谢🙏", "写写"]);

        // 置换输入顺序后输出必须完全一致
        let perm = [cands[1], cands[2], cands[0]];
        let order2 = cluster_sort_order(perm.len(), true, |i| perm[i]);
        let texts2: Vec<&str> = order2.iter().map(|&i| perm[i].0).collect();
        assert_eq!(texts2, texts1);
    }
}
