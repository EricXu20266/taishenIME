//! `#![no_std] + alloc` 零浮点 Q20 定点整句解码器（Viterbi + 双轨束搜索 + TSLM + 神经重排）。
//!
//! 约束：
//! - 零 `std`、零 `unsafe`、零 `HashMap`/`HashSet`、零 `f32`/`f64`、零墙钟；
//! - 全路径使用 Q20 定点自然对数（`1.0 = 1 << 20`，误差 `< 1e-5` nats），排序键通过
//!   `protocol::LogProb`（`1/1024 nat`）与 `RankKey` 全序裁决（N5）；
//! - 神经重排直接消费 `LexiconSnapshot::score_neural_candidates` 返回的 `protocol::LogProb`。

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::{Ordering, Reverse};

use dict::{LexiconSnapshot, LmContextKey, LmEdgeQ20, LmWordKey};
use protocol::LogProb;

use crate::memory::MemoryView;
use crate::pinyin;
use crate::recall::{self, Q_ONE, exp_decay_bonus_q20, scale_ratio_i64, sys_uni_q20};

pub const MIN_SYLLABLES: usize = 3;
const MAX_SYLLABLES: usize = 30;
const MAX_INPUT_CHARS: usize = 90;
const SPAN_TAKE_DEFAULT: usize = 8;
const BEAM_WIDTH_DEFAULT: usize = 12;
const MAX_SEGMENTATIONS: usize = 8;
const NEAR_TAKE: usize = 3;
const ABBREV_MAX_LEN: usize = 8;
const ABBREV_PURE_INITIALS_MAX_LEN: usize = 8;
const MAX_EDGE_CHARS: usize = 12;
const ABBREV_QUERY_BUDGET_DEFAULT: usize = 256;
const EXACT_NODE_BUDGET: usize = 20_000;
pub const DEFAULT_MAX_TRIE_NODES: usize = 128;

const CONFLICT_CLUSTER_COUNT: usize = 5;
const CONFLICT_RESERVE_SLOTS: usize = 2;
const CONFLICT_CLUSTER_CAP: usize = 6;
const CONFLICT_VARIANT_CAP: usize = 4;

const UNREACHABLE_Q20: i64 = i64::MIN / 4;

// ─── Q20 定点得分常数（与 `engine/src/sentence.rs` & `tuning::Tuning::default` 精确对齐） ───
pub const EDIT_COST_Q20: i64 = 8 * Q_ONE;
pub const ABBREV_PENALTY_Q20: i64 = 4 * Q_ONE;
pub const LOW_FREQ_CUTOFF: u32 = 260;
pub const LOW_FREQ_PENALTY_Q20: i64 = Q_ONE;
pub const BIGRAM_MIN_COUNT: u32 = 2;
pub const TWO_CHAR_STRONG_SCORE_Q20: i64 = -16_357_786; // -15.6
pub const TWO_CHAR_MARGIN_SCORE_Q20: i64 = -18_454_938; // -17.6
const TWO_CHAR_STRONG_MARGIN_Q20: i64 = 2 * Q_ONE; // 2.0
// Why: 与 `crates/schema/ranking_weights.toml` 真源手工同步（core 为 no_std 不能引用 protocol）。
// 2026-12-11 A4a：1200 → 800。
pub const NEURAL_LM_WEIGHT_MILLI: i64 = 800; // 0.8
pub const NEURAL_RERANK_TOP_N: usize = 16;
pub const NEURAL_BEAM_WIDTH: usize = 12;
// Q2b：单字候选神经重排开关（0 = 关闭，`ranking_weights.toml` 同名字段为准）。
pub const NEURAL_SHORT_RERANK_TOP_K: usize = 0;

const BACKOFF_MIN_Q20: i64 = -4 * Q_ONE; // -4.0
const OOV_PREV_BACKOFF_Q20: i64 = -838_861; // -0.8
const BOS_MISS_BACKOFF_Q20: i64 = -367_002; // -0.35
const NO_LM_MISS_BACKOFF_Q20: i64 = -524_288; // -0.5
const USER_BONUS_Q20: i64 = 1_572_864; // 1.5
const COMMON_RANK_BONUS_Q20: i64 = 471_859; // 0.45
const COMMON_MULTI_BASE_Q20: i64 = 1_258_291; // 1.2
const COMMON_MULTI_BONUS_Q20: i64 = 1_572_864; // 1.5
const CONFLICT_SCORE_MARGIN_Q20: i64 = 6_815_744; // 6.5
const POLYPHONE_EDGE_PENALTY_Q20: i64 = 5 * Q_ONE; // 5.0
const POLYPHONE_CONFLICT_PENALTY_Q20: i64 = 6_081_741; // 5.8
const PURE_INIT_SINGLE_PENALTY_Q20: i64 = 3 * Q_ONE; // 3.0
const PURE_INIT_MULTI_PENALTY_Q20: i64 = 1_572_864; // 1.5
const PURE_INIT_CHAR_DROP_SINGLE_Q20: i64 = 4_718_592; // 4.5
const PURE_INIT_CHAR_DROP_MULTI_Q20: i64 = 3 * Q_ONE; // 3.0
const SYNTH_TWO_CHAR_ADD_NATS_Q20: i64 = 2_897_323; // 1.2 * ln(10)
const SYNTH_TWO_CHAR_MAX_NATS_Q20: i64 = -9_174_855; // -3.8 * ln(10)

/// `1.2 * (ln(1 + c) - ln(2))` 的 Q20 查表（`c = 0..=16`）。
const BIGRAM_BONUS_Q20: [i64; 17] = [
    0, 0, 510_193, 872_181, 1_152_961, 1_382_374, 1_576_341, 1_744_362, 1_892_567, 2_025_142,
    2_145_070, 2_254_555, 2_355_272, 2_448_522, 2_535_335, 2_616_543, 2_692_826,
];

const CJK_BASE: u32 = 0x4E00;
const CJK_END: u32 = 0x9FFF;

/// 神经 LM 上文汉字数硬上限（保证 `1 + ctx + 30 <= max_seq_len(64)`，永不触发左截断回退）。
pub const MAX_NEURAL_CONTEXT_CHARS: usize = 32;
/// 生产默认神经 LM 上文长度（`0` = 关闭上下文）。
pub const DEFAULT_NEURAL_CONTEXT_CHARS: usize = 16;

/// 提取已上屏前文的尾部连续汉字（唯一实现，`runtime::neural_lm::sanitize_context` 转发至此；
/// 默认长度 [`DEFAULT_NEURAL_CONTEXT_CHARS`]）。
pub fn sanitize_neural_context(prev: Option<&str>) -> String {
    sanitize_neural_context_len(prev, DEFAULT_NEURAL_CONTEXT_CHARS)
}

/// 提取已上屏前文的尾部连续汉字并按 `max_chars` 截断；`max_chars` 钳到硬上限
/// [`MAX_NEURAL_CONTEXT_CHARS`]，`0` 返回空串（关闭上下文）。句末标点或英文结尾返回空串。
pub fn sanitize_neural_context_len(prev: Option<&str>, max_chars: usize) -> String {
    let cap = max_chars.min(MAX_NEURAL_CONTEXT_CHARS);
    if cap == 0 {
        return String::new();
    }
    let Some(s) = prev else {
        return String::new();
    };
    let mut rev_cjk: Vec<char> = Vec::with_capacity(cap);
    for ch in s.chars().rev() {
        let code = ch as u32;
        if (CJK_BASE..=CJK_END).contains(&code) {
            rev_cjk.push(ch);
            if rev_cjk.len() >= cap {
                break;
            }
        } else {
            break;
        }
    }
    rev_cjk.reverse();
    rev_cjk.into_iter().collect()
}

/// 整句解码可调参数（全整数 Q20 / 毫分，与 `Tuning::default()` 严格一致）。
#[derive(Debug, Clone, Copy)]
pub struct SentenceTuning {
    pub abbrev_penalty_q20: i64,
    pub edit_cost_q20: i64,
    pub low_freq_cutoff: u32,
    pub low_freq_penalty_q20: i64,
    pub bigram_min_count: u32,
    pub two_char_strong_score_q20: i64,
    pub two_char_margin_score_q20: i64,
    pub neural_lm_weight_milli: i64,
    pub neural_rerank_top_n: usize,
    pub neural_beam_width: usize,
    pub neural_context_chars: usize,
    /// Q2b：单字候选神经重排开关（`0` = 关闭）。
    pub neural_short_rerank_top_k: usize,
}

