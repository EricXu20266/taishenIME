//! S3-1 打分段（Score）：纯只读 `&[CandidateRecord] -> Vec<ScoreTrace>`。
//!
//! 约束：
//! - 严格 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零浮点、零 `HashMap`/`HashSet`、零墙钟；
//! - 物理禁止增删候选、交换候选顺序或修改 `CandidateRecord` 文本/来源；
//! - 包含簇锚点对齐与 `exact_has_credible` 终态收口，产出可直接调用 `ScoreTrace::to_rank_key()` 的完整定点归因。

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use dict::LexiconSnapshot;

use crate::context;
use crate::memory::MemoryView;
use crate::pinyin::{has_rare_hanzi, is_hanzi, is_keyboard_run};
use crate::ranking::{self, Attestation, Form, InputShape, Match, MatchInput, Source, reason};
use crate::recall::{self, Q_ONE, WordFact};

use super::record::{CandidateRecord, EvidenceFlags, FreqOrigin, ScoreTrace};
use super::{DecodeConfig, is_builtin_pin_word, ln_q20_from_centi, shape_common_lm_freq};

/// 打分段只读配置（严禁包含 `page_size` / `max_pages` / `cluster_slot_limit` 等过滤段参数）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScoreConfig {
    pub sort_mode: u8,
    pub use_builtin_pins: bool,
    pub mix_mode_enabled: bool,
    pub credible_exact_freq: u32,
    pub context_weight_cap: u32,
    pub context_builtin_weight: u32,
    pub english_prefix_demote_oov: u32,
    pub sentence_lm_floor_q20: i64,
    pub neural_sentence_lm_floor_q20: i64,
}

impl ScoreConfig {
    #[inline]
    pub fn from_decode_config(cfg: &DecodeConfig) -> Self {
        Self {
            sort_mode: cfg.sort_mode,
            use_builtin_pins: cfg.use_builtin_pins,
            mix_mode_enabled: cfg.mix_mode_enabled,
            credible_exact_freq: cfg.credible_exact_freq,
            context_weight_cap: cfg.context_weight_cap,
            context_builtin_weight: cfg.context_builtin_weight,
            english_prefix_demote_oov: cfg.english_prefix_demote_oov,
            sentence_lm_floor_q20: cfg.sentence_lm_floor_q20,
            neural_sentence_lm_floor_q20: cfg.neural_sentence_lm_floor_q20,
        }
    }
}

/// 打分段只读上下文（严禁传入 `EditState`）。
pub(crate) struct ScoreCtx<'a> {
    pub dict: &'a dyn LexiconSnapshot,
    pub memory: &'a dyn MemoryView,
    pub now_secs: i64,
    pub traditional_mode: bool,
    pub shape: &'a InputShape,
    pub prev_word: Option<&'a str>,
    /// Q2b：单字候选神经前置分（空表 = 开关关闭，所有候选 `neural_short_rank = 0`）。
    pub short_nn: &'a BTreeMap<String, i32>,
}

/// 打分段完整批输出（等长 `traces` 与可合并诊断 `extra_reasons`）。
pub(crate) struct ScoreBatch {
    pub traces: Vec<ScoreTrace>,
    #[allow(dead_code)]
    pub extra_reasons: Vec<u32>,
}

