//! S3-1 数据契约骨架：`CandidateRecord`、`ScoreTrace`、`PageGuardTrace`、`RecallOutput` 与临时无损互转桥。
//!
//! 约束：
//! - 严格 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`；
//! - 零 `f32`/`f64`、零平台字长相关的 `usize`（保证 `i686` 与 `x86_64`/`aarch64` 字段语义完全一致）；
//! - `ScoreTrace` 实现 `Copy` 且内存尺寸 `<= 112` 字节；
//! - B1–B5 保留 `Candidate ↔ CandidateRecord` 临时无损桥，于 B6 专职删旧批次彻底移除。

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use protocol::LogProb;

use crate::pinyin::is_hanzi;
use crate::ranking::{self, Attestation, Form, Match, RankKey, Source};
use crate::sentence::SentenceWordSpan;

use super::{Candidate, diag_tier, meta_tier_for_source};

/// 召回子阶段稳定编号（0..=31），用于 `origin_stage` 与 `stage_mask` 位图溯源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct StageId(pub u8);

#[allow(dead_code)]
impl StageId {
    pub const UNKNOWN: Self = Self(0);
    pub const DATETIME_SHORTCODE: Self = Self(1);
    pub const DICT_EXACT_AND_PREFIX: Self = Self(2);
    pub const ENGLISH_PRECHECK: Self = Self(3);
    pub const COMPLETION: Self = Self(4);
    pub const NATIVE_TRAD: Self = Self(5);
    pub const PHRASE: Self = Self(6);
    pub const COMBO: Self = Self(7);
    pub const FUZZY: Self = Self(8);
    pub const CORR_SPELLING: Self = Self(9);
    pub const CORR_TWO_LETTER: Self = Self(10);
    pub const CORR_DELETION: Self = Self(11);
    pub const CORR_NEIGHBOR: Self = Self(12);
    pub const CORR_INSERTION: Self = Self(13);
    pub const CORR_MISTAKE: Self = Self(14);
    pub const DATETIME_PINYIN: Self = Self(15);
    pub const ENGLISH_MIX: Self = Self(16);
    pub const SENTENCE: Self = Self(17);
    pub const POLYPHONE_MISREAD: Self = Self(18);
    pub const DELIM_CONSISTENCY_PRUNE: Self = Self(19);
    pub const PREFIX_COMPOSE: Self = Self(20);
    pub const COMPOSE_BOUNDARY_PRUNE: Self = Self(21);
    pub const TRAD_EQUIV_DEDUP: Self = Self(22);
    pub const EMOJI_VARIANTS: Self = Self(23);
    pub const MAX_WORD_LEN_PRUNE: Self = Self(24);
    pub const CAMEL_CN_EN: Self = Self(25);
    pub const SHUANGPIN_TAIL: Self = Self(26);
    pub const SYMBOL_HINT: Self = Self(27);
    /// 日期/时间候选的首页前置摆放（与 `DATETIME_SHORTCODE` 的种子生成是两个独立阶段）。
    pub const DATETIME_HEAD_PLACE: Self = Self(28);

    #[inline]
    pub const fn bit(self) -> u32 {
        1u32 << (self.0 & 31)
    }
}

/// 召回期布尔证据位（合并现 `Candidate` 上 12 个散落 `bool` 字段，定长 `u16`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvidenceFlags(pub u16);

#[allow(dead_code)]
impl EvidenceFlags {
    pub const EXPLICIT_PROMOTED: u16 = 1 << 0;
    pub const EXPLICIT_DATETIME: u16 = 1 << 1;
    pub const LOOSE_COMBO: u16 = 1 << 2;
    pub const EXACT_DELETION: u16 = 1 << 3;
    pub const VARIANT_PREFIX: u16 = 1 << 4;
    pub const PHRASE_GROUP: u16 = 1 << 5;
    pub const SECONDARY_SENTENCE: u16 = 1 << 6;
    pub const EXACT_SPELLING_SINGLE: u16 = 1 << 7;
    pub const TWO_LETTER_TYPO: u16 = 1 << 8;
    pub const STRONG_TWO_CHAR: u16 = 1 << 9;
    pub const COMBO_COMMON_CHECKED: u16 = 1 << 10;
    pub const CLEAN_COVERAGE: u16 = 1 << 11;

    #[inline]
    pub const fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    #[inline]
    pub fn set(&mut self, bit: u16, on: bool) {
        if on {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }

    #[inline]
    pub const fn with(self, bit: u16, on: bool) -> Self {
        if on {
            Self(self.0 | bit)
        } else {
            Self(self.0 & !bit)
        }
    }
}

/// 原始频次档案（消除现 `Candidate::score` 与 `dict_freq` 的混淆）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawFreqProfile {
    pub dict_freq: Option<u32>,
    pub exact_key_freq: Option<u32>,
    pub dict_layer: Option<u8>,
}

