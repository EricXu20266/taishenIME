//! `#![no_std] + alloc` 候选召回、整句注入、v2 归约排序与首屏保护管线。
//!
//! 约束：
//! - 严格零 `std`、零 `unsafe`、零 `HashMap`/`HashSet`、零 `f32`/`f64`、零墙钟；
//! - 与生产 `Engine::query_pinyin_core` / `apply_sentence_candidates` / `inject_sentence_entries`
//!   / `append_prefix_compose_candidates` / `reduce_candidates` / `rank_and_truncate`
//!   / `apply_first_page_protections` / `reposition_promoted_english` / `insert_symbol_hints`
//!   逐阶段语义对齐；
//! - 所有只读词库/LM/神经重排查询经 `&dyn LexiconSnapshot`，所有用户记忆查询经 `&dyn MemoryView`。

pub(crate) mod channel;
pub(crate) mod filter;
pub(crate) mod recall_post;
pub(crate) mod recall_stages;
pub(crate) mod record;
pub(crate) mod score;

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use dict::LexiconSnapshot;
use protocol::{CandidateKind, EditState, ModeBits};

use crate::memory::{DecodeOptions, MemoryView};
use crate::pinyin::{
    complete_syllable_counts, is_hanzi, normalize_v, parse_delimited, split_first_syllable,
    split_variants_with_boundaries, syllable_split_variants,
};
use crate::ranking::{CREDIBLE_EXACT_FREQ, Form, InputShape, Source};
use crate::recall::{self, Q_ONE};
use crate::sentence::{self, SentenceTuning, SentenceWordSpan};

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
        }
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
    #[allow(dead_code)]
    pub capture_shadow: bool,
    pub cfg: &'a DecodeConfig,
}

/// 统一拼音管线完整输出（供 `Engine` 与 `core::step` 共用）。
#[derive(Debug, Clone)]
#[allow(dead_code)]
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
    let _ = cap_state;
    let model = decode(&channel::FullPinyinChannel, dict, memory, &req);
    model
        .candidates
        .into_iter()
        .map(|c| PipelineCandidate {
            text: c.text,
            raw_word: c.raw_word,
            comment: c.comment,
            kind: c.kind,
            source: c.source,
            tier: c.tier,
            match_level: c.match_level,
            form: c.form,
            score: c.score,
            learnable: c.learnable,
            consumed_syllables: c.consumed_syllables,
            reasons: c.reasons,
            score_trace: c.score_trace,
        })
        .collect()
}

/// S3-1 B5 双拼信道统一管线入口（经 `ShuangpinChannel` 复用到 `pipeline::decode`）。
pub(crate) fn decode_shuangpin_via_channel(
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
    let now_secs = (state.last_ts_ms / 1000) as i64;
    let ascii_mode = state.mode.contains(ModeBits::ASCII);
    let traditional_mode = state.mode.contains(ModeBits::TRADITIONAL);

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

    let req = DecodeRequest {
        raw_input: &raw_input,
        active_pinyin: &code,
        now_secs,
        datetime_unix_secs: None,
        ascii_mode,
        traditional_mode,
        secure_mode: false,
        prev_word,
        neural_ctx,
        compose_syls: None,
        compose_char_first: false,
        compose_chars_empty: true,
        capture_shadow: false,
        cfg,
    };
    let model = decode(
        &channel::ShuangpinChannel { scheme_idx },
        dict,
        memory,
        &req,
    );
    model
        .candidates
        .into_iter()
        .map(|c| PipelineCandidate {
            text: c.text,
            raw_word: c.raw_word,
            comment: c.comment,
            kind: c.kind,
            source: c.source,
            tier: c.tier,
            match_level: c.match_level,
            form: c.form,
            score: c.score,
            learnable: c.learnable,
            consumed_syllables: c.consumed_syllables,
            reasons: c.reasons,
            score_trace: c.score_trace,
        })
        .collect()
}