/// Q2b：单字候选神经前置分（打分前批量调用，开关关闭时调用方不进入本函数）。
///
/// 触发条件（三条全中）：
/// 1. 上文经 `sanitize_neural_context` 后非空且 ≥2 字；
/// 2. 输入为 1 个干净音节（`shape.splits_clean && shape.syllable_count == 1`，由调用方保证）；
/// 3. 候选为 `Source::Dictionary` + `Match::Exact` + `char_count == 1`。
///
/// 分组：Exact 单字的 `effective_match_tier` 在打分前置不可得（依赖池级信号），
/// 故按 `match_level` 单组处理；跨 tier 的段位隔离由 `RankKey` 第 3 级保证。
/// 组内按 `records` 顺序取前 `top_k` 条送神经打分。
pub(crate) fn short_neural_scores(
    dict: &dyn LexiconSnapshot,
    neural_ctx: Option<&str>,
    shape: &InputShape,
    records: &[CandidateRecord],
    top_k: usize,
) -> BTreeMap<String, i32> {
    let mut out: BTreeMap<String, i32> = BTreeMap::new();
    if top_k == 0 {
        return out;
    }
    let Some(ctx) = neural_ctx.filter(|c| c.chars().count() >= 2) else {
        return out;
    };

    let mut refs: Vec<&str> = Vec::new();
    for r in records {
        if r.source != Source::Dictionary {
            continue;
        }
        let char_count = r.text.chars().filter(|ch| is_hanzi(*ch)).count();
        if char_count != 1 {
            continue;
        }
        let total_chars = r.text.chars().count();
        let flags = r.evidence.flags;
        let match_in = MatchInput {
            source: r.source,
            reasons: r.evidence.reasons,
            pinyin: r.evidence.matched_pinyin.as_deref(),
            pinyin_len: usize::from(r.length.pinyin_bytes),
            char_count,
            total_chars,
            clean_coverage: flags.has(EvidenceFlags::CLEAN_COVERAGE),
            is_loose_combo: flags.has(EvidenceFlags::LOOSE_COMBO),
        };
        if ranking::match_of(shape, &match_in) != Match::Exact {
            continue;
        }
        refs.push(r.text.as_str());
        if refs.len() >= top_k {
            break;
        }
    }
    if refs.is_empty() {
        return out;
    }

    let Some(scores) =
        dict.score_neural_candidates(ctx, &refs, crate::sentence::DEFAULT_MAX_TRIE_NODES)
    else {
        return out;
    };
    if scores.len() != refs.len() {
        return out;
    }
    for (text, lp) in refs.into_iter().zip(scores) {
        out.insert(text.to_string(), lp);
    }
    out
}

/// 带归因细节的精确词频一元 LM 校准：返回 `(calibrated_freq, lm_unigram_q20, lm_calib_delta, used_lm)`。
fn calibrate_exact_freq_with_lm_trace(
    dict: &dyn LexiconSnapshot,
    base_freq: Option<u32>,
    text: &str,
) -> (Option<u32>, i32, i16, bool) {
    let nine_q20 = 9 * Q_ONE;
    let seven_q20 = 7 * Q_ONE;
    match base_freq {
        Some(f) if f > 401 => (Some(f), i32::MIN, 0, false),
        Some(f) => {
            if let Some(lp_q20) = dict.lm_unigram_log10_q20(text) {
                let clamped = (i64::from(lp_q20) + nine_q20).clamp(0, seven_q20);
                let bonus = ((i128::from(clamped) * 98 + i128::from(seven_q20) / 2)
                    / i128::from(seven_q20)) as u32;
                let final_f = f.saturating_add(bonus).min(499);
                let delta = (i64::from(final_f) - i64::from(f))
                    .clamp(i64::from(i16::MIN), i64::from(i16::MAX))
                    as i16;
                (Some(final_f), lp_q20, delta, true)
            } else {
                (Some(f), i32::MIN, 0, false)
            }
        }
        None => {
            if let Some(lp_q20) = dict.lm_unigram_log10_q20(text) {
                let clamped = (i64::from(lp_q20) + nine_q20).clamp(0, seven_q20);
                let scaled = ((i128::from(clamped) * 1000 + i128::from(seven_q20) / 2)
                    / i128::from(seven_q20)) as u32;
                let final_f = 500 + scaled;
                let delta =
                    i64::from(final_f).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
                (Some(final_f), lp_q20, delta, true)
            } else {
                (None, i32::MIN, 0, false)
            }
        }
    }
}

/// 纯函数打分入口：输入只读 `&[CandidateRecord]`，返回等长 `Vec<ScoreTrace>`。
#[allow(dead_code)]
pub(crate) fn score_candidates(
    ctx: &ScoreCtx<'_>,
    cfg: &ScoreConfig,
    records: &[CandidateRecord],
) -> Vec<ScoreTrace> {
    score_candidates_with_reasons(ctx, cfg, records).traces
}