/// 定长整数长度与覆盖档案（严禁使用平台字长相关的 `usize`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LengthProfile {
    pub hanzi_chars: u16,
    pub total_chars: u16,
    pub pinyin_bytes: u16,
    pub segment_count: u8,
    pub consumed_syllables: u8,
}

impl LengthProfile {
    #[inline]
    pub fn from_text(
        text: &str,
        pinyin_bytes: usize,
        segment_count: u8,
        consumed_syllables: u8,
    ) -> Self {
        let mut hanzi_chars = 0u16;
        let mut total_chars = 0u16;
        for ch in text.chars() {
            total_chars = total_chars.saturating_add(1);
            if is_hanzi(ch) {
                hanzi_chars = hanzi_chars.saturating_add(1);
            }
        }
        Self {
            hanzi_chars,
            total_chars,
            pinyin_bytes: pinyin_bytes.min(u16::MAX as usize) as u16,
            segment_count,
            consumed_syllables,
        }
    }
}

/// 位置提示与形态簇锚点（合并原 `candidate_cluster` 侧表）。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotHint {
    #[default]
    Natural = 0,
    DatetimeHead = 1,
    PhraseHead = 2,
    ExplicitPromoted = 3,
    FixedPageSlot(u8) = 4,
}

/// 位置提示与形态簇锚点（合并原 `candidate_cluster` 侧表）。
///
/// `slot` 在 B1–B5 期间仅由互转桥写入、尚未被 Filter 段读取；固定槽位
/// （`SlotHint::FixedPageSlot`）与 `DatetimeHead` 的呈现消费在 B6 迁移
/// `PresentationModel` 时接线。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PositionHint {
    pub slot: SlotHint,
    pub cluster_anchor: Option<String>,
}

/// 整句候选在召回期的定点分解证据（合并原 `candidate_sentence_spans` 侧表）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentenceEvidence {
    pub lattice_score_q20: i64,
    pub channel_penalty_q20: i64,
    pub neural_logprob: Option<LogProb>,
    pub neural_contrib_q20: i64,
    pub phrase_group_lift_q20: i64,
    pub total_score_q20: i64,
    pub ref_score_q20: i64,
    pub delta_to_top_q20: i64,
    pub abbrev_edges: u8,
    pub seg_mask: u64,
    pub spans: Vec<SentenceWordSpan>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecallEvidence {
    pub matched_pinyin: Option<Arc<str>>,
    pub reasons: u32,
    pub flags: EvidenceFlags,
    pub sentence: Option<SentenceEvidence>,
}

/// 词频主来源标签（用于 `ScoreTrace` 归因）。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FreqOrigin {
    #[default]
    None = 0,
    ExactKey = 1,
    SysFreq = 2,
    DictLayer = 3,
    LmCalibrated = 4,
    ShapeLm = 5,
    SentenceMapped = 6,
}

/// Filter 段首页保护与槽位编排动作位图（定长 `u16`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardMoves(pub u16);

#[allow(dead_code)]
impl GuardMoves {
    pub const PROMOTED_OVER_COMPLETION: u16 = 1 << 0;
    pub const POLYPHONE_DEFERRED: u16 = 1 << 1;
    pub const SECONDARY_SENTENCE_DEFERRED: u16 = 1 << 2;
    pub const COMPLETION_DEFERRED: u16 = 1 << 3;
    pub const VARIANT_DEFERRED: u16 = 1 << 4;
    pub const TYPO_REPOSITIONED: u16 = 1 << 5;
    pub const ENGLISH_REPOSITIONED: u16 = 1 << 6;
    pub const SYMBOL_INSERTED: u16 = 1 << 7;
    pub const COMPOSE_CHAR_FIRST: u16 = 1 << 8;
    pub const DEMOTED_TAIL: u16 = 1 << 9;
    /// 由其他规则（提权英文/手误前移/配额裁剪等）引起的整体位置变化，
    /// 在无更具体归因位时由 Filter 末尾统一补记。
    pub const POSITION_SHIFTED: u16 = 1 << 10;

    #[inline]
    pub const fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    #[inline]
    pub fn set(&mut self, bit: u16) {
        self.0 |= bit;
    }
}

/// Filter 段首页保护与槽位位移账本（6 字节，`Copy`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageGuardTrace {
    pub rank_after_score: u16,
    pub rank_final: u16,
    pub moves: GuardMoves,
}

