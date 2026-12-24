//! S3-1 召回段后半段（阶段 `14b..=22b`）：日期拼音、中英混输、整句注入、前缀选段、变体与出口收口剪枝。
//!
//! 与 `recall_stages.rs` 配合构成完整有序阶段表，严格保持 `#![no_std] + alloc` 与零浮点不变量。

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use dict::LexiconSnapshot;

use crate::memory::MemoryView;
use crate::pinyin::{
    complete_syllable_counts, is_combo_syllable_plausible, is_complete_pinyin, is_hanzi,
    is_keyboard_run, is_pure_initials, is_valid_pinyin_prefix, mixed_syllable_count,
    syllable_split_variants,
};
use crate::ranking::{Form, Source, reason};
use crate::recall::{self, scale_ratio_i64};
use crate::sentence::{self, SentenceEntry};
use crate::{datetime, emoji, trad};

use super::channel::{ChannelId, ChannelModel, ChannelSpace};
use super::recall_stages::{RecallConfig, RecallCtx, RecallWorkState, make_record};
use super::record::{
    CandidateRecord, EvidenceFlags, RecallOutput, SentenceEvidence, SlotHint, StageId,
};
use super::{
    ENG_TAIL_LIMIT, GEN_LONG_SENTENCE_LIMIT, GEN_SENTENCE_LIMIT, LONG_SENTENCE_SECONDARY_CAP,
    MAX_CAND_WORD_LEN, PHRASE_GROUP_CONSENSUS_LIFT_Q20, POLYPHONE_HARD_CAP,
    SENTENCE_ALT_SPLIT_DELTA_LIMIT_Q20, SENTENCE_SECONDARY_ABBREV_DELTA_LIMIT_Q20,
    SENTENCE_SECONDARY_DELTA_LIMIT_Q20, lookup_phrase_effective, split_compose_syllables_for,
    user_short_hit,
};

// 14b. 自然语言拼音触发日期候选
pub(super) fn stage_datetime_pinyin(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if ctx.in_compose {
        return;
    }
    if let Some(ts) = ctx.datetime_unix_secs
        && let Some(dt) = datetime::pinyin_candidates_at(&space.pinyin_str, ts)
    {
        for w in dt {
            if state.out.contains_text(&w) {
                continue;
            }
            let rec = CandidateRecord::new(w, Source::Datetime, StageId::DATETIME_PINYIN);
            state.out.insert_unique(rec);
        }
    }
}

