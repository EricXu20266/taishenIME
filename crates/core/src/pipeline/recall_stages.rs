//! S3-1 召回段（Recall）：按固定有序阶段表 `&[RecallStage]` 驱动，产出 `RecallOutput`。
//!
//! 约束：
//! - 严格 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零浮点、零 `HashMap`/`HashSet`、零墙钟；
//! - 只读 `LexiconSnapshot` / `MemoryView`，严禁持有 `EditState`；
//! - 严禁改变阶段执行顺序（防止 R1 池状态顺序依赖引发排序漂移）；
//! - 每条产出的 `CandidateRecord` 必须带有非 `UNKNOWN` 的 `origin_stage` 与非零 `stage_mask`。

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use dict::{ComboMetaEntry, LexiconSnapshot, WordEntry};

use crate::datetime;
use crate::memory::MemoryView;
use crate::pinyin::{is_complete_pinyin, is_hanzi, is_valid_syllable, normalize_v};
use crate::ranking::{Source, reason};
use crate::recall;
use crate::sentence::SentenceTuning;

use super::channel::{ChannelId, ChannelModel, ChannelSpace, FuzzyPolicy, NoiseKind};
use super::record::{
    CandidateRecord, EvidenceFlags, LengthProfile, RawFreqProfile, RecallOutput, SlotHint, StageId,
};
use super::{
    COMPLETION_TAKE, CORR_TAKE, DecodeConfig, GEN_POOL_CAP, GEN_SUFFICIENT_COUNT,
    RANKING_CANDIDATE_BUDGET, lookup_phrase_effective, user_short_hit,
};

/// 召回段只读配置（严禁包含 `page_size` / `max_pages` / `cluster_slot_limit` / `sort_mode`）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct RecallConfig {
    pub fuzzy_flags: u32,
    pub correction_enabled: bool,
    pub polyphone_correction_enabled: bool,
    pub mix_mode_enabled: bool,
    pub completion_enabled: bool,
    pub phrase_enabled: bool,
    pub emoji_enabled: bool,
    pub use_builtin_phrases: bool,
    pub credible_exact_freq: u32,
    pub english_prefix_demote_oov: u32,
    pub sentence_delta_limit_q20: i64,
    pub sentence_abbrev_delta_limit_q20: i64,
    pub sentence_lm_floor_q20: i64,
    pub neural_sentence_lm_floor_q20: i64,
    pub sentence_tuning: SentenceTuning,
}

impl RecallConfig {
    #[inline]
    pub fn from_decode_config(cfg: &DecodeConfig) -> Self {
        Self {
            fuzzy_flags: cfg.fuzzy_flags,
            correction_enabled: cfg.correction_enabled,
            polyphone_correction_enabled: cfg.polyphone_correction_enabled,
            mix_mode_enabled: cfg.mix_mode_enabled,
            completion_enabled: cfg.completion_enabled,
            phrase_enabled: cfg.phrase_enabled,
            emoji_enabled: cfg.emoji_enabled,
            use_builtin_phrases: cfg.use_builtin_phrases,
            credible_exact_freq: cfg.credible_exact_freq,
            english_prefix_demote_oov: cfg.english_prefix_demote_oov,
            sentence_delta_limit_q20: cfg.sentence_delta_limit_q20,
            sentence_abbrev_delta_limit_q20: cfg.sentence_abbrev_delta_limit_q20,
            sentence_lm_floor_q20: cfg.sentence_lm_floor_q20,
            neural_sentence_lm_floor_q20: cfg.neural_sentence_lm_floor_q20,
            sentence_tuning: cfg.sentence_tuning,
        }
    }
}

/// 召回段只读上下文（物理隔离 `EditState`）。
pub(crate) struct RecallCtx<'a> {
    pub dict: &'a dyn LexiconSnapshot,
    pub memory: &'a dyn MemoryView,
    pub now_secs: i64,
    pub datetime_unix_secs: Option<i64>,
    pub ascii_mode: bool,
    pub traditional_mode: bool,
    pub in_compose: bool,
    pub compose_syls: Option<&'a [String]>,
    pub compose_char_first: bool,
    pub compose_chars_empty: bool,
    pub prev_word: Option<&'a str>,
    pub neural_ctx: Option<&'a str>,
}

/// 召回执行期工作态：承载 `RecallOutput` 与跨子阶段共享的中间信号。
#[derive(Default)]
pub(crate) struct RecallWorkState {
    pub out: RecallOutput,
    pub exact_len: usize,
    pub exact_saturated: bool,
    pub eng_hits: Vec<String>,
    pub looks_like_english_word: bool,
    pub datetime_seed: Vec<String>,
}