/// 单候选完整定点分数归因（≤ 112 字节，`Copy`，零浮点，零 `usize`）。
///
/// 诊断面预留字段（S3-1 仅写入、不参与排序，供 S3-4 慢脑归因与 `exam --explain` 消费）：
/// `oov_demoted`、`user_raw_freq`、`base_freq`、`freq_origin`、`lm_calib_delta`、`linear_bonus_q20`。
/// 这些字段保留在网络契约里以免 B6 删旧批后再次变更布局；读取方接入时移除对应 `dead_code` 许可。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScoreTrace {
    pub scored: bool,
    // 1. 来源优先级与用户主权（N10）
    pub explicit_rank: u8,
    pub demoted: bool,
    pub rare_demoted: bool,
    pub match_level: Match,
    pub oov_demoted: bool,
    pub effective_match_tier: u8,
    pub form_rank: u8,
    // 2. 长度惩罚与结构覆盖
    pub pref_rank: u8,
    pub extent_rank: u8,
    pub segment_count: u8,
    pub hanzi_chars: u16,
    // 3. 用户记忆权重与时间衰减
    pub user_tier: u8,
    pub user_freq: u32,
    pub user_raw_freq: u32,
    pub user_decay_score: u32,
    // 4. Bigram / 上下文联想
    pub context_lift: u8,
    pub ctx_learned_capped: u8,
    pub ctx_bigram: u8,
    // 5. 词频与静态一元 LM
    pub common_order: u32,
    pub base_freq: u32,
    pub freq_origin: FreqOrigin,
    pub lm_unigram_q20: i32,
    pub lm_calib_delta: i16,
    pub lexicon_freq: u32,
    // 6. 整句信道惩罚与 rescore 神经 LM（Q20 / Q10 LogProb）
    pub sentence_lattice_q20: i64,
    pub channel_penalty_q20: i64,
    pub neural_logprob: LogProb,
    pub neural_contrib_q20: i64,
    pub phrase_group_lift_q20: i64,
    // 7. S3-4 慢脑层内定点线性微调项（S3-1 恒为 0）
    pub linear_bonus_q20: i64,
    // 8. Filter 段首页保护与槽位位移账本
    pub page_guard: PageGuardTrace,
}

impl Default for ScoreTrace {
    fn default() -> Self {
        Self {
            scored: false,
            explicit_rank: ranking::explicit::NATURAL,
            demoted: false,
            rare_demoted: false,
            match_level: Match::Foreign,
            oov_demoted: false,
            effective_match_tier: 9,
            form_rank: Form::Text.rank(),
            pref_rank: 0,
            extent_rank: 0,
            segment_count: 1,
            hanzi_chars: 0,
            user_tier: 3,
            user_freq: 0,
            user_raw_freq: 0,
            user_decay_score: 0,
            context_lift: 0,
            ctx_learned_capped: 0,
            ctx_bigram: 0,
            common_order: u32::MAX,
            base_freq: 0,
            freq_origin: FreqOrigin::None,
            lm_unigram_q20: i32::MIN,
            lm_calib_delta: 0,
            lexicon_freq: 0,
            sentence_lattice_q20: 0,
            channel_penalty_q20: 0,
            neural_logprob: i32::MIN,
            neural_contrib_q20: 0,
            phrase_group_lift_q20: 0,
            linear_bonus_q20: 0,
            page_guard: PageGuardTrace::default(),
        }
    }
}

#[allow(dead_code)]
impl ScoreTrace {
    /// 与 `Attestation::rank_key_with` 逐槽 100% 等价的全序排序键。
    #[inline]
    pub const fn to_rank_key(self) -> RankKey {
        RankKey(
            self.explicit_rank,
            self.demoted as u8,
            self.rare_demoted as u8,
            self.effective_match_tier,
            self.pref_rank,
            self.extent_rank,
            self.user_tier,
            u32::MAX.saturating_sub(self.user_freq),
            self.segment_count,
            u8::MAX.saturating_sub(self.context_lift),
            self.common_order,
            u32::MAX.saturating_sub(self.lexicon_freq),
            self.form_rank,
        )
    }

    /// 诊断层级映射（取代 `meta_tier_from_candidate`）。
    #[inline]
    pub fn diag_tier(&self, source: Source, is_sentence: bool, is_completion: bool) -> u8 {
        if !self.scored {
            return meta_tier_for_source(source);
        }
        if self.explicit_rank < ranking::explicit::NATURAL {
            return diag_tier::EXPLICIT;
        }
        match self.match_level {
            Match::Exact | Match::Shape => {
                if is_sentence {
                    diag_tier::COMPOSED
                } else {
                    diag_tier::EXACT
                }
            }
            Match::Extension => {
                if is_completion {
                    diag_tier::COMPLETION
                } else {
                    diag_tier::EXACT
                }
            }
            Match::Truncation | Match::Inferred => diag_tier::INFERRED,
            Match::Composed => diag_tier::COMPOSED,
            Match::Foreign => diag_tier::ENGLISH,
        }
    }

