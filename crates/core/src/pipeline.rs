//! `#![no_std] + alloc` 候选召回、整句注入、v2 归约排序与首屏保护管线。
//!
//! 约束：
//! - 严格零 `std`、零 `unsafe`、零 `HashMap`/`HashSet`、零 `f32`/`f64`、零墙钟；
//! - 与生产 `Engine::query_pinyin_core` / `apply_sentence_candidates` / `inject_sentence_entries`
//!   / `append_prefix_compose_candidates` / `reduce_candidates` / `rank_and_truncate`
//!   / `apply_first_page_protections` / `reposition_promoted_english` / `insert_symbol_hints`
//!   逐阶段语义对齐；
//! - 所有只读词库/LM/神经重排查询经 `&dyn LexiconSnapshot`，所有用户记忆查询经 `&dyn MemoryView`。

pub(crate) mod filter;
pub(crate) mod record;
pub(crate) mod score;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use dict::{ComboMetaEntry, LexiconSnapshot, WordEntry};
use protocol::{CandidateKind, EditState, ModeBits};

use crate::memory::{DecodeOptions, MemoryView};
use crate::pinyin::{
    complete_syllable_counts, is_complete_pinyin, is_hanzi, is_valid_pinyin_prefix,
    mixed_syllable_count, normalize_v, parse_delimited, split_first_syllable,
    split_variants_with_boundaries, syllable_split_variants,
};
use crate::ranking::{
    self, CREDIBLE_EXACT_FREQ, Form, InputShape, Match, MatchInput, Source, reason,
};
use crate::recall::{self, Q_ONE, WordFact, scale_ratio_i64};
use crate::sentence::{self, SentenceEntry, SentenceTuning, SentenceWordSpan};
use crate::{context, correction, datetime, emoji, fuzzy, mistake, shuangpin, symbol, trad};

/// 纠错变体单变体补入上限（与 `Engine::CORR_TAKE` 对齐）。
const CORR_TAKE: usize = 3;
/// 候选生成充足阈值（与 `Engine::GEN_SUFFICIENT_COUNT` 对齐）。
const GEN_SUFFICIENT_COUNT: usize = 9;
/// 候选生成池软上限（与 `Engine::GEN_POOL_CAP` 对齐）。
const GEN_POOL_CAP: usize = 72;
/// 归约前候选池硬上限（与 `Engine::RANKING_CANDIDATE_BUDGET` 对齐）。
const RANKING_CANDIDATE_BUDGET: usize = 4096;
/// 首屏主整句上限（与 `Engine::GEN_SENTENCE_LIMIT` 对齐）。
const GEN_SENTENCE_LIMIT: usize = 3;
/// 长句总整句上限（与 `Engine::GEN_LONG_SENTENCE_LIMIT` 对齐）。
const GEN_LONG_SENTENCE_LIMIT: usize = 10;
/// 长句次优整句上限（与 `Engine::LONG_SENTENCE_SECONDARY_CAP` 对齐）。
const LONG_SENTENCE_SECONDARY_CAP: usize = 7;
/// P2-1 多音字误读单次最多注入条数（与 `Engine::POLYPHONE_HARD_CAP` 对齐）。
const POLYPHONE_HARD_CAP: usize = 2;
/// 前缀补全条数上限（与 `Engine::COMPLETION_TAKE` 对齐）。
const COMPLETION_TAKE: usize = 2;
/// 词级长句过滤上限（与 `Engine::MAX_CAND_WORD_LEN` 对齐）。
const MAX_CAND_WORD_LEN: usize = 10;
/// 拼音直出符号槽位（首屏第 5 位，与 `Engine::SYMBOL_HINT_SLOT` 对齐）。
const SYMBOL_HINT_SLOT: usize = 4;
/// 尾部英文候选上限（与 `Engine::ENG_TAIL_LIMIT` 对齐）。
const ENG_TAIL_LIMIT: usize = 3;

// ─── Q20 整数常量（1.0 = 1 << 20 = 1_048_576） ───
const SENTENCE_DELTA_LIMIT_Q20: i64 = 2 * Q_ONE; // 2.0
const SENTENCE_ABBREV_DELTA_LIMIT_Q20: i64 = 2_936_013; // round(2.8 * 2^20)
const SENTENCE_ALT_SPLIT_DELTA_LIMIT_Q20: i64 = 3_984_589; // round(3.8 * 2^20)
const SENTENCE_SECONDARY_DELTA_LIMIT_Q20: i64 = 6 * Q_ONE; // 6.0
const SENTENCE_SECONDARY_ABBREV_DELTA_LIMIT_Q20: i64 = 6_815_744; // 6.5
const SENTENCE_LM_FLOOR_Q20: i64 = -6_815_744; // -6.5
const NEURAL_SENTENCE_LM_FLOOR_Q20: i64 = -12_792_627; // round(-12.2 * 2^20)
const PHRASE_GROUP_CONSENSUS_LIFT_Q20: i64 = 629_146; // round(0.6 * 2^20)
const LN2_Q20: i64 = 726_817; // round(ln(2) * 2^20)

/// 候选解码静态配置（默认值与 `Engine::new()` + `Tuning::default()` 严格一致）。
#[derive(Debug, Clone, Copy)]
pub struct DecodeConfig {
    pub page_size: usize,
    pub max_pages: usize,
    pub fuzzy_flags: u32,
    pub correction_enabled: bool,
    pub polyphone_correction_enabled: bool,
    pub mix_mode_enabled: bool,
    pub completion_enabled: bool,
    pub phrase_enabled: bool,
    pub context_enabled: bool,
    pub emoji_enabled: bool,
    pub use_builtin_phrases: bool,
    pub use_builtin_pins: bool,
    pub sort_mode: u8,
    pub cluster_slot_limit: usize,
    pub credible_exact_freq: u32,
    pub context_weight_cap: u32,
    pub context_builtin_weight: u32,
    pub english_prefix_demote_oov: u32,
    pub sentence_delta_limit_q20: i64,
    pub sentence_abbrev_delta_limit_q20: i64,
    pub sentence_lm_floor_q20: i64,
    pub neural_sentence_lm_floor_q20: i64,
    pub sentence_tuning: SentenceTuning,
}

impl Default for DecodeConfig {
    fn default() -> Self {
        Self {
            page_size: 7,
            max_pages: 8,
            fuzzy_flags: 0,
            correction_enabled: true,
            polyphone_correction_enabled: true,
            mix_mode_enabled: true,
            completion_enabled: true,
            phrase_enabled: true,
            context_enabled: true,
            emoji_enabled: false,
            use_builtin_phrases: true,
            use_builtin_pins: true,
            sort_mode: 0,
            cluster_slot_limit: 2,
            credible_exact_freq: CREDIBLE_EXACT_FREQ,
            context_weight_cap: 20,
            context_builtin_weight: 32,
            english_prefix_demote_oov: 2,
            sentence_delta_limit_q20: SENTENCE_DELTA_LIMIT_Q20,
            sentence_abbrev_delta_limit_q20: SENTENCE_ABBREV_DELTA_LIMIT_Q20,
            sentence_lm_floor_q20: SENTENCE_LM_FLOOR_Q20,
            neural_sentence_lm_floor_q20: NEURAL_SENTENCE_LM_FLOOR_Q20,
            sentence_tuning: SentenceTuning::default(),
        }
    }
}

impl DecodeConfig {
    /// 由只读 `DecodeOptions` 构造管线配置（零浮点，与 `DecodeConfig::default()` 完全一致）。
    pub fn from_options(opts: &DecodeOptions) -> Self {
        Self {
            page_size: usize::from(opts.page_size.clamp(1, 20)),
            max_pages: usize::from(opts.max_pages.clamp(1, 32)),
            fuzzy_flags: opts.fuzzy_flags,
            correction_enabled: opts.correction_enabled,
            polyphone_correction_enabled: opts.polyphone_correction_enabled,
            mix_mode_enabled: opts.mix_mode_enabled,
            completion_enabled: opts.completion_enabled,
            phrase_enabled: opts.phrase_enabled,
            context_enabled: opts.context_enabled,
            emoji_enabled: opts.emoji_enabled,
            use_builtin_phrases: opts.use_builtin_phrases,
            use_builtin_pins: opts.use_builtin_pins,
            sort_mode: opts.sort_mode,
            cluster_slot_limit: usize::from(opts.cluster_slot_limit.clamp(1, 5)),
            credible_exact_freq: opts.credible_exact_freq,
            context_weight_cap: opts.context_weight_cap,
            context_builtin_weight: opts.context_builtin_weight,
            english_prefix_demote_oov: opts.english_prefix_demote_oov,
            sentence_delta_limit_q20: opts.sentence_delta_limit_q20,
            sentence_abbrev_delta_limit_q20: opts.sentence_abbrev_delta_limit_q20,
            sentence_lm_floor_q20: opts.sentence_lm_floor_q20,
            neural_sentence_lm_floor_q20: opts.neural_sentence_lm_floor_q20,
            sentence_tuning: SentenceTuning {
                abbrev_penalty_q20: opts.abbrev_penalty_q20,
                edit_cost_q20: opts.edit_cost_q20,
                low_freq_cutoff: opts.low_freq_cutoff,
                low_freq_penalty_q20: opts.low_freq_penalty_q20,
                bigram_min_count: opts.bigram_min_count,
                two_char_strong_score_q20: opts.two_char_strong_score_q20,
                two_char_margin_score_q20: opts.two_char_margin_score_q20,
                neural_lm_weight_milli: opts.neural_lm_weight_milli,
                neural_rerank_top_n: usize::from(opts.neural_rerank_top_n.clamp(1, 64)),
                neural_beam_width: usize::from(opts.neural_beam_width.clamp(4, 64)),
            },
        }
    }
}

/// 候选诊断层级常量（对齐历史 `engine::tier` 与 Windows IPC `CandidateMeta.tier`）。
pub(crate) mod diag_tier {
    pub const EXPLICIT: u8 = 0;
    pub const EXACT: u8 = 1;
    pub const COMPLETION: u8 = 2;
    pub const INFERRED: u8 = 3;
    pub const COMPOSED: u8 = 4;
    pub const ENGLISH: u8 = 5;
}

#[inline]
pub(crate) fn meta_tier_for_source(source: Source) -> u8 {
    match source {
        Source::Datetime | Source::Phrase | Source::Mode | Source::Voice | Source::Symbol => {
            diag_tier::EXPLICIT
        }
        Source::Dictionary => diag_tier::EXACT,
        Source::Completion => diag_tier::COMPLETION,
        Source::Correction | Source::Fuzzy => diag_tier::INFERRED,
        Source::Combo | Source::Sentence => diag_tier::COMPOSED,
        Source::English | Source::Emoji => diag_tier::ENGLISH,
    }
}

#[inline]
fn meta_tier_from_candidate(c: &Candidate) -> u8 {
    if let Some(a) = c.attest {
        if a.explicit_rank < ranking::explicit::NATURAL {
            return diag_tier::EXPLICIT;
        }
        return match a.match_level {
            Match::Exact | Match::Shape => {
                if a.is_sentence {
                    diag_tier::COMPOSED
                } else {
                    diag_tier::EXACT
                }
            }
            Match::Extension => {
                if a.is_completion {
                    diag_tier::COMPLETION
                } else {
                    diag_tier::EXACT
                }
            }
            Match::Truncation | Match::Inferred => diag_tier::INFERRED,
            Match::Composed => diag_tier::COMPOSED,
            Match::Foreign => diag_tier::ENGLISH,
        };
    }
    meta_tier_for_source(c.source)
}

/// 管线输出的展示候选记录（供 `core::step` 分页、提交、K4 溢出与单遍遥测使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineCandidate {
    /// 展示文本（已应用英文大小写或繁体输出转换）。
    pub text: String,
    /// 原始词条文本（供学习与去重）。
    pub raw_word: String,
    pub comment: Option<String>,
    pub kind: CandidateKind,
    pub source: Source,
    pub tier: u8,
    pub match_level: Option<u8>,
    pub form: u8,
    pub score: Option<i32>,
    pub learnable: bool,
    pub consumed_syllables: u8,
    pub reasons: u32,
    pub score_trace: record::ScoreTrace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapState {
    Lower,
    Capitalize,
    Upper,
}

pub fn detect_cap_state(raw: &str) -> CapState {
    let mut chars = raw.chars();
    let Some(first) = chars.next() else {
        return CapState::Lower;
    };
    if chars.next().is_some_and(|c| c.is_ascii_uppercase()) {
        CapState::Upper
    } else if first.is_ascii_uppercase() {
        CapState::Capitalize
    } else {
        CapState::Lower
    }
}

pub fn apply_cap(word: &str, cap_state: CapState) -> String {
    if word.chars().any(|c| c.is_ascii_uppercase()) {
        return word.to_string();
    }
    match cap_state {
        CapState::Lower => word.to_string(),
        CapState::Capitalize => {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = String::with_capacity(word.len());
                    out.push(first.to_ascii_uppercase());
                    out.push_str(chars.as_str());
                    out
                }
                None => word.to_string(),
            }
        }
        CapState::Upper => word.to_ascii_uppercase(),
    }
}

pub fn split_cn_en_camel(raw: &str) -> Option<(&str, &str)> {
    let bytes = raw.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_lowercase() {
        return None;
    }
    let split_pos = bytes.iter().position(|b| b.is_ascii_uppercase())?;
    if split_pos < 2 {
        return None;
    }
    let (cn_part, en_part) = (&raw[..split_pos], &raw[split_pos..]);
    if cn_part.bytes().all(|b| b.is_ascii_lowercase())
        && en_part.len() >= 2
        && en_part.bytes().all(|b| b.is_ascii_alphabetic())
    {
        Some((cn_part, en_part))
    } else {
        None
    }
}

/// 内置词级置顶表（与 `Engine::builtin_pin_words` 一致）。
pub const BUILTIN_PIN_WORDS: &[&str] = &["的", "吗", "嘛"];

/// 内置快捷短语表（与 `Engine::builtin_phrases` 一致）。
pub const BUILTIN_PHRASES: &[(&str, &str)] = &[
    ("bq", "不客气"),
    ("wm", "我们"),
    ("gs", "公司"),
    ("zj", "再见"),
    ("wx", "微信"),
    ("hy", "会议"),
    ("bg", "报告"),
    ("ht", "合同"),
    ("fp", "发票"),
    ("xiex", "谢谢"),
];

#[inline]
pub fn is_builtin_pin_word(word: &str) -> bool {
    BUILTIN_PIN_WORDS.contains(&word)
}

#[inline]
pub fn builtin_phrase(code: &str) -> Option<&'static str> {
    BUILTIN_PHRASES
        .iter()
        .find(|(k, _)| *k == code)
        .map(|(_, v)| *v)
}

/// 解析有效短语：用户记忆表优先于内置表（空词库 `entry_count == 0` 时仅查用户表，防空库 K4 溢出误触发内置简码）。
#[inline]
fn lookup_phrase_effective<'a>(
    dict: &dyn LexiconSnapshot,
    memory: &'a dyn MemoryView,
    code: &str,
    use_builtin_phrases: bool,
) -> Option<(&'a str, bool)> {
    if let Some(text) = memory.lookup_phrase(code) {
        Some((text, memory.is_user_phrase(code)))
    } else if use_builtin_phrases && dict.entry_count() > 0 {
        builtin_phrase(code).map(|text| (text, false))
    } else {
        None
    }
}

#[inline]
fn user_short_hit(memory: &dyn MemoryView, code: &str) -> bool {
    let key = normalize_v(&code.to_lowercase());
    let mut buf = Vec::new();
    memory.user_short_entries(&key, &mut buf);
    if !buf.is_empty() {
        return true;
    }
    memory.user_short_full_entries(&key, &mut buf);
    !buf.is_empty()
}

/// 纯整数计算 `ln(y_centi / 100.0)` 的 Q20 定点值（要求 `y_centi >= 100`，误差 `< 1e-5`）。
fn ln_q20_from_centi(y_centi: u64) -> i64 {
    if y_centi <= 100 {
        return 0;
    }
    let mut y = (u128::from(y_centi) << 30) / 100;
    let mut k: i64 = 0;
    while y >= (2u128 << 30) {
        y >>= 1;
        k += 1;
    }
    let one = 1u128 << 30;
    let num = y.saturating_sub(one);
    let den = y.saturating_add(one);
    let t = (num << 30) / den;
    let t2 = (t * t) >> 30;
    let mut term = t;
    let mut sum = term;
    for d in [3u128, 5, 7, 9] {
        term = (term * t2) >> 30;
        sum += term / d;
    }
    let ln_norm_q20 = ((2 * sum + (1u128 << 9)) >> 10) as i64;
    k * LN2_Q20 + ln_norm_q20
}

/// 纯整数 `calibrate_exact_freq_with_lm`（与 `engine/src/lib.rs:780` 精确等价）。
fn calibrate_exact_freq_with_lm(
    dict: &dyn LexiconSnapshot,
    base_freq: Option<u32>,
    text: &str,
) -> Option<u32> {
    let nine_q20 = 9 * Q_ONE;
    let seven_q20 = 7 * Q_ONE;
    match base_freq {
        Some(f) if f > 401 => Some(f),
        Some(f) => {
            if let Some(lp_q20) = dict.lm_unigram_log10_q20(text) {
                let clamped = (i64::from(lp_q20) + nine_q20).clamp(0, seven_q20);
                let bonus = ((i128::from(clamped) * 98 + i128::from(seven_q20) / 2)
                    / i128::from(seven_q20)) as u32;
                Some(f.saturating_add(bonus).min(499))
            } else {
                Some(f)
            }
        }
        None => dict.lm_unigram_log10_q20(text).map(|lp_q20| {
            let clamped = (i64::from(lp_q20) + nine_q20).clamp(0, seven_q20);
            let scaled = ((i128::from(clamped) * 1000 + i128::from(seven_q20) / 2)
                / i128::from(seven_q20)) as u32;
            500 + scaled
        }),
    }
}