/// 单个召回阶段描述符。
pub(crate) struct RecallStage {
    pub id: StageId,
    pub run:
        fn(&RecallCtx<'_>, &RecallConfig, &dyn ChannelModel, &ChannelSpace, &mut RecallWorkState),
}

/// 前半段召回阶段表（阶段 `0..=14`，严格保持原执行次序）。
pub(crate) const RECALL_STAGES_PART1: &[RecallStage] = &[
    RecallStage {
        id: StageId::DATETIME_SHORTCODE,
        run: stage_datetime_shortcode_seed,
    },
    RecallStage {
        id: StageId::DICT_EXACT_AND_PREFIX,
        run: stage_dict_exact_and_prefix,
    },
    RecallStage {
        id: StageId::ENGLISH_PRECHECK,
        run: stage_english_precheck,
    },
    RecallStage {
        id: StageId::COMPLETION,
        run: stage_completion,
    },
    RecallStage {
        id: StageId::NATIVE_TRAD,
        run: stage_native_trad,
    },
    RecallStage {
        id: StageId::PHRASE,
        run: stage_phrase,
    },
    RecallStage {
        id: StageId::COMBO,
        run: stage_combo,
    },
    RecallStage {
        id: StageId::FUZZY,
        run: stage_fuzzy,
    },
    RecallStage {
        id: StageId::CORR_SPELLING,
        run: stage_corr_spelling,
    },
    RecallStage {
        id: StageId::CORR_TWO_LETTER,
        run: stage_corr_two_letter,
    },
    RecallStage {
        id: StageId::CORR_DELETION,
        run: stage_corr_deletion,
    },
    RecallStage {
        id: StageId::CORR_NEIGHBOR,
        run: stage_corr_neighbor,
    },
    RecallStage {
        id: StageId::CORR_INSERTION,
        run: stage_corr_insertion,
    },
    RecallStage {
        id: StageId::CORR_MISTAKE,
        run: stage_corr_mistake,
    },
];

/// 后半段召回阶段表（阶段 `14b..=22b`，含整句、前缀选段与召回出口收口剪枝）。
pub(crate) const RECALL_STAGES_PART2: &[RecallStage] = &[
    RecallStage {
        id: StageId::DATETIME_PINYIN,
        run: super::recall_post::stage_datetime_pinyin,
    },
    RecallStage {
        id: StageId::ENGLISH_MIX,
        run: super::recall_post::stage_english_mix,
    },
    RecallStage {
        id: StageId::SENTENCE,
        run: super::recall_post::stage_sentence,
    },
    RecallStage {
        id: StageId::POLYPHONE_MISREAD,
        run: super::recall_post::stage_polyphone_misread,
    },
    RecallStage {
        id: StageId::DELIM_CONSISTENCY_PRUNE,
        run: super::recall_post::stage_delim_consistency_prune,
    },
    RecallStage {
        id: StageId::PREFIX_COMPOSE,
        run: super::recall_post::stage_prefix_compose,
    },
    RecallStage {
        id: StageId::COMPOSE_BOUNDARY_PRUNE,
        run: super::recall_post::stage_compose_boundary_prune,
    },
    RecallStage {
        id: StageId::TRAD_EQUIV_DEDUP,
        run: super::recall_post::stage_trad_equiv_dedup,
    },
    RecallStage {
        id: StageId::EMOJI_VARIANTS,
        run: super::recall_post::stage_emoji_variants,
    },
    RecallStage {
        id: StageId::MAX_WORD_LEN_PRUNE,
        run: super::recall_post::stage_max_word_len_prune,
    },
    RecallStage {
        id: StageId::CAMEL_CN_EN,
        run: super::recall_post::stage_camel_cn_en,
    },
    RecallStage {
        id: StageId::DATETIME_HEAD_PLACE,
        run: super::recall_post::stage_datetime_head_place,
    },
];

/// 双拼信道专用有序阶段表（保持双拼既有阶段顺序：词库 -> 空池模糊音 -> 尾码 -> 英文预判 -> 音节格整句 -> 英文混输 -> 前缀选段 -> 出口收口）。
pub(crate) const RECALL_STAGES_SHUANGPIN: &[RecallStage] = &[
    RecallStage {
        id: StageId::DICT_EXACT_AND_PREFIX,
        run: stage_dict_exact_and_prefix,
    },
    RecallStage {
        id: StageId::FUZZY,
        run: stage_fuzzy,
    },
    RecallStage {
        id: StageId::SHUANGPIN_TAIL,
        run: stage_shuangpin_tail,
    },
    RecallStage {
        id: StageId::ENGLISH_PRECHECK,
        run: stage_english_precheck,
    },
    RecallStage {
        id: StageId::SENTENCE,
        run: super::recall_post::stage_sentence,
    },
    RecallStage {
        id: StageId::ENGLISH_MIX,
        run: super::recall_post::stage_english_mix,
    },
    RecallStage {
        id: StageId::PREFIX_COMPOSE,
        run: super::recall_post::stage_prefix_compose,
    },
    RecallStage {
        id: StageId::TRAD_EQUIV_DEDUP,
        run: super::recall_post::stage_trad_equiv_dedup,
    },
    RecallStage {
        id: StageId::EMOJI_VARIANTS,
        run: super::recall_post::stage_emoji_variants,
    },
    RecallStage {
        id: StageId::MAX_WORD_LEN_PRUNE,
        run: super::recall_post::stage_max_word_len_prune,
    },
];

/// 统一召回入口：按固定顺序执行全量阶段表并产出 `RecallOutput`。
pub(crate) fn recall_candidates(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
) -> RecallOutput {
    let mut state = RecallWorkState::default();
    if matches!(space.channel_id, ChannelId::Shuangpin { .. }) {
        for stage in RECALL_STAGES_SHUANGPIN {
            if space.stage_enabled(stage.id) {
                (stage.run)(ctx, cfg, channel, space, &mut state);
            }
        }
        return state.out;
    }
    for stage in RECALL_STAGES_PART1 {
        if space.stage_enabled(stage.id) {
            (stage.run)(ctx, cfg, channel, space, &mut state);
        }
    }
    state.out.truncate_and_sync(RANKING_CANDIDATE_BUDGET);
    for stage in RECALL_STAGES_PART2 {
        if space.stage_enabled(stage.id) {
            (stage.run)(ctx, cfg, channel, space, &mut state);
        }
    }
    state.out
}

#[inline]
pub(super) fn make_record(
    text: String,
    source: Source,
    origin_stage: StageId,
    reasons: u32,
    pinyin: Option<Arc<str>>,
    pinyin_bytes: usize,
) -> CandidateRecord {
    let mut rec = CandidateRecord::new(text, source, origin_stage);
    rec.evidence.reasons = reasons;
    rec.evidence.matched_pinyin = pinyin;
    rec.length.pinyin_bytes = pinyin_bytes.min(u16::MAX as usize) as u16;
    rec
}

// 0. 日期/时间/星期/农历简码种子
fn stage_datetime_shortcode_seed(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if ctx.in_compose || space.has_delims {
        return;
    }
    if let Some(ts) = ctx.datetime_unix_secs
        && let Some(cands) = datetime::shortcode_candidates_at(&space.pinyin_str, ts)
        && !user_short_hit(ctx.memory, &space.pinyin_str)
    {
        state.datetime_seed = cands;
    }
}

// 1 & 2. 词库精确/前缀直出 + 精确段可信度判定
fn stage_dict_exact_and_prefix(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if matches!(space.channel_id, ChannelId::Shuangpin { .. }) {
        let mut exact_has_credible = false;
        for path in &space.paths {
            let (mut entries, mut exact_len) =
                recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &path.pinyin);
            if path.syllables.len() >= 2 {
                let word_refs: Vec<&str> = entries.iter().map(|e| e.word.as_str()).collect();
                let mask = recall::words_match_syllable_prefix(
                    ctx.dict,
                    &word_refs,
                    &path.syllables,
                    false,
                );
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
            let norm_fp = normalize_v(&path.pinyin);
            let exact_freqs = ctx.dict.exact_word_freqs(&norm_fp, &exact_texts);
            for (idx, e) in entries.into_iter().enumerate() {
                if state.out.contains_text(&e.word) {
                    continue;
                }
                let is_exact = idx < exact_len;
                let mut reasons = if is_exact {
                    reason::EXACT_PINYIN
                } else {
                    reason::PREFIX_EXT
                };
                let py = if is_exact {
                    path.exact_pinyin_override.clone()
                } else {
                    None
                };
                let mut rec = make_record(
                    e.word,
                    Source::Dictionary,
                    StageId::DICT_EXACT_AND_PREFIX,
                    reasons,
                    py,
                    e.pinyin_len,
                );
                rec.raw_freq.dict_layer = Some(e.layer);
                if e.freq > 0 {
                    rec.raw_freq.dict_freq = Some(e.freq);
                }
                if is_exact {
                    let fopt = exact_freqs.get(idx).copied().flatten();
                    let is_user = ctx.memory.is_user_word(&rec.text);
                    let is_common = ctx.dict.is_common_word(&rec.text);
                    let is_high_freq = fopt.is_some_and(|f| f >= cfg.credible_exact_freq);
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
                        rec.raw_freq.exact_key_freq = Some(f);
                    }
                    let is_pure_hanzi =
                        !rec.text.is_empty() && rec.length.hanzi_chars == rec.length.total_chars;
                    if (is_user || is_common || is_high_freq) && is_pure_hanzi {
                        reasons |= reason::CREDIBLE;
                        exact_has_credible = true;
                    }
                    rec.evidence.reasons = reasons;
                }
                state.out.insert_unique(rec);
            }
        }
        state.out.signals.exact_has_credible = exact_has_credible;
        return;
    }