    /// 由旧 `Attestation` 投影为 `ScoreTrace`（B1–B2 过渡验证辅助）。
    #[inline]
    pub fn from_attestation(
        a: &Attestation,
        pref_rank: u8,
        form: Form,
        exact_has_credible: bool,
        credible_exact_freq: u32,
    ) -> Self {
        Self {
            scored: true,
            explicit_rank: a.explicit_rank,
            demoted: a.demoted,
            rare_demoted: a.rare_demoted(),
            match_level: a.match_level,
            oov_demoted: false,
            effective_match_tier: a
                .effective_match_tier_with(exact_has_credible, credible_exact_freq),
            form_rank: form.rank(),
            pref_rank,
            extent_rank: a.extent_rank,
            segment_count: a.segment_count,
            hanzi_chars: a.char_count.min(u16::MAX as usize) as u16,
            user_tier: a.user_tier,
            user_freq: a.user_freq,
            user_raw_freq: a.user_freq,
            user_decay_score: 0,
            context_lift: a.context_lift,
            ctx_learned_capped: 0,
            ctx_bigram: 0,
            common_order: a.common_order.unwrap_or(u32::MAX),
            base_freq: a.freq.unwrap_or(0),
            freq_origin: if a.freq.is_some() {
                FreqOrigin::SysFreq
            } else {
                FreqOrigin::None
            },
            lm_unigram_q20: i32::MIN,
            lm_calib_delta: 0,
            lexicon_freq: a.freq.unwrap_or(0),
            ..Self::default()
        }
    }
}

// 编译期尺寸与 `Copy` 硬断言（设计文档 D3 / R3）。
const _: () = assert!(core::mem::size_of::<ScoreTrace>() <= 112);
const _: () = assert!(core::mem::size_of::<PageGuardTrace>() <= 8);
const fn _assert_copy<T: Copy>() {}
const _: () = {
    _assert_copy::<ScoreTrace>();
    _assert_copy::<PageGuardTrace>();
    _assert_copy::<GuardMoves>();
    _assert_copy::<StageId>();
    _assert_copy::<EvidenceFlags>();
    _assert_copy::<RawFreqProfile>();
    _assert_copy::<LengthProfile>();
    _assert_copy::<SlotHint>();
    _assert_copy::<FreqOrigin>();
};

/// 合并 5 张侧表后的唯一内部候选记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateRecord {
    pub text: String,
    pub source: Source,
    pub form: Form,
    pub origin_stage: StageId,
    pub stage_mask: u32,
    pub raw_freq: RawFreqProfile,
    pub length: LengthProfile,
    pub position_hint: PositionHint,
    pub evidence: RecallEvidence,
    pub score_trace: ScoreTrace,
}

#[allow(dead_code)]
impl CandidateRecord {
    #[inline]
    pub fn new(text: String, source: Source, origin_stage: StageId) -> Self {
        let length = LengthProfile::from_text(&text, 0, 1, 0);
        Self {
            text,
            source,
            form: Form::Text,
            origin_stage,
            stage_mask: origin_stage.bit(),
            raw_freq: RawFreqProfile::default(),
            length,
            position_hint: PositionHint::default(),
            evidence: RecallEvidence::default(),
            score_trace: ScoreTrace::default(),
        }
    }

    #[inline]
    pub fn cluster_key(&self) -> &str {
        self.position_hint
            .cluster_anchor
            .as_deref()
            .unwrap_or(self.text.as_str())
    }

    #[inline]
    pub fn touch_stage(&mut self, stage: StageId) {
        self.stage_mask |= stage.bit();
    }

    #[inline]
    pub fn is_sentence(&self) -> bool {
        self.source == Source::Sentence
            && !self.evidence.flags.has(EvidenceFlags::EXPLICIT_PROMOTED)
    }