/// 纯整数计算 `((lp + 7.8) * 840.0).clamp(0.0, 3800.0).round() as u32`（`7.8 * 840 = 6552` 精确整数）。
#[inline]
fn shape_common_lm_freq(lp_q20: i32) -> u32 {
    let num = i128::from(lp_q20) * 840 + i128::from(Q_ONE) * 6552;
    if num <= 0 {
        return 0;
    }
    let rounded = (num + i128::from(Q_ONE) / 2) / i128::from(Q_ONE);
    rounded.min(3800) as u32
}

/// 内部管线候选结构体（与 `Engine::Candidate` 字段逐一对应，全整数零浮点）。
#[derive(Debug, Clone)]
pub struct Candidate {
    pub text: String,
    pub source: Source,
    pub reasons: u32,
    pub score: Option<i32>,
    pub explicit_promoted: bool,
    pub pinyin: Option<Arc<str>>,
    pub pinyin_len: usize,
    pub segment_count: u8,
    pub clean_coverage: bool,
    pub dict_layer: Option<u8>,
    pub dict_freq: Option<u32>,
    pub sentence_score_q20: Option<i64>,
    pub sentence_neural_scored: bool,
    pub sentence_spans: Vec<SentenceWordSpan>,
    pub explicit_datetime: bool,
    pub is_loose_combo: bool,
    pub is_exact_deletion: bool,
    pub is_variant_prefix: bool,
    pub is_phrase_group: bool,
    pub is_secondary_sentence: bool,
    pub is_exact_spelling_single: bool,
    pub is_two_letter_typo: bool,
    pub strong_two_char: bool,
    pub combo_common_checked: bool,
    pub consumed_syllables: u8,
    pub form: Form,
    pub cluster: Option<String>,
    pub attest: Option<ranking::Attestation>,
    pub score_trace: record::ScoreTrace,
}

impl Default for Candidate {
    fn default() -> Self {
        Self::new(String::new(), Source::Dictionary)
    }
}

impl Candidate {
    pub fn new(text: String, source: Source) -> Self {
        Self {
            text,
            source,
            reasons: 0,
            score: None,
            explicit_promoted: false,
            pinyin: None,
            pinyin_len: 0,
            segment_count: 1,
            clean_coverage: false,
            dict_layer: None,
            dict_freq: None,
            sentence_score_q20: None,
            sentence_neural_scored: false,
            sentence_spans: Vec::new(),
            explicit_datetime: false,
            is_loose_combo: false,
            is_exact_deletion: false,
            is_variant_prefix: false,
            is_phrase_group: false,
            is_secondary_sentence: false,
            is_exact_spelling_single: false,
            is_two_letter_typo: false,
            strong_two_char: false,
            combo_common_checked: false,
            consumed_syllables: 0,
            form: Form::Text,
            cluster: None,
            attest: None,
            score_trace: record::ScoreTrace::default(),
        }
    }

    pub fn with_reason(text: String, source: Source, reasons: u32) -> Self {
        let mut c = Self::new(text, source);
        c.reasons = reasons;
        c
    }

    pub fn with_pinyin(mut self, pinyin: Option<Arc<str>>, pinyin_len: usize) -> Self {
        self.pinyin = pinyin;
        self.pinyin_len = pinyin_len;
        self
    }

    #[inline]
    pub fn cluster_key(&self) -> &str {
        self.cluster.as_deref().unwrap_or(self.text.as_str())
    }
}

impl core::ops::Deref for Candidate {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl PartialEq<str> for Candidate {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for Candidate {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl PartialEq<String> for Candidate {
    fn eq(&self, other: &String) -> bool {
        self.text == *other
    }
}

fn first_index_of(candidates: &[Candidate], src: Source) -> Option<usize> {
    candidates.iter().position(|c| c.source == src)
}

fn permute_all(candidates: &mut Vec<Candidate>, order: &[usize]) {
    let n = candidates.len();
    if n <= 1 || order.len() != n {
        return;
    }
    let mut seen = vec![false; n];
    for &i in order {
        if i >= n || seen[i] {
            return;
        }
        seen[i] = true;
    }
    let mut old = core::mem::take(candidates);
    let mut moved = Vec::with_capacity(n);
    for &i in order {
        moved.push(core::mem::take(&mut old[i]));
    }
    *candidates = moved;
}

pub fn split_syllables_lenient_str(py: &str) -> Vec<String> {
    const INITIALS: &[&str] = &[
        "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x",
        "r", "z", "c", "s", "y", "w",
    ];
    if py.is_empty() {
        return Vec::new();
    }
    let mut syls = Vec::new();
    for chunk in py.split('\'') {
        if chunk.is_empty() {
            continue;
        }
        let mut rest = chunk;
        while !rest.is_empty() {
            if let Some((s, r)) = split_first_syllable(rest) {
                syls.push(s.to_string());
                rest = r;
            } else {
                let initial = if rest.len() >= 2 && INITIALS.contains(&&rest[..2]) {
                    Some(&rest[..2])
                } else if INITIALS.contains(&&rest[..1]) {
                    Some(&rest[..1])
                } else {
                    None
                };
                match initial {
                    Some(s) => {
                        syls.push(s.to_string());
                        rest = &rest[s.len()..];
                    }
                    None => {
                        let ch_len = rest.chars().next().map_or(1, char::len_utf8);
                        syls.push(rest[..ch_len].to_string());
                        rest = &rest[ch_len..];
                    }
                }
            }
        }
    }
    syls
}

fn ambiguous_compose_split(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    py: &str,
) -> Option<Vec<String>> {
    let counts = complete_syllable_counts(py)?;
    if counts.first() != Some(&1) || *counts.last()? < 2 {
        return None;
    }
    let (dict_entries, _) = recall::query_with_split_meta(dict, memory, now_secs, py);
    if dict_entries.is_empty() {
        return None;
    }
    let mut paths: Vec<Vec<String>> = syllable_split_variants(py, 64)
        .into_iter()
        .filter(|p| p.len() >= 2)
        .collect();
    paths.sort_by_key(|p| p.len());
    paths.into_iter().find(|p| {
        dict_entries
            .iter()
            .any(|e| e.word.chars().filter(|c| is_hanzi(*c)).count() == p.len())
    })
}

pub fn split_compose_syllables_for(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    py: &str,
) -> Option<Vec<String>> {
    const INITIALS: &[&str] = &[
        "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x",
        "r", "z", "c", "s", "y", "w",
    ];
    if py.is_empty() {
        return None;
    }
    if py.contains('\'') {
        let (stripped, bounds) = parse_delimited(py);
        let norm = normalize_v(&stripped);
        if !bounds.is_empty()
            && let Some(first) = split_variants_with_boundaries(&norm, &bounds, 1)
                .into_iter()
                .next()
            && first.len() >= 2
        {
            return Some(first);
        }
        if bounds.is_empty() {
            return split_compose_syllables_for(dict, memory, now_secs, &stripped);
        }
        let mut syls = Vec::new();
        let mut has_full = false;
        for chunk in py.split('\'').filter(|s| !s.is_empty()) {
            let mut rest = chunk;
            while !rest.is_empty() {
                if let Some((s, r)) = split_first_syllable(rest) {
                    has_full = true;
                    syls.push(s.to_string());
                    rest = r;
                } else {
                    let initial = if rest.len() >= 2 && INITIALS.contains(&&rest[..2]) {
                        Some(&rest[..2])
                    } else if INITIALS.contains(&&rest[..1]) {
                        Some(&rest[..1])
                    } else {
                        None
                    };
                    let s = initial?;
                    syls.push(s.to_string());
                    rest = &rest[s.len()..];
                }
            }
        }
        return (syls.len() >= 2 && has_full).then_some(syls);
    }
    if let Some(syls) = ambiguous_compose_split(dict, memory, now_secs, py) {
        return Some(syls);
    }
    let mut rest = py;
    let mut syls = Vec::new();
    let mut has_full = false;
    while !rest.is_empty() {
        if let Some((s, r)) = split_first_syllable(rest) {
            has_full = true;
            syls.push(s.to_string());
            rest = r;
        } else {
            let initial = if rest.len() >= 2 && INITIALS.contains(&&rest[..2]) {
                Some(&rest[..2])
            } else if INITIALS.contains(&&rest[..1]) {
                Some(&rest[..1])
            } else {
                None
            };
            let s = initial?;
            syls.push(s.to_string());
            rest = &rest[s.len()..];
        }
    }
    (syls.len() >= 2 && has_full).then_some(syls)
}

/// 统一拼音管线请求参数（`core::step` 与 `Engine::query_pinyin_core` 共用唯一真源）。
#[derive(Debug, Clone, Copy)]
pub struct DecodeRequest<'a> {
    pub raw_input: &'a str,
    pub active_pinyin: &'a str,
    pub now_secs: i64,
    pub datetime_unix_secs: Option<i64>,
    pub ascii_mode: bool,
    pub traditional_mode: bool,
    pub secure_mode: bool,
    pub prev_word: Option<&'a str>,
    pub neural_ctx: Option<&'a str>,
    pub compose_syls: Option<&'a [String]>,
    pub compose_char_first: bool,
    pub compose_chars_empty: bool,
    pub capture_shadow: bool,
    pub cfg: &'a DecodeConfig,
}

/// 统一拼音管线完整输出（供 `Engine` 与 `core::step` 共用）。
#[derive(Debug, Clone)]
pub struct PipelineOutput {
    pub candidates: Vec<Candidate>,
    #[allow(dead_code)]
    pub shadow_snapshot: Option<(InputShape, Vec<Candidate>)>,
}

/// 统一拼音候选解码入口（`core::step` 非组词态薄包装）。
pub fn decode_pinyin_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    raw_slice: &[char],
    cfg: &DecodeConfig,
) -> Vec<PipelineCandidate> {
    decode_pinyin_candidates_with_compose(
        dict, memory, state, raw_slice, None, None, false, false, cfg,
    )
}

/// 统一拼音候选解码入口（支持增量组词 `compose_syls`、单字优先组词与前段上文 `prev_override`）。
#[allow(clippy::too_many_arguments)]
pub fn decode_pinyin_candidates_with_compose(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    raw_slice: &[char],
    compose_syls: Option<&[String]>,
    prev_override: Option<&str>,
    compose_char_first: bool,
    compose_chars_empty: bool,
    cfg: &DecodeConfig,
) -> Vec<PipelineCandidate> {
    if raw_slice.is_empty() || state.mode.contains(ModeBits::SECURE) {
        return Vec::new();
    }
    let raw_input: String = raw_slice.iter().collect();
    let active_pinyin: String = raw_input.to_lowercase();
    let cap_state = detect_cap_state(&raw_input);
    let now_secs = (state.last_ts_ms / 1000) as i64;
    let ascii_mode = state.mode.contains(ModeBits::ASCII);
    let traditional_mode = state.mode.contains(ModeBits::TRADITIONAL);

    let rolling_str: String = if cfg.context_enabled && !ascii_mode && !state.rolling_cjk.is_empty()
    {
        state.rolling_cjk.iter().collect()
    } else {
        String::new()
    };
    let prev_word_owned: String = if let Some(ov) = prev_override {
        if !ov.is_empty() && !ascii_mode {
            ov.to_string()
        } else {
            String::new()
        }
    } else if !rolling_str.is_empty() {
        let chars: Vec<char> = rolling_str.chars().collect();
        let take = chars.len().min(2);
        chars[chars.len() - take..].iter().collect()
    } else {
        String::new()
    };
    let prev_word: Option<&str> = (!prev_word_owned.is_empty()).then_some(prev_word_owned.as_str());
    let neural_ctx_owned = if !rolling_str.is_empty() {
        sentence::sanitize_neural_context(Some(&rolling_str))
    } else if let Some(ov) = prev_override {
        sentence::sanitize_neural_context(Some(ov))
    } else {
        String::new()
    };
    let neural_ctx: Option<&str> =
        (!neural_ctx_owned.is_empty()).then_some(neural_ctx_owned.as_str());

    let req = DecodeRequest {
        raw_input: &raw_input,
        active_pinyin: &active_pinyin,
        now_secs,
        datetime_unix_secs: (now_secs > 0).then_some(now_secs),
        ascii_mode,
        traditional_mode,
        secure_mode: false,
        prev_word,
        neural_ctx,
        compose_syls,
        compose_char_first,
        compose_chars_empty,
        capture_shadow: false,
        cfg,
    };
    let out = decode_pinyin_full(dict, memory, &req);
    out.candidates
        .into_iter()
        .map(|c| {
            let display = if c.source == Source::English {
                apply_cap(&c.text, cap_state)
            } else if traditional_mode && !trad::is_traditional(&c.text) {
                trad::to_traditional(&c.text)
            } else {
                c.text.clone()
            };
            let kind = source_to_kind(c.source);
            let learnable = !ascii_mode
                && !matches!(
                    c.source,
                    Source::English
                        | Source::Phrase
                        | Source::Datetime
                        | Source::Symbol
                        | Source::Emoji
                        | Source::Mode
                        | Source::Correction
                        | Source::Fuzzy
                        | Source::Sentence
                );
            let tier = meta_tier_from_candidate(&c);
            let match_level = c.attest.map(|a| a.match_level.rank());
            let form = c.form.rank();
            let score = c.score;
            PipelineCandidate {
                text: display,
                raw_word: c.text,
                comment: None,
                kind,
                source: c.source,
                tier,
                match_level,
                form,
                score,
                learnable,
                consumed_syllables: c.consumed_syllables,
                reasons: c.reasons,
                score_trace: c.score_trace,
            }
        })
        .collect()
}

/// 双拼模式全链路候选解码入口（纯 `#![no_std]`，与原 `Engine::query_all_shuangpin` 语义逐阶段一致）。
pub fn decode_shuangpin_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    raw_slice: &[char],
    scheme_idx: u8,
    cfg: &DecodeConfig,
) -> Vec<PipelineCandidate> {
    if raw_slice.is_empty() || state.mode.contains(ModeBits::SECURE) {
        return Vec::new();
    }
    let raw_input: String = raw_slice.iter().collect();
    let code: String = raw_input.to_lowercase();
    let cap_state = detect_cap_state(&raw_input);
    let now_secs = (state.last_ts_ms / 1000) as i64;
    let ascii_mode = state.mode.contains(ModeBits::ASCII);
    let traditional_mode = state.mode.contains(ModeBits::TRADITIONAL);
    let scheme = shuangpin::scheme_by_index(scheme_idx);

    let rolling_str: String = if cfg.context_enabled && !ascii_mode && !state.rolling_cjk.is_empty()
    {
        state.rolling_cjk.iter().collect()
    } else {
        String::new()
    };
    let prev_word_owned: String = if !rolling_str.is_empty() {
        let chars: Vec<char> = rolling_str.chars().collect();
        let take = chars.len().min(2);
        chars[chars.len() - take..].iter().collect()
    } else {
        String::new()
    };
    let prev_word: Option<&str> = (!prev_word_owned.is_empty()).then_some(prev_word_owned.as_str());
    let neural_ctx_owned = if !rolling_str.is_empty() {
        sentence::sanitize_neural_context(Some(&rolling_str))
    } else {
        String::new()
    };
    let neural_ctx: Option<&str> =
        (!neural_ctx_owned.is_empty()).then_some(neural_ctx_owned.as_str());

    let chars: Vec<char> = code.chars().collect();
    let pairs_len = chars.len() / 2 * 2;
    let tail_code: String = chars[pairs_len..].iter().collect();

    let lattice = if pairs_len == 0 {
        None
    } else {
        scheme.decode_lattice(&code)
    };
    let paths: Vec<(String, Vec<usize>, Vec<String>)> = lattice
        .as_ref()
        .map(|lat| lat.expand_paths(8))
        .unwrap_or_default();
    let primary_joined: Option<String> = lattice.as_ref().map(|lat| lat.primary_joined());
    let primary_delimited: Option<String> = lattice.as_ref().map(|lat| lat.primary_delimited());
    let primary_arc: Option<Arc<str>> = primary_joined.as_deref().map(Arc::from);

    let mut candidates: Vec<Candidate> = Vec::new();
    let mut cand_seen: BTreeSet<String> = BTreeSet::new();
    let credible_exact_freq = cfg.credible_exact_freq;
    let mut exact_has_credible = false;

    for (fp, _bounds, path_syls) in &paths {
        let (mut entries, mut exact_len) =
            recall::query_with_split_meta(dict, memory, now_secs, fp);
        if path_syls.len() >= 2 {
            let word_refs: Vec<&str> = entries.iter().map(|e| e.word.as_str()).collect();
            let mask = recall::words_match_syllable_prefix(dict, &word_refs, path_syls, false);
            let mut new_exact = 0usize;
            let mut filtered = Vec::with_capacity(entries.len());
            for (idx, (e, keep)) in entries.into_iter().zip(mask).enumerate() {
                if keep {
                    if idx < exact_len {
                        new_exact += 1;
                    }
                    filtered.push(e);
                }
            }
            entries = filtered;
            exact_len = new_exact;
        }
        let exact_texts: Vec<&str> = entries
            .iter()
            .take(exact_len)
            .map(|e| e.word.as_str())
            .collect();
        let norm_fp = normalize_v(fp);
        let exact_freqs = dict.exact_word_freqs(&norm_fp, &exact_texts);
        for (idx, e) in entries.into_iter().enumerate() {
            if !cand_seen.insert(e.word.clone()) {
                continue;
            }
            let is_exact = idx < exact_len;
            let mut reasons = if is_exact {
                reason::EXACT_PINYIN
            } else {
                reason::PREFIX_EXT
            };
            let py = if is_exact { primary_arc.clone() } else { None };
            let mut c = Candidate::with_reason(e.word, Source::Dictionary, reasons)
                .with_pinyin(py, e.pinyin_len);
            c.dict_layer = Some(e.layer);
            if e.freq > 0 {
                c.dict_freq = Some(e.freq);
            }
            if is_exact {
                let fopt = exact_freqs.get(idx).copied().flatten();
                let is_user = memory.is_user_word(&c.text);
                let is_common = dict.is_common_word(&c.text);
                let is_high_freq = fopt.is_some_and(|f| f >= credible_exact_freq);
                if is_user {
                    reasons |= reason::USER_WORD;
                }
                if is_common {
                    reasons |= reason::COMMON_WORD;
                }
                if is_high_freq {
                    reasons |= reason::HIGH_FREQ;
                }
                if let Some(f) = fopt {
                    c.score = Some(f as i32);
                }
                let is_pure_hanzi = !c.text.is_empty() && c.text.chars().all(is_hanzi);
                if (is_user || is_common || is_high_freq) && is_pure_hanzi {
                    reasons |= reason::CREDIBLE;
                    exact_has_credible = true;
                }
                c.reasons = reasons;
            }
            candidates.push(c);
        }
    }

    if candidates.is_empty() && cfg.fuzzy_flags != 0 {
        for (fp, _, _) in &paths {
            if fuzzy::may_have_fuzzy_with_flags(fp, cfg.fuzzy_flags) {
                for variant in fuzzy::fuzzy_variants_with_flags(fp, cfg.fuzzy_flags) {
                    let (entries, _) =
                        recall::query_with_split_meta(dict, memory, now_secs, &variant);
                    for e in entries {
                        if !cand_seen.insert(e.word.clone()) {
                            continue;
                        }
                        let mut c = Candidate::new(e.word, Source::Fuzzy)
                            .with_pinyin(e.pinyin, e.pinyin_len);
                        c.dict_layer = Some(e.layer);
                        if e.freq > 0 {
                            c.dict_freq = Some(e.freq);
                        }
                        candidates.push(c);
                    }
                }
            }
        }
    }

    if !tail_code.is_empty() {
        if let (Some(lat), Some(pj)) = (&lattice, &primary_joined)
            && let Some(ref tail_init) = lat.tail_initial
        {
            let mut prefix_syls = lat.primary_syllables();
            prefix_syls.push(tail_init.clone());
            let combined = format!("{pj}{tail_init}");
            let (entries, _) = recall::query_with_split_meta(dict, memory, now_secs, &combined);
            let word_refs: Vec<&str> = entries.iter().map(|e| e.word.as_str()).collect();
            let mask = recall::words_match_syllable_prefix(dict, &word_refs, &prefix_syls, true);
            for (e, keep) in entries.into_iter().zip(mask) {
                if !keep || !cand_seen.insert(e.word.clone()) {
                    continue;
                }
                let mut c = Candidate::with_reason(e.word, Source::Dictionary, reason::PREFIX_EXT)
                    .with_pinyin(None, e.pinyin_len);
                c.dict_layer = Some(e.layer);
                if e.freq > 0 {
                    c.dict_freq = Some(e.freq);
                }
                candidates.push(c);
            }
        }
        let single_key_complete = primary_joined.is_none() && is_complete_pinyin(&code);
        for fp in scheme.decode(&tail_code) {
            let (entries, exact_len) = recall::query_with_split_meta(dict, memory, now_secs, &fp);
            for (idx, e) in entries.into_iter().enumerate() {
                if !cand_seen.insert(e.word.clone()) {
                    continue;
                }
                let is_single_exact = single_key_complete && idx < exact_len && fp == code;
                let reasons = if is_single_exact {
                    reason::EXACT_PINYIN
                } else {
                    reason::PREFIX_EXT
                };
                let py = if is_single_exact { e.pinyin } else { None };
                let mut c = Candidate::with_reason(e.word, Source::Dictionary, reasons)
                    .with_pinyin(py, e.pinyin_len);
                c.dict_layer = Some(e.layer);
                if e.freq > 0 {
                    c.dict_freq = Some(e.freq);
                }
                candidates.push(c);
            }
        }
    }

    let eng_raw = if cfg.mix_mode_enabled
        && !ascii_mode
        && !code.is_empty()
        && code.chars().all(|c| c.is_ascii_alphabetic())
    {
        dict.lookup_english(&code)
    } else {
        Vec::new()
    };
    let has_exact_eng =
        code.chars().count() >= 3 && eng_raw.iter().any(|e| e.eq_ignore_ascii_case(&code));
    let looks_like_pinyin_code = is_complete_pinyin(&code) || is_valid_pinyin_prefix(&code);
    let suppress_sp_sentence = has_exact_eng && !looks_like_pinyin_code;

    if !suppress_sp_sentence
        && let Some(ref lat) = lattice
        && lat.slots.len() >= 2
    {
        let poly_on = cfg.correction_enabled && cfg.polyphone_correction_enabled;
        let pj = primary_joined.as_deref().unwrap_or("");
        let is_long_sentence = lat.slots.len() >= 5;
        let sp_sentence_limit = if is_long_sentence {
            GEN_LONG_SENTENCE_LIMIT
        } else {
            GEN_SENTENCE_LIMIT
        };
        if tail_code.is_empty() {
            let is_two_syl = lat.slots.len() == 2;
            let sentences = sentence::decode_syllable_lattice(
                dict,
                memory,
                &lat.slots,
                prev_word,
                neural_ctx,
                sp_sentence_limit,
                poly_on,
                &cfg.sentence_tuning,
            );
            inject_sentence_entries(
                dict,
                cfg,
                &mut candidates,
                &mut cand_seen,
                pj,
                true,
                exact_has_credible,
                is_two_syl,
                is_long_sentence,
                sentences,
            );
        } else if let Some(ref tail_init) = lat.tail_initial {
            let mut bounds = lat.primary_boundaries();
            bounds.push(pj.len());
            let mixed_py = format!("{pj}{tail_init}");
            let mut sentences = sentence::decode_meta_with_context(
                dict,
                memory,
                &mixed_py,
                prev_word,
                neural_ctx,
                sp_sentence_limit,
                &bounds,
                false,
                &cfg.sentence_tuning,
            );
            let is_complete_sent = if sentences.is_empty() && lat.slots.len() >= 3 {
                sentences = sentence::decode_syllable_lattice(
                    dict,
                    memory,
                    &lat.slots,
                    prev_word,
                    neural_ctx,
                    sp_sentence_limit,
                    poly_on,
                    &cfg.sentence_tuning,
                );
                true
            } else {
                false
            };
            if !sentences.is_empty() {
                inject_sentence_entries(
                    dict,
                    cfg,
                    &mut candidates,
                    &mut cand_seen,
                    &mixed_py,
                    is_complete_sent,
                    exact_has_credible,
                    false,
                    is_long_sentence,
                    sentences,
                );
            }
        }
    }

    let mut cn_has_common_for_eng = false;
    if cfg.mix_mode_enabled
        && !ascii_mode
        && !code.is_empty()
        && code.chars().all(|c| c.is_ascii_alphabetic())
    {
        if has_exact_eng && !looks_like_pinyin_code {
            let mut eng_cands: Vec<String> = vec![code.clone()];
            for e in &eng_raw {
                if !eng_cands.iter().any(|c| c.eq_ignore_ascii_case(e)) {
                    eng_cands.push(e.clone());
                }
            }
            let cn_has_common = candidates
                .iter()
                .take(5)
                .any(|c| dict.is_common_word(&c.text));
            cn_has_common_for_eng = cn_has_common;
            eng_cands.truncate(if cn_has_common { 2 } else { 3 });
            for (i, e) in eng_cands.into_iter().enumerate() {
                let mut c = Candidate::with_reason(e, Source::English, reason::ENG_EXACT_TOP);
                c.explicit_promoted = true;
                c.dict_freq = Some(100u32.saturating_sub(i as u32));
                candidates.push(c);
            }
        } else if !eng_raw.is_empty() {
            for (i, e) in eng_raw.into_iter().take(3).enumerate() {
                let mut c = Candidate::new(e, Source::English);
                c.dict_freq = Some(100u32.saturating_sub(i as u32));
                candidates.push(c);
            }
        } else if candidates.is_empty() {
            candidates.push(Candidate::new(code.clone(), Source::English));
        }
    }

    if !suppress_sp_sentence
        && tail_code.is_empty()
        && let Some(ref lat) = lattice
        && lat.slots.len() >= 2
    {
        let syls = lat.primary_syllables();
        append_prefix_compose_candidates(
            dict,
            memory,
            now_secs,
            &mut candidates,
            &mut cand_seen,
            &syls,
            primary_joined.as_deref().unwrap_or(""),
            true,
            false,
            false,
        );
    }

    if traditional_mode {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        candidates.retain(|c| {
            let display = if trad::is_traditional(&c.text) {
                c.text.clone()
            } else {
                trad::to_traditional(&c.text)
            };
            seen.insert(display)
        });
    }
    if cfg.emoji_enabled {
        attach_form_variants(&mut candidates);
    }
    candidates
        .retain(|c| c.source == Source::Sentence || c.text.chars().count() <= MAX_CAND_WORD_LEN);

    let shape_key: String = if tail_code.is_empty() {
        primary_delimited.unwrap_or_else(|| code.clone())
    } else if let (Some(pd), Some(ti)) = (
        primary_delimited,
        lattice.as_ref().and_then(|l| l.tail_initial.as_deref()),
    ) {
        format!("{pd}'{ti}")
    } else {
        code.clone()
    };
    let shape = InputShape::build(&shape_key);
    rank_and_truncate(
        dict,
        memory,
        now_secs,
        cfg,
        traditional_mode,
        &mut candidates,
        &shape,
        prev_word,
        true,
    );
    apply_first_page_protections(&mut candidates, cfg.page_size, exact_has_credible);
    if cn_has_common_for_eng {
        reposition_promoted_english(&mut candidates);
    }

    candidates
        .into_iter()
        .map(|c| {
            let display = if c.source == Source::English {
                apply_cap(&c.text, cap_state)
            } else if traditional_mode && !trad::is_traditional(&c.text) {
                trad::to_traditional(&c.text)
            } else {
                c.text.clone()
            };
            let kind = source_to_kind(c.source);
            let learnable = !ascii_mode
                && !matches!(
                    c.source,
                    Source::English
                        | Source::Phrase
                        | Source::Datetime
                        | Source::Symbol
                        | Source::Emoji
                        | Source::Mode
                        | Source::Correction
                        | Source::Fuzzy
                        | Source::Sentence
                );
            let tier = meta_tier_from_candidate(&c);
            let match_level = c.attest.map(|a| a.match_level.rank());
            let form = c.form.rank();
            let score = c.score;
            PipelineCandidate {
                text: display,
                raw_word: c.text,
                comment: None,
                kind,
                source: c.source,
                tier,
                match_level,
                form,
                score,
                learnable,
                consumed_syllables: c.consumed_syllables,
                reasons: c.reasons,
                score_trace: c.score_trace,
            }
        })
        .collect()
}