    let (mut dict_entries, mut exact_len) =
        recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &space.pinyin_str);
    if !space.delim_syls.is_empty() {
        let word_refs: Vec<&str> = dict_entries.iter().map(|e| e.word.as_str()).collect();
        let mask = recall::words_match_syllable_prefix(
            ctx.dict,
            &word_refs,
            &space.delim_syls,
            space.delim_last_prefix,
        );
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

    state.exact_len = exact_len;
    state.exact_saturated = space.exact_n >= 2
        && dict_entries
            .iter()
            .take(exact_len.min(5))
            .any(|e| e.word.chars().filter(|c| is_hanzi(*c)).count() == space.exact_n);

    for (i, e) in dict_entries.into_iter().enumerate() {
        let r = if i < exact_len {
            reason::EXACT_PINYIN
        } else {
            reason::PREFIX_EXT
        };
        let mut rec = make_record(
            e.word,
            Source::Dictionary,
            StageId::DICT_EXACT_AND_PREFIX,
            r,
            e.pinyin,
            e.pinyin_len,
        );
        rec.raw_freq = RawFreqProfile {
            dict_freq: (e.freq > 0).then_some(e.freq),
            exact_key_freq: None,
            dict_layer: Some(e.layer),
        };
        state.out.push_record(rec);
    }

    let mut credible_found = false;
    for rec in state.out.records_mut().iter_mut().take(exact_len) {
        let freq_opt = ctx.dict.exact_word_freq(&space.norm_str, &rec.text);
        let is_user = ctx.memory.is_user_word(&rec.text);
        let is_common = ctx.dict.is_common_word(&rec.text);
        let is_high_freq = freq_opt.is_some_and(|f| f >= cfg.credible_exact_freq);
        if is_user {
            rec.evidence.reasons |= reason::USER_WORD;
        }
        if is_common {
            rec.evidence.reasons |= reason::COMMON_WORD;
        }
        if is_high_freq {
            rec.evidence.reasons |= reason::HIGH_FREQ;
        }
        if let Some(f) = freq_opt {
            rec.raw_freq.exact_key_freq = Some(f);
        }
        let is_pure_hanzi =
            !rec.text.is_empty() && rec.length.hanzi_chars == rec.length.total_chars;
        let user_exact_credible = is_user
            && (space.is_full_pinyin
                || (rec.raw_freq.dict_layer == Some(0)
                    && rec.raw_freq.dict_freq.unwrap_or(0) >= 2));
        if (user_exact_credible || is_common || is_high_freq) && is_pure_hanzi {
            rec.evidence.reasons |= reason::CREDIBLE;
            credible_found = true;
        }
    }
    state.out.signals.exact_has_credible = credible_found;
}