    /// 临时无损桥：由旧 `Candidate` 转为 `CandidateRecord`（B6 删除）。
    pub fn from_legacy_candidate(c: &Candidate, origin_stage: StageId) -> Self {
        let mut flags = EvidenceFlags::default();
        flags.set(EvidenceFlags::EXPLICIT_PROMOTED, c.explicit_promoted);
        flags.set(EvidenceFlags::EXPLICIT_DATETIME, c.explicit_datetime);
        flags.set(EvidenceFlags::LOOSE_COMBO, c.is_loose_combo);
        flags.set(EvidenceFlags::EXACT_DELETION, c.is_exact_deletion);
        flags.set(EvidenceFlags::VARIANT_PREFIX, c.is_variant_prefix);
        flags.set(EvidenceFlags::PHRASE_GROUP, c.is_phrase_group);
        flags.set(EvidenceFlags::SECONDARY_SENTENCE, c.is_secondary_sentence);
        flags.set(
            EvidenceFlags::EXACT_SPELLING_SINGLE,
            c.is_exact_spelling_single,
        );
        flags.set(EvidenceFlags::TWO_LETTER_TYPO, c.is_two_letter_typo);
        flags.set(EvidenceFlags::STRONG_TWO_CHAR, c.strong_two_char);
        flags.set(EvidenceFlags::COMBO_COMMON_CHECKED, c.combo_common_checked);
        flags.set(EvidenceFlags::CLEAN_COVERAGE, c.clean_coverage);

        let slot = if c.explicit_datetime {
            SlotHint::DatetimeHead
        } else if c.source == Source::Phrase {
            SlotHint::PhraseHead
        } else if c.explicit_promoted {
            SlotHint::ExplicitPromoted
        } else {
            SlotHint::Natural
        };

        let sentence = if c.sentence_score_q20.is_some()
            || c.sentence_neural_scored
            || !c.sentence_spans.is_empty()
        {
            Some(SentenceEvidence {
                lattice_score_q20: c.sentence_score_q20.unwrap_or(0),
                channel_penalty_q20: 0,
                neural_logprob: if c.sentence_neural_scored {
                    Some(0)
                } else {
                    None
                },
                neural_contrib_q20: 0,
                phrase_group_lift_q20: 0,
                total_score_q20: c.sentence_score_q20.unwrap_or(0),
                ref_score_q20: 0,
                delta_to_top_q20: 0,
                abbrev_edges: 0,
                seg_mask: 0,
                spans: c.sentence_spans.clone(),
            })
        } else {
            None
        };

        let exact_key_freq = c.score.and_then(|s| u32::try_from(s).ok());
        let length =
            LengthProfile::from_text(&c.text, c.pinyin_len, c.segment_count, c.consumed_syllables);

        Self {
            text: c.text.clone(),
            source: c.source,
            form: c.form,
            origin_stage,
            stage_mask: origin_stage.bit(),
            raw_freq: RawFreqProfile {
                dict_freq: c.dict_freq,
                exact_key_freq,
                dict_layer: c.dict_layer,
            },
            length,
            position_hint: PositionHint {
                slot,
                cluster_anchor: c.cluster.clone(),
            },
            evidence: RecallEvidence {
                matched_pinyin: c.pinyin.clone(),
                reasons: c.reasons,
                flags,
                sentence,
            },
            score_trace: ScoreTrace::default(),
        }
    }

    /// 临时无损桥：由 `CandidateRecord` 还原旧 `Candidate`（B6 删除）。
    pub fn into_legacy_candidate(self) -> Candidate {
        let flags = self.evidence.flags;
        let (sentence_score_q20, sentence_neural_scored, sentence_spans) =
            match self.evidence.sentence {
                Some(se) => (
                    Some(se.total_score_q20),
                    se.neural_logprob.is_some(),
                    se.spans,
                ),
                None => (None, false, Vec::new()),
            };
        let score = self
            .raw_freq
            .exact_key_freq
            .map(|f| f.min(i32::MAX as u32) as i32);

        Candidate {
            text: self.text,
            source: self.source,
            reasons: self.evidence.reasons,
            score,
            explicit_promoted: flags.has(EvidenceFlags::EXPLICIT_PROMOTED),
            pinyin: self.evidence.matched_pinyin,
            pinyin_len: usize::from(self.length.pinyin_bytes),
            segment_count: self.length.segment_count,
            clean_coverage: flags.has(EvidenceFlags::CLEAN_COVERAGE),
            dict_layer: self.raw_freq.dict_layer,
            dict_freq: self.raw_freq.dict_freq,
            sentence_score_q20,
            sentence_neural_scored,
            sentence_spans,
            explicit_datetime: flags.has(EvidenceFlags::EXPLICIT_DATETIME),
            is_loose_combo: flags.has(EvidenceFlags::LOOSE_COMBO),
            is_exact_deletion: flags.has(EvidenceFlags::EXACT_DELETION),
            is_variant_prefix: flags.has(EvidenceFlags::VARIANT_PREFIX),
            is_phrase_group: flags.has(EvidenceFlags::PHRASE_GROUP),
            is_secondary_sentence: flags.has(EvidenceFlags::SECONDARY_SENTENCE),
            is_exact_spelling_single: flags.has(EvidenceFlags::EXACT_SPELLING_SINGLE),
            is_two_letter_typo: flags.has(EvidenceFlags::TWO_LETTER_TYPO),
            strong_two_char: flags.has(EvidenceFlags::STRONG_TWO_CHAR),
            combo_common_checked: flags.has(EvidenceFlags::COMBO_COMMON_CHECKED),
            consumed_syllables: self.length.consumed_syllables,
            form: self.form,
            cluster: self.position_hint.cluster_anchor,
            attest: None,
            score_trace: self.score_trace,
        }
    }
}

/// 召回段产出的池级辅助信号（供下游 Score / Filter 只读消费）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecallSignals {
    pub exact_has_credible: bool,
    pub suppress_pinyin_correction: bool,
    pub dict_has_credible_mixed: bool,
    pub cn_has_common: bool,
    pub has_credible_chinese: bool,
    pub reposition_english_after_cn: bool,
}

