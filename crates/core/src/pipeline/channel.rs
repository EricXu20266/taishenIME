//! S3-1 信道段（Channel）：键串到音节/噪声空间 Ω 的纯函数映射。
//!
//! 约束：
//! - 严格 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零浮点、零 `HashMap`/`HashSet`、零墙钟；
//! - **物理隔离**：零 `dict::*` 引用、零 `MemoryView` 引用、零 `EditState` 引用；
//! - 仅依赖静态音节/模糊音/纠错/双拼表，将「键空间展开」与「词库召回闸门」彻底解耦。

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::pinyin::{
    complete_syllable_counts, is_combo_syllable_plausible, is_complete_pinyin, is_keyboard_run,
    is_valid_pinyin_prefix, mixed_syllable_count, normalize_v, parse_delimited,
    split_first_syllable, split_variants_with_boundaries, syllable_split_variants,
};
use crate::{correction, fuzzy, mistake};

use super::record::StageId;
use super::{CapState, detect_cap_state, split_cn_en_camel, split_syllables_lenient_str};

/// 信道标识（全拼 / 双拼方案）。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelId {
    FullPinyin,
    Shuangpin { scheme_idx: u8 },
}

/// 信道段只读输入（从编排层投影的纯标量与切片，零 `EditState` 引用）。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ChannelInput<'a> {
    pub raw_input: &'a str,
    pub active_code: &'a str,
    pub compose_syls: Option<&'a [String]>,
    pub compose_char_first: bool,
    pub compose_chars_empty: bool,
    pub fuzzy_flags: u32,
    pub correction_enabled: bool,
}

/// 噪声/容错变体类别（按需惰性展开）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoiseKind {
    Fuzzy,
    Spelling,
    TwoLetterTypo,
    Deletion,
    NeighborSwap,
    Insertion,
    PronunciationMistake,
}

/// 单条噪声变体。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoiseVariant {
    pub pinyin: String,
    pub target_word: Option<&'static str>,
}

/// 模糊音触发策略（数据化对齐全拼与双拼差异）。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FuzzyPolicy {
    AlwaysWithShort,
    EmptyPoolFallbackOnly,
}

/// 信道展开出的单条音节查询路径。
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PhoneticPath {
    pub pinyin: String,
    pub exact_pinyin_override: Option<Arc<str>>,
}

/// 信道段输出空间 Ω（供 Recall / Score / Filter 只读消费）。
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct ChannelSpace {
    pub channel_id: ChannelId,
    pub raw_input: String,
    pub active_code: String,
    pub pinyin_str: String,
    pub norm_str: String,
    pub boundaries: Vec<usize>,
    pub has_delims: bool,
    pub delim_splits: Vec<Vec<String>>,
    pub delim_syls: Vec<String>,
    pub delim_last_prefix: bool,
    pub is_full_pinyin: bool,
    pub exact_n: usize,
    pub input_syl_count: usize,
    pub has_vowel: bool,
    pub combo_gate: bool,
    pub short_common_only: bool,
    pub whole_is_single_syllable: bool,
    pub cap_state: CapState,
    pub camel_split: Option<(String, String)>,
    pub paths: Vec<PhoneticPath>,
    pub lattice_slots: Option<Vec<Vec<String>>>,
    pub tail_code: String,
    pub tail_initial: Option<String>,
    pub tail_decoded_pinyins: Vec<String>,
    pub shape_key: String,
    pub raw_code_is_pinyin_like: bool,
    pub fuzzy_policy: FuzzyPolicy,
    pub allow_symbol_hints: bool,
    pub enabled_stages: u32,
    pub fuzzy_flags: u32,
    pub correction_enabled: bool,
}

impl ChannelSpace {
    #[inline]
    pub fn stage_enabled(&self, stage: StageId) -> bool {
        self.enabled_stages & stage.bit() != 0
    }
}