// 15. 中英混输
pub(super) fn stage_english_mix(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if matches!(space.channel_id, ChannelId::Shuangpin { .. }) {
        let code = space.active_code.as_str();
        if !cfg.mix_mode_enabled
            || ctx.ascii_mode
            || code.is_empty()
            || !code.chars().all(|c| c.is_ascii_alphabetic())
        {
            return;
        }
        let eng_raw = core::mem::take(&mut state.eng_hits);
        if state.out.signals.suppress_pinyin_correction {
            let mut eng_cands: Vec<String> = vec![code.to_string()];
            for e in &eng_raw {
                if !eng_cands.iter().any(|c| c.eq_ignore_ascii_case(e)) {
                    eng_cands.push(e.clone());
                }
            }
            let cn_has_common = state
                .out
                .records()
                .iter()
                .take(5)
                .any(|r| ctx.dict.is_common_word(&r.text));
            state.out.signals.cn_has_common = cn_has_common;
            eng_cands.truncate(if cn_has_common { 2 } else { 3 });
            for (i, e) in eng_cands.into_iter().enumerate() {
                let mut rec = make_record(
                    e,
                    Source::English,
                    StageId::ENGLISH_MIX,
                    reason::ENG_EXACT_TOP,
                    None,
                    0,
                );
                rec.evidence
                    .flags
                    .set(EvidenceFlags::EXPLICIT_PROMOTED, true);
                rec.position_hint.slot = SlotHint::ExplicitPromoted;
                rec.raw_freq.dict_freq = Some(100u32.saturating_sub(i as u32));
                state.out.push_record(rec);
            }
        } else if !eng_raw.is_empty() {
            for (i, e) in eng_raw.into_iter().take(3).enumerate() {
                let mut rec = CandidateRecord::new(e, Source::English, StageId::ENGLISH_MIX);
                rec.raw_freq.dict_freq = Some(100u32.saturating_sub(i as u32));
                state.out.push_record(rec);
            }
        } else if state.out.is_empty() {
            state.out.push_record(CandidateRecord::new(
                code.to_string(),
                Source::English,
                StageId::ENGLISH_MIX,
            ));
        }
        return;
    }

    let py = space.pinyin_str.as_str();
    if ctx.in_compose
        || !cfg.mix_mode_enabled
        || ctx.ascii_mode
        || py.is_empty()
        || !py.chars().all(|c| c.is_ascii_alphabetic())
    {
        return;
    }

    let is_common_scoped = |r: &CandidateRecord| -> bool {
        if r.evidence.flags.has(EvidenceFlags::COMBO_COMMON_CHECKED) {
            r.evidence.reasons & reason::COMMON_WORD != 0
        } else {
            ctx.dict.is_common_word(&r.text)
        }
    };
    let is_credible_user_cn = |r: &CandidateRecord| -> bool {
        ctx.memory.is_user_word(&r.text)
            && (space.is_full_pinyin
                || (r.raw_freq.dict_layer == Some(0) && r.raw_freq.dict_freq.unwrap_or(0) >= 2)
                || (r.source == Source::Combo && user_short_hit(ctx.memory, py)))
    };

    let mut has_credible_chinese = state.out.records().iter().any(|r| {
        matches!(
            r.source,
            Source::Dictionary | Source::Completion | Source::Combo
        ) && !r.text.is_empty()
            && r.length.hanzi_chars == r.length.total_chars
            && (is_common_scoped(r) || is_credible_user_cn(r))
    });
    let has_credible_2char_chinese = state.out.records().iter().any(|r| {
        matches!(
            r.source,
            Source::Dictionary | Source::Completion | Source::Combo
        ) && r.length.total_chars >= 2
            && r.length.hanzi_chars > 0
            && (r
                .raw_freq
                .dict_freq
                .is_some_and(|f| f >= cfg.credible_exact_freq)
                || is_common_scoped(r)
                || is_credible_user_cn(r))
    });
    let is_two_letter_pure_eng = py.len() == 2
        && !space.is_full_pinyin
        && !is_valid_pinyin_prefix(py)
        && !has_credible_2char_chinese
        && state.eng_hits.iter().any(|e| e.eq_ignore_ascii_case(py));
    let promote_english = (state.looks_like_english_word || is_two_letter_pure_eng)
        && !state.out.signals.exact_has_credible
        && !state.out.signals.dict_has_credible_mixed
        && (!space.is_full_pinyin || !is_valid_pinyin_prefix(py) || state.exact_len == 0);

    let eng_hits = core::mem::take(&mut state.eng_hits);
    if promote_english {
        if is_two_letter_pure_eng {
            has_credible_chinese = false;
            state.out.retain_and_sync(|r| {
                r.source == Source::English
                    || (matches!(
                        r.source,
                        Source::Dictionary | Source::Completion | Source::Combo
                    ) && (r
                        .raw_freq
                        .dict_freq
                        .is_some_and(|f| f >= cfg.credible_exact_freq)
                        || is_common_scoped(r)
                        || is_credible_user_cn(r)))
            });
        }
        let display = eng_hits
            .iter()
            .find(|e| e.eq_ignore_ascii_case(py))
            .cloned()
            .unwrap_or_else(|| py.to_string());
        let mut eng_cands: Vec<String> = vec![display];
        for e in &eng_hits {
            if !eng_cands.iter().any(|c| c.eq_ignore_ascii_case(e)) {
                eng_cands.push(e.clone());
            }
        }
        eng_cands.truncate(if has_credible_chinese { 2 } else { 3 });
        for (i, e) in eng_cands.into_iter().enumerate() {
            let mut rec = make_record(
                e,
                Source::English,
                StageId::ENGLISH_MIX,
                reason::ENG_EXACT_TOP,
                None,
                0,
            );
            rec.evidence
                .flags
                .set(EvidenceFlags::EXPLICIT_PROMOTED, true);
            rec.position_hint.slot = SlotHint::ExplicitPromoted;
            rec.raw_freq.dict_freq = Some(100u32.saturating_sub(i as u32));
            state.out.insert_at(i, rec);
        }
    } else if !eng_hits.is_empty() {
        let promote_english_prefix = py.len() >= 4
            && !state.out.signals.exact_has_credible
            && !state.out.signals.dict_has_credible_mixed
            && !has_credible_chinese
            && (!space.is_full_pinyin || state.exact_len == 0);
        if promote_english_prefix {
            let mut iter = eng_hits.into_iter().take(ENG_TAIL_LIMIT);
            if let Some(first_eng) = iter.next() {
                let mut rec = make_record(
                    first_eng,
                    Source::English,
                    StageId::ENGLISH_MIX,
                    reason::ENG_EXACT_TOP,
                    None,
                    0,
                );
                rec.evidence
                    .flags
                    .set(EvidenceFlags::EXPLICIT_PROMOTED, true);
                rec.position_hint.slot = SlotHint::ExplicitPromoted;
                rec.raw_freq.dict_freq = Some(100);
                state.out.insert_at(0, rec);
                state.out.signals.reposition_english_after_cn = true;
            }
            for (i, e) in iter.enumerate() {
                let mut rec = CandidateRecord::new(e, Source::English, StageId::ENGLISH_MIX);
                rec.raw_freq.dict_freq = Some(99u32.saturating_sub(i as u32));
                state.out.push_record(rec);
            }
        } else {
            for (i, e) in eng_hits.into_iter().take(ENG_TAIL_LIMIT).enumerate() {
                let mut rec = CandidateRecord::new(e, Source::English, StageId::ENGLISH_MIX);
                rec.raw_freq.dict_freq = Some(100u32.saturating_sub(i as u32));
                state.out.push_record(rec);
            }
        }
    } else {
        let rec = CandidateRecord::new(py.to_string(), Source::English, StageId::ENGLISH_MIX);
        state.out.push_record(rec);
    }
    state.out.signals.has_credible_chinese = has_credible_chinese;
}