/// 唯一真源拼音候选解码全管线（`core::step` 与 `Engine::query_pinyin_core` 共同调用）。
pub fn decode_pinyin_full(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    req: &DecodeRequest<'_>,
) -> PipelineOutput {
    if req.active_pinyin.is_empty() || req.secure_mode {
        return PipelineOutput {
            candidates: Vec::new(),
            shadow_snapshot: None,
        };
    }
    let cfg = req.cfg;
    let raw_input = req.raw_input;
    let active_pinyin = req.active_pinyin;
    let now_secs = req.now_secs;
    let ascii_mode = req.ascii_mode;
    let traditional_mode = req.traditional_mode;
    let in_compose = req.compose_syls.is_some();
    let prev_word = if (cfg.context_enabled || in_compose) && !ascii_mode {
        req.prev_word
    } else {
        None
    };
    let neural_ctx = if (cfg.context_enabled || in_compose) && !ascii_mode {
        req.neural_ctx
    } else {
        None
    };

    let credible_exact_freq = cfg.credible_exact_freq;
    let (pinyin_str, boundaries) = parse_delimited(active_pinyin);
    let has_delims = !boundaries.is_empty();
    let mut has_credible_chinese = false;
    let mut reposition_english_after_cn = false;
    let norm_str = normalize_v(&pinyin_str);

    let delim_splits = if has_delims {
        split_variants_with_boundaries(&norm_str, &boundaries, 32)
    } else {
        Vec::new()
    };
    let (delim_syls, delim_last_prefix): (Vec<String>, bool) = if !has_delims {
        (Vec::new(), false)
    } else if let Some(first) = delim_splits.first() {
        (first.clone(), false)
    } else {
        let mut syls = Vec::new();
        let mut prev_b = 0usize;
        for &b in &boundaries {
            let seg = &norm_str[prev_b..b];
            if let Some(sv) = syllable_split_variants(seg, 1).into_iter().next() {
                syls.extend(sv);
            } else {
                syls.extend(split_syllables_lenient_str(seg));
            }
            prev_b = b;
        }
        let tail = &norm_str[prev_b..];
        let mut last_pref = false;
        if !tail.is_empty() {
            if let Some(sv) = syllable_split_variants(tail, 1).into_iter().next() {
                syls.extend(sv);
            } else {
                let mut rest = tail;
                while let Some((s, r)) = split_first_syllable(rest) {
                    syls.push(s.to_string());
                    rest = r;
                }
                if !rest.is_empty() {
                    syls.push(rest.to_string());
                    last_pref = true;
                }
            }
        }
        (syls, last_pref)
    };

    let is_full_pinyin = if has_delims {
        !delim_splits.is_empty()
    } else {
        crate::pinyin::is_complete_pinyin(&norm_str)
    };

    // 0. 日期/时间/星期/农历简码种子（rq/sj/xq/nl/dt/ts/rqzh/rqen，增量组词与隔音符态不触发）
    let datetime_seed: Vec<String> = if in_compose || has_delims {
        Vec::new()
    } else if let Some(ts) = req.datetime_unix_secs {
        match datetime::shortcode_candidates_at(&pinyin_str, ts) {
            Some(cands) if !user_short_hit(memory, &pinyin_str) => cands,
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };

    // 1. 词库精确/前缀直出
    let (mut dict_entries, mut exact_len) =
        recall::query_with_split_meta(dict, memory, now_secs, &pinyin_str);
    if !delim_syls.is_empty() {
        let word_refs: Vec<&str> = dict_entries.iter().map(|e| e.word.as_str()).collect();
        let mask =
            recall::words_match_syllable_prefix(dict, &word_refs, &delim_syls, delim_last_prefix);
        let mut new_exact = 0usize;
        let mut filtered = Vec::with_capacity(dict_entries.len());
        for (idx, (e, keep)) in dict_entries.into_iter().zip(mask).enumerate() {
            if keep {
                if idx < exact_len {
                    new_exact += 1;
                }
                filtered.push(e);
            }
        }
        dict_entries = filtered;
        exact_len = new_exact;
    }

    let exact_n = if has_delims {
        delim_splits.first().map(|p| p.len()).unwrap_or(0)
    } else {
        complete_syllable_counts(&pinyin_str)
            .map(|c| c[0])
            .unwrap_or(0)
    };
    let exact_saturated = exact_n >= 2
        && dict_entries
            .iter()
            .take(exact_len.min(5))
            .any(|e| e.word.chars().filter(|c| is_hanzi(*c)).count() == exact_n);

    let mut candidates: Vec<Candidate> = dict_entries
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            let r = if i < exact_len {
                reason::EXACT_PINYIN
            } else {
                reason::PREFIX_EXT
            };
            let mut c = Candidate::with_reason(e.word, Source::Dictionary, r)
                .with_pinyin(e.pinyin, e.pinyin_len);
            c.dict_layer = Some(e.layer);
            if e.freq > 0 {
                c.dict_freq = Some(e.freq);
            }
            c
        })
        .collect();

    // 2. 精确段可信度判定（B2）
    let exact_has_credible = {
        let mut credible_found = false;
        for c in candidates.iter_mut().take(exact_len) {
            let freq_opt = dict.exact_word_freq(&norm_str, &c.text);
            let is_user = memory.is_user_word(&c.text);
            let is_common = dict.is_common_word(&c.text);
            let is_high_freq = freq_opt.is_some_and(|f| f >= credible_exact_freq);
            if is_user {
                c.reasons |= reason::USER_WORD;
            }
            if is_common {
                c.reasons |= reason::COMMON_WORD;
            }
            if is_high_freq {
                c.reasons |= reason::HIGH_FREQ;
            }
            if let Some(f) = freq_opt {
                c.score = Some(f as i32);
            }
            let is_pure_hanzi = !c.text.is_empty() && c.text.chars().all(is_hanzi);
            let user_exact_credible = is_user
                && (is_full_pinyin || (c.dict_layer == Some(0) && c.dict_freq.unwrap_or(0) >= 2));
            if (user_exact_credible || is_common || is_high_freq) && is_pure_hanzi {
                c.reasons |= reason::CREDIBLE;
                credible_found = true;
            }
        }
        credible_found
    };

    // 3. 英文精确命中预判（B5）
    let eng_hits: Vec<String> = if cfg.mix_mode_enabled
        && !ascii_mode
        && !pinyin_str.is_empty()
        && pinyin_str.chars().all(|c| c.is_ascii_alphabetic())
    {
        dict.lookup_english(&pinyin_str)
    } else {
        Vec::new()
    };
    let looks_like_english_word = pinyin_str.chars().count() >= 3
        && eng_hits.iter().any(|e| e.eq_ignore_ascii_case(&pinyin_str));
    let dict_has_credible_mixed = !is_full_pinyin
        && split_first_syllable(&norm_str).is_some_and(|(syl, rest)| {
            syl.len() >= 2 && !rest.is_empty() && !rest.starts_with('y') && !rest.starts_with('w')
        })
        && candidates.iter().take(5).any(|c| {
            !c.text.is_empty()
                && c.text.chars().all(is_hanzi)
                && (dict.is_common_word(&c.text)
                    || (c.dict_layer == Some(0)
                        && c.dict_freq.unwrap_or(0) >= 2
                        && memory.is_user_word(&c.text)))
        });
    let suppress_pinyin_correction =
        looks_like_english_word && !exact_has_credible && !dict_has_credible_mixed;

    let mut cand_seen: BTreeSet<String> = candidates.iter().map(|c| c.text.clone()).collect();

    // 4. 前缀补全（Completion）
    let completion_entries: Vec<WordEntry> =
        if in_compose || exact_saturated || !cfg.completion_enabled {
            Vec::new()
        } else {
            recall::completion_candidates_meta(dict, memory, &pinyin_str, COMPLETION_TAKE)
        };
    for e in completion_entries {
        if let Some(c) = candidates.iter_mut().find(|c| c.text == e.word) {
            c.source = Source::Completion;
            c.reasons |= reason::COMPLETION;
            if e.pinyin.is_some() {
                c.pinyin = e.pinyin;
                c.pinyin_len = e.pinyin_len;
            }
            if c.dict_freq.is_none() && e.freq > 0 {
                c.dict_freq = Some(e.freq);
            }
        } else if cand_seen.insert(e.word.clone()) {
            let mut c = Candidate::with_reason(e.word, Source::Completion, reason::COMPLETION)
                .with_pinyin(e.pinyin, e.pinyin_len);
            c.dict_layer = Some(e.layer);
            if e.freq > 0 {
                c.dict_freq = Some(e.freq);
            }
            candidates.push(c);
        }
    }

    // 5. 繁体模式补充原生繁体词条
    if traditional_mode {
        for e in recall::query_trad_meta(dict, &pinyin_str) {
            if cand_seen.insert(e.word.clone()) {
                let r = if e.pinyin.is_some() {
                    reason::EXACT_PINYIN
                } else {
                    reason::PREFIX_EXT
                };
                let mut c = Candidate::with_reason(e.word, Source::Dictionary, r)
                    .with_pinyin(e.pinyin, e.pinyin_len);
                c.dict_layer = Some(e.layer);
                candidates.push(c);
            }
        }
    }

    // 6. 快捷短语
    if !in_compose
        && cfg.phrase_enabled
        && let Some((text, is_user_phrase)) =
            lookup_phrase_effective(dict, memory, &pinyin_str, cfg.use_builtin_phrases)
    {
        let insert_at =
            recall::user_word_count(memory, now_secs, &pinyin_str).min(candidates.len());
        let phrase_reason = if is_user_phrase {
            reason::USER_PHRASE
        } else {
            0
        };
        cand_seen.insert(text.to_string());
        candidates.insert(
            insert_at,
            Candidate::with_reason(text.to_string(), Source::Phrase, phrase_reason),
        );
    }

    // 7. 简拼 / 缩写+全拼 / 混拼
    let combo_gate = crate::pinyin::is_combo_syllable_plausible(&pinyin_str);
    let short_common_only = pinyin_str.len() <= 5 && crate::pinyin::is_keyboard_run(&pinyin_str);
    let short_keep = |w: &str| -> bool {
        if short_common_only && !dict.is_common_word(w) && !memory.is_user_word(w) {
            return false;
        }
        !(!combo_gate && w.chars().count() > pinyin_str.chars().count() + 1)
    };
    let has_vowel = pinyin_str.bytes().any(|b| b"aeiouv".contains(&b));
    let push_combo = |candidates: &mut Vec<Candidate>,
                      cand_seen: &mut BTreeSet<String>,
                      entries: Vec<ComboMetaEntry>| {
        for e in entries {
            if !short_keep(&e.word) {
                continue;
            }
            if cand_seen.insert(e.word.clone()) {
                let r = if e.is_common_for_key {
                    reason::COMMON_WORD
                } else {
                    0
                };
                let mut c = Candidate::with_reason(e.word, Source::Combo, r);
                c.combo_common_checked = true;
                if e.freq > 0 {
                    c.dict_freq = Some(e.freq);
                }
                candidates.push(c);
            }
        }
    };
    if !is_full_pinyin && has_vowel && pinyin_str.len() >= 3 {
        push_combo(
            &mut candidates,
            &mut cand_seen,
            recall::query_abbrev_full_meta(dict, memory, &pinyin_str),
        );
    }
    if !is_full_pinyin {
        push_combo(
            &mut candidates,
            &mut cand_seen,
            recall::query_short_meta(dict, memory, now_secs, &pinyin_str),
        );
    }
    if !is_full_pinyin && candidates.len() < GEN_POOL_CAP {
        push_combo(
            &mut candidates,
            &mut cand_seen,
            recall::query_mixed_meta(dict, memory, &pinyin_str),
        );
    }
    if !is_full_pinyin && !has_vowel && candidates.len() < GEN_POOL_CAP {
        push_combo(
            &mut candidates,
            &mut cand_seen,
            recall::query_abbrev_full_meta(dict, memory, &pinyin_str),
        );
    }

    // 8. 模糊音容错
    if cfg.fuzzy_flags != 0
        && is_full_pinyin
        && fuzzy::may_have_fuzzy_with_flags(&pinyin_str, cfg.fuzzy_flags)
    {
        for variant in fuzzy::fuzzy_variants_with_flags(&pinyin_str, cfg.fuzzy_flags) {
            let v_arc: Arc<str> = Arc::from(variant.as_str());
            let v_len = variant.len();
            let (v_entries, v_exact) =
                recall::query_with_split_meta(dict, memory, now_secs, &variant);
            for (idx, e) in v_entries.into_iter().enumerate() {
                if cand_seen.insert(e.word.clone()) {
                    let mut c = Candidate::new(e.word, Source::Fuzzy)
                        .with_pinyin(Some(Arc::clone(&v_arc)), v_len);
                    c.is_variant_prefix = idx >= v_exact;
                    candidates.push(c);
                }
            }
            for e in recall::query_short_meta(dict, memory, now_secs, &variant) {
                if cand_seen.insert(e.word.clone()) {
                    let mut c = Candidate::new(e.word, Source::Fuzzy)
                        .with_pinyin(Some(Arc::clone(&v_arc)), v_len);
                    c.is_variant_prefix = true;
                    candidates.push(c);
                }
            }
        }
    }

    // 9. 拼写纠错（spelling_variants）
    if cfg.correction_enabled
        && !suppress_pinyin_correction
        && (candidates.len() < GEN_SUFFICIENT_COUNT
            || (!exact_has_credible && !crate::pinyin::is_valid_syllable(&norm_str)))
    {
        let eng_strong_prefix =
            cfg.mix_mode_enabled && dict.is_strong_english_prefix(&norm_str, 1, 2, 5000);
        for variant in correction::spelling_variants(&pinyin_str) {
            let is_same_len_single = variant.len() == norm_str.len()
                && crate::pinyin::is_valid_syllable(&variant)
                && !eng_strong_prefix;
            let v_arc: Arc<str> = Arc::from(variant.as_str());
            let v_len = variant.len();
            let (v_entries, v_exact) =
                recall::query_with_split_meta(dict, memory, now_secs, &variant);
            let take_n = if is_same_len_single {
                v_exact.clamp(CORR_TAKE, 6)
            } else {
                CORR_TAKE
            };
            for (idx, e) in v_entries.into_iter().take(take_n).enumerate() {
                if cand_seen.insert(e.word.clone()) {
                    let mut c = Candidate::new(e.word, Source::Correction)
                        .with_pinyin(Some(Arc::clone(&v_arc)), v_len);
                    c.is_variant_prefix = idx >= v_exact;
                    c.is_exact_spelling_single = is_same_len_single && idx < v_exact;
                    candidates.push(c);
                }
            }
        }
    }

    // 10. 2 字母高频手滑白名单
    if cfg.correction_enabled
        && !suppress_pinyin_correction
        && !in_compose
        && !has_delims
        && pinyin_str.len() == 2
    {
        for &(corr_py, target_word) in correction::two_letter_typo_variants(&pinyin_str) {
            if cand_seen.insert(target_word.to_string()) {
                let py_arc: Arc<str> = Arc::from(corr_py);
                let mut c = Candidate::new(target_word.to_string(), Source::Correction)
                    .with_pinyin(Some(py_arc), corr_py.len());
                c.is_two_letter_typo = true;
                candidates.push(c);
            }
        }
    }

    let input_syl_count = complete_syllable_counts(&norm_str)
        .and_then(|c| c.into_iter().next())
        .or_else(|| mixed_syllable_count(&norm_str))
        .unwrap_or(0);

    // 11. 多打字母删字容错（deletion_variants）
    if cfg.correction_enabled
        && !suppress_pinyin_correction
        && has_vowel
        && !has_delims
        && !(is_full_pinyin && exact_len > 0)
        && (candidates.len() < GEN_SUFFICIENT_COUNT
            || (is_full_pinyin && !exact_has_credible && candidates.len() < GEN_POOL_CAP))
    {
        for variant in correction::deletion_variants(&pinyin_str) {
            let v_arc: Arc<str> = Arc::from(variant.as_str());
            let v_len = variant.len();
            let v_norm = normalize_v(&variant.to_lowercase());
            let (v_entries, v_exact) =
                recall::query_with_split_meta(dict, memory, now_secs, &variant);
            let take_len = if v_exact > 0 {
                v_exact.min(CORR_TAKE * 2)
            } else {
                v_entries.len().min(CORR_TAKE)
            };
            for (idx, e) in v_entries.into_iter().take(take_len).enumerate() {
                if v_exact == 0
                    && input_syl_count >= 2
                    && e.word.chars().filter(|ch| is_hanzi(*ch)).count() != input_syl_count
                {
                    continue;
                }
                let fopt = if v_exact > 0 {
                    dict.exact_word_freq(&v_norm, &e.word)
                } else {
                    None
                };
                if cand_seen.insert(e.word.clone()) {
                    let mut r = 0u32;
                    if fopt.is_some_and(|f| f >= credible_exact_freq) {
                        r |= reason::HIGH_FREQ;
                    }
                    let mut c = Candidate::with_reason(e.word, Source::Correction, r)
                        .with_pinyin(Some(Arc::clone(&v_arc)), v_len);
                    c.score = fopt.map(|f| f as i32);
                    c.is_exact_deletion = idx < v_exact;
                    c.is_variant_prefix = idx >= v_exact;
                    candidates.push(c);
                }
            }
        }
    }

    // 12. 邻键/相邻交换纠错（correction_variants）
    if cfg.correction_enabled
        && !suppress_pinyin_correction
        && (candidates.len() < GEN_POOL_CAP || (is_full_pinyin && !exact_has_credible))
        && correction::may_need_correction(&pinyin_str)
    {
        let has_dict_or_combo = candidates
            .iter()
            .any(|c| matches!(c.source, Source::Dictionary | Source::Combo));
        let mut corr_cands: Vec<(String, Arc<str>, bool, bool)> = Vec::new();
        let mut corr_seen: BTreeSet<String> = BTreeSet::new();
        for variant in correction::correction_variants(&pinyin_str) {
            if !crate::pinyin::is_complete_pinyin(&variant) {
                continue;
            }
            let v_arc: Arc<str> = Arc::from(variant.as_str());
            let (v_entries, v_exact) =
                recall::query_with_split_meta(dict, memory, now_secs, &variant);
            for (idx, e) in v_entries.into_iter().take(CORR_TAKE * 2).enumerate() {
                let is_prefix = idx >= v_exact;
                if is_prefix
                    && input_syl_count >= 2
                    && e.word.chars().filter(|ch| is_hanzi(*ch)).count() != input_syl_count
                {
                    continue;
                }
                if corr_seen.insert(e.word.clone()) {
                    corr_cands.push((e.word, Arc::clone(&v_arc), is_prefix, false));
                }
            }
            if cfg.fuzzy_flags != 0 && fuzzy::may_have_fuzzy_with_flags(&variant, cfg.fuzzy_flags) {
                for fv in fuzzy::fuzzy_variants_with_flags(&variant, cfg.fuzzy_flags) {
                    let fv_arc: Arc<str> = Arc::from(fv.as_str());
                    let (fv_entries, fv_exact) =
                        recall::query_with_split_meta(dict, memory, now_secs, &fv);
                    for e in fv_entries.into_iter().take(fv_exact.min(CORR_TAKE)) {
                        if corr_seen.insert(e.word.clone()) {
                            corr_cands.push((e.word, Arc::clone(&fv_arc), false, true));
                        }
                    }
                }
            }
        }
        let full_dict_ready = dict.full_key_count() >= 1000;
        let allow_sys_exact = !is_full_pinyin
            && !exact_has_credible
            && !has_dict_or_combo
            && !(cfg.mix_mode_enabled && dict.is_strong_english_prefix(&norm_str, 1, 2, 5000));
        let mut scored_corr: Vec<(String, Arc<str>, bool, bool, u32)> = corr_cands
            .into_iter()
            .map(|(w, py, is_prefix, is_fuzzy)| {
                let is_comm = dict.is_common_word(&w);
                let exact_freq = if !is_prefix && !is_fuzzy && !is_comm && allow_sys_exact {
                    let py_norm = normalize_v(&py.to_lowercase());
                    dict.exact_word_freq(&py_norm, &w).unwrap_or(0)
                } else {
                    0
                };
                (w, py, is_prefix, is_comm, exact_freq)
            })
            .filter(|(w, _, is_prefix, is_comm, exact_freq)| {
                *is_comm
                    || (!full_dict_ready && !*is_prefix)
                    || (allow_sys_exact
                        && !*is_prefix
                        && w.chars().filter(|ch| is_hanzi(*ch)).count() >= 2
                        && *exact_freq >= 1000)
            })
            .collect();
        scored_corr.sort_by(|a, b| {
            a.2.cmp(&b.2)
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| b.4.cmp(&a.4))
        });
        for (w, py, is_prefix, _, exact_freq) in scored_corr.into_iter().take(3) {
            let py_len = py.len();
            if cand_seen.insert(w.clone()) {
                let mut c = Candidate::new(w, Source::Correction).with_pinyin(Some(py), py_len);
                c.is_variant_prefix = is_prefix;
                if exact_freq > 0 {
                    c.score = Some(exact_freq as i32);
                }
                candidates.push(c);
            } else if !is_prefix
                && let Some(existing) = candidates
                    .iter_mut()
                    .find(|c| c.text == w && c.source == Source::Correction && c.is_variant_prefix)
            {
                existing.pinyin = Some(py);
                existing.pinyin_len = py_len;
                existing.is_variant_prefix = false;
            }
        }
    }

    // 13. 漏打字母容错（insertion_variants）
    let input_unlikely = !is_full_pinyin
        || (!exact_has_credible
            && candidates
                .iter()
                .take(5)
                .all(|c| !dict.is_common_word(&c.text)));
    let head_has_common = candidates
        .iter()
        .any(|c| c.source == Source::Correction && dict.is_common_word(&c.text))
        || candidates
            .iter()
            .take(3)
            .any(|c| dict.is_common_word(&c.text));
    if cfg.correction_enabled
        && !suppress_pinyin_correction
        && input_unlikely
        && !head_has_common
        && candidates.len() < GEN_POOL_CAP
    {
        for variant in correction::insertion_variants(&pinyin_str) {
            let v_arc: Arc<str> = Arc::from(variant.as_str());
            let v_len = variant.len();
            let (v_entries, v_exact) =
                recall::query_with_split_meta(dict, memory, now_secs, &variant);
            for (idx, e) in v_entries.into_iter().take(CORR_TAKE).enumerate() {
                if cand_seen.insert(e.word.clone()) {
                    let mut c = Candidate::new(e.word, Source::Correction)
                        .with_pinyin(Some(Arc::clone(&v_arc)), v_len);
                    c.is_variant_prefix = idx >= v_exact;
                    candidates.push(c);
                }
            }
        }
    }

    // 14. 易错读音提示（mistake）
    if is_full_pinyin && !suppress_pinyin_correction && candidates.len() < GEN_SUFFICIENT_COUNT {
        for (correct_py, _word) in mistake::lookup(&pinyin_str) {
            let py_arc: Arc<str> = Arc::from(correct_py);
            let py_len = correct_py.len();
            let (m_entries, _) = recall::query_with_split_meta(dict, memory, now_secs, correct_py);
            for e in m_entries {
                if cand_seen.insert(e.word.clone()) {
                    candidates.push(
                        Candidate::new(e.word, Source::Correction)
                            .with_pinyin(Some(Arc::clone(&py_arc)), py_len),
                    );
                }
            }
        }
    }

    if candidates.len() > RANKING_CANDIDATE_BUDGET {
        candidates.truncate(RANKING_CANDIDATE_BUDGET);
        cand_seen = candidates.iter().map(|c| c.text.clone()).collect();
    }

    // 14b. 自然语言拼音触发日期候选（riqi/shijian/nianfen 等，增量组词态不触发）
    if !in_compose
        && let Some(ts) = req.datetime_unix_secs
        && let Some(dt) = datetime::pinyin_candidates_at(&pinyin_str, ts)
    {
        for w in dt {
            if cand_seen.insert(w.clone()) {
                candidates.push(Candidate::new(w, Source::Datetime));
            }
        }
    }

    // 15. 中英混输
    if !in_compose
        && cfg.mix_mode_enabled
        && !ascii_mode
        && !pinyin_str.is_empty()
        && pinyin_str.chars().all(|c| c.is_ascii_alphabetic())
    {
        let is_common_scoped = |c: &Candidate| -> bool {
            if c.combo_common_checked {
                c.reasons & reason::COMMON_WORD != 0
            } else {
                dict.is_common_word(&c.text)
            }
        };
        let is_credible_user_cn = |c: &Candidate| -> bool {
            memory.is_user_word(&c.text)
                && (is_full_pinyin
                    || (c.dict_layer == Some(0) && c.dict_freq.unwrap_or(0) >= 2)
                    || (c.source == Source::Combo && user_short_hit(memory, &pinyin_str)))
        };
        has_credible_chinese = candidates.iter().any(|c| {
            matches!(
                c.source,
                Source::Dictionary | Source::Completion | Source::Combo
            ) && !c.text.is_empty()
                && c.text.chars().all(is_hanzi)
                && (is_common_scoped(c) || is_credible_user_cn(c))
        });
        let has_credible_2char_chinese = candidates.iter().any(|c| {
            matches!(
                c.source,
                Source::Dictionary | Source::Completion | Source::Combo
            ) && c.text.chars().count() >= 2
                && c.text.chars().any(is_hanzi)
                && (c.dict_freq.is_some_and(|f| f >= credible_exact_freq)
                    || is_common_scoped(c)
                    || is_credible_user_cn(c))
        });
        let is_two_letter_pure_eng = pinyin_str.len() == 2
            && !is_full_pinyin
            && !crate::pinyin::is_valid_pinyin_prefix(&pinyin_str)
            && !has_credible_2char_chinese
            && eng_hits.iter().any(|e| e.eq_ignore_ascii_case(&pinyin_str));
        let promote_english = (looks_like_english_word || is_two_letter_pure_eng)
            && !exact_has_credible
            && !dict_has_credible_mixed
            && (!is_full_pinyin
                || !crate::pinyin::is_valid_pinyin_prefix(&pinyin_str)
                || exact_len == 0);
        if promote_english {
            if is_two_letter_pure_eng {
                has_credible_chinese = false;
                candidates.retain(|c| {
                    c.source == Source::English
                        || (matches!(
                            c.source,
                            Source::Dictionary | Source::Completion | Source::Combo
                        ) && (c.dict_freq.is_some_and(|f| f >= credible_exact_freq)
                            || is_common_scoped(c)
                            || is_credible_user_cn(c)))
                });
                cand_seen = candidates.iter().map(|c| c.text.clone()).collect();
            }
            let display = eng_hits
                .iter()
                .find(|e| e.eq_ignore_ascii_case(&pinyin_str))
                .cloned()
                .unwrap_or_else(|| pinyin_str.clone());
            let mut eng_cands: Vec<String> = vec![display];
            for e in &eng_hits {
                if !eng_cands.iter().any(|c| c.eq_ignore_ascii_case(e)) {
                    eng_cands.push(e.clone());
                }
            }
            eng_cands.truncate(if has_credible_chinese { 2 } else { 3 });
            for (i, e) in eng_cands.iter().enumerate() {
                cand_seen.insert(e.clone());
                let mut c =
                    Candidate::with_reason(e.clone(), Source::English, reason::ENG_EXACT_TOP);
                c.explicit_promoted = true;
                c.dict_freq = Some(100u32.saturating_sub(i as u32));
                candidates.insert(i, c);
            }
        } else if !eng_hits.is_empty() {
            let promote_english_prefix = pinyin_str.len() >= 4
                && !exact_has_credible
                && !dict_has_credible_mixed
                && !has_credible_chinese
                && (!is_full_pinyin || exact_len == 0);
            if promote_english_prefix {
                let mut iter = eng_hits.into_iter().take(ENG_TAIL_LIMIT);
                if let Some(first_eng) = iter.next() {
                    cand_seen.insert(first_eng.clone());
                    let mut c =
                        Candidate::with_reason(first_eng, Source::English, reason::ENG_EXACT_TOP);
                    c.explicit_promoted = true;
                    c.dict_freq = Some(100);
                    candidates.insert(0, c);
                    reposition_english_after_cn = true;
                }
                for (i, e) in iter.enumerate() {
                    cand_seen.insert(e.clone());
                    let mut c = Candidate::new(e, Source::English);
                    c.dict_freq = Some(99u32.saturating_sub(i as u32));
                    candidates.push(c);
                }
            } else {
                for (i, e) in eng_hits.into_iter().take(ENG_TAIL_LIMIT).enumerate() {
                    cand_seen.insert(e.clone());
                    let mut c = Candidate::new(e, Source::English);
                    c.dict_freq = Some(100u32.saturating_sub(i as u32));
                    candidates.push(c);
                }
            }
        } else {
            let raw = pinyin_str.clone();
            cand_seen.insert(raw.clone());
            candidates.push(Candidate::new(raw, Source::English));
        }
    }

    // 16. 整句解码与注入（翻页 3 次单字优先组词态首段未选时跳过整句）
    let skip_sentence_in_char_compose =
        in_compose && req.compose_char_first && req.compose_chars_empty;
    if !skip_sentence_in_char_compose {
        apply_sentence_candidates(
            dict,
            memory,
            now_secs,
            cfg,
            ascii_mode,
            &mut candidates,
            &mut cand_seen,
            &norm_str,
            prev_word,
            neural_ctx,
            &boundaries,
            exact_has_credible,
        );
    }

    if is_full_pinyin && candidates.iter().any(|c| c.strong_two_char) {
        candidates.retain(|c| {
            c.source != Source::Correction
                || (c.reasons & reason::POLYPHONE != 0)
                || memory.is_user_word(&c.text)
                || (c.is_variant_prefix && dict.is_common_word(&c.text))
        });
        cand_seen = candidates.iter().map(|c| c.text.clone()).collect();
    }

    // 17. P2-1 多音字误读纠错通道
    if cfg.correction_enabled
        && cfg.polyphone_correction_enabled
        && is_full_pinyin
        && !suppress_pinyin_correction
        && !in_compose
        && !has_delims
        && dict.has_polyphone_misread()
    {
        let mut added_poly = 0usize;
        for entry in dict.lookup_polyphone_misread(&norm_str, POLYPHONE_HARD_CAP * 2) {
            if added_poly >= POLYPHONE_HARD_CAP {
                break;
            }
            if candidates.iter().any(|c| c.text == entry.word) {
                continue;
            }
            let (py_opt, py_len) = match entry.correct_pinyin {
                Some(ref cp) => (Some(Arc::<str>::from(cp.as_str())), cp.len()),
                None => (None, 0),
            };
            candidates.push(
                Candidate::with_reason(entry.word, Source::Correction, reason::POLYPHONE)
                    .with_pinyin(py_opt, py_len),
            );
            added_poly += 1;
        }
    }

    // 18. 显式隔音符全候选过滤
    if !delim_syls.is_empty() {
        let check_refs: Vec<&str> = candidates.iter().map(|c| c.text.as_str()).collect();
        let mask =
            recall::words_match_syllable_prefix(dict, &check_refs, &delim_syls, delim_last_prefix);
        let mut keep_it = mask.into_iter();
        candidates.retain(|c| {
            let ok = keep_it.next().unwrap_or(true);
            matches!(
                c.source,
                Source::English | Source::Datetime | Source::Phrase
            ) || ok
        });
        cand_seen = candidates.iter().map(|c| c.text.clone()).collect();
    }

    // 19. 前缀选段候选（PREFIX_WORD / PREFIX_CHAR）
    let active_syls = req
        .compose_syls
        .map(|s| s.to_vec())
        .or_else(|| split_compose_syllables_for(dict, memory, now_secs, active_pinyin));
    let whole_is_single_syllable = !has_delims
        && matches!(split_first_syllable(&norm_str), Some((_, rest)) if rest.is_empty());
    if !suppress_pinyin_correction
        && (in_compose || is_full_pinyin || combo_gate)
        && let Some(ref syls) = active_syls
        && syls.len() >= 2
    {
        append_prefix_compose_candidates(
            dict,
            memory,
            now_secs,
            &mut candidates,
            &mut cand_seen,
            syls,
            &norm_str,
            has_delims,
            in_compose,
            whole_is_single_syllable,
        );
    }

    // 19b. 增量组词态边界过滤：只消费 1..=剩余音节数，排除非中文来源
    if let Some(rem_syls) = req.compose_syls {
        let max_chars = rem_syls.len().max(1);
        candidates.retain(|c| {
            !matches!(
                c.source,
                Source::English | Source::Emoji | Source::Datetime | Source::Phrase
            ) && {
                let hc = c.text.chars().filter(|ch| is_hanzi(*ch)).count();
                hc >= 1 && hc <= max_chars
            }
        });
    }

    // 20. 繁体模式转繁去重
    if traditional_mode {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        candidates.retain(|c| {
            let display = if trad::is_traditional(&c.text) {
                c.text.clone()
            } else {
                trad::to_traditional(&c.text)
            };
            seen.insert(display)
        });
    }

    // 20b. 形态变体（Emoji 簇挂接本体词；增量组词态不挂接）
    if !in_compose && cfg.emoji_enabled {
        attach_form_variants(&mut candidates);
    }

    // 21. 长句词长过滤（<= 10 字，整句与短语豁免）
    {
        let phrase_pair = if first_index_of(&candidates, Source::Phrase).is_some() {
            lookup_phrase_effective(dict, memory, &pinyin_str, cfg.use_builtin_phrases)
                .map(|(t, is_u)| (t.to_string(), is_u))
        } else {
            None
        };
        candidates.retain(|c| {
            c.source == Source::Sentence || c.text.chars().count() <= MAX_CAND_WORD_LEN
        });
        if let Some((pt, is_user_phrase)) = phrase_pair
            && !candidates.iter().any(|c| c.text == pt)
        {
            let pr = if is_user_phrase {
                reason::USER_PHRASE
            } else {
                0
            };
            candidates.insert(0, Candidate::with_reason(pt, Source::Phrase, pr));
        }
    }

    // 22. 中英驼峰混输（如 woshiEric）
    if !in_compose && let Some((cn_py, en_tail)) = split_cn_en_camel(raw_input) {
        let mut cn_hits: Vec<String> = Vec::new();
        let (cn_entries, cn_exact) = recall::query_with_split_meta(dict, memory, now_secs, cn_py);
        let mut exact_words: Vec<String> = cn_entries
            .into_iter()
            .take(cn_exact)
            .map(|e| e.word)
            .filter(|w| !w.is_empty() && w.chars().all(is_hanzi))
            .collect();
        exact_words.sort_by_key(|w| !dict.is_common_word(w));
        let has_common_exact = exact_words.iter().any(|w| dict.is_common_word(w));
        if !has_common_exact
            && crate::pinyin::is_complete_pinyin(cn_py)
            && let Some(syls) = syllable_split_variants(cn_py, 1).into_iter().next()
            && (2..=3).contains(&syls.len())
        {
            let mut joined = String::new();
            let mut all_ok = true;
            for syl in &syls {
                let (sw, s_exact) = recall::query_with_split_meta(dict, memory, now_secs, syl);
                if let Some(ch) = sw
                    .into_iter()
                    .take(s_exact.max(1))
                    .map(|e| e.word)
                    .find(|w| w.chars().count() == 1 && w.chars().all(is_hanzi))
                {
                    joined.push_str(&ch);
                } else {
                    all_ok = false;
                    break;
                }
            }
            if all_ok && !joined.is_empty() && !cn_hits.contains(&joined) {
                cn_hits.push(joined);
            }
        }
        for w in exact_words.into_iter().take(3) {
            if !cn_hits.contains(&w) {
                cn_hits.push(w);
            }
        }
        if crate::pinyin::is_complete_pinyin(cn_py) {
            for e in sentence::decode_meta_with_context(
                dict,
                memory,
                cn_py,
                prev_word,
                neural_ctx,
                2,
                &[],
                cfg.correction_enabled && cfg.polyphone_correction_enabled,
                &cfg.sentence_tuning,
            ) {
                if !cn_hits.contains(&e.text) {
                    cn_hits.push(e.text);
                }
            }
        }
        if cn_hits.is_empty() {
            for w in recall::phrase_group_guess(dict, memory, now_secs, cn_py, 0)
                .into_iter()
                .take(2)
            {
                if !cn_hits.contains(&w) {
                    cn_hits.push(w);
                }
            }
        }
        if !cn_hits.is_empty() {
            let mut head: Vec<Candidate> = Vec::with_capacity(cn_hits.len().min(3));
            for (idx, w) in cn_hits.into_iter().take(3).enumerate() {
                let m = format!("{w}{en_tail}");
                candidates.retain(|c| c.text != m);
                let mut cand = Candidate::with_reason(
                    m,
                    Source::Sentence,
                    reason::EXACT_PINYIN | reason::CREDIBLE,
                );
                cand.explicit_promoted = true;
                cand.clean_coverage = true;
                cand.dict_freq = Some(100u32.saturating_sub(idx as u32));
                head.push(cand);
            }
            candidates.splice(0..0, head);
        }
    }

    // 22b. 日期简码候选前置（最终位置）
    if !datetime_seed.is_empty() {
        candidates.retain(|c| c.source != Source::Datetime);
        let seeds: Vec<Candidate> = datetime_seed
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let mut c = Candidate::new(text, Source::Datetime);
                c.explicit_datetime = true;
                c.dict_freq = Some(100u32.saturating_sub(i as u32));
                c
            })
            .collect();
        candidates.splice(0..0, seeds);
    }

    // 23. 统一 v2 归约排序 + 截断
    let shape = InputShape::build(active_pinyin);
    rank_and_truncate(
        dict,
        memory,
        now_secs,
        cfg,
        traditional_mode,
        &mut candidates,
        &shape,
        prev_word,
        !in_compose,
    );
    let mut shadow_snapshot = req.capture_shadow.then(|| (shape, candidates.clone()));

    // 24. 增量组词态预算/单字兜底 或 首屏保护 + 英文让位 + 拼音直出符号
    if in_compose {
        let multi_budget = cfg.page_size * 3;
        let mut multi_seen = 0usize;
        candidates.retain(|c| {
            if c.text.chars().count() > 1 {
                multi_seen += 1;
                multi_seen <= multi_budget
            } else {
                true
            }
        });
        if req.compose_char_first
            && req.compose_chars_empty
            && let Some(pos) = candidates.iter().position(|c| c.text.chars().count() == 1)
            && pos > 0
        {
            let first_char = candidates.remove(pos);
            candidates.insert(0, first_char);
        }
    } else {
        apply_first_page_protections(&mut candidates, cfg.page_size, exact_has_credible);
        if has_credible_chinese || reposition_english_after_cn {
            reposition_promoted_english(&mut candidates);
        }
        if insert_symbol_hints(&mut candidates, active_pinyin) {
            shadow_snapshot = None;
        }
    }

    PipelineOutput {
        candidates,
        shadow_snapshot,
    }
}

