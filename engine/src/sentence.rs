//! 整句解码兼容薄包装（单真源实现已下沉至 `core_engine::sentence`，全链路零浮点 Q20 定点）。

use std::cmp::Ordering;

use core_engine::MemoryView;
use core_engine::sentence::{self as core_sentence, SentenceTuning};

pub use core_engine::sentence::{
    BIGRAM_MIN_COUNT, LOW_FREQ_CUTOFF, MIN_SYLLABLES, SentenceWordSpan,
};

pub(crate) const EDIT_COST: f64 = 8.0;
pub(crate) const ABBREV_PENALTY: f64 = 4.0;
pub(crate) const LOW_FREQ_PENALTY: f64 = 1.0;
pub(crate) const TWO_CHAR_STRONG_SCORE: f64 = -15.6;
pub(crate) const TWO_CHAR_MARGIN_SCORE: f64 = -17.6;

const Q20_SCALE: f64 = (1u64 << 20) as f64;

/// 整句解码输出条目（兼容对外 `score: f64` 诊断接口，底稿来自 `core_engine::sentence::SentenceEntry` Q20 整数）。
#[derive(Debug, Clone)]
pub struct SentenceEntry {
    pub text: String,
    pub score: f64,
    pub ref_score: f64,
    pub score_q20: i64,
    pub ref_score_q20: i64,
    pub seg_mask: u64,
    pub segment_count: u8,
    pub clean_coverage: bool,
    pub abbrev_edge_count: u8,
    pub strong_bigram: bool,
    pub neural_scored: bool,
    pub spans: Vec<SentenceWordSpan>,
}

impl From<core_sentence::SentenceEntry> for SentenceEntry {
    fn from(e: core_sentence::SentenceEntry) -> Self {
        Self {
            text: e.text,
            score: (e.score_q20 as f64) / Q20_SCALE,
            ref_score: (e.ref_score_q20 as f64) / Q20_SCALE,
            score_q20: e.score_q20,
            ref_score_q20: e.ref_score_q20,
            seg_mask: e.seg_mask,
            segment_count: e.segment_count,
            clean_coverage: e.clean_coverage,
            abbrev_edge_count: e.abbrev_edge_count,
            strong_bigram: e.strong_bigram,
            neural_scored: e.neural_scored,
            spans: e.spans,
        }
    }
}

/// 1/1024 nat 定点对数概率（N5 排序空间唯一数值类型，与 `protocol::LogProb` 同口径）。
pub type LogProb = i32;

#[inline]
pub fn score_to_log_prob(score: f64) -> LogProb {
    if score.is_nan() || score == f64::NEG_INFINITY {
        return i32::MIN;
    }
    if score == f64::INFINITY {
        return i32::MAX;
    }
    let scaled = (score * 1024.0).round();
    if scaled <= f64::from(i32::MIN) {
        i32::MIN
    } else if scaled >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        scaled as i32
    }
}

/// 确定性全序决胜键（N5）：高 `score` 优先 → 短 `len` 优先 → 小 `entry_id` 优先。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RankKey {
    pub score: LogProb,
    pub len: u8,
    pub entry_id: u32,
}

impl RankKey {
    #[inline]
    pub const fn new(score: LogProb, len: u8, entry_id: u32) -> Self {
        Self {
            score,
            len,
            entry_id,
        }
    }

    #[inline]
    pub fn cmp_total(&self, other: &Self) -> Ordering {
        other
            .score
            .cmp(&self.score)
            .then_with(|| self.len.cmp(&other.len))
            .then_with(|| self.entry_id.cmp(&other.entry_id))
    }
}