/// 统一信道抽象：全拼与双拼共用同一接口。
pub(crate) trait ChannelModel {
    #[allow(dead_code)]
    fn id(&self) -> ChannelId;
    fn expand(&self, input: &ChannelInput<'_>) -> ChannelSpace;
    fn noise_variants(&self, space: &ChannelSpace, kind: NoiseKind) -> Vec<NoiseVariant>;
    fn fuzzy_for_variant(&self, variant: &str, fuzzy_flags: u32) -> Vec<String>;
}

/// 全拼信道启用的召回阶段位图。
pub(crate) const FULL_PINYIN_ENABLED_STAGES: u32 = StageId::DATETIME_SHORTCODE.bit()
    | StageId::DICT_EXACT_AND_PREFIX.bit()
    | StageId::ENGLISH_PRECHECK.bit()
    | StageId::COMPLETION.bit()
    | StageId::NATIVE_TRAD.bit()
    | StageId::PHRASE.bit()
    | StageId::COMBO.bit()
    | StageId::FUZZY.bit()
    | StageId::CORR_SPELLING.bit()
    | StageId::CORR_TWO_LETTER.bit()
    | StageId::CORR_DELETION.bit()
    | StageId::CORR_NEIGHBOR.bit()
    | StageId::CORR_INSERTION.bit()
    | StageId::CORR_MISTAKE.bit()
    | StageId::DATETIME_PINYIN.bit()
    | StageId::ENGLISH_MIX.bit()
    | StageId::SENTENCE.bit()
    | StageId::POLYPHONE_MISREAD.bit()
    | StageId::DELIM_CONSISTENCY_PRUNE.bit()
    | StageId::PREFIX_COMPOSE.bit()
    | StageId::COMPOSE_BOUNDARY_PRUNE.bit()
    | StageId::TRAD_EQUIV_DEDUP.bit()
    | StageId::EMOJI_VARIANTS.bit()
    | StageId::MAX_WORD_LEN_PRUNE.bit()
    | StageId::CAMEL_CN_EN.bit();

/// 全拼信道实现（纯函数，零词库/零记忆依赖）。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FullPinyinChannel;

impl ChannelModel for FullPinyinChannel {
    #[inline]
    fn id(&self) -> ChannelId {
        ChannelId::FullPinyin
    }

    fn expand(&self, input: &ChannelInput<'_>) -> ChannelSpace {
        let (pinyin_str, boundaries) = parse_delimited(input.active_code);
        let has_delims = !boundaries.is_empty();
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
            is_complete_pinyin(&norm_str)
        };
        let exact_n = if has_delims {
            delim_splits.first().map(|p| p.len()).unwrap_or(0)
        } else {
            complete_syllable_counts(&pinyin_str)
                .map(|c| c[0])
                .unwrap_or(0)
        };
        let input_syl_count = complete_syllable_counts(&norm_str)
            .and_then(|c| c.into_iter().next())
            .or_else(|| mixed_syllable_count(&norm_str))
            .unwrap_or(0);
        let has_vowel = pinyin_str.bytes().any(|b| b"aeiouv".contains(&b));
        let combo_gate = is_combo_syllable_plausible(&pinyin_str);
        let short_common_only = pinyin_str.len() <= 5 && is_keyboard_run(&pinyin_str);
        let whole_is_single_syllable = !has_delims
            && matches!(split_first_syllable(&norm_str), Some((_, rest)) if rest.is_empty());
        let cap_state = detect_cap_state(input.raw_input);
        let camel_split =
            split_cn_en_camel(input.raw_input).map(|(cn, en)| (cn.to_string(), en.to_string()));
        let raw_code_is_pinyin_like = is_full_pinyin || is_valid_pinyin_prefix(&pinyin_str);
        let paths = vec![PhoneticPath {
            pinyin: pinyin_str.clone(),
            exact_pinyin_override: None,
        }];