// 16. 整句解码与注入 + strong_two_char 剪枝
pub(super) fn stage_sentence(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if matches!(space.channel_id, ChannelId::Shuangpin { .. }) {
        if state.out.signals.suppress_pinyin_correction {
            return;
        }
        let Some(ref slots) = space.lattice_slots else {
            return;
        };
        if slots.len() < 2 {
            return;
        }
        let poly_on = cfg.correction_enabled && cfg.polyphone_correction_enabled;
        let pj = space.pinyin_str.as_str();
        let is_long_sentence = slots.len() >= 5;
        let sp_sentence_limit = if is_long_sentence {
            GEN_LONG_SENTENCE_LIMIT
        } else {
            GEN_SENTENCE_LIMIT
        };
        if space.tail_code.is_empty() {
            let is_two_syl = slots.len() == 2;
            let sentences = sentence::decode_syllable_lattice(
                ctx.dict,
                ctx.memory,
                slots,
                ctx.prev_word,
                ctx.neural_ctx,
                sp_sentence_limit,
                poly_on,
                &cfg.sentence_tuning,
            );
            inject_sentence_records(
                ctx.dict,
                cfg,
                &mut state.out,
                pj,
                true,
                is_two_syl,
                is_long_sentence,
                sentences,
            );
        } else if let Some(ref tail_init) = space.tail_initial {
            let mut bounds = space.primary_boundaries.clone();
            bounds.push(pj.len());
            let mixed_py = format!("{pj}{tail_init}");
            let mut sentences = sentence::decode_meta_with_context(
                ctx.dict,
                ctx.memory,
                &mixed_py,
                ctx.prev_word,
                ctx.neural_ctx,
                sp_sentence_limit,
                &bounds,
                false,
                &cfg.sentence_tuning,
            );
            let is_complete_sent = if sentences.is_empty() && slots.len() >= 3 {
                sentences = sentence::decode_syllable_lattice(
                    ctx.dict,
                    ctx.memory,
                    slots,
                    ctx.prev_word,
                    ctx.neural_ctx,
                    sp_sentence_limit,
                    poly_on,
                    &cfg.sentence_tuning,
                );
                true
            } else {
                false
            };
            if !sentences.is_empty() {
                inject_sentence_records(
                    ctx.dict,
                    cfg,
                    &mut state.out,
                    &mixed_py,
                    is_complete_sent,
                    false,
                    is_long_sentence,
                    sentences,
                );
            }
        }
        return;
    }

    let skip_sentence_in_char_compose =
        ctx.in_compose && ctx.compose_char_first && ctx.compose_chars_empty;
    if !skip_sentence_in_char_compose {
        apply_sentence_records(ctx, cfg, space, state);
    }

    if space.is_full_pinyin
        && state
            .out
            .records()
            .iter()
            .any(|r| r.evidence.flags.has(EvidenceFlags::STRONG_TWO_CHAR))
    {
        state.out.retain_and_sync(|r| {
            r.source != Source::Correction
                || (r.evidence.reasons & reason::POLYPHONE != 0)
                || ctx.memory.is_user_word(&r.text)
                || (r.evidence.flags.has(EvidenceFlags::VARIANT_PREFIX)
                    && ctx.dict.is_common_word(&r.text))
        });
    }
}