/// 召回段输出容器：将 `Vec<CandidateRecord>` 与去重集 `seen: BTreeSet<String>` 封装在同一不变量下。
#[derive(Clone, Debug, Default)]
pub struct RecallOutput {
    records: Vec<CandidateRecord>,
    seen: BTreeSet<String>,
    pub signals: RecallSignals,
}

#[allow(dead_code)]
impl RecallOutput {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    #[inline]
    pub fn contains_text(&self, text: &str) -> bool {
        self.seen.contains(text)
    }

    #[inline]
    pub fn records(&self) -> &[CandidateRecord] {
        &self.records
    }

    #[inline]
    pub fn records_mut(&mut self) -> &mut [CandidateRecord] {
        &mut self.records
    }

    /// 唯一插入：若文本已存在则返回 `false` 并记录 `stage_mask` 触碰痕迹。
    pub fn insert_unique(&mut self, record: CandidateRecord) -> bool {
        if self.seen.contains(&record.text) {
            if let Some(existing) = self.records.iter_mut().find(|r| r.text == record.text) {
                existing.stage_mask |= record.stage_mask;
            }
            return false;
        }
        self.seen.insert(record.text.clone());
        self.records.push(record);
        true
    }

    /// 保留满足谓词的记录并同步 `seen` 不变量。
    pub fn retain_and_sync<F>(&mut self, mut predicate: F)
    where
        F: FnMut(&CandidateRecord) -> bool,
    {
        self.records.retain(|r| predicate(r));
        self.rebuild_seen();
    }

    /// 截断到指定上限并同步 `seen` 不变量。
    pub fn truncate_and_sync(&mut self, max_len: usize) {
        if self.records.len() > max_len {
            self.records.truncate(max_len);
            self.rebuild_seen();
        }
    }

    /// 按文本查找已存在记录的可变引用（供整句升级等阶段原地补充证据）。
    #[inline]
    pub fn find_mut(&mut self, text: &str) -> Option<&mut CandidateRecord> {
        self.records.iter_mut().find(|r| r.text == text)
    }

    /// 顺序追加记录并同步 `seen`（用于词库初始段及允许同文不同来源并存的显式注入）。
    #[inline]
    pub fn push_record(&mut self, record: CandidateRecord) {
        self.seen.insert(record.text.clone());
        self.records.push(record);
    }

    /// 在指定位置插入记录并同步 `seen`。
    #[inline]
    pub fn insert_at(&mut self, idx: usize, record: CandidateRecord) {
        self.seen.insert(record.text.clone());
        let at = idx.min(self.records.len());
        self.records.insert(at, record);
    }

    /// 移除指定位置记录并同步 `seen`。
    #[inline]
    pub fn remove_at(&mut self, idx: usize) -> CandidateRecord {
        let rec = self.records.remove(idx);
        if !self.records.iter().any(|r| r.text == rec.text) {
            self.seen.remove(&rec.text);
        }
        rec
    }

    /// 在头部批量插入记录并同步 `seen`。
    #[inline]
    pub fn splice_head(&mut self, head: Vec<CandidateRecord>) {
        for r in &head {
            self.seen.insert(r.text.clone());
        }
        self.records.splice(0..0, head);
    }

    /// 按谓词查找首个匹配下标。
    #[inline]
    pub fn position<F>(&self, predicate: F) -> Option<usize>
    where
        F: FnMut(&CandidateRecord) -> bool,
    {
        self.records.iter().position(predicate)
    }

    #[inline]
    pub fn into_parts(self) -> (Vec<CandidateRecord>, RecallSignals) {
        (self.records, self.signals)
    }