        ChannelSpace {
            channel_id: ChannelId::FullPinyin,
            raw_input: input.raw_input.to_string(),
            active_code: input.active_code.to_string(),
            pinyin_str,
            norm_str,
            boundaries,
            has_delims,
            delim_splits,
            delim_syls,
            delim_last_prefix,
            is_full_pinyin,
            exact_n,
            input_syl_count,
            has_vowel,
            combo_gate,
            short_common_only,
            whole_is_single_syllable,
            cap_state,
            camel_split,
            paths,
            lattice_slots: None,
            tail_code: String::new(),
            tail_initial: None,
            tail_decoded_pinyins: Vec::new(),
            shape_key: input.active_code.to_string(),
            raw_code_is_pinyin_like,
            fuzzy_policy: FuzzyPolicy::AlwaysWithShort,
            allow_symbol_hints: input.compose_syls.is_none(),
            enabled_stages: FULL_PINYIN_ENABLED_STAGES,
            fuzzy_flags: input.fuzzy_flags,
            correction_enabled: input.correction_enabled,
        }
    }

    fn noise_variants(&self, space: &ChannelSpace, kind: NoiseKind) -> Vec<NoiseVariant> {
        let py = space.pinyin_str.as_str();
        match kind {
            NoiseKind::Fuzzy => {
                if space.fuzzy_flags == 0
                    || !fuzzy::may_have_fuzzy_with_flags(py, space.fuzzy_flags)
                {
                    return Vec::new();
                }
                fuzzy::fuzzy_variants_with_flags(py, space.fuzzy_flags)
                    .into_iter()
                    .map(|pinyin| NoiseVariant {
                        pinyin,
                        target_word: None,
                    })
                    .collect()
            }
            NoiseKind::Spelling => correction::spelling_variants(py)
                .into_iter()
                .map(|pinyin| NoiseVariant {
                    pinyin,
                    target_word: None,
                })
                .collect(),
            NoiseKind::TwoLetterTypo => correction::two_letter_typo_variants(py)
                .iter()
                .map(|&(corr_py, target_word)| NoiseVariant {
                    pinyin: corr_py.to_string(),
                    target_word: Some(target_word),
                })
                .collect(),
            NoiseKind::Deletion => correction::deletion_variants(py)
                .into_iter()
                .map(|pinyin| NoiseVariant {
                    pinyin,
                    target_word: None,
                })
                .collect(),
            NoiseKind::NeighborSwap => {
                if !correction::may_need_correction(py) {
                    return Vec::new();
                }
                correction::correction_variants(py)
                    .into_iter()
                    .filter(|v| is_complete_pinyin(v))
                    .map(|pinyin| NoiseVariant {
                        pinyin,
                        target_word: None,
                    })
                    .collect()
            }
            NoiseKind::Insertion => correction::insertion_variants(py)
                .into_iter()
                .map(|pinyin| NoiseVariant {
                    pinyin,
                    target_word: None,
                })
                .collect(),
            NoiseKind::PronunciationMistake => mistake::lookup(py)
                .iter()
                .map(|&(correct_py, word)| NoiseVariant {
                    pinyin: correct_py.to_string(),
                    target_word: Some(word),
                })
                .collect(),
        }
    }

    fn fuzzy_for_variant(&self, variant: &str, fuzzy_flags: u32) -> Vec<String> {
        if fuzzy_flags == 0 || !fuzzy::may_have_fuzzy_with_flags(variant, fuzzy_flags) {
            return Vec::new();
        }
        fuzzy::fuzzy_variants_with_flags(variant, fuzzy_flags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_pinyin_channel_expand_delimited_and_basic_flags() {
        let ch = FullPinyinChannel;
        let inp = ChannelInput {
            raw_input: "xi'an",
            active_code: "xi'an",
            compose_syls: None,
            compose_char_first: false,
            compose_chars_empty: true,
            fuzzy_flags: 0,
            correction_enabled: true,
        };
        let space = ch.expand(&inp);
        assert_eq!(space.channel_id, ChannelId::FullPinyin);
        assert_eq!(space.pinyin_str, "xian");
        assert_eq!(space.boundaries, vec![2]);
        assert!(space.has_delims);
        assert!(space.is_full_pinyin);
        assert_eq!(space.exact_n, 2);
        assert!(space.allow_symbol_hints);
        assert!(space.stage_enabled(StageId::DICT_EXACT_AND_PREFIX));
        assert!(!space.stage_enabled(StageId::SHUANGPIN_TAIL));
    }
}