fn apply_sentence_records(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    let pinyin_str = space.norm_str.as_str();
    let boundaries = space.boundaries.as_slice();
    let is_complete = is_complete_pinyin(pinyin_str);
    let is_pure_init = is_pure_initials(pinyin_str);
    if pinyin_str.len() <= 5
        && !is_combo_syllable_plausible(pinyin_str)
        && is_keyboard_run(pinyin_str)
    {
        return;
    }
    let min_len = if is_complete {
        2
    } else if is_pure_init {
        4
    } else if is_combo_syllable_plausible(pinyin_str)
        && mixed_syllable_count(pinyin_str).is_some_and(|n| n >= sentence::MIN_SYLLABLES)
    {
        5
    } else {
        8
    };
    if pinyin_str.len() < min_len || !pinyin_str.is_ascii() {
        return;
    }
    if ctx
        .dict
        .lookup_english(pinyin_str)
        .iter()
        .any(|e| e.eq_ignore_ascii_case(pinyin_str))
    {
        return;
    }
    if cfg.mix_mode_enabled
        && !ctx.ascii_mode
        && boundaries.is_empty()
        && !is_complete
        && pinyin_str.len() >= 4
        && ctx.dict.is_strong_english_prefix(pinyin_str, 1, 2, 5000)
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
        ctx.dict,
        ctx.memory,
        pinyin_str,
        ctx.prev_word,
        ctx.neural_ctx,
        decode_limit,
        boundaries,
        poly_on,
        &cfg.sentence_tuning,
    );
    if sentences.is_empty() && is_complete {
        sentences = sentence::decode_two_syllables(
            ctx.dict,
            ctx.memory,
            pinyin_str,
            ctx.prev_word,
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
            recall::phrase_group_guess(ctx.dict, ctx.memory, ctx.now_secs, pinyin_str, 400)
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
                    entry.phrase_group_lift_q20 += lift;
                    adjusted = true;
                }
            }
            if adjusted {
                sentences.sort_by(sentence::cmp_sentence_entry);
            }
        }
    }

    sentences.truncate(sentence_limit);
    inject_sentence_records(
        ctx.dict,
        cfg,
        &mut state.out,
        pinyin_str,
        is_complete,
        is_two_syl_fallback,
        is_long_sentence,
        sentences,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn inject_sentence_records(
    dict: &dyn LexiconSnapshot,
    cfg: &RecallConfig,
    out: &mut RecallOutput,
    pinyin_str: &str,
    is_complete: bool,
    is_two_syl_fallback: bool,
    is_long_sentence: bool,
    sentences: Vec<SentenceEntry>,
) {
    if sentences.is_empty() {
        return;
    }
    let exact_has_credible = out.signals.exact_has_credible;
    let top_score_q20 = sentences
        .iter()
        .map(|e| e.score_q20.max(e.ref_score_q20))
        .max()
        .unwrap_or(i64::MIN);
    let top_seg_mask = sentences.first().map(|e| e.seg_mask).unwrap_or(0);
    let top_seg_count = sentences.first().map(|e| e.segment_count).unwrap_or(0);
    let top_clean_coverage = sentences.first().map(|e| e.clean_coverage).unwrap_or(false);
    let top_abbrev_edges = sentences.first().map(|e| e.abbrev_edge_count).unwrap_or(0);

    let mut kept: Vec<(SentenceEntry, bool, i64)> = Vec::new();
    let mut exact_extra_count = 0usize;
    let mut primary_count = 0usize;
    let mut secondary_count = 0usize;
    let w_milli = cfg.sentence_tuning.neural_lm_weight_milli;

    for (rank, entry) in sentences.into_iter().enumerate() {
        let already_exists = out.records().iter().any(|r| r.text == entry.text);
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
                kept.push((entry, true, raw_delta_q20));
            } else {
                if rank >= 1 && delta_q20 > cfg.sentence_delta_limit_q20 {
                    continue;
                }
                kept.push((entry, false, raw_delta_q20));
            }
        } else if exact_has_credible {
            if already_exists {
                kept.push((entry, false, raw_delta_q20));
            } else if exact_extra_count < 1 && delta_q20 <= cfg.sentence_delta_limit_q20 {
                exact_extra_count += 1;
                kept.push((entry, true, raw_delta_q20));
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
                && !is_keyboard_run(pinyin_str);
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
                kept.push((entry, false, raw_delta_q20));
            } else if is_long_sentence && secondary_count < LONG_SENTENCE_SECONDARY_CAP {
                let sec_limit_q20 = if entry.clean_coverage {
                    SENTENCE_SECONDARY_DELTA_LIMIT_Q20
                } else {
                    SENTENCE_SECONDARY_ABBREV_DELTA_LIMIT_Q20
                };
                if delta_q20 <= sec_limit_q20 {
                    secondary_count += 1;
                    kept.push((entry, true, raw_delta_q20));
                }
            }
        }
    }

    for (entry, secondary, raw_delta_q20) in kept.into_iter().rev() {
        let text = entry.text;
        let sent_ev = SentenceEvidence {
            lattice_score_q20: entry.lattice_score_q20,
            channel_penalty_q20: entry.channel_penalty_q20,
            neural_logprob: entry.neural_logprob.or(entry.neural_scored.then_some(0)),
            neural_contrib_q20: entry.neural_contrib_q20,
            phrase_group_lift_q20: entry.phrase_group_lift_q20,
            total_score_q20: entry.score_q20,
            ref_score_q20: entry.ref_score_q20,
            delta_to_top_q20: raw_delta_q20,
            abbrev_edges: entry.abbrev_edge_count,
            seg_mask: entry.seg_mask,
            spans: entry.spans,
        };
        if let Some(position) = out.position(|r| r.text == text) {
            let mut existing = out.remove_at(position);
            let upgrade_existing = (existing.source == Source::Combo
                && (existing.evidence.reasons & reason::STITCHED != 0))
                || (entry.clean_coverage
                    && matches!(existing.source, Source::Correction | Source::Fuzzy));
            existing.touch_stage(StageId::SENTENCE);
            if upgrade_existing {
                existing.source = Source::Sentence;
                existing.length.segment_count = entry.segment_count;
                existing
                    .evidence
                    .flags
                    .set(EvidenceFlags::CLEAN_COVERAGE, entry.clean_coverage);
                existing.evidence.sentence = Some(sent_ev);
                existing
                    .evidence
                    .flags
                    .set(EvidenceFlags::SECONDARY_SENTENCE, secondary);
                existing
                    .evidence
                    .flags
                    .set(EvidenceFlags::VARIANT_PREFIX, false);
                existing
                    .evidence
                    .flags
                    .set(EvidenceFlags::EXACT_DELETION, false);
            }
            if entry.strong_bigram {
                existing
                    .evidence
                    .flags
                    .set(EvidenceFlags::STRONG_TWO_CHAR, true);
            }
            out.insert_at(0, existing);
            continue;
        }
        let mut rec = CandidateRecord::new(text, Source::Sentence, StageId::SENTENCE);
        rec.length.segment_count = entry.segment_count;
        rec.evidence
            .flags
            .set(EvidenceFlags::CLEAN_COVERAGE, entry.clean_coverage);
        rec.evidence.sentence = Some(sent_ev);
        rec.evidence
            .flags
            .set(EvidenceFlags::SECONDARY_SENTENCE, secondary);
        rec.evidence
            .flags
            .set(EvidenceFlags::STRONG_TWO_CHAR, entry.strong_bigram);
        out.insert_at(0, rec);
    }
}