// 3. 英文精确命中预判
fn stage_english_precheck(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if matches!(space.channel_id, ChannelId::Shuangpin { .. }) {
        let code = space.active_code.as_str();
        let eng_raw: Vec<String> = if cfg.mix_mode_enabled
            && !ctx.ascii_mode
            && !code.is_empty()
            && code.chars().all(|c| c.is_ascii_alphabetic())
        {
            ctx.dict.lookup_english(code)
        } else {
            Vec::new()
        };
        let has_exact_eng =
            code.chars().count() >= 3 && eng_raw.iter().any(|e| e.eq_ignore_ascii_case(code));
        state.eng_hits = eng_raw;
        state.looks_like_english_word = has_exact_eng;
        state.out.signals.suppress_pinyin_correction =
            has_exact_eng && !space.raw_code_is_pinyin_like;
        return;
    }

    let py = space.pinyin_str.as_str();
    let eng_hits: Vec<String> = if cfg.mix_mode_enabled
        && !ctx.ascii_mode
        && !py.is_empty()
        && py.chars().all(|c| c.is_ascii_alphabetic())
    {
        ctx.dict.lookup_english(py)
    } else {
        Vec::new()
    };
    let looks_like_english_word =
        py.chars().count() >= 3 && eng_hits.iter().any(|e| e.eq_ignore_ascii_case(py));
    let dict_has_credible_mixed = !space.is_full_pinyin
        && crate::pinyin::split_first_syllable(&space.norm_str).is_some_and(|(syl, rest)| {
            syl.len() >= 2 && !rest.is_empty() && !rest.starts_with('y') && !rest.starts_with('w')
        })
        && state.out.records().iter().take(5).any(|rec| {
            !rec.text.is_empty()
                && rec.length.hanzi_chars == rec.length.total_chars
                && (ctx.dict.is_common_word(&rec.text)
                    || (rec.raw_freq.dict_layer == Some(0)
                        && rec.raw_freq.dict_freq.unwrap_or(0) >= 2
                        && ctx.memory.is_user_word(&rec.text)))
        });
    state.eng_hits = eng_hits;
    state.looks_like_english_word = looks_like_english_word;
    state.out.signals.dict_has_credible_mixed = dict_has_credible_mixed;
    state.out.signals.suppress_pinyin_correction = looks_like_english_word
        && !state.out.signals.exact_has_credible
        && !dict_has_credible_mixed;
}

// 4. 前缀补全（Completion）
fn stage_completion(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    let completion_entries: Vec<WordEntry> = if ctx.in_compose
        || state.exact_saturated
        || !cfg.completion_enabled
    {
        Vec::new()
    } else {
        recall::completion_candidates_meta(ctx.dict, ctx.memory, &space.pinyin_str, COMPLETION_TAKE)
    };
    for e in completion_entries {
        if let Some(rec) = state.out.find_mut(&e.word) {
            rec.source = Source::Completion;
            rec.evidence.reasons |= reason::COMPLETION;
            rec.touch_stage(StageId::COMPLETION);
            if e.pinyin.is_some() {
                rec.evidence.matched_pinyin = e.pinyin;
                rec.length.pinyin_bytes = e.pinyin_len.min(u16::MAX as usize) as u16;
            }
            if rec.raw_freq.dict_freq.is_none() && e.freq > 0 {
                rec.raw_freq.dict_freq = Some(e.freq);
            }
        } else {
            let mut rec = make_record(
                e.word,
                Source::Completion,
                StageId::COMPLETION,
                reason::COMPLETION,
                e.pinyin,
                e.pinyin_len,
            );
            rec.raw_freq.dict_layer = Some(e.layer);
            if e.freq > 0 {
                rec.raw_freq.dict_freq = Some(e.freq);
            }
            state.out.insert_unique(rec);
        }
    }
}

// 5. 繁体模式补充原生繁体词条
fn stage_native_trad(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !ctx.traditional_mode {
        return;
    }
    for e in recall::query_trad_meta(ctx.dict, &space.pinyin_str) {
        if state.out.contains_text(&e.word) {
            continue;
        }
        let r = if e.pinyin.is_some() {
            reason::EXACT_PINYIN
        } else {
            reason::PREFIX_EXT
        };
        let mut rec = make_record(
            e.word,
            Source::Dictionary,
            StageId::NATIVE_TRAD,
            r,
            e.pinyin,
            e.pinyin_len,
        );
        rec.raw_freq.dict_layer = Some(e.layer);
        state.out.insert_unique(rec);
    }
}