/// 纯函数打分（同时返回应合并至诊断位的 `extra_reasons`）。
pub(crate) fn score_candidates_with_reasons(
    ctx: &ScoreCtx<'_>,
    cfg: &ScoreConfig,
    records: &[CandidateRecord],
) -> ScoreBatch {
    let n = records.len();
    if n == 0 {
        return ScoreBatch {
            traces: Vec::new(),
            extra_reasons: Vec::new(),
        };
    }

    let dict = ctx.dict;
    let memory = ctx.memory;
    let shape = ctx.shape;
    let credible_exact_freq = cfg.credible_exact_freq;

    let query_items: Vec<(&str, Option<&str>)> = records
        .iter()
        .map(|r| (r.text.as_str(), r.evidence.matched_pinyin.as_deref()))
        .collect();
    let facts = recall::batch_word_facts(dict, memory, ctx.now_secs, &shape.norm, &query_items);

    // 上下文联想与 Bigram 拆分记账：(context_lift, ctx_learned_capped, ctx_bigram)
    let ctx_triples: Vec<(u8, u8, u8)> = if let Some(prev) = ctx.prev_word {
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
        let texts: Vec<&str> = records.iter().map(|r| r.text.as_str()).collect();
        let bigram_lifts = if dict.bigram_available() {
            dict.bigram_scores(prev, &texts)
        } else {
            vec![0u32; n]
        };
        records
            .iter()
            .enumerate()
            .map(|(i, r)| {
                if r.source == Source::English {
                    return (0, 0, 0);
                }
                let learned = merged
                    .iter()
                    .find(|(w, _)| w == &r.text)
                    .map(|(_, weight)| (*weight).min(cfg.context_weight_cap))
                    .unwrap_or(0);
                let bigram_lift = if bigram_lifts[i] >= 2 {
                    bigram_lifts[i]
                } else {
                    0
                };
                let learned_u8 = learned.min(u32::from(u8::MAX)) as u8;
                let bigram_u8 = bigram_lift.min(u32::from(u8::MAX)) as u8;
                let combined = learned.max(bigram_lift).min(u32::from(u8::MAX)) as u8;
                (combined, learned_u8, bigram_u8)
            })
            .collect()
    } else {
        vec![(0u8, 0u8, 0u8); n]
    };

    let mut match_levels: Vec<Match> = Vec::with_capacity(n);
    let mut sentence_flags: Vec<bool> = Vec::with_capacity(n);
    for r in records {
        let char_count = r.text.chars().filter(|ch| is_hanzi(*ch)).count();
        let total_chars = r.text.chars().count();
        let flags = r.evidence.flags;
        let match_in = MatchInput {
            source: r.source,
            reasons: r.evidence.reasons,
            pinyin: r.evidence.matched_pinyin.as_deref(),
            pinyin_len: usize::from(r.length.pinyin_bytes),
            char_count,
            total_chars,
            clean_coverage: flags.has(EvidenceFlags::CLEAN_COVERAGE),
            is_loose_combo: flags.has(EvidenceFlags::LOOSE_COMBO),
        };
        match_levels.push(
            if r.source == Source::Datetime && !flags.has(EvidenceFlags::EXPLICIT_DATETIME) {
                Match::Foreign
            } else {
                ranking::match_of(shape, &match_in)
            },
        );
        sentence_flags.push(r.is_sentence());
    }

    let is_invalid_user_alias = |r: &CandidateRecord, fact: &WordFact| -> bool {
        r.source == Source::Dictionary
            && matches!(r.raw_freq.dict_layer, Some(0 | 2))
            && !fact.valid_single_reading
    };
    let primary_user_count = records
        .iter()
        .zip(facts.iter())
        .zip(match_levels.iter())
        .filter(|((r, fact), ml)| {
            !r.is_sentence()
                && matches!(**ml, Match::Exact | Match::Shape)
                && (fact.is_user || (r.evidence.reasons & reason::USER_WORD != 0))
                && !is_invalid_user_alias(r, fact)
        })
        .count();

    let is_multi_full_py = shape.splits_clean && shape.best_split.len() >= 2;
    let is_single_full_syl = shape.splits_clean && shape.best_split.len() == 1;
    let is_single_initial = shape.norm.len() == 1 && !shape.splits_clean;
    let has_exact_word = records.iter().zip(match_levels.iter()).any(|(r, ml)| {
        r.source == Source::Dictionary
            && *ml == Match::Exact
            && r.text.chars().filter(|ch| is_hanzi(*ch)).count() >= 2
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
        && !is_keyboard_run(&shape.norm);

    let sentence_is_low_quality = |r: &CandidateRecord, char_count: usize| -> bool {
        let Some(ref se) = r.evidence.sentence else {
            return false;
        };
        let lm_floor_q20 = if se.neural_logprob.is_some() {
            cfg.neural_sentence_lm_floor_q20
        } else {
            cfg.sentence_lm_floor_q20
        };
        r.source == Source::Sentence
            && !is_long_clean_pinyin_sentence
            && char_count > 0
            && se.total_score_q20 <= lm_floor_q20.saturating_mul(char_count as i64)
    };

    let has_sentence = sentence_flags.iter().any(|&f| f);
    let has_clean_sentence = records
        .iter()
        .zip(sentence_flags.iter())
        .zip(match_levels.iter())
        .any(|((r, &is_sent), ml)| {
            if !(is_sent && *ml == Match::Exact) {
                return false;
            }
            let cc = r.text.chars().filter(|ch| is_hanzi(*ch)).count();
            !(demote_oov && sentence_is_low_quality(r, cc))
        });
    let is_two_syl_full = shape.splits_clean && shape.best_split.len() == 2;
    let has_strong_two_char = records.iter().any(|r| {
        if !r.evidence.flags.has(EvidenceFlags::STRONG_TWO_CHAR) {
            return false;
        }
        let cc = r.text.chars().filter(|ch| is_hanzi(*ch)).count();
        !(demote_oov && sentence_is_low_quality(r, cc))
    });
    let suppress_variant_tier0 = (has_clean_sentence && (!is_two_syl_full || has_strong_two_char))
        || (is_two_syl_full && has_strong_two_char);

    let mut has_credible_shape = false;
    let mut attestations: Vec<Attestation> = Vec::with_capacity(n);
    let mut traces: Vec<ScoreTrace> = Vec::with_capacity(n);
    let mut extra_reasons: Vec<u32> = Vec::with_capacity(n);

    for (i, (r, fact)) in records.iter().zip(facts.iter()).enumerate() {
        let flags = r.evidence.flags;
        let (ctx_lift, ctx_learned_capped, ctx_bigram) = ctx_triples[i];
        let char_count = r.text.chars().filter(|ch| is_hanzi(*ch)).count();
        let total_chars = r.text.chars().count();
        let is_native_trad_dict = ctx.traditional_mode
            && r.source == Source::Dictionary
            && r.raw_freq.dict_layer.is_some();
        let is_exact_domain_full = r.source == Source::Dictionary
            && r.raw_freq.dict_layer == Some(4)
            && (r.evidence.reasons & reason::EXACT_PINYIN != 0)
            && shape.splits_clean;
        let is_oov_candidate = !fact.is_common
            && !fact.is_user
            && !is_native_trad_dict
            && !is_exact_domain_full
            && r.raw_freq.dict_freq.is_none()
            && fact.exact_freq.is_none()
            && fact.sys_freq.is_none();
        let is_low_quality_sentence = sentence_is_low_quality(r, char_count);
        let demote_this = if r.source == Source::Sentence {
            is_low_quality_sentence
        } else {
            is_oov_candidate
                && matches!(
                    r.source,
                    Source::Dictionary | Source::Correction | Source::Combo
                )
        };
        let oov_demoted = demote_oov && demote_this;
        let match_level = if oov_demoted {
            Match::Foreign
        } else {
            match_levels[i]
        };

        let is_sentence = sentence_flags[i];
        let is_prefix_word = r.evidence.reasons & reason::PREFIX_WORD != 0;
        let is_prefix_char = r.evidence.reasons & reason::PREFIX_CHAR != 0;
        let effective_clean_sent = suppress_variant_tier0;

        let extent_rank = if is_sentence {
            if flags.has(EvidenceFlags::SECONDARY_SENTENCE) {
                10
            } else if match_level == Match::Exact {
                1
            } else {
                0
            }
        } else if r.source == Source::Completion
            && match_level == Match::Extension
            && !has_exact_word
            && effective_clean_sent
        {
            2
        } else if match_level == Match::Inferred && effective_clean_sent {
            3
        } else {
            let match_in = MatchInput {
                source: r.source,
                reasons: r.evidence.reasons,
                pinyin: r.evidence.matched_pinyin.as_deref(),
                pinyin_len: usize::from(r.length.pinyin_bytes),
                char_count,
                total_chars,
                clean_coverage: flags.has(EvidenceFlags::CLEAN_COVERAGE),
                is_loose_combo: flags.has(EvidenceFlags::LOOSE_COMBO),
            };
            ranking::extent_of(shape, &match_in, match_level)
        };

        let invalid_alias = is_invalid_user_alias(r, fact);
        let mem_demoted = memory.is_demoted_for(&shape.norm, &r.text);
        let mem_pinned_for = memory.is_pinned_for(&shape.norm, &r.text);
        let scoped_pinned = memory.is_scoped_pinned(&shape.norm, &r.text);
        let demoted = r.source != Source::English && (invalid_alias || mem_demoted);
        let is_partial_trunc =
            (r.evidence.reasons & (reason::PREFIX_WORD | reason::PREFIX_CHAR)) != 0;
        let is_pinned_now = !demoted
            && r.source != Source::English
            && (scoped_pinned
                || (!is_partial_trunc
                    && (mem_pinned_for || (cfg.use_builtin_pins && is_builtin_pin_word(&r.text)))));

        let explicit_rank =
            if r.source == Source::Datetime && flags.has(EvidenceFlags::EXPLICIT_DATETIME) {
                ranking::explicit::DATETIME
            } else if r.source == Source::Phrase {
                ranking::explicit::PHRASE
            } else if is_pinned_now {
                ranking::explicit::PINNED
            } else if (r.evidence.reasons & reason::ENG_EXACT_TOP != 0)
                || matches!(r.source, Source::Mode | Source::Voice)
                || flags.has(EvidenceFlags::EXPLICIT_PROMOTED)
            {
                ranking::explicit::PROMOTED
            } else {
                ranking::explicit::NATURAL
            };

        let has_rare = has_rare_hanzi(&r.text);

        let mut base_freq_val = 0u32;
        let mut freq_origin = FreqOrigin::None;
        let mut lm_unigram_q20 = i32::MIN;
        let mut lm_calib_delta = 0i16;
        let mut user_raw_freq = 0u32;
        let mut user_decay_score = 0u32;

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
            let score_freq = r.evidence.sentence.as_ref().map(|se| {
                let shifted = (se.total_score_q20 + 1000 * Q_ONE).clamp(0, 2000 * Q_ONE);
                ((i128::from(shifted) * 1000) >> 20) as u32
            });
            if let Some(sf) = score_freq {
                base_freq_val = sf;
                freq_origin = FreqOrigin::SentenceMapped;
            }
            (false, false, 3u8, 0u32, None, score_freq, 2u8, false)
        } else {
            let raw_is_user = fact.is_user || (r.evidence.reasons & reason::USER_WORD != 0);
            let is_user = raw_is_user && !invalid_alias;
            let is_common = if flags.has(EvidenceFlags::COMBO_COMMON_CHECKED) {
                r.evidence.reasons & reason::COMMON_WORD != 0
            } else {
                match r.raw_freq.dict_layer {
                    Some(1) => true,
                    Some(_) => fact.in_prefix_common,
                    None => fact.is_common || (r.evidence.reasons & reason::COMMON_WORD != 0),
                }
            };
            let user_layer_freq = if matches!(r.raw_freq.dict_layer, Some(0 | 2)) {
                r.raw_freq.dict_freq.unwrap_or(0)
            } else {
                0
            };
            let eff_user_freq = fact.user_freq.max(user_layer_freq);
            user_raw_freq = eff_user_freq;
            user_decay_score = fact.user_decay_score;

            let is_multi_abbrev_or_mixed = !shape.splits_clean && !is_single_initial;
            let user_boosted = is_user
                && (r.raw_freq.dict_layer == Some(0) || fact.user_active)
                && (is_multi_full_py
                    || (shape.splits_clean && primary_user_count <= 2)
                    || (is_single_full_syl && primary_user_count <= 5 && eff_user_freq >= 5)
                    || (is_multi_abbrev_or_mixed
                        && ((primary_user_count <= 2 && eff_user_freq >= 2)
                            || (is_common && eff_user_freq >= 2)
                            || eff_user_freq >= 3))
                    || (primary_user_count > 2 && eff_user_freq >= 15));

            let raw_common_order = if is_common && !flags.has(EvidenceFlags::EXACT_SPELLING_SINGLE)
            {
                fact.common_order
            } else {
                None
            };
            let common_order =
                if match_level == Match::Shape && !shape.splits_clean && char_count >= 2 {
                    raw_common_order.map(|ord| if ord < 200 { ord } else { u32::MAX - 1 })
                } else {
                    raw_common_order
                };

            let (base_freq, origin_before_lm) = if let Some(ef) = r.raw_freq.exact_key_freq {
                (Some(ef), FreqOrigin::ExactKey)
            } else if let Some(ef) = fact.exact_freq {
                (Some(ef), FreqOrigin::ExactKey)
            } else if let Some(sf) = fact.sys_freq {
                (Some(sf), FreqOrigin::SysFreq)
            } else if let Some(df) = r.raw_freq.dict_freq {
                (Some(df), FreqOrigin::DictLayer)
            } else {
                (None, FreqOrigin::None)
            };
            base_freq_val = base_freq.unwrap_or(0);
            freq_origin = origin_before_lm;

            let freq = if match_level == Match::Exact
                && r.source == Source::Dictionary
                && char_count > 0
            {
                let (cal, lp_q20, delta, used_lm) =
                    calibrate_exact_freq_with_lm_trace(dict, base_freq, &r.text);
                lm_unigram_q20 = lp_q20;
                lm_calib_delta = delta;
                if used_lm {
                    freq_origin = FreqOrigin::LmCalibrated;
                }
                cal
            } else if match_level == Match::Shape
                && !shape.splits_clean
                && char_count >= 2
                && is_common
                && base_freq.is_none_or(|f| f == 0)
            {
                if let Some(lp_q20) = dict.lm_unigram_log10_q20(&r.text) {
                    lm_unigram_q20 = lp_q20;
                    freq_origin = FreqOrigin::ShapeLm;
                    Some(shape_common_lm_freq(lp_q20))
                } else {
                    None
                }
            } else {
                base_freq
            };

            if r.source == Source::Combo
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
                    Some(ord) if ord < 100 => 300,
                    Some(_) => 100,
                    None => 0,
                };
                let user_bonus = if is_user
                    && (r.raw_freq.dict_layer == Some(0) || fact.user_active)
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
                } else if flags.has(EvidenceFlags::EXACT_SPELLING_SINGLE) {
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
                r.length.segment_count.max(1),
                user_boosted,
            )
        };

        let is_trailing_initial_trunc = !shape.splits_clean
            && shape.norm.len() >= 4
            && char_count + 1 == shape.syllable_count
            && r.evidence
                .matched_pinyin
                .as_deref()
                .is_some_and(|p| p == &shape.norm[..shape.norm.len() - 1])
            && (flags.has(EvidenceFlags::EXACT_DELETION) || fact.exact_freq.is_some());

        let final_segment_count =
            if flags.has(EvidenceFlags::LOOSE_COMBO) && match_level == Match::Composed {
                char_count.clamp(2, u8::MAX as usize) as u8
            } else {
                segment_count
            };

        let mut added_reasons = 0u32;
        if is_user {
            added_reasons |= reason::USER_WORD;
        }
        if is_common {
            added_reasons |= reason::COMMON_WORD;
        }
        if has_rare {
            added_reasons |= reason::RARE_CHAR;
        }
        if ctx_lift > 0 {
            added_reasons |= reason::CONTEXT_BOOST;
        }
        if explicit_rank == ranking::explicit::PINNED {
            added_reasons |= reason::PINNED;
        }
        if demoted {
            added_reasons |= reason::DEMOTED;
        }
        extra_reasons.push(added_reasons);

        let att = Attestation {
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
            is_variant: matches!(r.source, Source::Correction | Source::Fuzzy),
            is_variant_prefix: flags.has(EvidenceFlags::VARIANT_PREFIX),
            is_completion: r.source == Source::Completion,
            is_trailing_initial_trunc,
            is_phrase_group: flags.has(EvidenceFlags::PHRASE_GROUP) && !has_sentence,
            is_prefix_word,
            is_prefix_char,
            is_sentence,
            is_secondary_sentence: flags.has(EvidenceFlags::SECONDARY_SENTENCE),
            has_exact_word,
            has_clean_sentence: effective_clean_sent,
            has_credible_shape: false,
            is_polyphone: (r.evidence.reasons & reason::POLYPHONE) != 0,
            is_exact_spelling_single: flags.has(EvidenceFlags::EXACT_SPELLING_SINGLE),
            is_two_letter_typo: flags.has(EvidenceFlags::TWO_LETTER_TYPO),
            neural_short_rank: 0,
        };
        attestations.push(att);

        let (sent_lattice, sent_penalty, sent_nn_lp, sent_nn_contrib, sent_pg_lift) =
            match r.evidence.sentence.as_ref() {
                Some(se) => (
                    se.lattice_score_q20,
                    se.channel_penalty_q20,
                    se.neural_logprob.unwrap_or(i32::MIN),
                    se.neural_contrib_q20,
                    se.phrase_group_lift_q20,
                ),
                None => (0, 0, i32::MIN, 0, 0),
            };

        let pref_rank = ranking::pref_rank(
            cfg.sort_mode.min(2),
            char_count,
            r.source == Source::English,
        );
        // Q2b：神经前置分 → 排序键（`u32::MAX - 0` = 无分，排在所有有分候选之后）
        let neural_short_rank = match ctx.short_nn.get(&r.text) {
            Some(lp) => ((*lp as i64 - i32::MIN as i64) / 1024) as u32,
            None => 0,
        };
        traces.push(ScoreTrace {
            scored: true,
            explicit_rank,
            demoted,
            rare_demoted: att.rare_demoted(),
            match_level,
            oov_demoted,
            effective_match_tier: 9, // 簇对齐与 exact_has_credible 计算后回填
            form_rank: r.form.rank(),
            pref_rank,
            extent_rank,
            segment_count: final_segment_count,
            hanzi_chars: char_count.min(u16::MAX as usize) as u16,
            user_tier,
            user_freq,
            user_raw_freq,
            user_decay_score,
            context_lift: ctx_lift,
            ctx_learned_capped,
            ctx_bigram,
            common_order: common_order.unwrap_or(u32::MAX),
            base_freq: base_freq_val,
            freq_origin,
            lm_unigram_q20,
            lm_calib_delta,
            lexicon_freq: freq.unwrap_or(0),
            neural_short_rank,
            sentence_lattice_q20: sent_lattice,
            channel_penalty_q20: sent_penalty,
            neural_logprob: sent_nn_lp,
            neural_contrib_q20: sent_nn_contrib,
            phrase_group_lift_q20: sent_pg_lift,
            linear_bonus_q20: 0,
            page_guard: Default::default(),
        });
    }

    // 二次池级信号回填（has_credible_shape / is_repeated_tail_key）
    let is_repeated_tail_key = !has_credible_shape
        && !shape.splits_clean
        && shape.norm.len() >= 5
        && shape.syllable_count >= 3
        && {
            let b = shape.norm.as_bytes();
            b[b.len() - 1] == b[b.len() - 2]
        };
    if has_credible_shape {
        for att in &mut attestations {
            att.has_credible_shape = true;
        }
    } else if is_repeated_tail_key {
        for (r, att) in records.iter().zip(attestations.iter_mut()) {
            if r.evidence.flags.has(EvidenceFlags::EXACT_DELETION) && att.char_count >= 2 {
                att.is_trailing_initial_trunc = false;
            }
        }
    }

    // 簇锚点对齐（Emoji 等派生形态继承本体词的 match_level / demoted / explicit_rank）
    let has_clusters = records
        .iter()
        .any(|r| r.position_hint.cluster_anchor.is_some());
    if has_clusters {
        let mut anchor_meta: BTreeMap<&str, (Match, bool, u8)> = BTreeMap::new();
        for (r, att) in records.iter().zip(attestations.iter()) {
            if r.form == Form::Text {
                anchor_meta.entry(r.text.as_str()).or_insert((
                    att.match_level,
                    att.demoted,
                    att.explicit_rank,
                ));
            }
        }
        for (r, att) in records.iter().zip(attestations.iter_mut()) {
            if let Some(ref base) = r.position_hint.cluster_anchor
                && let Some(&(ml, dem, exp)) = anchor_meta.get(base.as_str())
            {
                att.match_level = ml;
                att.demoted = dem;
                att.explicit_rank = exp;
            }
        }
    }

    // 全局 exact_has_credible 与最终 ScoreTrace 槽位封口
    let exact_has_credible = records.iter().zip(attestations.iter()).any(|(r, a)| {
        r.source == Source::Dictionary
            && a.match_level == Match::Exact
            && a.credible_with(credible_exact_freq)
            && a.char_count > 0
    });
    for (att, trace) in attestations.iter().zip(traces.iter_mut()) {
        trace.match_level = att.match_level;
        trace.demoted = att.demoted;
        trace.explicit_rank = att.explicit_rank;
        trace.rare_demoted = att.rare_demoted();
        trace.effective_match_tier =
            att.effective_match_tier_with(exact_has_credible, credible_exact_freq);
    }

    ScoreBatch {
        traces,
        extra_reasons,
    }
}