// 17. P2-1 多音字误读纠错通道
pub(super) fn stage_polyphone_misread(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !cfg.correction_enabled
        || !cfg.polyphone_correction_enabled
        || !space.is_full_pinyin
        || state.out.signals.suppress_pinyin_correction
        || ctx.in_compose
        || space.has_delims
        || !ctx.dict.has_polyphone_misread()
    {
        return;
    }
    let mut added_poly = 0usize;
    for entry in ctx
        .dict
        .lookup_polyphone_misread(&space.norm_str, POLYPHONE_HARD_CAP * 2)
    {
        if added_poly >= POLYPHONE_HARD_CAP {
            break;
        }
        if state.out.records().iter().any(|r| r.text == entry.word) {
            continue;
        }
        let (py_opt, py_len) = match entry.correct_pinyin {
            Some(ref cp) => (Some(Arc::<str>::from(cp.as_str())), cp.len()),
            None => (None, 0),
        };
        let rec = make_record(
            entry.word,
            Source::Correction,
            StageId::POLYPHONE_MISREAD,
            reason::POLYPHONE,
            py_opt,
            py_len,
        );
        state.out.push_record(rec);
        added_poly += 1;
    }
}

// 18. 显式隔音符全候选过滤
pub(super) fn stage_delim_consistency_prune(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if space.delim_syls.is_empty() {
        return;
    }
    let check_refs: Vec<&str> = state
        .out
        .records()
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    let mask = recall::words_match_syllable_prefix(
        ctx.dict,
        &check_refs,
        &space.delim_syls,
        space.delim_last_prefix,
    );
    let mut keep_it = mask.into_iter();
    state.out.retain_and_sync(|r| {
        let ok = keep_it.next().unwrap_or(true);
        matches!(
            r.source,
            Source::English | Source::Datetime | Source::Phrase
        ) || ok
    });
}