// 6. 快捷短语
fn stage_phrase(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if ctx.in_compose || !cfg.phrase_enabled {
        return;
    }
    if let Some((text, is_user_phrase)) = lookup_phrase_effective(
        ctx.dict,
        ctx.memory,
        &space.pinyin_str,
        cfg.use_builtin_phrases,
    ) {
        let insert_at = recall::user_word_count(ctx.memory, ctx.now_secs, &space.pinyin_str)
            .min(state.out.len());
        let phrase_reason = if is_user_phrase {
            reason::USER_PHRASE
        } else {
            0
        };
        let mut rec = make_record(
            text.to_string(),
            Source::Phrase,
            StageId::PHRASE,
            phrase_reason,
            None,
            0,
        );
        rec.position_hint.slot = SlotHint::PhraseHead;
        state.out.insert_at(insert_at, rec);
    }
}

// 7. 简拼 / 缩写+全拼 / 混拼
fn stage_combo(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if space.is_full_pinyin {
        return;
    }
    let py = space.pinyin_str.as_str();
    let py_chars = py.chars().count();
    let push_combo = |out: &mut RecallOutput, entries: Vec<ComboMetaEntry>| {
        for e in entries {
            if space.short_common_only
                && !ctx.dict.is_common_word(&e.word)
                && !ctx.memory.is_user_word(&e.word)
            {
                continue;
            }
            if !space.combo_gate && e.word.chars().count() > py_chars + 1 {
                continue;
            }
            if out.contains_text(&e.word) {
                continue;
            }
            let r = if e.is_common_for_key {
                reason::COMMON_WORD
            } else {
                0
            };
            let mut rec = make_record(e.word, Source::Combo, StageId::COMBO, r, None, 0);
            rec.evidence
                .flags
                .set(EvidenceFlags::COMBO_COMMON_CHECKED, true);
            if e.freq > 0 {
                rec.raw_freq.dict_freq = Some(e.freq);
            }
            out.insert_unique(rec);
        }
    };

    if space.has_vowel && py.len() >= 3 {
        push_combo(
            &mut state.out,
            recall::query_abbrev_full_meta(ctx.dict, ctx.memory, py),
        );
    }
    push_combo(
        &mut state.out,
        recall::query_short_meta(ctx.dict, ctx.memory, ctx.now_secs, py),
    );
    if state.out.len() < GEN_POOL_CAP {
        push_combo(
            &mut state.out,
            recall::query_mixed_meta(ctx.dict, ctx.memory, py),
        );
    }
    if !space.has_vowel && state.out.len() < GEN_POOL_CAP {
        push_combo(
            &mut state.out,
            recall::query_abbrev_full_meta(ctx.dict, ctx.memory, py),
        );
    }
}

// 8. 模糊音容错
fn stage_fuzzy(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if cfg.fuzzy_flags == 0 {
        return;
    }
    match space.fuzzy_policy {
        FuzzyPolicy::AlwaysWithShort => {
            if !space.is_full_pinyin {
                return;
            }
        }
        FuzzyPolicy::EmptyPoolFallbackOnly => {
            if !state.out.is_empty() {
                return;
            }
        }
    }
    if space.fuzzy_policy == FuzzyPolicy::EmptyPoolFallbackOnly {
        for v in channel.noise_variants(space, NoiseKind::Fuzzy) {
            let (entries, _) =
                recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
            for e in entries {
                if state.out.contains_text(&e.word) {
                    continue;
                }
                let mut rec = make_record(
                    e.word,
                    Source::Fuzzy,
                    StageId::FUZZY,
                    0,
                    e.pinyin,
                    e.pinyin_len,
                );
                rec.raw_freq.dict_layer = Some(e.layer);
                if e.freq > 0 {
                    rec.raw_freq.dict_freq = Some(e.freq);
                }
                state.out.insert_unique(rec);
            }
        }
        return;
    }

    for v in channel.noise_variants(space, NoiseKind::Fuzzy) {
        let v_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let v_len = v.pinyin.len();
        let (v_entries, v_exact) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
        for (idx, e) in v_entries.into_iter().enumerate() {
            if state.out.contains_text(&e.word) {
                continue;
            }
            let mut rec = make_record(
                e.word,
                Source::Fuzzy,
                StageId::FUZZY,
                0,
                Some(Arc::clone(&v_arc)),
                v_len,
            );
            rec.evidence
                .flags
                .set(EvidenceFlags::VARIANT_PREFIX, idx >= v_exact);
            state.out.insert_unique(rec);
        }
        for e in recall::query_short_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin) {
            if state.out.contains_text(&e.word) {
                continue;
            }
            let mut rec = make_record(
                e.word,
                Source::Fuzzy,
                StageId::FUZZY,
                0,
                Some(Arc::clone(&v_arc)),
                v_len,
            );
            rec.evidence.flags.set(EvidenceFlags::VARIANT_PREFIX, true);
            state.out.insert_unique(rec);
        }
    }
}