    fn rebuild_seen(&mut self) {
        self.seen.clear();
        for r in &self.records {
            self.seen.insert(r.text.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn score_trace_layout_is_compact_copy_and_fixed_width() {
        assert!(core::mem::size_of::<ScoreTrace>() <= 112);
        assert!(core::mem::size_of::<PageGuardTrace>() <= 8);
        let t1 = ScoreTrace::default();
        let t2 = t1; // Copy
        assert_eq!(t1, t2);
        assert!(!t1.scored);
        assert_eq!(t1.common_order, u32::MAX);
        assert_eq!(t1.lm_unigram_q20, i32::MIN);
        assert_eq!(t1.neural_logprob, i32::MIN);
    }

    #[test]
    fn score_trace_to_rank_key_matches_attestation_across_matrix() {
        let match_levels = [
            Match::Exact,
            Match::Shape,
            Match::Extension,
            Match::Truncation,
            Match::Inferred,
            Match::Composed,
            Match::Foreign,
        ];
        let forms = [Form::Text, Form::Emoji, Form::Symbol];
        for &ml in &match_levels {
            for &form in &forms {
                for &exact_has_credible in &[false, true] {
                    for &demoted in &[false, true] {
                        for &has_rare in &[false, true] {
                            for &explicit_rank in &[0u8, 2, 4] {
                                let attest = Attestation {
                                    match_level: ml,
                                    extent_rank: 3,
                                    segment_count: 2,
                                    char_count: 2,
                                    freq: Some(1800),
                                    user_tier: 1,
                                    user_freq: 420,
                                    common_order: Some(17),
                                    is_user: false,
                                    user_boosted: false,
                                    is_common: false,
                                    has_rare,
                                    context_lift: 12,
                                    explicit_rank,
                                    demoted,
                                    is_sentence: ml == Match::Composed,
                                    ..Attestation::default()
                                };
                                let trace = ScoreTrace::from_attestation(
                                    &attest,
                                    1,
                                    form,
                                    exact_has_credible,
                                    ranking::CREDIBLE_EXACT_FREQ,
                                );
                                assert_eq!(
                                    trace.to_rank_key(),
                                    attest.rank_key_with(
                                        1,
                                        form,
                                        exact_has_credible,
                                        ranking::CREDIBLE_EXACT_FREQ,
                                    )
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn score_trace_diag_tier_matches_legacy_candidate_mapping() {
        let mut c = Candidate::new("你好".to_string(), Source::Dictionary);
        let attest = Attestation {
            match_level: Match::Exact,
            explicit_rank: ranking::explicit::NATURAL,
            is_sentence: false,
            is_completion: false,
            ..Attestation::default()
        };
        c.attest = Some(attest);
        let trace = ScoreTrace::from_attestation(
            &attest,
            0,
            Form::Text,
            true,
            ranking::CREDIBLE_EXACT_FREQ,
        );
        assert_eq!(
            trace.diag_tier(c.source, false, false),
            super::super::meta_tier_from_candidate(&c)
        );

        let sent_attest = Attestation {
            match_level: Match::Exact,
            explicit_rank: ranking::explicit::NATURAL,
            is_sentence: true,
            ..Attestation::default()
        };
        let sent_trace = ScoreTrace::from_attestation(
            &sent_attest,
            0,
            Form::Text,
            true,
            ranking::CREDIBLE_EXACT_FREQ,
        );
        assert_eq!(
            sent_trace.diag_tier(Source::Sentence, true, false),
            diag_tier::COMPOSED
        );

        let unscored = ScoreTrace::default();
        assert_eq!(
            unscored.diag_tier(Source::English, false, false),
            diag_tier::ENGLISH
        );
    }

    #[test]
    fn legacy_candidate_bridge_is_lossless_for_all_flags_and_fields() {
        let mut c = Candidate::new("测试词".to_string(), Source::Sentence);
        c.reasons = ranking::reason::USER_WORD | ranking::reason::PREFIX_WORD;
        c.score = Some(2500);
        c.explicit_promoted = true;
        c.pinyin = Some(Arc::from("ce'shi'ci"));
        c.pinyin_len = 9;
        c.segment_count = 2;
        c.clean_coverage = true;
        c.dict_layer = Some(1);
        c.dict_freq = Some(3200);
        c.sentence_score_q20 = Some(-4_194_304);
        c.sentence_neural_scored = true;
        c.sentence_spans = vec![SentenceWordSpan {
            text: "测试".to_string(),
            pinyin: "ce'shi".to_string(),
            clean: true,
            abbrev: false,
            polyphone: false,
        }];
        c.explicit_datetime = false;
        c.is_loose_combo = true;
        c.is_exact_deletion = true;
        c.is_variant_prefix = true;
        c.is_phrase_group = true;
        c.is_secondary_sentence = true;
        c.is_exact_spelling_single = true;
        c.is_two_letter_typo = true;
        c.strong_two_char = true;
        c.combo_common_checked = true;
        c.consumed_syllables = 3;
        c.form = Form::Emoji;
        c.cluster = Some("测试".to_string());

        let rec = CandidateRecord::from_legacy_candidate(&c, StageId::SENTENCE);
        assert_eq!(rec.origin_stage, StageId::SENTENCE);
        assert_eq!(rec.stage_mask, StageId::SENTENCE.bit());
        assert_eq!(rec.length.hanzi_chars, 3);
        assert_eq!(rec.length.total_chars, 3);
        assert_eq!(rec.cluster_key(), "测试");
        assert_eq!(rec.position_hint.slot, SlotHint::ExplicitPromoted);

        let back = rec.into_legacy_candidate();
        assert_eq!(back.text, c.text);
        assert_eq!(back.source, c.source);
        assert_eq!(back.reasons, c.reasons);
        assert_eq!(back.score, c.score);
        assert_eq!(back.explicit_promoted, c.explicit_promoted);
        assert_eq!(back.pinyin, c.pinyin);
        assert_eq!(back.pinyin_len, c.pinyin_len);
        assert_eq!(back.segment_count, c.segment_count);
        assert_eq!(back.clean_coverage, c.clean_coverage);
        assert_eq!(back.dict_layer, c.dict_layer);
        assert_eq!(back.dict_freq, c.dict_freq);
        assert_eq!(back.sentence_score_q20, c.sentence_score_q20);
        assert_eq!(back.sentence_neural_scored, c.sentence_neural_scored);
        assert_eq!(back.sentence_spans.len(), 1);
        assert_eq!(back.is_loose_combo, c.is_loose_combo);
        assert_eq!(back.is_exact_deletion, c.is_exact_deletion);
        assert_eq!(back.is_variant_prefix, c.is_variant_prefix);
        assert_eq!(back.is_phrase_group, c.is_phrase_group);
        assert_eq!(back.is_secondary_sentence, c.is_secondary_sentence);
        assert_eq!(back.is_exact_spelling_single, c.is_exact_spelling_single);
        assert_eq!(back.is_two_letter_typo, c.is_two_letter_typo);
        assert_eq!(back.strong_two_char, c.strong_two_char);
        assert_eq!(back.combo_common_checked, c.combo_common_checked);
        assert_eq!(back.consumed_syllables, c.consumed_syllables);
        assert_eq!(back.form, c.form);
        assert_eq!(back.cluster, c.cluster);
    }

    #[test]
    fn recall_output_maintains_seen_invariant_and_stage_mask() {
        let mut out = RecallOutput::new();
        assert!(out.insert_unique(CandidateRecord::new(
            "你好".to_string(),
            Source::Dictionary,
            StageId::DICT_EXACT_AND_PREFIX,
        )));
        assert!(out.insert_unique(CandidateRecord::new(
            "世界".to_string(),
            Source::Combo,
            StageId::COMBO,
        )));
        // 重复插入同一文本：不增加基数，合并 stage_mask
        assert!(!out.insert_unique(CandidateRecord::new(
            "你好".to_string(),
            Source::Sentence,
            StageId::SENTENCE,
        )));
        assert_eq!(out.len(), 2);
        assert_eq!(
            out.records()[0].stage_mask,
            StageId::DICT_EXACT_AND_PREFIX.bit() | StageId::SENTENCE.bit()
        );

        out.retain_and_sync(|r| r.text != "世界");
        assert_eq!(out.len(), 1);
        assert!(!out.contains_text("世界"));
        // 淘汰后允许重新插入
        assert!(out.insert_unique(CandidateRecord::new(
            "世界".to_string(),
            Source::Sentence,
            StageId::SENTENCE,
        )));
        assert_eq!(out.len(), 2);

        out.truncate_and_sync(1);
        assert_eq!(out.len(), 1);
        assert!(!out.contains_text("世界"));
    }

    #[test]
    fn evidence_flags_and_guard_moves_bit_operations() {
        let mut flags = EvidenceFlags::default().with(EvidenceFlags::STRONG_TWO_CHAR, true);
        assert!(flags.has(EvidenceFlags::STRONG_TWO_CHAR));
        assert!(!flags.has(EvidenceFlags::CLEAN_COVERAGE));
        flags.set(EvidenceFlags::CLEAN_COVERAGE, true);
        assert!(flags.has(EvidenceFlags::CLEAN_COVERAGE));
        flags.set(EvidenceFlags::STRONG_TWO_CHAR, false);
        assert!(!flags.has(EvidenceFlags::STRONG_TWO_CHAR));

        let mut moves = GuardMoves::default();
        assert_eq!(moves.0, 0);
        moves.set(GuardMoves::ENGLISH_REPOSITIONED);
        moves.set(GuardMoves::SYMBOL_INSERTED);
        assert!(moves.has(GuardMoves::ENGLISH_REPOSITIONED));
        assert!(moves.has(GuardMoves::SYMBOL_INSERTED));
        assert!(!moves.has(GuardMoves::TYPO_REPOSITIONED));
    }

    #[test]
    fn score_trace_rank_key_preserves_n10_priority_and_stage_bits_are_distinct() {
        let pinned = ScoreTrace {
            scored: true,
            explicit_rank: ranking::explicit::PINNED,
            demoted: false,
            effective_match_tier: 9,
            lexicon_freq: 1,
            ..ScoreTrace::default()
        };
        let natural = ScoreTrace {
            scored: true,
            explicit_rank: ranking::explicit::NATURAL,
            demoted: false,
            effective_match_tier: 0,
            lexicon_freq: u32::MAX,
            ..ScoreTrace::default()
        };
        let demoted = ScoreTrace {
            scored: true,
            explicit_rank: ranking::explicit::NATURAL,
            demoted: true,
            effective_match_tier: 0,
            lexicon_freq: u32::MAX,
            ..ScoreTrace::default()
        };
        assert!(pinned.to_rank_key() < natural.to_rank_key());
        assert!(natural.to_rank_key() < demoted.to_rank_key());

        let mut seen_bits = 0u32;
        for id in 0..=28u8 {
            let bit = StageId(id).bit();
            assert_eq!(seen_bits & bit, 0, "duplicate StageId bit for {id}");
            seen_bits |= bit;
        }
    }
}