/// S3-1 统一四段管线入口：`Channel -> Recall -> Score -> Filter + Present`。
pub(crate) fn decode(
    channel: &dyn channel::ChannelModel,
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    req: &DecodeRequest<'_>,
) -> filter::PresentationModel {
    if req.active_pinyin.is_empty() || req.secure_mode {
        return filter::PresentationModel::default();
    }
    let cfg = req.cfg;
    let in_compose = req.compose_syls.is_some();
    let prev_word = if (cfg.context_enabled || in_compose) && !req.ascii_mode {
        req.prev_word
    } else {
        None
    };
    let neural_ctx = if (cfg.context_enabled || in_compose) && !req.ascii_mode {
        req.neural_ctx
    } else {
        None
    };

    // 1. Channel
    let space = channel.expand(&channel::ChannelInput {
        raw_input: req.raw_input,
        active_code: req.active_pinyin,
        compose_syls: req.compose_syls,
        compose_char_first: req.compose_char_first,
        compose_chars_empty: req.compose_chars_empty,
        fuzzy_flags: cfg.fuzzy_flags,
        correction_enabled: cfg.correction_enabled,
    });

    // 2. Recall
    let recall_cfg = recall_stages::RecallConfig::from_decode_config(cfg);
    let recall_ctx = recall_stages::RecallCtx {
        dict,
        memory,
        now_secs: req.now_secs,
        datetime_unix_secs: req.datetime_unix_secs,
        ascii_mode: req.ascii_mode,
        traditional_mode: req.traditional_mode,
        in_compose,
        compose_syls: req.compose_syls,
        compose_char_first: req.compose_char_first,
        compose_chars_empty: req.compose_chars_empty,
        prev_word,
        neural_ctx,
    };
    let (mut records, signals) =
        recall_stages::recall_candidates(&recall_ctx, &recall_cfg, channel, &space).into_parts();

    // 3. Score
    let shape = InputShape::build(&space.shape_key);
    let score_cfg = score::ScoreConfig::from_decode_config(cfg);
    let score_ctx = score::ScoreCtx {
        dict,
        memory,
        now_secs: req.now_secs,
        traditional_mode: req.traditional_mode,
        shape: &shape,
        prev_word,
    };
    let batch = score::score_candidates_with_reasons(&score_ctx, &score_cfg, &records);
    for ((rec, trace), extra_r) in records
        .iter_mut()
        .zip(batch.traces)
        .zip(batch.extra_reasons)
    {
        rec.score_trace = trace;
        rec.evidence.reasons |= extra_r;
    }

    // 4. Filter + Present
    let filter_mode = if in_compose {
        filter::FilterMode::Compose {
            char_first: req.compose_char_first,
            chars_empty: req.compose_chars_empty,
        }
    } else {
        filter::FilterMode::Standard {
            exact_has_credible: signals.exact_has_credible,
            reposition_english: signals.has_credible_chinese
                || signals.reposition_english_after_cn
                || signals.cn_has_common,
            allow_symbol_hints: space.allow_symbol_hints,
        }
    };
    let filter_ctx = filter::FilterCtx {
        page_size: cfg.page_size,
        max_pages: cfg.max_pages,
        cluster_slot_limit: cfg.cluster_slot_limit,
        truncate_to_cap: !in_compose,
        mode: filter_mode,
        cap_state: space.cap_state,
        traditional_mode: req.traditional_mode,
        ascii_mode: req.ascii_mode,
        active_pinyin: &space.active_code,
    };
    filter::filter_and_present(&filter_ctx, records)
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
    fn split_compose_and_lenient_syllables() {
        let (lex, mem) = pipeline_fixture();
        let syls = split_compose_syllables_for(&lex, &mem, 0, "nihaoa").unwrap();
        assert_eq!(syls, vec!["ni", "hao", "a"]);
        assert_eq!(split_syllables_lenient_str("zg"), vec!["z", "g"]);
        assert_eq!(split_syllables_lenient_str("xi'an"), vec!["xi", "an"]);
    }
}