// 8b. 双拼奇数码尾声母与单键展开召回
fn stage_shuangpin_tail(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    _channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if space.tail_code.is_empty() {
        return;
    }
    if !space.pinyin_str.is_empty()
        && let Some(ref tail_init) = space.tail_initial
    {
        let mut prefix_syls = space.primary_syllables.clone();
        prefix_syls.push(tail_init.clone());
        let combined = format!("{}{tail_init}", space.pinyin_str);
        let (entries, _) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &combined);
        let word_refs: Vec<&str> = entries.iter().map(|e| e.word.as_str()).collect();
        let mask = recall::words_match_syllable_prefix(ctx.dict, &word_refs, &prefix_syls, true);
        for (e, keep) in entries.into_iter().zip(mask) {
            if !keep || state.out.contains_text(&e.word) {
                continue;
            }
            let mut rec = make_record(
                e.word,
                Source::Dictionary,
                StageId::SHUANGPIN_TAIL,
                reason::PREFIX_EXT,
                None,
                e.pinyin_len,
            );
            rec.raw_freq.dict_layer = Some(e.layer);
            if e.freq > 0 {
                rec.raw_freq.dict_freq = Some(e.freq);
            }
            state.out.insert_unique(rec);
        }
    }
    let single_key_complete = space.pinyin_str.is_empty() && is_complete_pinyin(&space.active_code);
    for fp in &space.tail_decoded_pinyins {
        let (entries, exact_len) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, fp);
        for (idx, e) in entries.into_iter().enumerate() {
            if state.out.contains_text(&e.word) {
                continue;
            }
            let is_single_exact =
                single_key_complete && idx < exact_len && fp == &space.active_code;
            let reasons = if is_single_exact {
                reason::EXACT_PINYIN
            } else {
                reason::PREFIX_EXT
            };
            let py = if is_single_exact { e.pinyin } else { None };
            let mut rec = make_record(
                e.word,
                Source::Dictionary,
                StageId::SHUANGPIN_TAIL,
                reasons,
                py,
                e.pinyin_len,
            );
            rec.raw_freq.dict_layer = Some(e.layer);
            if e.freq > 0 {
                rec.raw_freq.dict_freq = Some(e.freq);
            }
            state.out.insert_unique(rec);
        }
    }
}

// 9. 拼写纠错（spelling_variants）
fn stage_corr_spelling(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !cfg.correction_enabled
        || state.out.signals.suppress_pinyin_correction
        || !(state.out.len() < GEN_SUFFICIENT_COUNT
            || (!state.out.signals.exact_has_credible && !is_valid_syllable(&space.norm_str)))
    {
        return;
    }
    let eng_strong_prefix = cfg.mix_mode_enabled
        && ctx
            .dict
            .is_strong_english_prefix(&space.norm_str, 1, 2, 5000);
    for v in channel.noise_variants(space, NoiseKind::Spelling) {
        let is_same_len_single = v.pinyin.len() == space.norm_str.len()
            && is_valid_syllable(&v.pinyin)
            && !eng_strong_prefix;
        let v_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let v_len = v.pinyin.len();
        let (v_entries, v_exact) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
        let take_n = if is_same_len_single {
            v_exact.clamp(CORR_TAKE, 6)
        } else {
            CORR_TAKE
        };
        for (idx, e) in v_entries.into_iter().take(take_n).enumerate() {
            if state.out.contains_text(&e.word) {
                continue;
            }
            let mut rec = make_record(
                e.word,
                Source::Correction,
                StageId::CORR_SPELLING,
                0,
                Some(Arc::clone(&v_arc)),
                v_len,
            );
            rec.evidence
                .flags
                .set(EvidenceFlags::VARIANT_PREFIX, idx >= v_exact);
            rec.evidence.flags.set(
                EvidenceFlags::EXACT_SPELLING_SINGLE,
                is_same_len_single && idx < v_exact,
            );
            state.out.insert_unique(rec);
        }
    }
}

// 10. 2 字母高频手滑白名单
fn stage_corr_two_letter(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !cfg.correction_enabled
        || state.out.signals.suppress_pinyin_correction
        || ctx.in_compose
        || space.has_delims
        || space.pinyin_str.len() != 2
    {
        return;
    }
    for v in channel.noise_variants(space, NoiseKind::TwoLetterTypo) {
        let Some(target_word) = v.target_word else {
            continue;
        };
        if state.out.contains_text(target_word) {
            continue;
        }
        let py_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let mut rec = make_record(
            target_word.to_string(),
            Source::Correction,
            StageId::CORR_TWO_LETTER,
            0,
            Some(py_arc),
            v.pinyin.len(),
        );
        rec.evidence.flags.set(EvidenceFlags::TWO_LETTER_TYPO, true);
        state.out.insert_unique(rec);
    }
}