impl Default for SentenceTuning {
    fn default() -> Self {
        Self {
            abbrev_penalty_q20: ABBREV_PENALTY_Q20,
            edit_cost_q20: EDIT_COST_Q20,
            low_freq_cutoff: LOW_FREQ_CUTOFF,
            low_freq_penalty_q20: LOW_FREQ_PENALTY_Q20,
            bigram_min_count: BIGRAM_MIN_COUNT,
            two_char_strong_score_q20: TWO_CHAR_STRONG_SCORE_Q20,
            two_char_margin_score_q20: TWO_CHAR_MARGIN_SCORE_Q20,
            neural_lm_weight_milli: NEURAL_LM_WEIGHT_MILLI,
            neural_rerank_top_n: NEURAL_RERANK_TOP_N,
            neural_beam_width: NEURAL_BEAM_WIDTH,
            neural_context_chars: DEFAULT_NEURAL_CONTEXT_CHARS,
            neural_short_rerank_top_k: NEURAL_SHORT_RERANK_TOP_K,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct SentenceWordSpan {
    pub text: String,
    pub pinyin: String,
    pub clean: bool,
    pub abbrev: bool,
    pub polyphone: bool,
}

#[derive(Debug, Clone)]
pub struct SentenceEntry {
    pub text: String,
    pub score_q20: i64,
    pub ref_score_q20: i64,
    #[allow(dead_code)]
    pub lattice_score_q20: i64,
    #[allow(dead_code)]
    pub channel_penalty_q20: i64,
    #[allow(dead_code)]
    pub neural_logprob: Option<protocol::LogProb>,
    #[allow(dead_code)]
    pub neural_contrib_q20: i64,
    #[allow(dead_code)]
    pub phrase_group_lift_q20: i64,
    pub seg_mask: u64,
    pub segment_count: u8,
    pub clean_coverage: bool,
    pub abbrev_edge_count: u8,
    pub strong_bigram: bool,
    pub neural_scored: bool,
    #[allow(dead_code)]
    pub spans: Vec<SentenceWordSpan>,
}

struct Node {
    start: usize,
    text: String,
    score_q20: i64,
    back: usize,
    clean_edge: bool,
    abbrev_edge: bool,
    polyphone_edge: bool,
}

#[inline]
fn is_reachable(score_q20: i64) -> bool {
    score_q20 > UNREACHABLE_Q20 / 2
}

/// 将 Q20 定点对数概率转换为 `protocol::LogProb`（`1/1024 nat`，与 `f64::round` 同口径）。
#[inline]
pub fn score_to_log_prob_q20(score_q20: i64) -> LogProb {
    if !is_reachable(score_q20) {
        return i32::MIN;
    }
    let rounded = if score_q20 >= 0 {
        (score_q20 + 512) / 1024
    } else {
        (score_q20 - 512) / 1024
    };
    rounded.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[inline]
fn deterministic_entry_id(text: &str, start: usize, back: usize) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in text.as_bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    for v in [start as u64, back as u64] {
        for b in v.to_le_bytes() {
            h ^= u32::from(b);
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    h
}

#[inline]
fn order_key(score_q20: i64, text: &str, start: usize, back: usize) -> (Reverse<LogProb>, u8, u32) {
    (
        Reverse(score_to_log_prob_q20(score_q20)),
        text.chars().count().min(u8::MAX as usize) as u8,
        deterministic_entry_id(text, start, back),
    )
}

#[inline]
pub fn cmp_sentence_entry(a: &SentenceEntry, b: &SentenceEntry) -> Ordering {
    order_key(a.score_q20, &a.text, 0, 0)
        .cmp(&order_key(b.score_q20, &b.text, 0, 0))
        .then_with(|| a.text.cmp(&b.text))
}

#[inline]
fn cmp_node(a: &Node, b: &Node) -> Ordering {
    order_key(a.score_q20, &a.text, a.start, a.back)
        .cmp(&order_key(b.score_q20, &b.text, b.start, b.back))
        .then_with(|| a.text.cmp(&b.text))
        .then_with(|| a.start.cmp(&b.start))
        .then_with(|| a.back.cmp(&b.back))
}

#[inline]
fn cmp_tagged_node(a: &(String, Node), b: &(String, Node)) -> Ordering {
    order_key(a.1.score_q20, &a.0, a.1.start, a.1.back)
        .cmp(&order_key(b.1.score_q20, &b.0, b.1.start, b.1.back))
        .then_with(|| a.0.cmp(&b.0))
        .then_with(|| a.1.start.cmp(&b.1.start))
        .then_with(|| a.1.back.cmp(&b.1.back))
}

#[inline]
fn pure_initial_drop_penalty_q20(seg_len: usize, word: &str) -> i64 {
    if seg_len < 2 {
        return 0;
    }
    let chars = word.chars().count();
    if chars >= seg_len {
        return 0;
    }
    let dropped = (seg_len - chars) as i64;
    if chars <= 1 {
        PURE_INIT_CHAR_DROP_SINGLE_Q20 * dropped
    } else {
        PURE_INIT_CHAR_DROP_MULTI_Q20 * dropped
    }
}

type SpanWordCache = BTreeMap<String, Rc<Vec<(String, u32, u8)>>>;
type AbbrevSpanWordCache = BTreeMap<String, Rc<Vec<(String, u32, u8, u32)>>>;

/// 整句解码入口（3+ 音节全拼 / 混拼 / 纯声母整句 + 神经重排）。
#[allow(clippy::too_many_arguments)]
pub fn decode_meta_with_context(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    input: &str,
    prev_word: Option<&str>,
    neural_ctx: Option<&str>,
    limit: usize,
    boundaries: &[usize],
    polyphone_enabled: bool,
    t: &SentenceTuning,
) -> Vec<SentenceEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let input = pinyin::normalize_v(&input.to_lowercase());
    let min_len = if pinyin::is_pure_initials(&input) || pinyin::is_complete_pinyin(&input) {
        4
    } else {
        5
    };
    if input.len() < min_len
        || input.len() > MAX_INPUT_CHARS
        || !input.bytes().all(|b| b.is_ascii_lowercase())
    {
        return Vec::new();
    }

    let exact_clean = if boundaries.is_empty() {
        let exact = segment_exact(&input, MAX_SEGMENTATIONS);
        let clean = !exact.is_empty();
        if clean && exact.iter().map(|s| s.len()).min().unwrap_or(0) < MIN_SYLLABLES {
            return Vec::new();
        }
        clean
    } else {
        let splits = pinyin::split_variants_with_boundaries(&input, boundaries, MAX_SEGMENTATIONS);
        let clean = !splits.is_empty();
        if clean && splits.iter().map(|s| s.len()).min().unwrap_or(0) < MIN_SYLLABLES {
            return Vec::new();
        }
        clean
    };

    let neural_active = t.neural_lm_weight_milli > 0 && dict.neural_lm_available();
    let pool_limit = if neural_active {
        limit.max(t.neural_rerank_top_n)
    } else {
        limit
    };
    let beam_width = if neural_active {
        t.neural_beam_width
    } else {
        BEAM_WIDTH_DEFAULT
    };

    let mut cache: SpanWordCache = BTreeMap::new();
    let (mut scored, skipped_refs) = char_graph(
        dict,
        memory,
        &input,
        prev_word,
        exact_clean,
        boundaries,
        polyphone_enabled,
        beam_width,
        &mut cache,
        t,
    );

    if scored.is_empty() {
        return Vec::new();
    }
    scored.sort_by(cmp_sentence_entry);
    let mut out: Vec<SentenceEntry> = Vec::new();
    for entry in &scored {
        if out.len() >= pool_limit {
            break;
        }
        if entry.text.is_empty() || out.iter().any(|e| e.text == entry.text) {
            continue;
        }
        out.push(entry.clone());
    }
    if neural_active && !out.is_empty() {
        let nn_ctx = sanitize_neural_context_len(neural_ctx, t.neural_context_chars);
        apply_neural_rerank(
            &mut out,
            &skipped_refs,
            t.neural_lm_weight_milli,
            t.neural_rerank_top_n,
            |cands| dict.score_neural_candidates(&nn_ctx, cands, DEFAULT_MAX_TRIE_NODES),
        );
    }
    out.truncate(limit);
    out
}

/// 双拼音节序列格直连整句解码 + 神经 LM 重排（纯 Q20 定点，零浮点，与 `decode_meta_with_context` 同源）。
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub fn decode_syllable_lattice(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    slots: &[Vec<String>],
    prev_word: Option<&str>,
    neural_ctx: Option<&str>,
    limit: usize,
    polyphone_enabled: bool,
    t: &SentenceTuning,
) -> Vec<SentenceEntry> {
    const MAX_WORD_SYLLABLES: usize = 8;
    if limit == 0 || slots.len() < 2 || slots.len() > MAX_SYLLABLES {
        return Vec::new();
    }
    if slots.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    if slots.len() == 2 {
        let mut all: Vec<SentenceEntry> = Vec::new();
        for s1 in &slots[0] {
            for s2 in &slots[1] {
                let joined = format!("{s1}{s2}");
                all.extend(decode_two_syllables(
                    dict,
                    memory,
                    &joined,
                    prev_word,
                    limit,
                    &[s1.len()],
                    t,
                ));
            }
        }
        all.sort_by(cmp_sentence_entry);
        let mut out: Vec<SentenceEntry> = Vec::new();
        for e in all {
            if out.len() >= limit {
                break;
            }
            if !out.iter().any(|x| x.text == e.text) {
                out.push(e);
            }
        }
        return out;
    }

    if slots.iter().all(|s| s.len() == 1) {
        let mut joined = String::new();
        let mut boundaries = Vec::with_capacity(slots.len().saturating_sub(1));
        for (idx, opt) in slots.iter().enumerate() {
            joined.push_str(&opt[0]);
            if idx + 1 < slots.len() {
                boundaries.push(joined.len());
            }
        }
        return decode_meta_with_context(
            dict,
            memory,
            &joined,
            prev_word,
            neural_ctx,
            limit,
            &boundaries,
            polyphone_enabled,
            t,
        );
    }

    let neural_active = t.neural_lm_weight_milli > 0 && dict.neural_lm_available();
    let pool_limit = if neural_active {
        limit.max(t.neural_rerank_top_n)
    } else {
        limit
    };
    let beam_width = if neural_active {
        t.neural_beam_width
    } else {
        BEAM_WIDTH_DEFAULT
    };

    let mut cache: SpanWordCache = BTreeMap::new();
    let n = slots.len();
    let mut nodes: Vec<Vec<Node>> = (0..=n).map(|_| Vec::new()).collect();
    nodes[0].push(Node {
        start: 0,
        text: String::new(),
        score_q20: 0,
        back: 0,
        clean_edge: true,
        abbrev_edge: false,
        polyphone_edge: false,
    });
    let prev_lm = prev_word.and_then(|p| dict.lm_prepare_context(p));

    for start in 0..n {
        if nodes[start].is_empty() {
            continue;
        }
        prune_at(&mut nodes, start, beam_width);
        let preds: Vec<(i64, String)> = nodes[start]
            .iter()
            .map(|node| (node.score_q20, node.text.clone()))
            .collect();
        let pred_lms: Vec<Option<LmContextKey>> = if start == 0 {
            vec![prev_lm]
        } else {
            preds
                .iter()
                .map(|(_, text)| dict.lm_prepare_context(text))
                .collect()
        };
        for end in start + 1..=n.min(start + MAX_WORD_SYLLABLES) {
            let mut combos: Vec<String> = vec![String::new()];
            for slot in &slots[start..end] {
                let mut next = Vec::new();
                for prefix in &combos {
                    for syl in slot {
                        next.push(format!("{prefix}{syl}"));
                        if next.len() >= 16 {
                            break;
                        }
                    }
                    if next.len() >= 16 {
                        break;
                    }
                }
                combos = next;
            }
            for key in combos {
                let hits = seg_words(dict, memory, &mut cache, &key);
                for (word, freq, layer) in hits.iter() {
                    if *layer == 2 && word.chars().count() != end - start {
                        continue;
                    }
                    push_top_two_preds(
                        dict,
                        memory,
                        &mut nodes[end],
                        start,
                        &preds,
                        &pred_lms,
                        prev_word,
                        Some(key.as_str()),
                        word,
                        *freq,
                        *layer,
                        0,
                        true,
                        false,
                        false,
                        true,
                        false,
                        t,
                    );
                }
                if polyphone_enabled
                    && !(start == 0 && end == n)
                    && end - start >= 2
                    && (4..=MAX_EDGE_CHARS).contains(&key.len())
                    && dict.has_polyphone_misread()
                {
                    let poly_pen = if hits.is_empty() {
                        POLYPHONE_EDGE_PENALTY_Q20
                    } else {
                        POLYPHONE_CONFLICT_PENALTY_Q20
                    };
                    for (word, corr_py, freq) in dict.lookup_polyphone_misread_with_freq(&key, 2) {
                        if word.chars().count() != end - start
                            || hits.iter().any(|(w, _, _)| w == &word)
                        {
                            continue;
                        }
                        push_top_two_preds(
                            dict,
                            memory,
                            &mut nodes[end],
                            start,
                            &preds,
                            &pred_lms,
                            prev_word,
                            Some(corr_py.as_str()),
                            &word,
                            freq,
                            0,
                            poly_pen,
                            true,
                            false,
                            true,
                            true,
                            false,
                            t,
                        );
                    }
                }
            }
        }
    }

    nodes[n].sort_by(cmp_node);
    let mut scored: Vec<SentenceEntry> = Vec::new();
    let mut skipped_refs: Vec<(String, i64)> = Vec::new();
    let best_all_score = nodes[n]
        .first()
        .map(|node| node.score_q20)
        .unwrap_or(UNREACHABLE_Q20);
    let primary_syls: Vec<&str> = slots.iter().map(|s| s[0].as_str()).collect();
    for index in 0..nodes[n].len() {
        let (text, score_q20, words, clean, abbrev_edges, seg_mask, spans) =
            backtrack_slot_spans(&nodes, n, index, &primary_syls);
        if words < 2 {
            if skipped_refs.len() < 4
                && !text.is_empty()
                && !skipped_refs.iter().any(|(t, _)| t == &text)
            {
                skipped_refs.push((text, score_q20));
            }
            continue;
        }
        if !scored.iter().any(|e| e.text == text) {
            scored.push(SentenceEntry {
                text,
                score_q20,
                ref_score_q20: best_all_score.max(score_q20),
                lattice_score_q20: score_q20,
                channel_penalty_q20: 0,
                neural_logprob: None,
                neural_contrib_q20: 0,
                phrase_group_lift_q20: 0,
                seg_mask,
                segment_count: words.min(u8::MAX as usize) as u8,
                clean_coverage: clean,
                abbrev_edge_count: abbrev_edges,
                strong_bigram: false,
                neural_scored: false,
                spans,
            });
        }
    }
    if scored.is_empty() {
        return Vec::new();
    }
    scored.sort_by(cmp_sentence_entry);
    let mut out: Vec<SentenceEntry> = Vec::new();
    for entry in &scored {
        if out.len() >= pool_limit {
            break;
        }
        if entry.text.is_empty() || out.iter().any(|e| e.text == entry.text) {
            continue;
        }
        out.push(entry.clone());
    }
    if neural_active && !out.is_empty() {
        let nn_ctx = sanitize_neural_context_len(neural_ctx, t.neural_context_chars);
        apply_neural_rerank(
            &mut out,
            &skipped_refs,
            t.neural_lm_weight_milli,
            t.neural_rerank_top_n,
            |cands| dict.score_neural_candidates(&nn_ctx, cands, DEFAULT_MAX_TRIE_NODES),
        );
    }
    out.truncate(limit);
    out
}

#[allow(dead_code)]
fn backtrack_slot_spans(
    nodes: &[Vec<Node>],
    mut position: usize,
    mut index: usize,
    primary_syls: &[&str],
) -> (String, i64, usize, bool, u8, u64, Vec<SentenceWordSpan>) {
    let score_q20 = nodes[position][index].score_q20;
    let mut spans: Vec<SentenceWordSpan> = Vec::new();
    let mut clean = true;
    let mut abbrev_edges = 0u8;
    while position > 0 {
        let node = &nodes[position][index];
        let seg_py: String = primary_syls
            .get(node.start..position)
            .map(|s| s.concat())
            .unwrap_or_default();
        spans.push(SentenceWordSpan {
            text: node.text.clone(),
            pinyin: seg_py,
            clean: node.clean_edge && !node.polyphone_edge,
            abbrev: node.abbrev_edge,
            polyphone: node.polyphone_edge,
        });
        clean &= node.clean_edge;
        if node.abbrev_edge {
            abbrev_edges = abbrev_edges.saturating_add(1);
        }
        index = node.back;
        position = node.start;
    }
    spans.reverse();
    let count = spans.len();
    let mut seg_mask = 0u64;
    let mut char_pos = 0usize;
    let mut text = String::new();
    for (idx, sp) in spans.iter().enumerate() {
        text.push_str(&sp.text);
        if idx + 1 < count {
            char_pos += sp.text.chars().count();
            if char_pos < 64 {
                seg_mask |= 1u64 << char_pos;
            }
        }
    }
    (text, score_q20, count, clean, abbrev_edges, seg_mask, spans)
}

fn apply_neural_rerank<F>(
    entries: &mut [SentenceEntry],
    skipped_refs: &[(String, i64)],
    w_nn_milli: i64,
    top_n: usize,
    score_fn: F,
) -> bool
where
    F: FnOnce(&[&str]) -> Option<Vec<LogProb>>,
{
    if w_nn_milli <= 0 || entries.is_empty() || top_n == 0 {
        return false;
    }
    let rerank_n = entries.len().min(top_n);
    let mut batch: Vec<&str> = Vec::with_capacity(rerank_n + skipped_refs.len());
    for e in &entries[..rerank_n] {
        batch.push(e.text.as_str());
    }
    for (ref_text, _) in skipped_refs {
        batch.push(ref_text.as_str());
    }
    let Some(nn_scores) = score_fn(&batch) else {
        return false;
    };
    if nn_scores.len() != batch.len() {
        return false;
    }

    let mut best_reranked_ref = UNREACHABLE_Q20;
    for (idx, (_, raw_ref_score_q20)) in skipped_refs.iter().enumerate() {
        let nn_q20 = i64::from(nn_scores[rerank_n + idx]) << 10;
        let cand_score = raw_ref_score_q20 + scale_ratio_i64(nn_q20, w_nn_milli, 1000);
        if cand_score > best_reranked_ref {
            best_reranked_ref = cand_score;
        }
    }

    let mut best_all = best_reranked_ref;
    for (e, &nn_lp) in entries[..rerank_n].iter_mut().zip(nn_scores.iter()) {
        let nn_q20 = i64::from(nn_lp) << 10;
        let nn_contrib = scale_ratio_i64(nn_q20, w_nn_milli, 1000);
        e.score_q20 += nn_contrib;
        e.neural_scored = true;
        e.neural_logprob = Some(nn_lp);
        e.neural_contrib_q20 = nn_contrib;
        if e.score_q20 > best_all {
            best_all = e.score_q20;
        }
    }
    for e in &mut entries[..rerank_n] {
        e.ref_score_q20 = best_all.max(e.score_q20);
    }

    entries[..rerank_n].sort_by(cmp_sentence_entry);
    true
}

/// 2 音节未登录短词的轻量 TSLM 二元解码（纯 Q20 定点）。
pub fn decode_two_syllables(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    input: &str,
    prev: Option<&str>,
    limit: usize,
    boundaries: &[usize],
    t: &SentenceTuning,
) -> Vec<SentenceEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let input = pinyin::normalize_v(&input.to_lowercase());
    if input.len() < 2 || input.len() > 12 || !input.bytes().all(|b| b.is_ascii_lowercase()) {
        return Vec::new();
    }
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    if !boundaries.is_empty() {
        if boundaries.len() != 1 {
            return Vec::new();
        }
        let b = boundaries[0];
        if b == 0 || b >= input.len() {
            return Vec::new();
        }
        let (s1, s2) = (&input[..b], &input[b..]);
        if pinyin::is_valid_syllable(s1) && pinyin::is_valid_syllable(s2) {
            pairs.push((s1, s2));
        }
    } else {
        if pinyin::is_valid_syllable(&input) {
            return Vec::new();
        }
        for split in 2..input.len().saturating_sub(1) {
            let (s1, s2) = (&input[..split], &input[split..]);
            if pinyin::is_valid_syllable(s1) && pinyin::is_valid_syllable(s2) {
                pairs.push((s1, s2));
            }
        }
    }
    if pairs.is_empty() {
        return Vec::new();
    }

    const TWO_CHAR_TAKE: usize = 12;
    let prev_lm = prev.and_then(|p| dict.lm_prepare_context(p));
    let mut scored: Vec<(SentenceEntry, bool)> = Vec::new();

    for (s1, s2) in pairs {
        let c1_raw: Vec<(String, u32, u8)> = recall::span_candidates(dict, memory, s1, 20)
            .into_iter()
            .filter(|(w, _, _)| w.chars().count() == 1)
            .take(TWO_CHAR_TAKE)
            .collect();
        let c2_raw: Vec<(String, u32, u8)> = recall::span_candidates(dict, memory, s2, 20)
            .into_iter()
            .filter(|(w, _, _)| w.chars().count() == 1)
            .take(TWO_CHAR_TAKE)
            .collect();
        if c1_raw.is_empty() || c2_raw.is_empty() {
            continue;
        }
        let c1_prep: Vec<(String, i64, Option<LmContextKey>, bool)> = c1_raw
            .into_iter()
            .map(|(w, freq, layer)| {
                let (prior, wk) =
                    compute_word_prior_and_lm(dict, memory, Some(s1), &w, freq, layer, t);
                let s1_score = conditional_edge_score_fast(
                    dict,
                    prev,
                    prev_lm.as_ref(),
                    &w,
                    wk.as_ref(),
                    &prior,
                    t,
                );
                let ctx = if prior.primary {
                    dict.lm_prepare_context(&w)
                } else {
                    None
                };
                (w, s1_score, ctx, prior.primary)
            })
            .collect();
        let c2_prep: Vec<(String, WordPrior, Option<LmWordKey>)> = c2_raw
            .into_iter()
            .map(|(w, freq, layer)| {
                let (prior, wk) =
                    compute_word_prior_and_lm(dict, memory, Some(s2), &w, freq, layer, t);
                (w, prior, wk)
            })
            .collect();

        for (w1, sc1, ctx1, prim1) in &c1_prep {
            for (w2, prior2, wk2) in &c2_prep {
                let sc2 = conditional_edge_score_fast(
                    dict,
                    Some(w1.as_str()),
                    ctx1.as_ref(),
                    w2,
                    wk2.as_ref(),
                    prior2,
                    t,
                );
                let total = sc1 + sc2;
                let direct_hit = *prim1
                    && prior2.primary
                    && (ctx1.as_ref().zip(wk2.as_ref()).is_some_and(|(ctx, wk)| {
                        matches!(
                            dict.lm_lookup_edge_q20(ctx, wk),
                            Some(LmEdgeQ20::DirectProb(_))
                        )
                    }) || dict.bigram_score(w1, w2) >= t.bigram_min_count);
                scored.push((
                    SentenceEntry {
                        text: format!("{w1}{w2}"),
                        score_q20: total,
                        ref_score_q20: total,
                        lattice_score_q20: total,
                        channel_penalty_q20: 0,
                        neural_logprob: None,
                        neural_contrib_q20: 0,
                        phrase_group_lift_q20: 0,
                        seg_mask: 1u64 << (w1.chars().count().min(63)),
                        segment_count: 2,
                        clean_coverage: true,
                        abbrev_edge_count: 0,
                        strong_bigram: direct_hit && total >= t.two_char_strong_score_q20,
                        neural_scored: false,
                        spans: vec![
                            SentenceWordSpan {
                                text: w1.clone(),
                                pinyin: s1.to_string(),
                                clean: true,
                                abbrev: false,
                                polyphone: false,
                            },
                            SentenceWordSpan {
                                text: w2.clone(),
                                pinyin: s2.to_string(),
                                clean: true,
                                abbrev: false,
                                polyphone: false,
                            },
                        ],
                    },
                    direct_hit,
                ));
            }
        }
    }

    if scored.is_empty() {
        return Vec::new();
    }
    scored.sort_by(|a, b| cmp_sentence_entry(&a.0, &b.0));
    let mut out: Vec<SentenceEntry> = Vec::new();
    let mut out_direct: Vec<bool> = Vec::new();
    for (entry, direct_hit) in scored {
        if out.len() >= limit {
            break;
        }
        if !out.iter().any(|e| e.text == entry.text) {
            out.push(entry);
            out_direct.push(direct_hit);
        }
    }
    if out.len() >= 2
        && out_direct[0]
        && out[0].score_q20 >= t.two_char_margin_score_q20
        && (out[0].score_q20 - out[1].score_q20) >= TWO_CHAR_STRONG_MARGIN_Q20
    {
        out[0].strong_bigram = true;
    }
    out
}

fn segment_exact(input: &str, limit: usize) -> Vec<Vec<(String, u8)>> {
    let mut out: Vec<Vec<(String, u8)>> = Vec::new();
    let mut path: Vec<(String, u8)> = Vec::new();
    let mut budget = EXACT_NODE_BUDGET;
    collect_exact(input, 0, &mut path, &mut out, limit, &mut budget);
    out
}

fn collect_exact(
    input: &str,
    pos: usize,
    path: &mut Vec<(String, u8)>,
    out: &mut Vec<Vec<(String, u8)>>,
    limit: usize,
    budget: &mut usize,
) {
    if *budget == 0 || out.len() >= limit || path.len() >= MAX_SYLLABLES {
        return;
    }
    *budget -= 1;
    if pos == input.len() {
        if !path.is_empty() {
            out.push(path.clone());
        }
        return;
    }
    let max_end = input.len().min(pos + 6);
    for end in (pos + 1..=max_end).rev() {
        let seg = &input[pos..end];
        if pinyin::is_valid_syllable(seg) {
            path.push((seg.to_string(), 0));
            collect_exact(input, end, path, out, limit, budget);
            path.pop();
            if out.len() >= limit || *budget == 0 {
                return;
            }
        }
    }
}

fn edit_distance_le_one(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    match a.len().cmp(&b.len()) {
        Ordering::Equal => a.get(i + 1..) == b.get(i + 1..),
        Ordering::Greater => a.get(i + 1..) == b.get(i..),
        Ordering::Less => a.get(i..) == b.get(i + 1..),
    }
}

fn near_syllables(seg: &str) -> Vec<(String, u8)> {
    if pinyin::is_valid_syllable(seg) {
        return vec![(seg.to_string(), 0)];
    }
    if seg.len() < 2 {
        return Vec::new();
    }
    let mut out: Vec<(&'static str, u8)> = Vec::new();
    let mut fallback: Vec<(&'static str, u8)> = Vec::new();
    // 与 `engine::sentence::syllable_groups()` 完全同序：按音节长度 1..=6 分组遍历 VALID_SYLLABLES
    for target_len in 1..=6usize {
        if target_len.abs_diff(seg.len()) > 1 {
            continue;
        }
        for &syl in pinyin::VALID_SYLLABLES {
            if syl.len() != target_len || !edit_distance_le_one(seg, syl) {
                continue;
            }
            let bucket = if seg.as_bytes().first() == syl.as_bytes().first() {
                &mut out
            } else {
                &mut fallback
            };
            if bucket.len() < NEAR_TAKE && !bucket.iter().any(|(s, _)| *s == syl) {
                bucket.push((syl, 1));
            }
        }
    }
    out.extend(fallback);
    out.truncate(NEAR_TAKE);
    out.into_iter()
        .map(|(syl, cost)| (syl.to_string(), cost))
        .collect()
}

fn backtrack_text(nodes: &[Vec<Node>], mut position: usize, mut index: usize) -> String {
    let mut words: Vec<&str> = Vec::new();
    while position > 0 {
        let node = &nodes[position][index];
        words.push(&node.text);
        index = node.back;
        position = node.start;
    }
    words.reverse();
    words.concat()
}

#[allow(clippy::type_complexity)]
fn backtrack_char_spans(
    nodes: &[Vec<Node>],
    mut position: usize,
    mut index: usize,
    input: &str,
) -> (String, i64, usize, bool, u8, u64, Vec<SentenceWordSpan>) {
    let score_q20 = nodes[position][index].score_q20;
    let mut spans: Vec<SentenceWordSpan> = Vec::new();
    let mut clean = true;
    let mut abbrev_edges = 0u8;
    while position > 0 {
        let node = &nodes[position][index];
        let seg_py = input.get(node.start..position).unwrap_or("").to_string();
        spans.push(SentenceWordSpan {
            text: node.text.clone(),
            pinyin: seg_py,
            clean: node.clean_edge && !node.polyphone_edge,
            abbrev: node.abbrev_edge,
            polyphone: node.polyphone_edge,
        });
        clean &= node.clean_edge;
        if node.abbrev_edge {
            abbrev_edges = abbrev_edges.saturating_add(1);
        }
        index = node.back;
        position = node.start;
    }
    spans.reverse();
    let count = spans.len();
    let mut seg_mask = 0u64;
    let mut char_pos = 0usize;
    let mut text = String::new();
    for (idx, sp) in spans.iter().enumerate() {
        text.push_str(&sp.text);
        if idx + 1 < count {
            char_pos += sp.text.chars().count();
            if char_pos < 64 {
                seg_mask |= 1u64 << char_pos;
            }
        }
    }
    (text, score_q20, count, clean, abbrev_edges, seg_mask, spans)
}

fn seg_pure_initial_words(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    cache: &mut SpanWordCache,
    seg: &str,
) -> Rc<Vec<(String, u32, u8)>> {
    let key = format!("#{seg}");
    if let Some(hit) = cache.get(&key) {
        return Rc::clone(hit);
    }
    let take = if seg.len() == 1 {
        SPAN_TAKE_DEFAULT.max(12)
    } else {
        SPAN_TAKE_DEFAULT
    };
    let words = Rc::new(recall::pure_initial_span_candidates(
        dict, memory, seg, take,
    ));
    cache.insert(key, Rc::clone(&words));
    words
}

fn seg_abbrev_words(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    cache: &mut AbbrevSpanWordCache,
    seg: &str,
) -> Rc<Vec<(String, u32, u8, u32)>> {
    if let Some(hit) = cache.get(seg) {
        return Rc::clone(hit);
    }
    let words = Rc::new(recall::abbrev_span_candidates_with_mask(
        dict,
        memory,
        seg,
        SPAN_TAKE_DEFAULT,
    ));
    cache.insert(seg.to_string(), Rc::clone(&words));
    words
}

fn seg_words(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    cache: &mut SpanWordCache,
    seg: &str,
) -> Rc<Vec<(String, u32, u8)>> {
    if let Some(hit) = cache.get(seg) {
        return Rc::clone(hit);
    }
    let words = Rc::new(recall::span_candidates(
        dict,
        memory,
        seg,
        SPAN_TAKE_DEFAULT,
    ));
    cache.insert(seg.to_string(), Rc::clone(&words));
    words
}

#[allow(clippy::too_many_arguments)]
fn char_graph(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    input: &str,
    prev: Option<&str>,
    exact_clean: bool,
    boundaries: &[usize],
    polyphone_enabled: bool,
    beam_width: usize,
    cache: &mut SpanWordCache,
    t: &SentenceTuning,
) -> (Vec<SentenceEntry>, Vec<(String, i64)>) {
    let abbrev_penalty = t.abbrev_penalty_q20;
    let edit_cost = t.edit_cost_q20;
    let n = input.len();
    let pure_initials = input.len() >= 4 && !exact_clean && pinyin::is_pure_initials(input);
    let poly_active =
        polyphone_enabled && exact_clean && !pure_initials && dict.has_polyphone_misread();
    let mut nodes: Vec<Vec<Node>> = (0..=n).map(|_| Vec::new()).collect();
    let mut near_cache: BTreeMap<String, Vec<(String, u8)>> = BTreeMap::new();
    let mut poly_cache: BTreeMap<String, Vec<(String, String, u32)>> = BTreeMap::new();
    let mut abbrev_budget = ABBREV_QUERY_BUDGET_DEFAULT;
    let mut abbrev_cache: AbbrevSpanWordCache = BTreeMap::new();

    nodes[0].push(Node {
        start: 0,
        text: String::new(),
        score_q20: 0,
        back: 0,
        clean_edge: true,
        abbrev_edge: false,
        polyphone_edge: false,
    });
    let prev_lm = prev.and_then(|p| dict.lm_prepare_context(p));

    for start in 0..n {
        if nodes[start].is_empty() {
            continue;
        }
        prune_at(&mut nodes, start, beam_width);
        let preds: Vec<(i64, String)> = nodes[start]
            .iter()
            .map(|node| (node.score_q20, node.text.clone()))
            .collect();
        let pred_lms: Vec<Option<LmContextKey>> = if start == 0 {
            vec![prev_lm]
        } else {
            preds
                .iter()
                .map(|(_, text)| dict.lm_prepare_context(text))
                .collect()
        };

        if pure_initials {
            for end in start + 1..=n.min(start + ABBREV_PURE_INITIALS_MAX_LEN) {
                let seg = &input[start..end];
                let base_penalty = if seg.len() == 1 {
                    PURE_INIT_SINGLE_PENALTY_Q20
                } else {
                    PURE_INIT_MULTI_PENALTY_Q20
                };
                for (word, freq, layer) in seg_pure_initial_words(dict, memory, cache, seg).iter() {
                    let penalty = base_penalty + pure_initial_drop_penalty_q20(seg.len(), word);
                    push_top_two_preds(
                        dict,
                        memory,
                        &mut nodes[end],
                        start,
                        &preds,
                        &pred_lms,
                        prev,
                        Some(seg),
                        word,
                        *freq,
                        *layer,
                        penalty,
                        false,
                        true,
                        false,
                        true,
                        false,
                        t,
                    );
                }
            }
            continue;
        }

        for end in start + 1..=n.min(start + MAX_EDGE_CHARS) {
            let seg = &input[start..end];
            let next_bit = if end < n {
                let nb = input.as_bytes()[end];
                if nb.is_ascii_lowercase() {
                    1u32 << (nb - b'a')
                } else {
                    0u32
                }
            } else {
                0u32
            };

            let mut sources: Vec<(String, u32, u8, i64, String, bool, bool)> = Vec::new();
            if !(seg.len() == 1 && !matches!(seg, "a" | "o" | "e")) {
                for (word, freq, layer) in seg_words(dict, memory, cache, seg).iter() {
                    sources.push((
                        word.clone(),
                        *freq,
                        *layer,
                        0,
                        seg.to_string(),
                        false,
                        false,
                    ));
                }
            }

            if poly_active && !(start == 0 && end == n) && (4..=MAX_EDGE_CHARS).contains(&seg.len())
            {
                let had_exact_normal = !sources.is_empty();
                let poly_hits = poly_cache
                    .entry(seg.to_string())
                    .or_insert_with(|| dict.lookup_polyphone_misread_with_freq(seg, 2));
                if !poly_hits.is_empty() {
                    let poly_pen = if had_exact_normal {
                        POLYPHONE_CONFLICT_PENALTY_Q20
                    } else {
                        POLYPHONE_EDGE_PENALTY_Q20
                    };
                    for (word, corr_py, freq) in poly_hits.iter() {
                        if !sources.iter().any(|(w, f, ..)| w == word && *f >= 200) {
                            sources.push((
                                word.clone(),
                                *freq,
                                0,
                                poly_pen,
                                corr_py.clone(),
                                false,
                                true,
                            ));
                        }
                    }
                }
            }

            if sources.is_empty() && !exact_clean {
                if pinyin::is_pure_initials(seg)
                    && (1..=ABBREV_PURE_INITIALS_MAX_LEN).contains(&seg.len())
                {
                    let base_penalty = if seg.len() == 1 {
                        scale_ratio_i64(abbrev_penalty, 65, 100)
                    } else {
                        scale_ratio_i64(abbrev_penalty, 50, 100)
                    };
                    for (word, freq, layer) in
                        seg_pure_initial_words(dict, memory, cache, seg).iter()
                    {
                        let penalty = base_penalty + pure_initial_drop_penalty_q20(seg.len(), word);
                        sources.push((
                            word.clone(),
                            *freq,
                            *layer,
                            penalty,
                            seg.to_string(),
                            true,
                            false,
                        ));
                    }
                } else if (1..=ABBREV_MAX_LEN).contains(&seg.len()) && abbrev_budget > 0 {
                    let allow = if seg.len() == 1 {
                        !matches!(seg, "a" | "o" | "e")
                    } else {
                        true
                    };
                    if allow {
                        let was_cached = abbrev_cache.contains_key(seg);
                        let mixed = seg_abbrev_words(dict, memory, &mut abbrev_cache, seg);
                        if !was_cached {
                            abbrev_budget = abbrev_budget.saturating_sub(1);
                        }
                        let penalty = if seg.len() == 1 {
                            scale_ratio_i64(abbrev_penalty, 65, 100)
                        } else {
                            scale_ratio_i64(abbrev_penalty, 50, 100)
                        };
                        for (word, freq, layer, forbidden_mask) in mixed.iter() {
                            if (forbidden_mask & next_bit) != 0 {
                                continue;
                            }
                            sources.push((
                                word.clone(),
                                *freq,
                                *layer,
                                penalty,
                                seg.to_string(),
                                true,
                                false,
                            ));
                        }
                    }
                }
            } else if !sources.is_empty()
                && end == n
                && !exact_clean
                && !pinyin::is_pure_initials(seg)
                && (3..=ABBREV_MAX_LEN).contains(&seg.len())
                && abbrev_budget > 0
            {
                let max_exact_chars = sources
                    .iter()
                    .map(|(w, ..)| w.chars().count())
                    .max()
                    .unwrap_or(0);
                if max_exact_chars >= 2 {
                    let was_cached = abbrev_cache.contains_key(seg);
                    let mixed = seg_abbrev_words(dict, memory, &mut abbrev_cache, seg);
                    if !was_cached {
                        abbrev_budget = abbrev_budget.saturating_sub(1);
                    }
                    let penalty = scale_ratio_i64(abbrev_penalty, 50, 100);
                    for (word, freq, layer, _) in mixed.iter() {
                        if word.chars().count() <= max_exact_chars
                            && !sources.iter().any(|(w, ..)| w == word)
                        {
                            sources.push((
                                word.clone(),
                                *freq,
                                *layer,
                                penalty,
                                seg.to_string(),
                                true,
                                false,
                            ));
                        }
                    }
                }
            }

            if !pure_initials && sources.is_empty() && (2..=6).contains(&seg.len()) {
                let near = near_cache
                    .entry(seg.to_string())
                    .or_insert_with(|| near_syllables(seg));
                for (syl, cost) in near.iter() {
                    if *cost == 0 {
                        continue;
                    }
                    for (word, freq, layer) in seg_words(dict, memory, cache, syl).iter() {
                        sources.push((
                            word.clone(),
                            *freq,
                            *layer,
                            edit_cost,
                            syl.clone(),
                            false,
                            false,
                        ));
                    }
                }
            }

            if sources.is_empty() {
                continue;
            }

            if !boundaries.is_empty() {
                let rel_inner: Vec<usize> = boundaries
                    .iter()
                    .copied()
                    .filter(|&b| b > start && b < end)
                    .map(|b| b - start)
                    .collect();
                if !rel_inner.is_empty() {
                    let Some(sub_syls) = pinyin::split_variants_with_boundaries(seg, &rel_inner, 1)
                        .into_iter()
                        .next()
                    else {
                        continue;
                    };
                    let words_ref: Vec<&str> = sources.iter().map(|(w, ..)| w.as_str()).collect();
                    let mask =
                        recall::words_match_syllable_prefix(dict, &words_ref, &sub_syls, false);
                    let mut keep_it = mask.into_iter();
                    let expected_chars = sub_syls.len();
                    sources.retain(|(w, _, _, _, _, _, is_poly)| {
                        let matched = keep_it.next().unwrap_or(false);
                        if *is_poly {
                            w.chars().count() == expected_chars
                        } else {
                            matched
                        }
                    });
                    if sources.is_empty() {
                        continue;
                    }
                }
            }

            for (word, freq, layer, penalty, edge_seg, is_abbrev, is_polyphone) in sources {
                push_top_two_preds(
                    dict,
                    memory,
                    &mut nodes[end],
                    start,
                    &preds,
                    &pred_lms,
                    prev,
                    Some(edge_seg.as_str()),
                    &word,
                    freq,
                    layer,
                    penalty,
                    penalty == 0 || is_polyphone,
                    is_abbrev,
                    is_polyphone,
                    true,
                    exact_clean && n < 11,
                    t,
                );
            }
        }
    }

    nodes[n].sort_by(cmp_node);
    let mut out: Vec<SentenceEntry> = Vec::new();
    let mut skipped_refs: Vec<(String, i64)> = Vec::new();
    let best_all_score = nodes[n]
        .first()
        .map(|node| node.score_q20)
        .unwrap_or(UNREACHABLE_Q20);
    let min_words = if pure_initials && n >= 6 { 1 } else { 2 };

    for index in 0..nodes[n].len() {
        let (text, score_q20, words, clean, abbrev_edges, seg_mask, spans) =
            backtrack_char_spans(&nodes, n, index, input);
        if words < min_words {
            if skipped_refs.len() < 4
                && !text.is_empty()
                && !skipped_refs.iter().any(|(t, _)| t == &text)
            {
                skipped_refs.push((text, score_q20));
            }
            continue;
        }
        if !out.iter().any(|e| e.text == text) {
            out.push(SentenceEntry {
                text,
                score_q20,
                ref_score_q20: best_all_score.max(score_q20),
                lattice_score_q20: score_q20,
                channel_penalty_q20: 0,
                neural_logprob: None,
                neural_contrib_q20: 0,
                phrase_group_lift_q20: 0,
                seg_mask,
                segment_count: words.min(u8::MAX as usize) as u8,
                clean_coverage: clean,
                abbrev_edge_count: abbrev_edges,
                strong_bigram: false,
                neural_scored: false,
                spans,
            });
        }
    }
    (out, skipped_refs)
}

#[inline]
fn conflict_cluster_of(word: &str) -> Option<(usize, usize)> {
    match word.chars().last()? {
        '在' => Some((0, 0)),
        '再' => Some((0, 1)),
        '的' => Some((1, 0)),
        '得' => Some((1, 1)),
        '地' => Some((1, 2)),
        '他' => Some((2, 0)),
        '她' => Some((2, 1)),
        '它' => Some((2, 2)),
        '做' => Some((3, 0)),
        '作' => Some((3, 1)),
        '坐' => Some((3, 2)),
        '那' => Some((4, 0)),
        '哪' => Some((4, 1)),
        _ => None,
    }
}

fn prune_at(nodes: &mut [Vec<Node>], pos: usize, width: usize) {
    if pos == 0 || nodes[pos].len() <= 1 {
        return;
    }
    let texts: Vec<String> = (0..nodes[pos].len())
        .map(|idx| backtrack_text(nodes, pos, idx))
        .collect();
    let cur = core::mem::take(&mut nodes[pos]);
    let mut tagged: Vec<(String, Node)> = texts.into_iter().zip(cur).collect();
    tagged.sort_by(cmp_tagged_node);

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut unique: Vec<(String, Node)> = Vec::with_capacity(tagged.len().min(width * 3));
    for (full_text, node) in tagged {
        if seen.insert(full_text.clone()) {
            unique.push((full_text, node));
        }
    }

    let mut variant_mask = [0u8; CONFLICT_CLUSTER_COUNT];
    let mut cluster_best = [UNREACHABLE_Q20; CONFLICT_CLUSTER_COUNT];
    for (_, node) in &unique {
        if let Some((cid, vidx)) = conflict_cluster_of(&node.text) {
            variant_mask[cid] |= 1 << vidx;
            if node.score_q20 > cluster_best[cid] {
                cluster_best[cid] = node.score_q20;
            }
        }
    }
    let contested: [bool; CONFLICT_CLUSTER_COUNT] =
        core::array::from_fn(|cid| variant_mask[cid].count_ones() >= 2);
    let any_contested = contested.iter().any(|&c| c);

    let mut kept: Vec<Node> = if !any_contested || width < 4 || unique.len() <= width {
        unique.into_iter().take(width).map(|(_, n)| n).collect()
    } else {
        let primary_cap = width.saturating_sub(CONFLICT_RESERVE_SLOTS);
        let mut used = vec![false; unique.len()];
        let mut out: Vec<Node> = Vec::with_capacity(width);
        let mut cluster_total = [0usize; CONFLICT_CLUSTER_COUNT];
        let mut variant_count = [[0usize; 3]; CONFLICT_CLUSTER_COUNT];
        let mut kept_variants = [0u8; CONFLICT_CLUSTER_COUNT];

        for (idx, (_, node)) in unique.iter().enumerate() {
            if out.len() >= primary_cap {
                break;
            }
            if let Some((cid, vidx)) = conflict_cluster_of(&node.text)
                && contested[cid]
            {
                if cluster_total[cid] >= CONFLICT_CLUSTER_CAP
                    || variant_count[cid][vidx] >= CONFLICT_VARIANT_CAP
                    || node.score_q20 < cluster_best[cid] - CONFLICT_SCORE_MARGIN_Q20
                {
                    continue;
                }
                cluster_total[cid] += 1;
                variant_count[cid][vidx] += 1;
                kept_variants[cid] |= 1 << vidx;
            }
            used[idx] = true;
            out.push(Node {
                start: node.start,
                text: node.text.clone(),
                score_q20: node.score_q20,
                back: node.back,
                clean_edge: node.clean_edge,
                abbrev_edge: node.abbrev_edge,
                polyphone_edge: node.polyphone_edge,
            });
        }

        let mut reserved = 0usize;
        for (idx, (_, node)) in unique.iter().enumerate() {
            if reserved >= CONFLICT_RESERVE_SLOTS || out.len() >= width {
                break;
            }
            if used[idx] {
                continue;
            }
            if let Some((cid, vidx)) = conflict_cluster_of(&node.text)
                && contested[cid]
                && (kept_variants[cid] & (1 << vidx)) == 0
                && node.score_q20 >= cluster_best[cid] - CONFLICT_SCORE_MARGIN_Q20
            {
                used[idx] = true;
                kept_variants[cid] |= 1 << vidx;
                reserved += 1;
                out.push(Node {
                    start: node.start,
                    text: node.text.clone(),
                    score_q20: node.score_q20,
                    back: node.back,
                    clean_edge: node.clean_edge,
                    abbrev_edge: node.abbrev_edge,
                    polyphone_edge: node.polyphone_edge,
                });
            }
        }

        for (idx, (_, node)) in unique.into_iter().enumerate() {
            if out.len() >= width {
                break;
            }
            if !used[idx] {
                out.push(node);
            }
        }
        out
    };
    kept.sort_by(cmp_node);
    nodes[pos] = kept;
}

#[allow(clippy::too_many_arguments)]
fn push_top_two_preds(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    dest: &mut Vec<Node>,
    start: usize,
    preds: &[(i64, String)],
    pred_lms: &[Option<LmContextKey>],
    prev: Option<&str>,
    edge_seg: Option<&str>,
    word: &str,
    freq: u32,
    layer: u8,
    penalty_q20: i64,
    clean_edge: bool,
    abbrev_edge: bool,
    polyphone_edge: bool,
    allow_second: bool,
    dedup_pronoun_alt: bool,
    t: &SentenceTuning,
) {
    let (prior, word_lm) = compute_word_prior_and_lm(dict, memory, edge_seg, word, freq, layer, t);
    let mut b1 = (UNREACHABLE_Q20, 0usize);
    let mut b2 = (UNREACHABLE_Q20, 0usize);
    let mut b3 = (UNREACHABLE_Q20, 0usize);
    let mut gram_best = [[(UNREACHABLE_Q20, 0usize); 3]; 2];

    for (index, (pred_score, pred_text)) in preds.iter().enumerate() {
        let context = if start == 0 {
            prev
        } else {
            Some(pred_text.as_str())
        };
        let ctx_lm = pred_lms.get(index).and_then(|k| k.as_ref());
        let edge_score = if prior.primary {
            conditional_edge_score_fast(dict, context, ctx_lm, word, word_lm.as_ref(), &prior, t)
        } else {
            prior.uni_log_prob_q20 + prior.extra_bonus_q20
        };
        let score = pred_score + edge_score - penalty_q20;
        if start > 0
            && let Some((cid, vidx)) = conflict_cluster_of(pred_text)
            && cid <= 1
            && score > gram_best[cid][vidx].0
        {
            gram_best[cid][vidx] = (score, index);
        }
        if score > b1.0 {
            b3 = b2;
            b2 = b1;
            b1 = (score, index);
        } else if score > b2.0 {
            b3 = b2;
            b2 = (score, index);
        } else if score > b3.0 {
            b3 = (score, index);
        }
    }

    let mut push_pred = |pred: (i64, usize)| {
        dest.push(Node {
            start,
            text: word.to_string(),
            score_q20: pred.0,
            back: pred.1,
            clean_edge,
            abbrev_edge,
            polyphone_edge,
        });
    };

    if is_reachable(b1.0) {
        push_pred(b1);
    }
    if allow_second {
        let b1_is_pronoun_cluster = dedup_pronoun_alt
            && start > 0
            && is_reachable(b1.0)
            && matches!(conflict_cluster_of(&preds[b1.1].1), Some((2, _)));
        let skip_dup_pronoun = |p: (i64, usize)| -> bool {
            b1_is_pronoun_cluster && matches!(conflict_cluster_of(&preds[p.1].1), Some((2, _)))
        };
        if is_reachable(b2.0) && !skip_dup_pronoun(b2) {
            push_pred(b2);
        }
        if is_reachable(b3.0) && !skip_dup_pronoun(b3) {
            push_pred(b3);
        }
        if is_reachable(b1.0)
            && start > 0
            && let Some((c1, v1)) = conflict_cluster_of(&preds[b1.1].1)
            && c1 <= 1
        {
            let has_alt_in_top3 = [b2, b3].into_iter().any(|p| {
                is_reachable(p.0)
                    && matches!(
                        conflict_cluster_of(&preds[p.1].1),
                        Some((c, v)) if c == c1 && v != v1
                    )
            });
            if !has_alt_in_top3 {
                let mut best_alt = (UNREACHABLE_Q20, 0usize);
                for (v, &(s, idx)) in gram_best[c1].iter().enumerate() {
                    if v != v1
                        && is_reachable(s)
                        && s >= b1.0 - CONFLICT_SCORE_MARGIN_Q20
                        && s > best_alt.0
                    {
                        best_alt = (s, idx);
                    }
                }
                if is_reachable(best_alt.0) {
                    push_pred(best_alt);
                }
            }
        }
    } else if is_reachable(b2.0)
        && start > 0
        && matches!(
            (
                conflict_cluster_of(&preds[b1.1].1),
                conflict_cluster_of(&preds[b2.1].1),
            ),
            (Some((c1, v1)), Some((c2, v2))) if c1 <= 1 && c1 == c2 && v1 != v2
        )
    {
        push_pred(b2);
    }
}

#[inline]
fn synthetic_two_char_lm_nats_q20(dict: &dyn LexiconSnapshot, word: &str) -> Option<i64> {
    let mut it = word.chars();
    let (Some(c1), Some(c2)) = (it.next(), it.next()) else {
        return None;
    };
    let mut b1 = [0u8; 4];
    let mut b2 = [0u8; 4];
    let u1 = i64::from(dict.lm_unigram_nats_q20(c1.encode_utf8(&mut b1))?);
    let u2 = i64::from(dict.lm_unigram_nats_q20(c2.encode_utf8(&mut b2))?);
    Some((u1 + u2 + SYNTH_TWO_CHAR_ADD_NATS_Q20).min(SYNTH_TWO_CHAR_MAX_NATS_Q20))
}

#[inline]
fn common_and_layer_bonus_q20(
    char_len: usize,
    freq: u32,
    layer: u8,
    has_lm_u: bool,
    common_rank: Option<u32>,
    t: &SentenceTuning,
) -> i64 {
    let mut bonus = 0i64;
    if freq < t.low_freq_cutoff && !has_lm_u {
        bonus -= t.low_freq_penalty_q20;
    }
    if layer == 2 && char_len >= 2 {
        bonus += USER_BONUS_Q20;
    }
    if let Some(rank) = common_rank {
        bonus += exp_decay_bonus_q20(rank, 300, COMMON_RANK_BONUS_Q20);
        if char_len >= 2 {
            bonus += COMMON_MULTI_BASE_Q20 + exp_decay_bonus_q20(rank, 800, COMMON_MULTI_BONUS_Q20);
        }
    }
    bonus
}

#[derive(Clone, Copy)]
struct WordPrior {
    uni_log_prob_q20: i64,
    extra_bonus_q20: i64,
    primary: bool,
}

fn compute_word_prior_and_lm(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    seg: Option<&str>,
    word: &str,
    freq: u32,
    layer: u8,
    t: &SentenceTuning,
) -> (WordPrior, Option<LmWordKey>) {
    let sys_uni = sys_uni_q20(freq);
    let char_len = word.chars().count();
    let (primary, common_rank) = match seg {
        Some(s) => {
            let key = pinyin::normalize_v(&s.to_lowercase());
            let is_complete = pinyin::is_complete_pinyin(&key);
            dict.word_hints(&key, is_complete, word, freq)
        }
        None => (true, dict.common_rank(word)),
    };
    let domain_bonus = recall::domain_context_bonus_q20(dict, memory, word);
    let word_lm = if primary {
        dict.lm_prepare_word(word)
    } else {
        None
    };
    let lm_u_nats = word_lm.as_ref().and_then(|wk| wk.uni_nats_q20);
    let uni_log_prob_q20 = match lm_u_nats {
        Some(u_nats) => {
            let lm_uni = i64::from(u_nats);
            if freq > 0 && layer == 0 {
                scale_ratio_i64(lm_uni, 85, 100) + scale_ratio_i64(sys_uni, 15, 100)
            } else {
                lm_uni
            }
        }
        None if !primary => sys_uni - 2 * Q_ONE,
        None if char_len == 2 => match synthetic_two_char_lm_nats_q20(dict, word) {
            Some(comp_uni) => scale_ratio_i64(comp_uni + sys_uni, 1, 2),
            None => sys_uni,
        },
        None => sys_uni,
    };
    let extra_bonus_q20 =
        common_and_layer_bonus_q20(char_len, freq, layer, lm_u_nats.is_some(), common_rank, t)
            + scale_ratio_i64(domain_bonus, 65, 100).clamp(0, Q_ONE);
    (
        WordPrior {
            uni_log_prob_q20,
            extra_bonus_q20,
            primary,
        },
        word_lm,
    )
}

#[inline]
fn blend_conditional_prob_q20(bg_nats_q20: i32, uni_log_prob_q20: i64) -> i64 {
    scale_ratio_i64(i64::from(bg_nats_q20), 3, 4) + scale_ratio_i64(uni_log_prob_q20, 1, 4)
}

#[inline]
fn scale_katz_backoff_q20(bo_nats_q20: i32) -> i64 {
    scale_ratio_i64(i64::from(bo_nats_q20), 65, 100).clamp(BACKOFF_MIN_Q20, 0)
}

#[inline]
fn db_bigram_bonus_q20(count: u32) -> i64 {
    if (count as usize) < BIGRAM_BONUS_Q20.len() {
        return BIGRAM_BONUS_Q20[count as usize];
    }
    // 罕见超大共现次数：使用 rescore::ln_sum_q30_to_q16((1+count) << 30) - ln(2)
    let ln_1p_q16 = rescore::ln_sum_q30_to_q16((u64::from(count) + 1) << 30);
    let ln_1p_q20 = i64::from(ln_1p_q16) << 4;
    const LN2_Q20: i64 = 726_817; // round(ln(2) * 2^20)
    scale_ratio_i64(ln_1p_q20 - LN2_Q20, 12, 10)
}

fn conditional_edge_score_fast(
    dict: &dyn LexiconSnapshot,
    context: Option<&str>,
    ctx_lm: Option<&LmContextKey>,
    word: &str,
    word_lm: Option<&LmWordKey>,
    prior: &WordPrior,
    t: &SentenceTuning,
) -> i64 {
    if !prior.primary {
        return prior.uni_log_prob_q20 + prior.extra_bonus_q20;
    }
    let Some(previous) = context else {
        if let Some(bos_nats) = word_lm.and_then(|wk| dict.lm_lookup_bos_nats_q20(wk)) {
            let delta = scale_ratio_i64(i64::from(bos_nats) - prior.uni_log_prob_q20, 1, 2)
                .clamp(-1_572_864, 2_621_440); // clamp(-1.5, 2.5)
            return prior.uni_log_prob_q20 + delta + prior.extra_bonus_q20;
        }
        let bos_bo = if word_lm.is_some() {
            dict.lm_backoff_bos_nats_q20()
                .map(|b| i64::from(b).clamp(-1_572_864, 0))
                .unwrap_or(BOS_MISS_BACKOFF_Q20)
        } else {
            0
        };
        return prior.uni_log_prob_q20 + bos_bo + prior.extra_bonus_q20;
    };

    let (lm_ready, edge_lm) = match (ctx_lm, word_lm) {
        (Some(ctx), Some(wk)) => (true, dict.lm_lookup_edge_q20(ctx, wk)),
        _ => (false, None),
    };
    let bo_raw = match edge_lm {
        Some(LmEdgeQ20::DirectProb(bg_nats)) => {
            return blend_conditional_prob_q20(bg_nats, prior.uni_log_prob_q20)
                + prior.extra_bonus_q20;
        }
        Some(LmEdgeQ20::AffixLift { bo, lift }) => {
            let bo_nats = bo
                .map(scale_katz_backoff_q20)
                .unwrap_or(OOV_PREV_BACKOFF_Q20);
            let lift_nats = i64::from(lift).clamp(-3 * Q_ONE, 6_815_744); // clamp(-3.0, 6.5)
            return prior.uni_log_prob_q20
                + scale_ratio_i64(bo_nats, 1, 2)
                + lift_nats
                + prior.extra_bonus_q20;
        }
        Some(LmEdgeQ20::Miss { bo }) => bo,
        None => None,
    };

    let bo_nats = if lm_ready {
        bo_raw
            .map(scale_katz_backoff_q20)
            .unwrap_or(OOV_PREV_BACKOFF_Q20)
    } else {
        0
    };

    let count = dict.bigram_score(previous, word);
    if count >= t.bigram_min_count {
        let db_bonus = db_bigram_bonus_q20(count);
        let eff_bo = if lm_ready {
            scale_ratio_i64(bo_nats, 1, 2)
        } else {
            0
        };
        return prior.uni_log_prob_q20 + eff_bo + db_bonus + prior.extra_bonus_q20;
    }

    let eff_bo = if lm_ready {
        bo_nats
    } else {
        NO_LM_MISS_BACKOFF_Q20
    };
    prior.uni_log_prob_q20 + eff_bo + prior.extra_bonus_q20
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockLexicon, MockMemory};
    use alloc::vec;

    fn sentence_lexicon() -> MockLexicon {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        lex.add_sys("wo", "我", 3900);
        lex.add_sys("men", "们", 3700);
        lex.add_sys("women", "我们", 3800);
        lex.add_sys("qu", "去", 3600);
        lex.add_sys("bei", "北", 3200);
        lex.add_sys("jing", "京", 3300);
        lex.add_sys("beijing", "北京", 3700);
        lex.add_sys("xi", "西", 3000);
        lex.add_sys("an", "安", 3100);
        lex.add_sys("xian", "先", 3500);
        lex.add_sys("xian", "西安", 2900);
        lex.add_sys("de", "的", 4000);
        lex.add_sys("de", "得", 3400);
        lex.add_sys("de", "地", 3300);
        lex.add_sys("zai", "在", 3900);
        lex.add_sys("zai", "再", 3500);
        lex.add_sys("ni", "你", 3900);
        lex.add_sys("hao", "好", 3800);
        lex.add_sys("shi", "世", 3200);
        lex.add_sys("jie", "界", 3200);
        lex.add_sys("shijie", "世界", 3600);
        lex.add_sys("zhong", "中", 3600);
        lex.add_sys("guo", "国", 3600);
        lex.add_sys("zhongguo", "中国", 3900);

        lex.add_common("women", "我们", 2);
        lex.add_common("qu", "去", 10);
        lex.add_common("beijing", "北京", 15);
        lex.add_common("xian", "西安", 30);
        lex.add_common("shijie", "世界", 12);
        lex.add_common("zhongguo", "中国", 4);

        lex.add_bigram("我们", "去", 500);
        lex.add_bigram("去", "北京", 800);
        lex.add_bigram("去", "西安", 600);
        lex.add_bigram("你好", "世界", 700);
        lex.add_bigram("你", "好", 900);

        lex.add_polyphone("changshui", "长水", "changshui", 2000);
        lex.add_polyphone("zhe", "这", "zhe", 3800);
        lex
    }

    #[test]
    fn utility_helpers_segment_edit_distance_and_log_prob() {
        assert!(edit_distance_le_one("nihao", "nihao"));
        assert!(edit_distance_le_one("nihao", "nihap"));
        assert!(edit_distance_le_one("nihao", "niha"));
        assert!(edit_distance_le_one("niha", "nihao"));
        assert!(!edit_distance_le_one("nihao", "niaho"));
        assert!(!edit_distance_le_one("nihao", "abcde"));

        let segs = segment_exact("womenqubeijing", 4);
        assert!(!segs.is_empty());
        assert_eq!(segs[0].len(), 5);

        let near = near_syllables("hso");
        assert!(near.iter().any(|(s, _)| s == "hao"));

        assert_eq!(sanitize_neural_context(Some("abc你好世界")), "你好世界");
        assert_eq!(sanitize_neural_context(Some("你好，世界")), "世界");
        assert_eq!(sanitize_neural_context(Some("你好！123")), "");
        assert_eq!(sanitize_neural_context(None), "");

        assert_eq!(score_to_log_prob_q20(0), 0);
        assert_eq!(score_to_log_prob_q20(Q_ONE), 1024);
        assert_eq!(score_to_log_prob_q20(-Q_ONE), -1024);
        assert_eq!(score_to_log_prob_q20(UNREACHABLE_Q20), i32::MIN);

        // Katz backoff & conditional blend preserve monotonicity
        assert!(blend_conditional_prob_q20(-Q_ONE as i32, -5 * Q_ONE) > -5 * Q_ONE);
        assert_eq!(scale_katz_backoff_q20(0), 0);
        assert!(scale_katz_backoff_q20(-Q_ONE as i32) < 0);
    }

    #[test]
    fn decode_meta_exact_sentence_and_hard_boundaries() {
        let lex = sentence_lexicon();
        let mem = MockMemory::new();
        let tuning = SentenceTuning::default();

        let res = decode_meta_with_context(
            &lex,
            &mem,
            "womenqubeijing",
            None,
            None,
            3,
            &[],
            false,
            &tuning,
        );
        assert!(!res.is_empty());
        assert_eq!(res[0].text, "我们去北京");
        assert!(res[0].clean_coverage);
        assert_eq!(res[0].spans.len(), 3);
        let joined_py: String = res[0].spans.iter().map(|s| s.pinyin.as_str()).collect();
        assert_eq!(joined_py, "womenqubeijing");

        // 带硬隔音边界：womenquxi'an → 强制在 xi|an 分界，解码出「我们去西安」
        let bounded = decode_meta_with_context(
            &lex,
            &mem,
            "womenquxian",
            None,
            None,
            3,
            &[9],
            false,
            &tuning,
        );
        assert!(!bounded.is_empty());
        assert_eq!(bounded[0].text, "我们去西安");
    }

    #[test]
    fn decode_two_syllables_and_syllable_lattice() {
        let lex = sentence_lexicon();
        let mem = MockMemory::new();
        let tuning = SentenceTuning::default();

        let two = decode_two_syllables(&lex, &mem, "nihao", None, 3, &[], &tuning);
        assert!(!two.is_empty());
        assert_eq!(two[0].text, "你好");

        // 双拼格解码：多音节槽位 + 回溯 spans
        let slots = vec![
            vec!["wo".to_string()],
            vec!["men".to_string()],
            vec!["qu".to_string()],
            vec!["bei".to_string(), "bo".to_string()],
            vec!["jing".to_string()],
        ];
        let lat_res = decode_syllable_lattice(&lex, &mem, &slots, None, None, 3, false, &tuning);
        assert!(!lat_res.is_empty());
        assert_eq!(lat_res[0].text, "我们去北京");
        assert_eq!(lat_res[0].spans.len(), 3);
    }

    #[test]
    fn neural_rerank_noop_circuit_break_and_active_rerank() {
        let mut lex = sentence_lexicon();
        let mem = MockMemory::new();
        let mut tuning = SentenceTuning {
            neural_lm_weight_milli: 0,
            ..Default::default()
        };

        // w = 0 时完全不触发神经打分
        let mut entries = decode_meta_with_context(
            &lex,
            &mem,
            "womenqubeijing",
            None,
            None,
            3,
            &[],
            false,
            &tuning,
        );
        assert!(!entries.is_empty());
        assert!(!entries[0].neural_scored);

        // 开启神经权重但触发熔断（返回 None）→ 优雅回退，不崩溃且 neural_scored = false
        lex.neural_enabled = true;
        lex.neural_circuit_break = true;
        tuning.neural_lm_weight_milli = 1000;
        let fallback = decode_meta_with_context(
            &lex,
            &mem,
            "womenqubeijing",
            None,
            Some("今天"),
            3,
            &[],
            false,
            &tuning,
        );
        assert!(!fallback.is_empty());
        assert!(!fallback[0].neural_scored);

        // 正常神经打分：提高特定候选的神经得分可改写排序且保持 neural_scored = true
        lex.neural_circuit_break = false;
        entries.push(SentenceEntry {
            text: "我们去备京".to_string(),
            score_q20: entries[0].score_q20 - Q_ONE,
            ref_score_q20: entries[0].ref_score_q20 - Q_ONE,
            lattice_score_q20: entries[0].score_q20 - Q_ONE,
            channel_penalty_q20: 0,
            neural_logprob: None,
            neural_contrib_q20: 0,
            phrase_group_lift_q20: 0,
            seg_mask: entries[0].seg_mask,
            segment_count: entries[0].segment_count,
            clean_coverage: true,
            abbrev_edge_count: 0,
            strong_bigram: false,
            neural_scored: false,
            spans: Vec::new(),
        });
        lex.neural_scores.insert("我们去备京".to_string(), 4096);
        lex.neural_scores.insert("我们去北京".to_string(), -4096);
        let reranked = apply_neural_rerank(&mut entries, &[], 1000, 8, |cands| {
            lex.score_neural_candidates("今天", cands, 128)
        });
        assert!(reranked);
        assert!(entries.iter().all(|e| e.neural_scored));
        assert_eq!(entries[0].text, "我们去备京");
    }

    #[test]
    fn prune_at_preserves_conflict_cluster_variants() {
        // 构造同音冲突词「的/得/地」与若干高分节点，width >= 4 时触发双轨冲突保留槽
        let mut nodes = vec![Vec::new(), Vec::new()];
        for (i, w) in ["高", "中", "低", "次", "的", "得", "地"]
            .iter()
            .enumerate()
        {
            nodes[1].push(Node {
                score_q20: -((i as i64) * (Q_ONE / 4)),
                start: 0,
                back: 0,
                text: (*w).to_string(),
                clean_edge: true,
                abbrev_edge: false,
                polyphone_edge: false,
            });
        }
        prune_at(&mut nodes, 1, 5);
        let kept: Vec<&str> = nodes[1].iter().map(|n| n.text.as_str()).collect();
        assert!(kept.contains(&"的"), "主轨/冲突族应保留「的」: {kept:?}");
        assert!(kept.contains(&"得"), "冲突副轨应保留「得」: {kept:?}");
    }

    #[test]
    fn cmp_sentence_entry_is_strictly_deterministic() {
        let a = SentenceEntry {
            text: "甲乙".to_string(),
            score_q20: -5 * Q_ONE,
            ref_score_q20: -5 * Q_ONE,
            lattice_score_q20: -5 * Q_ONE,
            channel_penalty_q20: 0,
            neural_logprob: None,
            neural_contrib_q20: 0,
            phrase_group_lift_q20: 0,
            seg_mask: 0,
            segment_count: 1,
            clean_coverage: true,
            abbrev_edge_count: 0,
            strong_bigram: false,
            neural_scored: false,
            spans: Vec::new(),
        };
        let b = SentenceEntry {
            text: "丙丁".to_string(),
            score_q20: -5 * Q_ONE,
            ref_score_q20: -5 * Q_ONE,
            lattice_score_q20: -5 * Q_ONE,
            channel_penalty_q20: 0,
            neural_logprob: None,
            neural_contrib_q20: 0,
            phrase_group_lift_q20: 0,
            seg_mask: 0,
            segment_count: 1,
            clean_coverage: true,
            abbrev_edge_count: 0,
            strong_bigram: false,
            neural_scored: false,
            spans: Vec::new(),
        };
        let ord_ab = cmp_sentence_entry(&a, &b);
        let ord_ba = cmp_sentence_entry(&b, &a);
        assert_ne!(ord_ab, Ordering::Equal);
        assert_eq!(ord_ab.reverse(), ord_ba);
    }

    #[test]
    fn sanitize_neural_context_len_caps_and_zero_disables() {
        let long20 = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸";
        // 默认长度薄封装与显式传 DEFAULT 等价
        assert_eq!(
            sanitize_neural_context(Some(long20)),
            sanitize_neural_context_len(Some(long20), DEFAULT_NEURAL_CONTEXT_CHARS)
        );
        assert_eq!(
            sanitize_neural_context_len(Some(long20), 8).chars().count(),
            8
        );
        // 0 = 关闭上下文
        assert_eq!(sanitize_neural_context_len(Some(long20), 0), "");
        // 超硬上限钳到 MAX_NEURAL_CONTEXT_CHARS
        let long50: String = "一二三四五六七八九十".repeat(5);
        assert_eq!(
            sanitize_neural_context_len(Some(&long50), 64)
                .chars()
                .count(),
            MAX_NEURAL_CONTEXT_CHARS
        );
        // 非汉字结尾 / None 返回空串
        assert_eq!(sanitize_neural_context_len(Some("你好。"), 16), "");
        assert_eq!(sanitize_neural_context_len(None, 16), "");
    }
}
