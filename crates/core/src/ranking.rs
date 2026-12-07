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
    pub norm: String,
    pub splits_clean: bool,
    pub best_split: Vec<String>,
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

        let best_split = if splits_clean {
            all_splits
                .iter()
                .min_by_key(|p| p.len())
                .cloned()
                .unwrap_or_else(|| greedy_split(&norm).0)
        } else {
            greedy_split(&norm).0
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
            norm,
            splits_clean,
            best_split,
            target_lens,
            syllable_count,
        }
    }

    #[inline]
    pub fn accepts_len(&self, chars: usize) -> bool {
        self.target_lens.contains(&chars)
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
    pub u8,  // 4: pref_rank
    pub u8,  // 5: extent_rank
    pub u8,  // 6: user_tier
    pub u32, // 7: user_freq_rank
    pub u8,  // 8: segment_count
    pub u8,  // 9: context_rank
    pub u32, // 10: common_order
    pub u32, // 11: freq_rank
    pub u8,  // 12: form_rank
);

pub type RankKeyPrefix = (u8, u8, u8, u8, u8, u8, u8, u32, u8, u8, u32, u32);

#[inline]
pub const fn rank_key_prefix(k: &RankKey) -> RankKeyPrefix {
    (k.0, k.1, k.2, k.3, k.4, k.5, k.6, k.7, k.8, k.9, k.10, k.11)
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
            .then_with(|| ka.11.cmp(&kb.11))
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
        }
    }
}

impl Attestation {
    #[inline]
    pub fn credible_with(&self, credible_exact_freq: u32) -> bool {
        !self.is_sentence
            && (self.user_boosted
                || self.is_common
                || self.freq.is_some_and(|f| f >= credible_exact_freq))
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
            "pref: {winner_text}({}) < {loser_text}({})",
            winner_key.4, loser_key.4
        );
    }
    if winner_key.5 != loser_key.5 {
        return format!(
            "extent: {winner_text}({}) < {loser_text}({})",
            winner_key.5, loser_key.5
        );
    }
    if winner_key.6 != loser_key.6 {
        return format!(
            "user_tier: {winner_text}({}) < {loser_text}({})",
            winner_key.6, loser_key.6
        );
    }
    if winner_key.7 != loser_key.7 {
        return format!(
            "user_freq: {winner_text}({}) > {loser_text}({})",
            u32::MAX - winner_key.7,
            u32::MAX - loser_key.7
        );
    }
    if winner_key.8 != loser_key.8 {
        return format!(
            "segment: {winner_text}({}) < {loser_text}({})",
            winner_key.8, loser_key.8
        );
    }
    if winner_key.9 != loser_key.9 {
        return format!(
            "context: {winner_text}(lift={}) > {loser_text}(lift={})",
            u8::MAX - winner_key.9,
            u8::MAX - loser_key.9
        );
    }
    if winner_key.10 != loser_key.10 {
        return format!(
            "common_order: {winner_text}({}) < {loser_text}({})",
            winner_key.10, loser_key.10
        );
    }
    if winner_key.11 != loser_key.11 {
        return format!(
            "freq: {winner_text}({}) > {loser_text}({})",
            u32::MAX - winner_key.11,
            u32::MAX - loser_key.11
        );
    }
    if winner_key.12 != loser_key.12 {
        return format!(
            "form: {winner_text}({}) < {loser_text}({})",
            winner_key.12, loser_key.12
        );
    }
    format!("tiebreak(text): {winner_text} < {loser_text}")
}