#[inline]
fn fnv1a_u32(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in s.as_bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[inline]
pub fn sentence_rank_key(entry: &SentenceEntry) -> RankKey {
    let len = entry.text.chars().count().min(usize::from(u8::MAX)) as u8;
    RankKey::new(score_to_log_prob(entry.score), len, fnv1a_u32(&entry.text))
}

#[inline]
pub fn cmp_sentence_entry(a: &SentenceEntry, b: &SentenceEntry) -> Ordering {
    sentence_rank_key(a)
        .cmp_total(&sentence_rank_key(b))
        .then_with(|| a.text.cmp(&b.text))
}

#[inline]
pub(crate) fn f64_to_q20(v: f64) -> i64 {
    (v * Q20_SCALE).round() as i64
}

/// 将运行期 `tuning::Tuning` 转换为 `core_engine::sentence::SentenceTuning`（纯整数 Q20/毫分）。
pub(crate) fn current_sentence_tuning() -> SentenceTuning {
    let t = crate::tuning::tuning();
    let neural_lm_weight_milli = if t.neural_lm_weight <= 0.0 {
        0
    } else {
        (t.neural_lm_weight * 1000.0).round() as i64
    };
    SentenceTuning {
        abbrev_penalty_q20: f64_to_q20(t.abbrev_penalty),
        edit_cost_q20: f64_to_q20(t.edit_cost),
        low_freq_cutoff: t.low_freq_cutoff,
        low_freq_penalty_q20: f64_to_q20(t.low_freq_penalty),
        bigram_min_count: t.bigram_min_count,
        two_char_strong_score_q20: f64_to_q20(t.two_char_strong_score),
        two_char_margin_score_q20: f64_to_q20(t.two_char_margin_score),
        neural_lm_weight_milli,
        neural_rerank_top_n: t.neural_rerank_top_n,
        neural_beam_width: t.neural_beam_width,
    }
}

fn with_global_snapshot<R>(f: impl FnOnce(&dict::ReadOnlyLexicon, &dyn MemoryView) -> R) -> R {
    let lex = crate::dictionary::current_lexicon_snapshot();
    if let Some(mem) = crate::dictionary::global_user_memory() {
        let view = mem.latest_view();
        f(&lex, &view)
    } else {
        f(&lex, &core_engine::EmptyMemoryView)
    }
}

pub fn decode(input: &str, prev: Option<&str>, limit: usize) -> Vec<String> {
    decode_meta(input, prev, limit)
        .into_iter()
        .map(|e| e.text)
        .collect()
}

pub fn decode_meta(input: &str, prev: Option<&str>, limit: usize) -> Vec<SentenceEntry> {
    decode_meta_with_boundaries(input, prev, limit, &[])
}

pub fn decode_meta_with_boundaries(
    input: &str,
    prev: Option<&str>,
    limit: usize,
    boundaries: &[usize],
) -> Vec<SentenceEntry> {
    decode_meta_with_context(input, prev, prev, limit, boundaries, true)
}

pub fn decode_meta_with_context(
    input: &str,
    prev_word: Option<&str>,
    neural_ctx: Option<&str>,
    limit: usize,
    boundaries: &[usize],
    polyphone_enabled: bool,
) -> Vec<SentenceEntry> {
    let st = current_sentence_tuning();
    with_global_snapshot(|lex, mem| {
        core_sentence::decode_meta_with_context(
            lex,
            mem,
            input,
            prev_word,
            neural_ctx,
            limit,
            boundaries,
            polyphone_enabled,
            &st,
        )
        .into_iter()
        .map(SentenceEntry::from)
        .collect()
    })
}

pub fn decode_syllable_lattice(
    slots: &[Vec<String>],
    prev_word: Option<&str>,
    neural_ctx: Option<&str>,
    limit: usize,
    polyphone_enabled: bool,
) -> Vec<SentenceEntry> {
    let st = current_sentence_tuning();
    with_global_snapshot(|lex, mem| {
        core_sentence::decode_syllable_lattice(
            lex,
            mem,
            slots,
            prev_word,
            neural_ctx,
            limit,
            polyphone_enabled,
            &st,
        )
        .into_iter()
        .map(SentenceEntry::from)
        .collect()
    })
}

pub fn decode_two_syllables(
    input: &str,
    prev: Option<&str>,
    limit: usize,
    boundaries: &[usize],
) -> Vec<SentenceEntry> {
    let st = current_sentence_tuning();
    with_global_snapshot(|lex, mem| {
        core_sentence::decode_two_syllables(lex, mem, input, prev, limit, boundaries, &st)
            .into_iter()
            .map(SentenceEntry::from)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_rejects_non_pinyin() {
        assert!(decode("hello world", None, 3).is_empty());
        assert!(decode("abc", None, 3).is_empty());
    }

    #[test]
    fn decode_two_syllables_skips_single_syllable_inputs() {
        assert!(decode_two_syllables("xian", None, 6, &[]).is_empty());
        assert!(decode_two_syllables("yuan", None, 6, &[]).is_empty());
        assert!(decode_two_syllables("ni", None, 6, &[]).is_empty());
    }

    fn make_entry(text: &str, score: f64, ref_score: f64) -> SentenceEntry {
        SentenceEntry {
            text: text.to_string(),
            score,
            ref_score,
            score_q20: 0,
            ref_score_q20: 0,
            seg_mask: 0,
            segment_count: 2,
            clean_coverage: true,
            abbrev_edge_count: 0,
            strong_bigram: false,
            neural_scored: false,
            spans: Vec::new(),
        }
    }

    #[test]
    fn rank_key_total_order_and_nan_safety() {
        assert_eq!(score_to_log_prob(f64::NAN), i32::MIN);
        assert_eq!(score_to_log_prob(f64::NEG_INFINITY), i32::MIN);
        assert_eq!(score_to_log_prob(f64::INFINITY), i32::MAX);
        assert_eq!(score_to_log_prob(-10.0), -10_240);
        assert_eq!(score_to_log_prob(0.0), 0);

        let a = RankKey::new(-1000, 2, 10);
        let b = RankKey::new(-1000, 2, 20);
        let c = RankKey::new(-1000, 3, 1);
        let d = RankKey::new(-1001, 1, 0);
        assert_eq!(a.cmp_total(&b), Ordering::Less);
        assert_eq!(b.cmp_total(&c), Ordering::Less);
        assert_eq!(c.cmp_total(&d), Ordering::Less);

        let mut fwd = vec![
            make_entry("今天天气", -12.0, -10.0),
            make_entry("今天天晴", -12.0, -10.0),
            make_entry("短词", -12.0, -10.0),
            make_entry("异常分A", f64::NAN, -10.0),
            make_entry("异常分B", f64::NEG_INFINITY, -10.0),
            make_entry("高分句", -5.5, -5.5),
        ];
        let mut rev = fwd.clone();
        rev.reverse();
        fwd.sort_by(cmp_sentence_entry);
        rev.sort_by(cmp_sentence_entry);

        let fwd_texts: Vec<&str> = fwd.iter().map(|e| e.text.as_str()).collect();
        let rev_texts: Vec<&str> = rev.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(fwd_texts, rev_texts, "RankKey 全序排序必须与输入排列无关");
        assert_eq!(fwd_texts[0], "高分句");
        assert_eq!(fwd_texts[1], "短词", "同分时更短 len 胜出（RankKey N5）");
    }
}