// 11. 多打字母删字容错（deletion_variants）
fn stage_corr_deletion(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !cfg.correction_enabled
        || state.out.signals.suppress_pinyin_correction
        || !space.has_vowel
        || space.has_delims
        || (space.is_full_pinyin && state.exact_len > 0)
        || !(state.out.len() < GEN_SUFFICIENT_COUNT
            || (space.is_full_pinyin
                && !state.out.signals.exact_has_credible
                && state.out.len() < GEN_POOL_CAP))
    {
        return;
    }
    for v in channel.noise_variants(space, NoiseKind::Deletion) {
        let v_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let v_len = v.pinyin.len();
        let v_norm = normalize_v(&v.pinyin.to_lowercase());
        let (v_entries, v_exact) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
        let take_len = if v_exact > 0 {
            v_exact.min(CORR_TAKE * 2)
        } else {
            v_entries.len().min(CORR_TAKE)
        };
        for (idx, e) in v_entries.into_iter().take(take_len).enumerate() {
            if v_exact == 0
                && space.input_syl_count >= 2
                && e.word.chars().filter(|ch| is_hanzi(*ch)).count() != space.input_syl_count
            {
                continue;
            }
            let fopt = if v_exact > 0 {
                ctx.dict.exact_word_freq(&v_norm, &e.word)
            } else {
                None
            };
            if state.out.contains_text(&e.word) {
                continue;
            }
            let mut r = 0u32;
            if fopt.is_some_and(|f| f >= cfg.credible_exact_freq) {
                r |= reason::HIGH_FREQ;
            }
            let mut rec = make_record(
                e.word,
                Source::Correction,
                StageId::CORR_DELETION,
                r,
                Some(Arc::clone(&v_arc)),
                v_len,
            );
            rec.raw_freq.exact_key_freq = fopt;
            rec.evidence
                .flags
                .set(EvidenceFlags::EXACT_DELETION, idx < v_exact);
            rec.evidence
                .flags
                .set(EvidenceFlags::VARIANT_PREFIX, idx >= v_exact);
            state.out.insert_unique(rec);
        }
    }
}

// 12. 邻键/相邻交换纠错（correction_variants）
fn stage_corr_neighbor(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !cfg.correction_enabled
        || state.out.signals.suppress_pinyin_correction
        || !(state.out.len() < GEN_POOL_CAP
            || (space.is_full_pinyin && !state.out.signals.exact_has_credible))
    {
        return;
    }
    let variants = channel.noise_variants(space, NoiseKind::NeighborSwap);
    if variants.is_empty() {
        return;
    }
    let has_dict_or_combo = state
        .out
        .records()
        .iter()
        .any(|r| matches!(r.source, Source::Dictionary | Source::Combo));
    let mut corr_cands: Vec<(String, Arc<str>, bool, bool)> = Vec::new();
    let mut corr_seen: BTreeSet<String> = BTreeSet::new();
    for v in variants {
        let v_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let (v_entries, v_exact) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
        for (idx, e) in v_entries.into_iter().take(CORR_TAKE * 2).enumerate() {
            let is_prefix = idx >= v_exact;
            if is_prefix
                && space.input_syl_count >= 2
                && e.word.chars().filter(|ch| is_hanzi(*ch)).count() != space.input_syl_count
            {
                continue;
            }
            if corr_seen.insert(e.word.clone()) {
                corr_cands.push((e.word, Arc::clone(&v_arc), is_prefix, false));
            }
        }
        if cfg.fuzzy_flags != 0 {
            for fv in channel.fuzzy_for_variant(&v.pinyin, cfg.fuzzy_flags) {
                let fv_arc: Arc<str> = Arc::from(fv.as_str());
                let (fv_entries, fv_exact) =
                    recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &fv);
                for e in fv_entries.into_iter().take(fv_exact.min(CORR_TAKE)) {
                    if corr_seen.insert(e.word.clone()) {
                        corr_cands.push((e.word, Arc::clone(&fv_arc), false, true));
                    }
                }
            }
        }
    }
    let full_dict_ready = ctx.dict.full_key_count() >= 1000;
    let allow_sys_exact = !space.is_full_pinyin
        && !state.out.signals.exact_has_credible
        && !has_dict_or_combo
        && !(cfg.mix_mode_enabled
            && ctx
                .dict
                .is_strong_english_prefix(&space.norm_str, 1, 2, 5000));
    let mut scored_corr: Vec<(String, Arc<str>, bool, bool, u32)> = corr_cands
        .into_iter()
        .map(|(w, py, is_prefix, is_fuzzy)| {
            let is_comm = ctx.dict.is_common_word(&w);
            let exact_freq = if !is_prefix && !is_fuzzy && !is_comm && allow_sys_exact {
                let py_norm = normalize_v(&py.to_lowercase());
                ctx.dict.exact_word_freq(&py_norm, &w).unwrap_or(0)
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
        a.2
            .cmp(&b.2)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| b.4.cmp(&a.4))
            // 同前缀同常用同频按词文本字典序决胜（take(3) 前跨进程确定性）
            .then_with(|| a.0.cmp(&b.0))
    });
    for (w, py, is_prefix, _, exact_freq) in scored_corr.into_iter().take(3) {
        let py_len = py.len();
        if !state.out.contains_text(&w) {
            let mut rec = make_record(
                w,
                Source::Correction,
                StageId::CORR_NEIGHBOR,
                0,
                Some(py),
                py_len,
            );
            rec.evidence
                .flags
                .set(EvidenceFlags::VARIANT_PREFIX, is_prefix);
            if exact_freq > 0 {
                rec.raw_freq.exact_key_freq = Some(exact_freq);
            }
            state.out.insert_unique(rec);
        } else if !is_prefix
            && let Some(existing) = state.out.records_mut().iter_mut().find(|r| {
                r.text == w
                    && r.source == Source::Correction
                    && r.evidence.flags.has(EvidenceFlags::VARIANT_PREFIX)
            })
        {
            existing.evidence.matched_pinyin = Some(py);
            existing.length = LengthProfile::from_text(
                &existing.text,
                py_len,
                existing.length.segment_count,
                existing.length.consumed_syllables,
            );
            existing
                .evidence
                .flags
                .set(EvidenceFlags::VARIANT_PREFIX, false);
            existing.touch_stage(StageId::CORR_NEIGHBOR);
        }
    }
}