#[inline]
fn source_to_kind(src: Source) -> CandidateKind {
    match src {
        Source::Sentence => CandidateKind::Sentence,
        Source::English => CandidateKind::English,
        Source::Phrase => CandidateKind::Phrase,
        Source::Symbol => CandidateKind::Symbol,
        Source::Emoji => CandidateKind::Emoji,
        _ => CandidateKind::Normal,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_sentence_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    cfg: &DecodeConfig,
    ascii_mode: bool,
    candidates: &mut Vec<Candidate>,
    cand_seen: &mut BTreeSet<String>,
    pinyin_str: &str,
    prev_word: Option<&str>,
    neural_ctx: Option<&str>,
    boundaries: &[usize],
    exact_has_credible: bool,
) {
    let is_complete = crate::pinyin::is_complete_pinyin(pinyin_str);
    let is_pure_init = crate::pinyin::is_pure_initials(pinyin_str);
    if pinyin_str.len() <= 5
        && !crate::pinyin::is_combo_syllable_plausible(pinyin_str)
        && crate::pinyin::is_keyboard_run(pinyin_str)
    {
        return;
    }
    let min_len = if is_complete {
        2
    } else if is_pure_init {
        4
    } else if crate::pinyin::is_combo_syllable_plausible(pinyin_str)
        && mixed_syllable_count(pinyin_str).is_some_and(|n| n >= sentence::MIN_SYLLABLES)
    {
        5
    } else {
        8
    };
    if pinyin_str.len() < min_len || !pinyin_str.is_ascii() {
        return;
    }
    if dict
        .lookup_english(pinyin_str)
        .iter()
        .any(|e| e.eq_ignore_ascii_case(pinyin_str))
    {
        return;
    }
    if cfg.mix_mode_enabled
        && !ascii_mode
        && boundaries.is_empty()
        && !is_complete
        && pinyin_str.len() >= 4
        && dict.is_strong_english_prefix(pinyin_str, 1, 2, 5000)
    {
        return;
    }

    let poly_on = cfg.correction_enabled && cfg.polyphone_correction_enabled;
    let is_long_sentence = if !boundaries.is_empty() {
        boundaries.len() + 1 >= 5
    } else if is_complete {
        complete_syllable_counts(pinyin_str)
            .and_then(|c| c.into_iter().min())
            .is_some_and(|n| n >= 5)
    } else if is_pure_init {
        pinyin_str.len() >= 5
    } else {
        mixed_syllable_count(pinyin_str).is_some_and(|n| n >= 5)
    };
    let sentence_limit = if is_long_sentence {
        GEN_LONG_SENTENCE_LIMIT
    } else {
        GEN_SENTENCE_LIMIT
    };
    let decode_limit = if is_long_sentence {
        GEN_LONG_SENTENCE_LIMIT
    } else if !is_complete && pinyin_str.len() <= 8 {
        GEN_SENTENCE_LIMIT + 1
    } else {
        GEN_SENTENCE_LIMIT
    };

    let mut is_two_syl_fallback = false;
    let mut sentences = sentence::decode_meta_with_context(
        dict,
        memory,
        pinyin_str,
        prev_word,
        neural_ctx,
        decode_limit,
        boundaries,
        poly_on,
        &cfg.sentence_tuning,
    );
    if sentences.is_empty() && is_complete {
        sentences = sentence::decode_two_syllables(
            dict,
            memory,
            pinyin_str,
            prev_word,
            GEN_SENTENCE_LIMIT,
            boundaries,
            &cfg.sentence_tuning,
        );
        is_two_syl_fallback = !sentences.is_empty();
    }
    if sentences.is_empty() {
        return;
    }

    if !is_two_syl_fallback && !is_complete && pinyin_str.len() <= 8 {
        let pg_top2: Vec<String> =
            recall::phrase_group_guess(dict, memory, now_secs, pinyin_str, 400)
                .into_iter()
                .take(2)
                .collect();
        if !pg_top2.is_empty() {
            let w_milli = cfg.sentence_tuning.neural_lm_weight_milli;
            let mut adjusted = false;
            for entry in &mut sentences {
                if !entry.clean_coverage && pg_top2.iter().any(|w| w == &entry.text) {
                    let lift = if entry.neural_scored && w_milli > 0 {
                        scale_ratio_i64(PHRASE_GROUP_CONSENSUS_LIFT_Q20, 1000 + w_milli, 1000)
                    } else {
                        PHRASE_GROUP_CONSENSUS_LIFT_Q20
                    };
                    entry.score_q20 += lift;
                    adjusted = true;
                }
            }
            if adjusted {
                sentences.sort_by(sentence::cmp_sentence_entry);
            }
        }
    }

    sentences.truncate(sentence_limit);
    inject_sentence_entries(
        dict,
        cfg,
        candidates,
        cand_seen,
        pinyin_str,
        is_complete,
        exact_has_credible,
        is_two_syl_fallback,
        is_long_sentence,
        sentences,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn inject_sentence_entries(
    dict: &dyn LexiconSnapshot,
    cfg: &DecodeConfig,
    candidates: &mut Vec<Candidate>,
    cand_seen: &mut BTreeSet<String>,
    pinyin_str: &str,
    is_complete: bool,
    exact_has_credible: bool,
    is_two_syl_fallback: bool,
    is_long_sentence: bool,
    sentences: Vec<SentenceEntry>,
) {
    if sentences.is_empty() {
        return;
    }
    let top_score_q20 = sentences
        .iter()
        .map(|e| e.score_q20.max(e.ref_score_q20))
        .max()
        .unwrap_or(i64::MIN);
    let top_seg_mask = sentences.first().map(|e| e.seg_mask).unwrap_or(0);
    let top_seg_count = sentences.first().map(|e| e.segment_count).unwrap_or(0);
    let top_clean_coverage = sentences.first().map(|e| e.clean_coverage).unwrap_or(false);
    let top_abbrev_edges = sentences.first().map(|e| e.abbrev_edge_count).unwrap_or(0);

    let mut kept: Vec<(SentenceEntry, bool)> = Vec::new();
    let mut exact_extra_count = 0usize;
    let mut primary_count = 0usize;
    let mut secondary_count = 0usize;
    let w_milli = cfg.sentence_tuning.neural_lm_weight_milli;

    for (rank, entry) in sentences.into_iter().enumerate() {
        let already_exists = candidates.iter().any(|c| c.text == entry.text);
        let raw_delta_q20 = top_score_q20.saturating_sub(entry.score_q20).max(0);
        let delta_q20 = if entry.neural_scored && w_milli > 0 {
            scale_ratio_i64(raw_delta_q20, 1000, 1000 + w_milli)
        } else {
            raw_delta_q20
        };
        let base_limit_q20 = if entry.clean_coverage {
            cfg.sentence_delta_limit_q20
        } else {
            cfg.sentence_abbrev_delta_limit_q20
        };
        if is_two_syl_fallback {
            if exact_has_credible {
                if !already_exists
                    && (!entry.strong_bigram
                        || delta_q20 > cfg.sentence_delta_limit_q20
                        || exact_extra_count >= 2)
                {
                    continue;
                }
                if !already_exists {
                    exact_extra_count += 1;
                }
                kept.push((entry, true));
            } else {
                if rank >= 1 && delta_q20 > cfg.sentence_delta_limit_q20 {
                    continue;
                }
                kept.push((entry, false));
            }
        } else if exact_has_credible {
            if already_exists {
                kept.push((entry, false));
            } else if exact_extra_count < 1 && delta_q20 <= cfg.sentence_delta_limit_q20 {
                exact_extra_count += 1;
                kept.push((entry, true));
            }
        } else {
            let lm_floor_q20 = if entry.neural_scored {
                cfg.neural_sentence_lm_floor_q20
            } else {
                cfg.sentence_lm_floor_q20
            };
            let char_count = entry.text.chars().filter(|ch| is_hanzi(*ch)).count();
            let is_long_clean_sent = is_complete
                && char_count >= 5
                && !(cfg.mix_mode_enabled && dict.is_strong_english_prefix(pinyin_str, 1, 2, 5000))
                && !crate::pinyin::is_keyboard_run(pinyin_str);
            let is_low_quality_oov = cfg.english_prefix_demote_oov >= 2
                && !is_long_clean_sent
                && char_count > 0
                && entry.score_q20 <= lm_floor_q20.saturating_mul(char_count as i64);
            if rank >= 1 && is_low_quality_oov {
                continue;
            }
            let alt_split_ok = rank == 1
                && entry.seg_mask != top_seg_mask
                && entry.segment_count <= top_seg_count
                && entry.clean_coverage == top_clean_coverage
                && entry.abbrev_edge_count <= top_abbrev_edges
                && delta_q20 <= SENTENCE_ALT_SPLIT_DELTA_LIMIT_Q20;
            let primary_ok = rank == 0
                || (primary_count < GEN_SENTENCE_LIMIT
                    && (delta_q20 <= base_limit_q20 || alt_split_ok));
            if primary_ok {
                primary_count += 1;
                kept.push((entry, false));
            } else if is_long_sentence && secondary_count < LONG_SENTENCE_SECONDARY_CAP {
                let sec_limit_q20 = if entry.clean_coverage {
                    SENTENCE_SECONDARY_DELTA_LIMIT_Q20
                } else {
                    SENTENCE_SECONDARY_ABBREV_DELTA_LIMIT_Q20
                };
                if delta_q20 <= sec_limit_q20 {
                    secondary_count += 1;
                    kept.push((entry, true));
                }
            }
        }
    }

    for (entry, secondary) in kept.into_iter().rev() {
        let text = entry.text;
        if let Some(position) = candidates.iter().position(|c| c.text == text) {
            let mut existing = candidates.remove(position);
            let upgrade_existing = (existing.source == Source::Combo
                && (existing.reasons & reason::STITCHED != 0))
                || (entry.clean_coverage
                    && matches!(existing.source, Source::Correction | Source::Fuzzy));
            if upgrade_existing {
                existing.source = Source::Sentence;
                existing.segment_count = entry.segment_count;
                existing.clean_coverage = entry.clean_coverage;
                existing.sentence_score_q20 = Some(entry.score_q20);
                existing.sentence_neural_scored = entry.neural_scored;
                existing.sentence_spans = entry.spans;
                existing.is_secondary_sentence = secondary;
                existing.is_variant_prefix = false;
                existing.is_exact_deletion = false;
            }
            existing.strong_two_char |= entry.strong_bigram;
            candidates.insert(0, existing);
            continue;
        }
        cand_seen.insert(text.clone());
        let mut cand = Candidate::new(text, Source::Sentence);
        cand.segment_count = entry.segment_count;
        cand.clean_coverage = entry.clean_coverage;
        cand.sentence_score_q20 = Some(entry.score_q20);
        cand.sentence_neural_scored = entry.neural_scored;
        cand.sentence_spans = entry.spans;
        cand.is_secondary_sentence = secondary;
        cand.strong_two_char = entry.strong_bigram;
        candidates.insert(0, cand);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn append_prefix_compose_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    candidates: &mut Vec<Candidate>,
    cand_seen: &mut BTreeSet<String>,
    syls: &[String],
    norm_str: &str,
    has_delims: bool,
    in_compose: bool,
    whole_is_single_syllable: bool,
) {
    let k = syls.len();
    if k < 2 {
        return;
    }
    if k >= 3
        && (in_compose
            || has_delims
            || !complete_syllable_counts(norm_str)
                .is_some_and(|c| c.contains(&1) || c.contains(&2)))
    {
        let max_prefix_words = if in_compose { 8usize } else { 2usize };
        let per_cut_take = if in_compose { 3usize } else { 1usize };
        let mut added_prefix_words = 0usize;
        for cut in (2..=k.saturating_sub(1).min(4)).rev() {
            if added_prefix_words >= max_prefix_words {
                break;
            }
            let prefix_py: String = syls[..cut].concat();
            let prefix_arc: Arc<str> = Arc::from(prefix_py.as_str());
            let mut cut_added = 0usize;
            let mut try_add_pw = |pw: String, layer: Option<u8>, freq: u32, common: bool| -> bool {
                let eng_start =
                    first_index_of(candidates, Source::English).unwrap_or(candidates.len());
                if let Some(pos) = candidates[..eng_start].iter().position(|c| c.text == pw) {
                    candidates[pos].reasons |= reason::PREFIX_WORD;
                    if common {
                        candidates[pos].reasons |= reason::COMMON_WORD;
                    }
                    if candidates[pos].consumed_syllables == 0 {
                        candidates[pos].consumed_syllables = cut as u8;
                    }
                    if candidates[pos].pinyin.is_none() {
                        candidates[pos].pinyin = Some(Arc::clone(&prefix_arc));
                        candidates[pos].pinyin_len = prefix_py.len();
                    }
                    true
                } else if (in_compose || eng_start > 0 || candidates.is_empty())
                    && cand_seen.insert(pw.clone())
                {
                    let mut r = reason::PREFIX_WORD;
                    if common {
                        r |= reason::COMMON_WORD;
                    }
                    let mut cand = Candidate::with_reason(pw, Source::Dictionary, r)
                        .with_pinyin(Some(Arc::clone(&prefix_arc)), prefix_py.len());
                    cand.dict_layer = layer;
                    if freq > 0 {
                        cand.dict_freq = Some(freq);
                    }
                    cand.consumed_syllables = cut as u8;
                    candidates.push(cand);
                    true
                } else {
                    false
                }
            };

            if let Some(pw) = recall::leading_common_word(dict, memory, &prefix_py, cut)
                && try_add_pw(pw, Some(1), 0, true)
            {
                cut_added += 1;
                added_prefix_words += 1;
            }
            if cut_added < per_cut_take && added_prefix_words < max_prefix_words {
                let (entries, p_exact) =
                    recall::query_with_split_meta(dict, memory, now_secs, &prefix_py);
                for e in entries.into_iter().take(p_exact) {
                    if cut_added >= per_cut_take || added_prefix_words >= max_prefix_words {
                        break;
                    }
                    if e.word.chars().count() != cut || !e.word.chars().all(is_hanzi) {
                        continue;
                    }
                    if !in_compose && e.layer > 1 && e.freq < 500 {
                        continue;
                    }
                    let is_com = e.layer == 1 || dict.is_common_word(&e.word);
                    if try_add_pw(e.word, Some(e.layer), e.freq, is_com) {
                        cut_added += 1;
                        added_prefix_words += 1;
                    }
                }
            }
        }
    }

    if in_compose || !whole_is_single_syllable {
        let s0 = syls[0].as_str();
        let s0_arc: Arc<str> = Arc::from(s0);
        let s0_is_initial =
            matches!(s0, "zh" | "ch" | "sh") || (s0.len() == 1 && !matches!(s0, "a" | "o" | "e"));
        let char_take = if in_compose { 120usize } else { 6usize };
        let mut added_chars = 0usize;
        if s0_is_initial {
            for e in recall::query_short_meta(dict, memory, now_secs, s0) {
                if added_chars >= char_take {
                    break;
                }
                if e.word.chars().count() != 1 || !e.word.chars().all(is_hanzi) {
                    continue;
                }
                if cand_seen.insert(e.word.clone()) {
                    let mut cand =
                        Candidate::with_reason(e.word, Source::Dictionary, reason::PREFIX_CHAR)
                            .with_pinyin(Some(Arc::clone(&s0_arc)), s0.len());
                    cand.consumed_syllables = 1;
                    candidates.push(cand);
                    added_chars += 1;
                }
            }
        } else {
            let (s0_entries, s0_exact) = recall::query_with_split_meta(dict, memory, now_secs, s0);
            for e in s0_entries.into_iter().take(s0_exact) {
                if added_chars >= char_take {
                    break;
                }
                if e.word.chars().count() != 1 || !e.word.chars().all(is_hanzi) {
                    continue;
                }
                if cand_seen.insert(e.word.clone()) {
                    let mut cand =
                        Candidate::with_reason(e.word, Source::Dictionary, reason::PREFIX_CHAR)
                            .with_pinyin(Some(Arc::clone(&s0_arc)), s0.len());
                    cand.dict_layer = Some(e.layer);
                    if e.freq > 0 {
                        cand.dict_freq = Some(e.freq);
                    }
                    cand.consumed_syllables = 1;
                    candidates.push(cand);
                    added_chars += 1;
                }
            }
        }
    }
}

/// 形态变体生成（Emoji 簇挂接本体词，确定性 `BTreeSet` 去重）。
pub fn attach_form_variants(candidates: &mut Vec<Candidate>) {
    let mut variants: Vec<Candidate> = Vec::new();
    let mut seen: BTreeSet<String> = candidates.iter().map(|c| c.text.clone()).collect();
    for c in candidates.iter() {
        if c.form != Form::Text || c.source == Source::English {
            continue;
        }
        let emojis = emoji::lookup_all(&c.text);
        if emojis.is_empty() {
            continue;
        }
        for (v_idx, e) in emojis.into_iter().enumerate() {
            let text = format!("{}{e}", c.text);
            if !seen.insert(text.clone()) {
                continue;
            }
            let mut v = Candidate::new(text, Source::Emoji);
            v.form = Form::Emoji;
            v.cluster = Some(c.text.clone());
            v.dict_freq = Some(100u32.saturating_sub(v_idx as u32));
            variants.push(v);
        }
    }
    candidates.extend(variants);
}

#[allow(clippy::too_many_arguments)]
pub fn rank_and_truncate(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    cfg: &DecodeConfig,
    traditional_mode: bool,
    candidates: &mut Vec<Candidate>,
    shape: &InputShape,
    prev_word: Option<&str>,
    truncate_to_cap: bool,
) {
    reduce_candidates(
        dict,
        memory,
        now_secs,
        cfg,
        traditional_mode,
        candidates,
        shape,
        prev_word,
    );

    let has_clusters = candidates.iter().any(|c| c.cluster.is_some());
    if has_clusters {
        let mut anchor_meta: BTreeMap<String, (Match, bool, u8)> = BTreeMap::new();
        for c in candidates.iter() {
            if c.form == Form::Text
                && let Some(a) = c.attest
            {
                anchor_meta.entry(c.text.clone()).or_insert((
                    a.match_level,
                    a.demoted,
                    a.explicit_rank,
                ));
            }
        }
        for c in candidates.iter_mut() {
            if let Some(ref base) = c.cluster
                && let (Some(att), Some(&(ml, dem, exp))) =
                    (c.attest.as_mut(), anchor_meta.get(base))
            {
                att.match_level = ml;
                att.demoted = dem;
                att.explicit_rank = exp;
            }
        }
    }

    let records: Vec<record::CandidateRecord> = candidates
        .iter()
        .map(|c| record::CandidateRecord::from_legacy_candidate(c, record::StageId::UNKNOWN))
        .collect();
    let score_cfg = score::ScoreConfig::from_decode_config(cfg);
    let score_ctx = score::ScoreCtx {
        dict,
        memory,
        now_secs,
        traditional_mode,
        shape,
        prev_word,
    };
    let score_batch = score::score_candidates_with_reasons(&score_ctx, &score_cfg, &records);
    #[cfg(debug_assertions)]
    {
        let legacy_exact_has_credible = candidates.iter().any(|c| {
            c.source == Source::Dictionary
                && c.attest.as_ref().is_some_and(|a| {
                    a.match_level == Match::Exact
                        && a.credible_with(cfg.credible_exact_freq)
                        && a.char_count > 0
                })
        });
        let sort_mode = cfg.sort_mode.min(2);
        for (c, trace) in candidates.iter().zip(score_batch.traces.iter()) {
            if let Some(a) = c.attest {
                let pr = ranking::pref_rank(sort_mode, a.char_count, c.source == Source::English);
                let legacy_rk = a.rank_key_with(
                    pr,
                    c.form,
                    legacy_exact_has_credible,
                    cfg.credible_exact_freq,
                );
                debug_assert_eq!(
                    trace.to_rank_key(),
                    legacy_rk,
                    "ScoreTrace vs Attestation RankKey mismatch for {:?}",
                    c.text
                );
            }
        }
    }
    for (c, trace) in candidates.iter_mut().zip(score_batch.traces) {
        c.score_trace = trace;
    }

    let order = rank_v2_order(cfg, candidates);
    permute_all(candidates, &order);

    if has_clusters {
        let limit = cfg.cluster_slot_limit.max(1);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        candidates.retain(|c| {
            let cnt = counts.entry(c.cluster_key().to_string()).or_insert(0);
            *cnt += 1;
            *cnt <= limit
        });
    }

    let cap = cfg.page_size * cfg.max_pages;
    if truncate_to_cap && candidates.len() > cap {
        let mut demoted_tail: Vec<Candidate> = Vec::new();
        let mut normal_head: Vec<Candidate> = Vec::with_capacity(cap);
        for c in candidates.drain(..) {
            if c.attest.is_some_and(|a| a.demoted) {
                demoted_tail.push(c);
            } else {
                normal_head.push(c);
            }
        }
        let keep_demoted = demoted_tail.len().min(cap / 2);
        normal_head.truncate(cap.saturating_sub(keep_demoted));
        normal_head.extend(demoted_tail.into_iter().take(keep_demoted));
        *candidates = normal_head;
    }
}

#[allow(clippy::too_many_arguments)]
fn reduce_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    cfg: &DecodeConfig,
    traditional_mode: bool,
    candidates: &mut [Candidate],
    shape: &InputShape,
    prev_word: Option<&str>,
) {
    if candidates.is_empty() {
        return;
    }
    let credible_exact_freq = cfg.credible_exact_freq;
    let query_items: Vec<(&str, Option<&str>)> = candidates
        .iter()
        .map(|c| (c.text.as_str(), c.pinyin.as_deref()))
        .collect();
    let facts = recall::batch_word_facts(dict, memory, now_secs, &shape.norm, &query_items);

    let context_lifts: Vec<u8> = if let Some(prev) = prev_word {
        let mut merged: Vec<(String, u32)> = memory.learned_context(prev).to_vec();
        for (word, weight) in memory.context_prior(prev) {
            match merged.iter_mut().find(|(w, _)| w == word) {
                Some(slot) => slot.1 = slot.1.max(*weight),
                None => merged.push((word.clone(), *weight)),
            }
        }
        for &word in context::lookup(prev) {
            match merged.iter_mut().find(|(w, _)| w == word) {
                Some(slot) => slot.1 = slot.1.max(cfg.context_builtin_weight),
                None => merged.push((word.to_string(), cfg.context_builtin_weight)),
            }
        }
        let texts: Vec<&str> = candidates.iter().map(|c| c.text.as_str()).collect();
        let bigram_lifts = if dict.bigram_available() {
            dict.bigram_scores(prev, &texts)
        } else {
            vec![0u32; candidates.len()]
        };
        candidates
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if c.source == Source::English {
                    return 0;
                }
                let learned = merged
                    .iter()
                    .find(|(w, _)| w == &c.text)
                    .map(|(_, weight)| (*weight).min(cfg.context_weight_cap))
                    .unwrap_or(0);
                let bigram_lift = if bigram_lifts[i] >= 2 {
                    bigram_lifts[i]
                } else {
                    0
                };
                learned.max(bigram_lift).min(u8::MAX as u32) as u8
            })
            .collect()
    } else {
        vec![0u8; candidates.len()]
    };

    let mut match_levels: Vec<Match> = Vec::with_capacity(candidates.len());
    let mut sentence_flags: Vec<bool> = Vec::with_capacity(candidates.len());
    for c in candidates.iter() {
        let char_count = c.text.chars().filter(|ch| is_hanzi(*ch)).count();
        let total_chars = c.text.chars().count();
        let match_in = MatchInput {
            source: c.source,
            reasons: c.reasons,
            pinyin: c.pinyin.as_deref(),
            pinyin_len: c.pinyin_len,
            char_count,
            total_chars,
            clean_coverage: c.clean_coverage,
            is_loose_combo: c.is_loose_combo,
        };
        match_levels.push(if c.source == Source::Datetime && !c.explicit_datetime {
            Match::Foreign
        } else {
            ranking::match_of(shape, &match_in)
        });
        sentence_flags.push(c.source == Source::Sentence && !c.explicit_promoted);
    }

    let is_invalid_user_alias = |c: &Candidate, fact: &WordFact| -> bool {
        c.source == Source::Dictionary
            && matches!(c.dict_layer, Some(0 | 2))
            && !fact.valid_single_reading
    };
    let primary_user_count = candidates
        .iter()
        .zip(facts.iter())
        .zip(match_levels.iter())
        .filter(|((c, fact), ml)| {
            !(c.source == Source::Sentence && !c.explicit_promoted)
                && matches!(**ml, Match::Exact | Match::Shape)
                && (fact.is_user || (c.reasons & reason::USER_WORD != 0))
                && !is_invalid_user_alias(c, fact)
        })
        .count();

    let is_multi_full_py = shape.splits_clean && shape.best_split.len() >= 2;
    let is_single_full_syl = shape.splits_clean && shape.best_split.len() == 1;
    let is_single_initial = shape.norm.len() == 1 && !shape.splits_clean;
    let has_exact_word = candidates.iter().zip(match_levels.iter()).any(|(c, ml)| {
        c.source == Source::Dictionary
            && *ml == Match::Exact
            && c.text.chars().filter(|ch| is_hanzi(*ch)).count() >= 2
    });

    let demote_oov = match cfg.english_prefix_demote_oov {
        0 => false,
        1 => {
            cfg.mix_mode_enabled
                && shape.norm.len() >= 4
                && !shape.splits_clean
                && dict.is_strong_english_prefix(&shape.norm, 1, 2, 5000)
        }
        _ => true,
    };
    let is_long_clean_pinyin_sentence = shape.splits_clean
        && shape.best_split.len() >= 5
        && !(cfg.mix_mode_enabled && dict.is_strong_english_prefix(&shape.norm, 1, 2, 5000))
        && !crate::pinyin::is_keyboard_run(&shape.norm);

    let sentence_is_low_quality = |c: &Candidate, char_count: usize| -> bool {
        let lm_floor_q20 = if c.sentence_neural_scored {
            cfg.neural_sentence_lm_floor_q20
        } else {
            cfg.sentence_lm_floor_q20
        };
        c.source == Source::Sentence
            && !is_long_clean_pinyin_sentence
            && char_count > 0
            && c.sentence_score_q20
                .is_some_and(|sc_q20| sc_q20 <= lm_floor_q20.saturating_mul(char_count as i64))
    };

    let has_sentence = sentence_flags.iter().any(|&f| f);
    let has_clean_sentence = candidates
        .iter()
        .zip(sentence_flags.iter())
        .zip(match_levels.iter())
        .any(|((c, &is_sent), ml)| {
            if !(is_sent && *ml == Match::Exact) {
                return false;
            }
            let cc = c.text.chars().filter(|ch| is_hanzi(*ch)).count();
            !(demote_oov && sentence_is_low_quality(c, cc))
        });
    let is_two_syl_full = shape.splits_clean && shape.best_split.len() == 2;
    let has_strong_two_char = candidates.iter().any(|c| {
        if !c.strong_two_char {
            return false;
        }
        let cc = c.text.chars().filter(|ch| is_hanzi(*ch)).count();
        !(demote_oov && sentence_is_low_quality(c, cc))
    });
    let suppress_variant_tier0 = (has_clean_sentence && (!is_two_syl_full || has_strong_two_char))
        || (is_two_syl_full && has_strong_two_char);
    let mut has_credible_shape = false;

    for (i, (c, fact)) in candidates.iter_mut().zip(facts.iter()).enumerate() {
        let ctx_lift = context_lifts[i];
        let char_count = c.text.chars().filter(|ch| is_hanzi(*ch)).count();
        let total_chars = c.text.chars().count();
        let is_native_trad_dict =
            traditional_mode && c.source == Source::Dictionary && c.dict_layer.is_some();
        let is_exact_domain_full = c.source == Source::Dictionary
            && c.dict_layer == Some(4)
            && (c.reasons & reason::EXACT_PINYIN != 0)
            && shape.splits_clean;
        let is_oov_candidate = !fact.is_common
            && !fact.is_user
            && !is_native_trad_dict
            && !is_exact_domain_full
            && c.dict_freq.is_none()
            && fact.exact_freq.is_none()
            && fact.sys_freq.is_none();
        let is_low_quality_sentence = sentence_is_low_quality(c, char_count);
        let demote_this = if c.source == Source::Sentence {
            is_low_quality_sentence
        } else {
            is_oov_candidate
                && matches!(
                    c.source,
                    Source::Dictionary | Source::Correction | Source::Combo
                )
        };
        let match_level = if demote_oov && demote_this {
            Match::Foreign
        } else {
            match_levels[i]
        };
        let is_sentence = sentence_flags[i];
        let is_prefix_word = c.reasons & reason::PREFIX_WORD != 0;
        let is_prefix_char = c.reasons & reason::PREFIX_CHAR != 0;
        let effective_clean_sent = suppress_variant_tier0;
        let extent_rank = if is_sentence {
            if c.is_secondary_sentence {
                10
            } else if match_level == Match::Exact {
                1
            } else {
                0
            }
        } else if c.source == Source::Completion
            && match_level == Match::Extension
            && !has_exact_word
            && effective_clean_sent
        {
            2
        } else if match_level == Match::Inferred && effective_clean_sent {
            3
        } else {
            let match_in = MatchInput {
                source: c.source,
                reasons: c.reasons,
                pinyin: c.pinyin.as_deref(),
                pinyin_len: c.pinyin_len,
                char_count,
                total_chars,
                clean_coverage: c.clean_coverage,
                is_loose_combo: c.is_loose_combo,
            };
            ranking::extent_of(shape, &match_in, match_level)
        };

        let invalid_alias = is_invalid_user_alias(c, fact);
        let mem_demoted = memory.is_demoted_for(&shape.norm, &c.text);
        let mem_pinned_for = memory.is_pinned_for(&shape.norm, &c.text);
        let scoped_pinned = memory.is_scoped_pinned(&shape.norm, &c.text);
        let demoted = c.source != Source::English && (invalid_alias || mem_demoted);
        let is_partial_trunc = (c.reasons & (reason::PREFIX_WORD | reason::PREFIX_CHAR)) != 0;
        let is_pinned_now = !demoted
            && c.source != Source::English
            && (scoped_pinned
                || (!is_partial_trunc
                    && (mem_pinned_for || (cfg.use_builtin_pins && is_builtin_pin_word(&c.text)))));

        let explicit_rank = if c.source == Source::Datetime && c.explicit_datetime {
            ranking::explicit::DATETIME
        } else if c.source == Source::Phrase {
            ranking::explicit::PHRASE
        } else if is_pinned_now {
            ranking::explicit::PINNED
        } else if (c.reasons & reason::ENG_EXACT_TOP != 0)
            || matches!(c.source, Source::Mode | Source::Voice)
            || c.explicit_promoted
        {
            ranking::explicit::PROMOTED
        } else {
            ranking::explicit::NATURAL
        };

        let has_rare = crate::pinyin::has_rare_hanzi(&c.text);

        let (
            is_user,
            is_common,
            user_tier,
            user_freq,
            common_order,
            freq,
            segment_count,
            user_boosted,
        ) = if is_sentence {
            let score_freq = c.sentence_score_q20.map(|sc_q20| {
                let shifted = (sc_q20 + 1000 * Q_ONE).clamp(0, 2000 * Q_ONE);
                ((i128::from(shifted) * 1000) >> 20) as u32
            });
            (false, false, 3u8, 0u32, None, score_freq, 2u8, false)
        } else {
            let raw_is_user = fact.is_user || (c.reasons & reason::USER_WORD != 0);
            let is_user = raw_is_user && !invalid_alias;
            let is_common = if c.combo_common_checked {
                c.reasons & reason::COMMON_WORD != 0
            } else {
                match c.dict_layer {
                    Some(1) => true,
                    Some(_) => fact.in_prefix_common,
                    None => fact.is_common || (c.reasons & reason::COMMON_WORD != 0),
                }
            };
            let user_layer_freq = if matches!(c.dict_layer, Some(0 | 2)) {
                c.dict_freq.unwrap_or(0)
            } else {
                0
            };
            let eff_user_freq = fact.user_freq.max(user_layer_freq);
            let is_multi_abbrev_or_mixed = !shape.splits_clean && !is_single_initial;
            let user_boosted = is_user
                && (c.dict_layer == Some(0) || fact.user_active)
                && (is_multi_full_py
                    || (shape.splits_clean && primary_user_count <= 2)
                    || (is_single_full_syl && primary_user_count <= 5 && eff_user_freq >= 5)
                    || (is_multi_abbrev_or_mixed
                        && ((primary_user_count <= 2 && eff_user_freq >= 2)
                            || (is_common && eff_user_freq >= 2)
                            || eff_user_freq >= 3))
                    || (primary_user_count > 2 && eff_user_freq >= 15));
            let raw_common_order = if is_common && !c.is_exact_spelling_single {
                fact.common_order
            } else {
                None
            };
            let common_order =
                if match_level == Match::Shape && !shape.splits_clean && char_count >= 2 {
                    raw_common_order.map(|r| if r < 200 { r } else { u32::MAX - 1 })
                } else {
                    raw_common_order
                };
            let base_freq = c
                .score
                .and_then(|s| (s >= 0).then_some(s as u32))
                .or(fact.exact_freq)
                .or(fact.sys_freq)
                .or(c.dict_freq);
            let freq = if match_level == Match::Exact
                && c.source == Source::Dictionary
                && char_count > 0
            {
                calibrate_exact_freq_with_lm(dict, base_freq, &c.text)
            } else if match_level == Match::Shape
                && !shape.splits_clean
                && char_count >= 2
                && is_common
                && base_freq.is_none_or(|f| f == 0)
            {
                dict.lm_unigram_log10_q20(&c.text).map(shape_common_lm_freq)
            } else {
                base_freq
            };
            if c.source == Source::Combo
                && match_level == Match::Shape
                && char_count > 0
                && (user_boosted || is_common || freq.is_some_and(|f| f >= credible_exact_freq))
            {
                has_credible_shape = true;
            }
            let (user_tier, user_freq) = if is_single_initial
                && match_level == Match::Shape
                && primary_user_count > 0
                && (user_boosted || is_common)
            {
                let sys_prior = fact.exact_freq.or(fact.sys_freq).unwrap_or(0);
                let common_bonus = match common_order {
                    Some(r) if r < 100 => 300,
                    Some(_) => 100,
                    None => 0,
                };
                let user_bonus = if is_user
                    && (c.dict_layer == Some(0) || fact.user_active)
                    && eff_user_freq > 0
                {
                    let decay_centi = if fact.user_decay_score > 0 {
                        u64::from(fact.user_decay_score)
                    } else {
                        u64::from(eff_user_freq).saturating_mul(100)
                    };
                    let ln_q20 = ln_q20_from_centi(100u64.saturating_add(decay_centi));
                    ((i128::from(ln_q20) * 150 + i128::from(Q_ONE) / 2) / i128::from(Q_ONE))
                        .clamp(0, i128::from(u32::MAX)) as u32
                } else {
                    0
                };
                (
                    0u8,
                    sys_prior
                        .saturating_add(common_bonus)
                        .saturating_add(user_bonus),
                )
            } else {
                let tier = if user_boosted {
                    0
                } else if c.is_exact_spelling_single {
                    3
                } else if is_common
                    || (ctx_lift >= 2 && matches!(match_level, Match::Exact | Match::Shape))
                {
                    1
                } else if is_user && match_level == Match::Exact {
                    2
                } else {
                    3
                };
                let uf = if user_boosted {
                    if fact.user_decay_score > 0 {
                        fact.user_decay_score
                    } else {
                        eff_user_freq.saturating_mul(100)
                    }
                } else {
                    0
                };
                (tier, uf)
            };
            (
                is_user,
                is_common,
                user_tier,
                user_freq,
                common_order,
                freq,
                c.segment_count.max(1),
                user_boosted,
            )
        };

        let is_trailing_initial_trunc = !shape.splits_clean
            && shape.norm.len() >= 4
            && char_count + 1 == shape.syllable_count
            && c.pinyin
                .as_deref()
                .is_some_and(|p| p == &shape.norm[..shape.norm.len() - 1])
            && (c.is_exact_deletion || fact.exact_freq.is_some());

        let final_segment_count = if c.is_loose_combo && match_level == Match::Composed {
            char_count.clamp(2, u8::MAX as usize) as u8
        } else {
            segment_count
        };

        if is_user {
            c.reasons |= reason::USER_WORD;
        }
        if is_common {
            c.reasons |= reason::COMMON_WORD;
        }
        if has_rare {
            c.reasons |= reason::RARE_CHAR;
        }
        if ctx_lift > 0 {
            c.reasons |= reason::CONTEXT_BOOST;
        }
        if explicit_rank == ranking::explicit::PINNED {
            c.reasons |= reason::PINNED;
        }
        if demoted {
            c.reasons |= reason::DEMOTED;
        }

        c.attest = Some(ranking::Attestation {
            match_level,
            extent_rank,
            segment_count: final_segment_count,
            char_count,
            freq,
            user_tier,
            user_freq,
            common_order,
            is_user,
            user_boosted,
            is_common,
            has_rare,
            context_lift: ctx_lift,
            explicit_rank,
            demoted,
            is_variant: matches!(c.source, Source::Correction | Source::Fuzzy),
            is_variant_prefix: c.is_variant_prefix,
            is_completion: c.source == Source::Completion,
            is_trailing_initial_trunc,
            is_phrase_group: c.is_phrase_group && !has_sentence,
            is_prefix_word,
            is_prefix_char,
            is_sentence,
            is_secondary_sentence: c.is_secondary_sentence,
            has_exact_word,
            has_clean_sentence: effective_clean_sent,
            has_credible_shape: false,
            is_polyphone: (c.reasons & reason::POLYPHONE) != 0,
            is_exact_spelling_single: c.is_exact_spelling_single,
            is_two_letter_typo: c.is_two_letter_typo,
        });
    }

    let is_repeated_tail_key = !has_credible_shape
        && !shape.splits_clean
        && shape.norm.len() >= 5
        && shape.syllable_count >= 3
        && {
            let b = shape.norm.as_bytes();
            b[b.len() - 1] == b[b.len() - 2]
        };
    if has_credible_shape {
        for c in candidates.iter_mut() {
            if let Some(a) = c.attest.as_mut() {
                a.has_credible_shape = true;
            }
        }
    } else if is_repeated_tail_key {
        for c in candidates.iter_mut() {
            if c.is_exact_deletion
                && let Some(a) = c.attest.as_mut()
                && a.char_count >= 2
            {
                a.is_trailing_initial_trunc = false;
            }
        }
    }
}

pub fn rank_v2_order(cfg: &DecodeConfig, candidates: &[Candidate]) -> Vec<usize> {
    let credible_exact_freq = cfg.credible_exact_freq;
    let exact_has_credible = candidates.iter().any(|c| {
        c.source == Source::Dictionary
            && c.attest.as_ref().is_some_and(|a| {
                a.match_level == Match::Exact
                    && a.credible_with(credible_exact_freq)
                    && a.char_count > 0
            })
    });
    let sort_mode = cfg.sort_mode.min(2);
    let has_clusters = candidates.iter().any(|c| c.cluster.is_some());
    ranking::cluster_sort_order(candidates.len(), has_clusters, |i| {
        let c = &candidates[i];
        let rk = if c.score_trace.scored {
            c.score_trace.to_rank_key()
        } else {
            let a = c.attest.unwrap_or_default();
            let pref = ranking::pref_rank(sort_mode, a.char_count, c.source == Source::English);
            a.rank_key_with(pref, c.form, exact_has_credible, credible_exact_freq)
        };
        (c.text.as_str(), c.cluster_key(), c.form, rk)
    })
}

pub fn apply_first_page_protections(
    candidates: &mut Vec<Candidate>,
    page_size: usize,
    exact_has_credible: bool,
) {
    if candidates.len() <= 1 || page_size == 0 {
        return;
    }
    let is_completion_like = |c: &Candidate| -> bool {
        c.source == Source::Completion
            || (!exact_has_credible
                && c.source == Source::Dictionary
                && (c.reasons & reason::PREFIX_EXT != 0)
                && c.attest.is_some_and(|a| a.match_level == Match::Extension))
    };
    let is_polyphone = |c: &Candidate| (c.reasons & reason::POLYPHONE) != 0;
    let has_cn_anchor = candidates
        .iter()
        .any(|c| !is_polyphone(c) && c.text.chars().any(is_hanzi));
    let poly_blocked = exact_has_credible || has_cn_anchor;

    if is_completion_like(&candidates[0])
        && let Some(pos) = candidates.iter().enumerate().skip(1).find_map(|(i, c)| {
            let not_demoted = !c.attest.is_some_and(|a| a.demoted);
            let not_foreign = !c.attest.is_some_and(|a| a.match_level == Match::Foreign);
            let multi_hanzi = c.text.chars().filter(|ch| is_hanzi(*ch)).count() >= 2;
            (!is_completion_like(c)
                && !c.is_variant_prefix
                && !(poly_blocked && is_polyphone(c))
                && c.source != Source::English
                && not_demoted
                && not_foreign
                && multi_hanzi)
                .then_some(i)
        })
    {
        let promoted = candidates.remove(pos);
        candidates.insert(0, promoted);
    }

    let mut head: Vec<Candidate> = Vec::with_capacity(page_size.min(candidates.len()));
    let mut poly_deferred: Vec<Candidate> = Vec::new();
    let mut sec_sent_deferred: Vec<Candidate> = Vec::new();
    let mut comp_deferred: Vec<Candidate> = Vec::new();
    let mut variant_deferred: Vec<Candidate> = Vec::new();
    let mut tail: Vec<Candidate> = Vec::new();
    let mut page1_comp = 0usize;
    let mut page1_sent = 0usize;
    let mut hit_demoted = false;
    for c in candidates.drain(..) {
        if poly_blocked && is_polyphone(&c) {
            poly_deferred.push(c);
            continue;
        }
        if !exact_has_credible && c.source == Source::Sentence && c.is_secondary_sentence {
            sec_sent_deferred.push(c);
            continue;
        }
        if head.len() < page_size && !hit_demoted {
            if c.attest.is_some_and(|a| a.demoted) {
                hit_demoted = true;
                tail.push(c);
            } else if c.source == Source::Sentence {
                if page1_sent < GEN_SENTENCE_LIMIT {
                    page1_sent += 1;
                    head.push(c);
                } else {
                    sec_sent_deferred.push(c);
                }
            } else if is_completion_like(&c) {
                if page1_comp < 1 {
                    page1_comp += 1;
                    head.push(c);
                } else {
                    comp_deferred.push(c);
                }
            } else if exact_has_credible
                && !comp_deferred.is_empty()
                && (matches!(c.source, Source::Correction | Source::Fuzzy)
                    || (c.source == Source::English && !c.explicit_promoted))
            {
                variant_deferred.push(c);
            } else {
                head.push(c);
            }
        } else {
            tail.push(c);
        }
    }
    candidates.extend(head);
    candidates.extend(comp_deferred);
    candidates.extend(variant_deferred);
    candidates.extend(tail);
    if !sec_sent_deferred.is_empty() {
        let at = candidates.len().min(page_size);
        candidates.splice(at..at, sec_sent_deferred);
    }
    if candidates.len() >= 2
        && page_size >= 3
        && let Some(pos) = candidates.iter().position(|c| c.is_two_letter_typo)
    {
        let desired = if candidates[pos].attest.is_some_and(|a| a.context_lift >= 2) {
            1
        } else {
            2
        }
        .min(page_size.saturating_sub(1))
        .min(candidates.len().saturating_sub(1));
        if pos > desired {
            let typo_cand = candidates.remove(pos);
            candidates.insert(desired, typo_cand);
        }
    }
    if !poly_deferred.is_empty() {
        let at = if candidates.len() >= page_size {
            page_size
        } else {
            candidates.len()
        };
        candidates.splice(at..at, poly_deferred);
    }
}

pub fn reposition_promoted_english(candidates: &mut Vec<Candidate>) {
    if candidates.len() <= 1 {
        return;
    }
    let mut english: Vec<Candidate> = Vec::new();
    let mut i = 0;
    while i < candidates.len() {
        if candidates[i].source == Source::English && candidates[i].explicit_promoted {
            english.push(candidates.remove(i));
        } else {
            i += 1;
        }
    }
    if english.is_empty() {
        return;
    }
    let base = candidates.len().min(2);
    for (k, c) in english.into_iter().enumerate() {
        let at = (base + k).min(candidates.len());
        candidates.insert(at, c);
    }
}

/// 把拼音读音对应的符号插到首屏固定位（第 5 位起）。返回是否命中符号表。
pub fn insert_symbol_hints(candidates: &mut Vec<Candidate>, active_pinyin: &str) -> bool {
    let hints = symbol::hints_for_pinyin(active_pinyin);
    if hints.is_empty() {
        return false;
    }
    for sym in hints.iter().take(1) {
        if candidates.iter().any(|c| c.text == *sym) {
            continue;
        }
        let at = SYMBOL_HINT_SLOT.min(candidates.len());
        candidates.insert(at, Candidate::new((*sym).to_string(), Source::Symbol));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockLexicon, MockMemory};
    use alloc::vec;

    fn pipeline_fixture() -> (MockLexicon, MockMemory) {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        lex.add_sys("ni", "你", 3900);
        lex.add_sys("ni", "泥", 800);
        lex.add_sys("hao", "好", 3800);
        lex.add_sys("a", "啊", 3500);
        lex.add_sys("a", "阿", 1200);
        lex.add_sys("nihao", "你好", 3700);
        lex.add_sys("nihao", "拟好", 900);
        lex.add_sys("nihaoma", "你好吗", 2500);
        lex.add_sys("wo", "我", 4000);
        lex.add_sys("shi", "是", 3900);
        lex.add_sys("woshi", "我是", 3500);
        lex.add_sys("dian", "点", 3600);
        lex.add_sys("dian", "电", 3500);
        lex.add_sys("zhong", "中", 3700);
        lex.add_sys("guo", "国", 3700);
        lex.add_sys("zhongguo", "中国", 3900);
        lex.add_sys("xiexie", "谢谢", 3600);
        lex.add_sys("zang", "脏", 2600);
        lex.add_sys("zhang", "张", 3200);
        lex.add_sys("shijian", "时间", 3800);
        lex.add_sys("riqi", "日期", 3100);
        lex.add_sys("xie", "写", 3100);
        lex.add_sys("zuo", "做", 3400);
        lex.add_sys("zuo", "作", 3100);
        lex.add_sys("zhongguo", "忠国", 1200);
        lex.add_sys("pingmu", "屏幕", 2800);
        lex.add_sys("jianpan", "键盘", 2700);

        lex.add_common("nihao", "你好", 5);
        lex.add_common("zhongguo", "中国", 3);
        lex.add_common("xiexie", "谢谢", 10);
        lex.add_common("shijian", "时间", 14);
        lex.add_common("a", "啊", 25);
        lex.add_common("wo", "我", 1);
        lex.add_common("shi", "是", 4);
        lex.add_common("ni", "你", 6);
        lex.add_common("hao", "好", 7);

        lex.add_trad("zhongguo", "中國", 3500);
        lex.add_english("hello", 10);
        lex.add_english("help", 20);
        lex.add_english("eric", 500);
        lex.add_polyphone("zuo", "凿", "zao", 1500);
        lex.add_bigram("电脑", "屏幕", 400);

        (lex, MockMemory::new())
    }

    fn run_full(
        lex: &MockLexicon,
        mem: &MockMemory,
        raw: &str,
        cfg: &DecodeConfig,
    ) -> PipelineOutput {
        let lower = raw.to_lowercase();
        let req = DecodeRequest {
            raw_input: raw,
            active_pinyin: &lower,
            now_secs: 1_733_414_400,
            datetime_unix_secs: Some(1_733_414_400),
            ascii_mode: false,
            traditional_mode: false,
            secure_mode: false,
            prev_word: None,
            neural_ctx: None,
            compose_syls: None,
            compose_char_first: false,
            compose_chars_empty: true,
            capture_shadow: true,
            cfg,
        };
        decode_pinyin_full(lex, mem, &req)
    }

    #[test]
    fn cap_state_and_camel_helpers() {
        assert_eq!(detect_cap_state("hello"), CapState::Lower);
        assert_eq!(detect_cap_state("Hello"), CapState::Capitalize);
        assert_eq!(detect_cap_state("HEllo"), CapState::Upper);
        assert_eq!(detect_cap_state("AI"), CapState::Upper);

        assert_eq!(apply_cap("hello", CapState::Lower), "hello");
        assert_eq!(apply_cap("hello", CapState::Capitalize), "Hello");
        assert_eq!(apply_cap("hello", CapState::Upper), "HELLO");
        // 已含大写字母的专名原样保留
        assert_eq!(apply_cap("iPhone", CapState::Upper), "iPhone");

        assert_eq!(split_cn_en_camel("woshiEric"), Some(("woshi", "Eric")));
        assert_eq!(split_cn_en_camel("Hello"), None);
        assert_eq!(split_cn_en_camel("aBC"), None);
    }

    #[test]
    fn decode_full_pin_scoped_pin_and_demote() {
        let (lex, mut mem) = pipeline_fixture();
        let cfg = DecodeConfig::default();

        // 默认排序：你好在拟好之前
        let base = run_full(&lex, &mem, "nihao", &cfg);
        assert_eq!(base.candidates[0].text, "你好");

        // 编码级置顶「拟好」后，nihao 下首位变为「拟好」
        mem.scoped_pins
            .insert(("nihao".to_string(), "拟好".to_string()));
        let pinned = run_full(&lex, &mem, "nihao", &cfg);
        assert_eq!(pinned.candidates[0].text, "拟好");
        assert_ne!(pinned.candidates[0].reasons & reason::PINNED, 0);

        // 降权「你好」后应被压到末尾
        mem.scoped_pins.clear();
        mem.demotes.insert("你好".to_string());
        let demoted = run_full(&lex, &mem, "nihao", &cfg);
        assert_ne!(demoted.candidates[0].text, "你好");
        assert!(
            demoted
                .candidates
                .iter()
                .any(|c| c.text == "你好" && (c.reasons & reason::DEMOTED) != 0)
        );
    }

    #[test]
    fn decode_full_user_phrase_datetime_and_symbol_hints() {
        let (lex, mut mem) = pipeline_fixture();
        let cfg = DecodeConfig::default();

        // 用户自定义短语享有 T0 优先级
        mem.add_phrase("mycode", "泰深输入法", true);
        let phr = run_full(&lex, &mem, "mycode", &cfg);
        assert_eq!(phr.candidates[0].text, "泰深输入法");
        assert_eq!(phr.candidates[0].source, Source::Phrase);

        // 日期/时间简码（显式时间戳 2024-12-06 00:00:00 UTC+8）
        let rq = run_full(&lex, &mem, "rq", &cfg);
        assert_eq!(rq.candidates[0].source, Source::Datetime);
        assert_eq!(rq.candidates[0].text, "2024-12-06");

        // 无时间戳时不注入墙钟日期候选（N9）
        let no_ts_req = DecodeRequest {
            raw_input: "rq",
            active_pinyin: "rq",
            now_secs: 0,
            datetime_unix_secs: None,
            ascii_mode: false,
            traditional_mode: false,
            secure_mode: false,
            prev_word: None,
            neural_ctx: None,
            compose_syls: None,
            compose_char_first: false,
            compose_chars_empty: true,
            capture_shadow: false,
            cfg: &cfg,
        };
        let no_ts = decode_pinyin_full(&lex, &mem, &no_ts_req);
        assert!(
            no_ts
                .candidates
                .iter()
                .all(|c| c.source != Source::Datetime)
        );

        // 拼音直出符号：dian 插入「·」且清空 shadow_snapshot
        let dian = run_full(&lex, &mem, "dian", &cfg);
        assert!(
            dian.candidates
                .iter()
                .any(|c| c.source == Source::Symbol && c.text == "·")
        );
        assert!(dian.shadow_snapshot.is_none());
    }

    #[test]
    fn decode_full_camel_english_emoji_and_traditional() {
        let (lex, mem) = pipeline_fixture();
        let cfg = DecodeConfig {
            emoji_enabled: true,
            ..Default::default()
        };

        // 驼峰中英混输：woshiEric → 我是Eric
        let camel = run_full(&lex, &mem, "woshiEric", &cfg);
        assert_eq!(camel.candidates[0].text, "我是Eric");

        // 开启 Emoji 开关后，本体词后挂接 Emoji 变体并受 cluster_slot_limit 约束
        let emoji_out = run_full(&lex, &mem, "xiexie", &cfg);
        assert!(
            emoji_out
                .candidates
                .iter()
                .any(|c| c.source == Source::Emoji && c.cluster.as_deref() == Some("谢谢")),
            "xiexie 开启 emoji 后应挂接「谢谢」簇变体"
        );

        // 繁体模式下「中国」与原生「中國」转繁去重，保留唯一一条
        let trad_req = DecodeRequest {
            raw_input: "zhongguo",
            active_pinyin: "zhongguo",
            now_secs: 1_733_414_400,
            datetime_unix_secs: None,
            ascii_mode: false,
            traditional_mode: true,
            secure_mode: false,
            prev_word: None,
            neural_ctx: None,
            compose_syls: None,
            compose_char_first: false,
            compose_chars_empty: true,
            capture_shadow: false,
            cfg: &cfg,
        };
        let trad_out = decode_pinyin_full(&lex, &mem, &trad_req);
        let zg_count = trad_out
            .candidates
            .iter()
            .filter(|c| c.text == "中国" || c.text == "中國")
            .count();
        assert_eq!(zg_count, 1, "繁体模式应合并简繁同形词");
    }

    #[test]
    fn decode_full_in_compose_filters_non_hanzi_and_respects_char_first() {
        let (lex, mem) = pipeline_fixture();
        // 即使关跨句上下文，组词段内 bigram 仍生效
        let cfg = DecodeConfig {
            context_enabled: false,
            emoji_enabled: true,
            ..Default::default()
        };

        let rem_syls = vec!["ni".to_string(), "hao".to_string()];
        let req = DecodeRequest {
            raw_input: "nihao",
            active_pinyin: "nihao",
            now_secs: 1_733_414_400,
            datetime_unix_secs: Some(1_733_414_400),
            ascii_mode: false,
            traditional_mode: false,
            secure_mode: false,
            prev_word: Some("电脑"),
            neural_ctx: None,
            compose_syls: Some(&rem_syls),
            compose_char_first: true,
            compose_chars_empty: true,
            capture_shadow: false,
            cfg: &cfg,
        };
        let out = decode_pinyin_full(&lex, &mem, &req);
        assert!(!out.candidates.is_empty());
        // 组词态严禁出现英文/Emoji/日期/短语，且汉字数 1..=2
        for c in &out.candidates {
            assert!(!matches!(
                c.source,
                Source::English | Source::Emoji | Source::Datetime | Source::Phrase
            ));
            let hc = c.text.chars().filter(|ch| is_hanzi(*ch)).count();
            assert!((1..=2).contains(&hc), "组词候选字数越界: {}", c.text);
        }
        // compose_char_first && compose_chars_empty 时首位保底单字
        assert_eq!(out.candidates[0].text.chars().count(), 1);
    }

    #[test]
    fn decode_full_fuzzy_and_polyphone_deferral() {
        let (lex, mem) = pipeline_fixture();
        let mut cfg = DecodeConfig {
            fuzzy_flags: fuzzy::FUZZY_Z_ZH,
            ..Default::default()
        };

        // 模糊音 zang → zhang(张)
        let fz = run_full(&lex, &mem, "zang", &cfg);
        assert!(fz.candidates.iter().any(|c| c.text == "张"));

        // 多音字误读通道（zuo → 凿）在首屏存在精确中文锚点时应压至第 2 页
        cfg.page_size = 2;
        let poly = run_full(&lex, &mem, "zuo", &cfg);
        let poly_pos = poly.candidates.iter().position(|c| c.text == "凿");
        assert!(
            poly_pos.is_some_and(|p| p >= cfg.page_size),
            "多音字误读候选应压至第 2 页起，实际位置={poly_pos:?}"
        );
    }

    #[test]
    fn first_page_protections_reposition_and_symbol_hints() {
        let mut cands = vec![
            Candidate::with_reason("你好吗".to_string(), Source::Completion, reason::COMPLETION),
            Candidate::with_reason("你好".to_string(), Source::Dictionary, reason::EXACT_PINYIN),
            Candidate::with_reason("你好呀".to_string(), Source::Completion, reason::COMPLETION),
        ];
        apply_first_page_protections(&mut cands, 5, false);
        assert_eq!(cands[0].text, "你好", "补全不得独占首位");

        let mut eng_mix = vec![
            {
                let mut e = Candidate::new("hello".to_string(), Source::English);
                e.explicit_promoted = true;
                e
            },
            Candidate::new("你好".to_string(), Source::Dictionary),
            Candidate::new("中国".to_string(), Source::Dictionary),
        ];
        reposition_promoted_english(&mut eng_mix);
        assert_eq!(eng_mix[0].text, "你好");
        assert_eq!(eng_mix[1].text, "中国");
        assert_eq!(eng_mix[2].text, "hello");

        assert!(insert_symbol_hints(&mut eng_mix, "dian"));
        assert!(eng_mix.iter().any(|c| c.source == Source::Symbol));
        assert!(!insert_symbol_hints(&mut eng_mix, "not_a_symbol_key"));
    }

    #[test]
    fn split_compose_and_lenient_syllables() {
        let (lex, mem) = pipeline_fixture();
        let syls = split_compose_syllables_for(&lex, &mem, 0, "nihaoa").unwrap();
        assert_eq!(syls, vec!["ni", "hao", "a"]);
        assert_eq!(split_syllables_lenient_str("zg"), vec!["z", "g"]);
        assert_eq!(split_syllables_lenient_str("xi'an"), vec!["xi", "an"]);
    }
}