// 19. 前缀选段候选（PREFIX_WORD / PREFIX_CHAR）
pub(super) fn stage_prefix_compose(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if matches!(space.channel_id, ChannelId::Shuangpin { .. }) {
        if !state.out.signals.suppress_pinyin_correction
            && space.tail_code.is_empty()
            && space.primary_syllables.len() >= 2
        {
            append_prefix_compose_records(
                ctx.dict,
                ctx.memory,
                ctx.now_secs,
                &mut state.out,
                &space.primary_syllables,
                &space.pinyin_str,
                true,
                false,
                false,
            );
        }
        return;
    }

    let active_syls = ctx.compose_syls.map(|s| s.to_vec()).or_else(|| {
        split_compose_syllables_for(ctx.dict, ctx.memory, ctx.now_secs, &space.active_code)
    });
    if state.out.signals.suppress_pinyin_correction
        || !(ctx.in_compose || space.is_full_pinyin || space.combo_gate)
    {
        return;
    }
    let Some(ref syls) = active_syls else {
        return;
    };
    if syls.len() < 2 {
        return;
    }
    append_prefix_compose_records(
        ctx.dict,
        ctx.memory,
        ctx.now_secs,
        &mut state.out,
        syls,
        &space.norm_str,
        space.has_delims,
        ctx.in_compose,
        space.whole_is_single_syllable,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn append_prefix_compose_records(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    out: &mut RecallOutput,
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
                let eng_start = out
                    .position(|r| r.source == Source::English)
                    .unwrap_or(out.len());
                if let Some(pos) = out.records()[..eng_start].iter().position(|r| r.text == pw) {
                    let rec = &mut out.records_mut()[pos];
                    rec.evidence.reasons |= reason::PREFIX_WORD;
                    if common {
                        rec.evidence.reasons |= reason::COMMON_WORD;
                    }
                    if rec.length.consumed_syllables == 0 {
                        rec.length.consumed_syllables = cut as u8;
                    }
                    if rec.evidence.matched_pinyin.is_none() {
                        rec.evidence.matched_pinyin = Some(Arc::clone(&prefix_arc));
                        rec.length.pinyin_bytes = prefix_py.len().min(u16::MAX as usize) as u16;
                    }
                    rec.touch_stage(StageId::PREFIX_COMPOSE);
                    true
                } else if (in_compose || eng_start > 0 || out.is_empty()) && !out.contains_text(&pw)
                {
                    let mut r = reason::PREFIX_WORD;
                    if common {
                        r |= reason::COMMON_WORD;
                    }
                    let mut rec = make_record(
                        pw,
                        Source::Dictionary,
                        StageId::PREFIX_COMPOSE,
                        r,
                        Some(Arc::clone(&prefix_arc)),
                        prefix_py.len(),
                    );
                    rec.raw_freq.dict_layer = layer;
                    if freq > 0 {
                        rec.raw_freq.dict_freq = Some(freq);
                    }
                    rec.length.consumed_syllables = cut as u8;
                    out.insert_unique(rec);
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
        // Why: F2 废除翻页进组词后，非组词态首段单字是用户翻页选字进组词的唯一入口，不能限死 6 条。
        const PREFIX_CHAR_TAKE: usize = 160;
        let char_take = PREFIX_CHAR_TAKE;
        let mut added_chars = 0usize;
        if s0_is_initial {
            for e in recall::query_short_meta(dict, memory, now_secs, s0) {
                if added_chars >= char_take {
                    break;
                }
                if e.word.chars().count() != 1 || !e.word.chars().all(is_hanzi) {
                    continue;
                }
                if !out.contains_text(&e.word) {
                    let mut rec = make_record(
                        e.word,
                        Source::Dictionary,
                        StageId::PREFIX_COMPOSE,
                        reason::PREFIX_CHAR,
                        Some(Arc::clone(&s0_arc)),
                        s0.len(),
                    );
                    rec.length.consumed_syllables = 1;
                    out.insert_unique(rec);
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
                if !out.contains_text(&e.word) {
                    let mut rec = make_record(
                        e.word,
                        Source::Dictionary,
                        StageId::PREFIX_COMPOSE,
                        reason::PREFIX_CHAR,
                        Some(Arc::clone(&s0_arc)),
                        s0.len(),
                    );
                    rec.raw_freq.dict_layer = Some(e.layer);
                    if e.freq > 0 {
                        rec.raw_freq.dict_freq = Some(e.freq);
                    }
                    rec.length.consumed_syllables = 1;
                    out.insert_unique(rec);
                    added_chars += 1;
                }
            }
        }
    }
}

// 19b. 增量组词态边界过滤
pub(super) fn stage_compose_boundary_prune(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    _space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    let Some(rem_syls) = ctx.compose_syls else {
        return;
    };
    let max_chars = rem_syls.len().max(1);
    state.out.retain_and_sync(|r| {
        !matches!(
            r.source,
            Source::English | Source::Emoji | Source::Datetime | Source::Phrase
        ) && {
            let hc = usize::from(r.length.hanzi_chars);
            hc >= 1 && hc <= max_chars
        }
    });
}

// 20. 繁体模式转繁去重
pub(super) fn stage_trad_equiv_dedup(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    _space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !ctx.traditional_mode {
        return;
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    state.out.retain_and_sync(|r| {
        let display = if trad::is_traditional(&r.text) {
            r.text.clone()
        } else {
            trad::to_traditional(&r.text)
        };
        seen.insert(display)
    });
}

// 20b. 形态变体（Emoji 簇挂接本体词）
pub(super) fn stage_emoji_variants(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    _space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if ctx.in_compose || !cfg.emoji_enabled {
        return;
    }
    let mut variants: Vec<CandidateRecord> = Vec::new();
    let mut seen: BTreeSet<String> = state.out.records().iter().map(|r| r.text.clone()).collect();
    for r in state.out.records() {
        if r.form != Form::Text || r.source == Source::English {
            continue;
        }
        let emojis = emoji::lookup_all(&r.text);
        if emojis.is_empty() {
            continue;
        }
        for (v_idx, e) in emojis.into_iter().enumerate() {
            let text = format!("{}{e}", r.text);
            if !seen.insert(text.clone()) {
                continue;
            }
            let mut v = CandidateRecord::new(text, Source::Emoji, StageId::EMOJI_VARIANTS);
            v.form = Form::Emoji;
            v.position_hint.cluster_anchor = Some(r.text.clone());
            v.raw_freq.dict_freq = Some(100u32.saturating_sub(v_idx as u32));
            variants.push(v);
        }
    }
    for v in variants {
        state.out.push_record(v);
    }
}

// 21. 长句词长过滤（<= 10 字，整句与短语豁免）
pub(super) fn stage_max_word_len_prune(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    let phrase_pair = if state.out.position(|r| r.source == Source::Phrase).is_some() {
        lookup_phrase_effective(
            ctx.dict,
            ctx.memory,
            &space.pinyin_str,
            cfg.use_builtin_phrases,
        )
        .map(|(t, is_u)| (t.to_string(), is_u))
    } else {
        None
    };
    state.out.retain_and_sync(|r| {
        r.source == Source::Sentence || usize::from(r.length.total_chars) <= MAX_CAND_WORD_LEN
    });
    if let Some((pt, is_user_phrase)) = phrase_pair
        && !state.out.records().iter().any(|r| r.text == pt)
    {
        let pr = if is_user_phrase {
            reason::USER_PHRASE
        } else {
            0
        };
        let mut rec = make_record(pt, Source::Phrase, StageId::PHRASE, pr, None, 0);
        rec.position_hint.slot = SlotHint::PhraseHead;
        state.out.insert_at(0, rec);
    }
}

// 22. 中英驼峰混输（如 woshiEric）
pub(super) fn stage_camel_cn_en(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if ctx.in_compose {
        return;
    }
    let Some((ref cn_py, ref en_tail)) = space.camel_split else {
        return;
    };
    let cn_py = cn_py.as_str();
    let en_tail = en_tail.as_str();

    let mut cn_hits: Vec<String> = Vec::new();
    let (cn_entries, cn_exact) =
        recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, cn_py);
    let mut exact_words: Vec<String> = cn_entries
        .into_iter()
        .take(cn_exact)
        .map(|e| e.word)
        .filter(|w| !w.is_empty() && w.chars().all(is_hanzi))
        .collect();
    exact_words.sort_by_key(|w| !ctx.dict.is_common_word(w));
    let has_common_exact = exact_words.iter().any(|w| ctx.dict.is_common_word(w));
    if !has_common_exact
        && is_complete_pinyin(cn_py)
        && let Some(syls) = syllable_split_variants(cn_py, 1).into_iter().next()
        && (2..=3).contains(&syls.len())
    {
        let mut joined = String::new();
        let mut all_ok = true;
        for syl in &syls {
            let (sw, s_exact) =
                recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, syl);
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
    if is_complete_pinyin(cn_py) {
        for e in sentence::decode_meta_with_context(
            ctx.dict,
            ctx.memory,
            cn_py,
            ctx.prev_word,
            ctx.neural_ctx,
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
        for w in recall::phrase_group_guess(ctx.dict, ctx.memory, ctx.now_secs, cn_py, 0)
            .into_iter()
            .take(2)
        {
            if !cn_hits.contains(&w) {
                cn_hits.push(w);
            }
        }
    }
    if !cn_hits.is_empty() {
        let mut head: Vec<CandidateRecord> = Vec::with_capacity(cn_hits.len().min(3));
        for (idx, w) in cn_hits.into_iter().take(3).enumerate() {
            let m = format!("{w}{en_tail}");
            state.out.retain_and_sync(|r| r.text != m);
            let mut rec = make_record(
                m,
                Source::Sentence,
                StageId::CAMEL_CN_EN,
                reason::EXACT_PINYIN | reason::CREDIBLE,
                None,
                0,
            );
            rec.evidence
                .flags
                .set(EvidenceFlags::EXPLICIT_PROMOTED, true);
            rec.evidence.flags.set(EvidenceFlags::CLEAN_COVERAGE, true);
            rec.position_hint.slot = SlotHint::ExplicitPromoted;
            rec.raw_freq.dict_freq = Some(100u32.saturating_sub(idx as u32));
            head.push(rec);
        }
        state.out.splice_head(head);
    }
}

// 22b. 日期简码候选前置（最终位置）
pub(super) fn stage_datetime_head_place(
    _ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    _space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if state.datetime_seed.is_empty() {
        return;
    }
    state.out.retain_and_sync(|r| r.source != Source::Datetime);
    let seeds: Vec<CandidateRecord> = core::mem::take(&mut state.datetime_seed)
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let mut rec = CandidateRecord::new(text, Source::Datetime, StageId::DATETIME_SHORTCODE);
            rec.evidence
                .flags
                .set(EvidenceFlags::EXPLICIT_DATETIME, true);
            rec.position_hint.slot = SlotHint::DatetimeHead;
            rec.raw_freq.dict_freq = Some(100u32.saturating_sub(i as u32));
            rec
        })
        .collect();
    state.out.splice_head(seeds);
}