// 13. 漏打字母容错（insertion_variants）
fn stage_corr_insertion(
    ctx: &RecallCtx<'_>,
    cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    let input_unlikely = !space.is_full_pinyin
        || (!state.out.signals.exact_has_credible
            && state
                .out
                .records()
                .iter()
                .take(5)
                .all(|r| !ctx.dict.is_common_word(&r.text)));
    let head_has_common = state
        .out
        .records()
        .iter()
        .any(|r| r.source == Source::Correction && ctx.dict.is_common_word(&r.text))
        || state
            .out
            .records()
            .iter()
            .take(3)
            .any(|r| ctx.dict.is_common_word(&r.text));
    if !cfg.correction_enabled
        || state.out.signals.suppress_pinyin_correction
        || !input_unlikely
        || head_has_common
        || state.out.len() >= GEN_POOL_CAP
    {
        return;
    }
    for v in channel.noise_variants(space, NoiseKind::Insertion) {
        let v_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let v_len = v.pinyin.len();
        let (v_entries, v_exact) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
        for (idx, e) in v_entries.into_iter().take(CORR_TAKE).enumerate() {
            if state.out.contains_text(&e.word) {
                continue;
            }
            let mut rec = make_record(
                e.word,
                Source::Correction,
                StageId::CORR_INSERTION,
                0,
                Some(Arc::clone(&v_arc)),
                v_len,
            );
            rec.evidence
                .flags
                .set(EvidenceFlags::VARIANT_PREFIX, idx >= v_exact);
            state.out.insert_unique(rec);
        }
    }
}

// 14. 易错读音提示（mistake）
fn stage_corr_mistake(
    ctx: &RecallCtx<'_>,
    _cfg: &RecallConfig,
    channel: &dyn ChannelModel,
    space: &ChannelSpace,
    state: &mut RecallWorkState,
) {
    if !space.is_full_pinyin
        || state.out.signals.suppress_pinyin_correction
        || state.out.len() >= GEN_SUFFICIENT_COUNT
    {
        return;
    }
    for v in channel.noise_variants(space, NoiseKind::PronunciationMistake) {
        let py_arc: Arc<str> = Arc::from(v.pinyin.as_str());
        let py_len = v.pinyin.len();
        let (m_entries, _) =
            recall::query_with_split_meta(ctx.dict, ctx.memory, ctx.now_secs, &v.pinyin);
        for e in m_entries {
            if state.out.contains_text(&e.word) {
                continue;
            }
            let rec = make_record(
                e.word,
                Source::Correction,
                StageId::CORR_MISTAKE,
                0,
                Some(Arc::clone(&py_arc)),
                py_len,
            );
            state.out.insert_unique(rec);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::channel::{ChannelInput, FullPinyinChannel};
    use crate::test_support::{MockLexicon, MockMemory};

    #[test]
    fn every_recalled_record_has_valid_origin_stage_and_stage_mask() {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        lex.add_sys("ni", "你", 3900);
        lex.add_sys("hao", "好", 3800);
        lex.add_sys("nihao", "你好", 3700);
        lex.add_sys("nihaoma", "你好吗", 2500);
        lex.add_sys("woshi", "我是", 3500);
        lex.add_sys("wo", "我", 4000);
        lex.add_sys("shi", "是", 3900);
        lex.add_common("nihao", "你好", 5);
        lex.add_common("woshi", "我是", 8);
        lex.add_english("hello", 10);
        lex.add_english("eric", 500);
        lex.add_polyphone("zuo", "凿", "zao", 1500);

        let mut mem = MockMemory::new();
        mem.add_phrase("mycode", "泰深输入法", true);

        let cfg = RecallConfig::from_decode_config(&DecodeConfig {
            emoji_enabled: true,
            fuzzy_flags: 0x3FF,
            ..DecodeConfig::default()
        });
        let ch = FullPinyinChannel;

        for raw in ["nihao", "hello", "woshiEric", "rq", "mycode", "zuo", "nh"] {
            let lower = raw.to_lowercase();
            let space = ch.expand(&ChannelInput {
                raw_input: raw,
                active_code: &lower,
                compose_syls: None,
                compose_char_first: false,
                compose_chars_empty: true,
                fuzzy_flags: cfg.fuzzy_flags,
                correction_enabled: cfg.correction_enabled,
            });
            let ctx = RecallCtx {
                dict: &lex,
                memory: &mem,
                now_secs: 1_733_414_400,
                datetime_unix_secs: Some(1_733_414_400),
                ascii_mode: false,
                traditional_mode: false,
                in_compose: false,
                compose_syls: None,
                compose_char_first: false,
                compose_chars_empty: true,
                prev_word: None,
                neural_ctx: None,
            };
            let out = recall_candidates(&ctx, &cfg, &ch, &space);
            assert!(!out.is_empty(), "expected non-empty recall for {raw}");
            for r in out.records() {
                assert_ne!(
                    r.origin_stage,
                    StageId::UNKNOWN,
                    "origin_stage must be set for {:?} ({raw})",
                    r.text
                );
                assert_ne!(
                    r.stage_mask, 0,
                    "stage_mask must be non-zero for {:?} ({raw})",
                    r.text
                );
            }
        }
    }
}
