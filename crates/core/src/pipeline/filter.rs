//! S3-1 过滤与呈现段（Filter + Present）：纯函数排序、配额裁剪、首屏保护、位移记账与唯一展示投影。
//!
//! 约束：
//! - 严格 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零浮点、零 `HashMap`/`HashSet`；
//! - **物理隔离**：零 `dict::*` 引用、零 `MemoryView` 引用、零 `EditState` 引用；
//! - 所有排序与首屏保护 100% 仅依据 `CandidateRecord` 自身的 `score_trace` / `source` / `form` / `evidence` 完成；
//! - 每次首屏重排、推迟、让位或固定槽位注入都写入 `PageGuardTrace`（`rank_after_score` / `rank_final` / `GuardMoves`）。

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use protocol::CandidateKind;

use crate::pinyin::is_hanzi;
use crate::ranking::{self, Match, Source, reason};
use crate::{symbol, trad};

use super::record::{
    CandidateRecord, EvidenceFlags, GuardMoves, PageGuardTrace, ScoreTrace, StageId,
};
use super::{CapState, GEN_SENTENCE_LIMIT, SYMBOL_HINT_SLOT, apply_cap, source_to_kind};

/// 过滤段运行模式：常规首屏保护 vs 增量组词态预算。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum FilterMode {
    Standard {
        exact_has_credible: bool,
        reposition_english: bool,
        allow_symbol_hints: bool,
    },
    Compose {
        char_first: bool,
        chars_empty: bool,
    },
}

/// 过滤与呈现段只读上下文（物理禁止传入 `LexiconSnapshot` / `MemoryView` / `EditState`）。
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub(crate) struct FilterCtx<'a> {
    pub page_size: usize,
    pub max_pages: usize,
    pub cluster_slot_limit: usize,
    pub truncate_to_cap: bool,
    pub mode: FilterMode,
    pub cap_state: CapState,
    pub traditional_mode: bool,
    pub ascii_mode: bool,
    pub active_pinyin: &'a str,
}

/// 唯一展示候选记录（合并旧 `PipelineCandidate` 与 `step::DecodedCandidate`）。
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct PresentationCandidate {
    pub text: String,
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
    pub score_trace: ScoreTrace,
}

/// 过滤与呈现段输出模型。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct PresentationModel {
    pub candidates: Vec<PresentationCandidate>,
    pub symbol_hint_inserted: bool,
}

fn permute_records(records: &mut [CandidateRecord], order: &[usize]) {
    let n = records.len();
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
    let mut placed = vec![false; n];
    for start in 0..n {
        if placed[start] || order[start] == start {
            placed[start] = true;
            continue;
        }
        let mut cur = start;
        while !placed[cur] {
            placed[cur] = true;
            let next = order[cur];
            if !placed[next] {
                records.swap(cur, next);
            }
            cur = next;
        }
    }
}

/// 步骤 1：仅凭 `ScoreTrace::to_rank_key()` 执行确定性全序排列并记录 `rank_after_score`。
pub(crate) fn sort_records_by_score_trace(records: &mut [CandidateRecord]) {
    if records.is_empty() {
        return;
    }
    let has_clusters = records
        .iter()
        .any(|r| r.position_hint.cluster_anchor.is_some());
    let order = ranking::cluster_sort_order(records.len(), has_clusters, |i| {
        let r = &records[i];
        (
            r.text.as_str(),
            r.cluster_key(),
            r.form,
            r.score_trace.to_rank_key(),
        )
    });
    permute_records(records, &order);
    for (idx, r) in records.iter_mut().enumerate() {
        r.score_trace.page_guard.rank_after_score = idx.min(usize::from(u16::MAX)) as u16;
    }
}

#[inline]
fn is_paging_exempt_single_char(r: &CandidateRecord) -> bool {
    !r.score_trace.demoted
        && r.length.total_chars == 1
        && r.length.hanzi_chars == 1
        && ((r.evidence.reasons & reason::PREFIX_CHAR) != 0
            || (r.source == Source::Dictionary && r.score_trace.match_level == Match::Exact))
}

/// 步骤 2：同簇坑位限额 + 总页数容量截断（保留最多 `cap / 2` 条降权尾项并打标 `DEMOTED_TAIL`）。
pub(crate) fn apply_quotas_and_cap(
    records: &mut Vec<CandidateRecord>,
    cluster_slot_limit: usize,
    page_size: usize,
    max_pages: usize,
    truncate_to_cap: bool,
) {
    let has_clusters = records
        .iter()
        .any(|r| r.position_hint.cluster_anchor.is_some());
    if has_clusters {
        let limit = cluster_slot_limit.max(1);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        records.retain(|r| {
            let cnt = counts.entry(r.cluster_key().to_string()).or_insert(0);
            *cnt += 1;
            *cnt <= limit
        });
    }

    let cap = page_size.saturating_mul(max_pages);
    if truncate_to_cap && records.len() > cap {
        let mut demoted_tail: Vec<CandidateRecord> = Vec::new();
        let mut normal_all: Vec<CandidateRecord> = Vec::with_capacity(records.len());
        for r in records.drain(..) {
            if r.score_trace.demoted {
                demoted_tail.push(r);
            } else {
                normal_all.push(r);
            }
        }
        let keep_demoted = demoted_tail.len().min(cap / 2);
        let normal_cap = cap.saturating_sub(keep_demoted);
        let mut non_exempt_kept = 0usize;
        let mut normal_head: Vec<CandidateRecord> =
            Vec::with_capacity(normal_all.len().min(cap.saturating_mul(2)));
        for r in normal_all {
            if is_paging_exempt_single_char(&r) {
                normal_head.push(r);
            } else if non_exempt_kept < normal_cap {
                non_exempt_kept += 1;
                normal_head.push(r);
            }
        }
        for mut d in demoted_tail.into_iter().take(keep_demoted) {
            d.score_trace.page_guard.moves.set(GuardMoves::DEMOTED_TAIL);
            normal_head.push(d);
        }
        *records = normal_head;
    }
}

/// 步骤 3a：常规模式首页保护重排（每次位移写入对应 `GuardMoves` 位）。
pub(crate) fn apply_first_page_protections_records(
    records: &mut Vec<CandidateRecord>,
    page_size: usize,
    exact_has_credible: bool,
) {
    if records.len() <= 1 || page_size == 0 {
        return;
    }
    let is_completion_like = |r: &CandidateRecord| -> bool {
        r.source == Source::Completion
            || (!exact_has_credible
                && r.source == Source::Dictionary
                && (r.evidence.reasons & reason::PREFIX_EXT != 0)
                && r.score_trace.scored
                && r.score_trace.match_level == Match::Extension)
    };
    let is_polyphone = |r: &CandidateRecord| (r.evidence.reasons & reason::POLYPHONE) != 0;
    let has_cn_anchor = records
        .iter()
        .any(|r| !is_polyphone(r) && r.text.chars().any(is_hanzi));
    let poly_blocked = exact_has_credible || has_cn_anchor;

    if is_completion_like(&records[0])
        && let Some(pos) = records.iter().enumerate().skip(1).find_map(|(i, r)| {
            let not_demoted = !(r.score_trace.scored && r.score_trace.demoted);
            let not_foreign =
                !(r.score_trace.scored && r.score_trace.match_level == Match::Foreign);
            let multi_hanzi = r.text.chars().filter(|ch| is_hanzi(*ch)).count() >= 2;
            (!is_completion_like(r)
                && !r.evidence.flags.has(EvidenceFlags::VARIANT_PREFIX)
                && !(poly_blocked && is_polyphone(r))
                && r.source != Source::English
                && not_demoted
                && not_foreign
                && multi_hanzi)
                .then_some(i)
        })
    {
        let mut promoted = records.remove(pos);
        promoted
            .score_trace
            .page_guard
            .moves
            .set(GuardMoves::PROMOTED_OVER_COMPLETION);
        // 被压下的首位候选同样是「让位」的参与者，必须留下归因位，
        // 否则 `rank_final != rank_after_score` 的候选会出现无可解释位移。
        records[0]
            .score_trace
            .page_guard
            .moves
            .set(GuardMoves::PROMOTED_OVER_COMPLETION);
        records.insert(0, promoted);
    }

    let mut head: Vec<CandidateRecord> = Vec::with_capacity(page_size.min(records.len()));
    let mut poly_deferred: Vec<CandidateRecord> = Vec::new();
    let mut sec_sent_deferred: Vec<CandidateRecord> = Vec::new();
    let mut comp_deferred: Vec<CandidateRecord> = Vec::new();
    let mut variant_deferred: Vec<CandidateRecord> = Vec::new();
    let mut tail: Vec<CandidateRecord> = Vec::new();
    let mut page1_comp = 0usize;
    let mut page1_sent = 0usize;
    let mut hit_demoted = false;

    for mut r in records.drain(..) {
        if poly_blocked && is_polyphone(&r) {
            r.score_trace
                .page_guard
                .moves
                .set(GuardMoves::POLYPHONE_DEFERRED);
            poly_deferred.push(r);
            continue;
        }
        if !exact_has_credible
            && r.source == Source::Sentence
            && r.evidence.flags.has(EvidenceFlags::SECONDARY_SENTENCE)
        {
            r.score_trace
                .page_guard
                .moves
                .set(GuardMoves::SECONDARY_SENTENCE_DEFERRED);
            sec_sent_deferred.push(r);
            continue;
        }
        if head.len() < page_size && !hit_demoted {
            if r.score_trace.scored && r.score_trace.demoted {
                hit_demoted = true;
                tail.push(r);
            } else if r.source == Source::Sentence {
                if page1_sent < GEN_SENTENCE_LIMIT {
                    page1_sent += 1;
                    head.push(r);
                } else {
                    r.score_trace
                        .page_guard
                        .moves
                        .set(GuardMoves::SECONDARY_SENTENCE_DEFERRED);
                    sec_sent_deferred.push(r);
                }
            } else if is_completion_like(&r) {
                if page1_comp < 1 {
                    page1_comp += 1;
                    head.push(r);
                } else {
                    r.score_trace
                        .page_guard
                        .moves
                        .set(GuardMoves::COMPLETION_DEFERRED);
                    comp_deferred.push(r);
                }
            } else if exact_has_credible
                && !comp_deferred.is_empty()
                && (matches!(r.source, Source::Correction | Source::Fuzzy)
                    || (r.source == Source::English
                        && !r.evidence.flags.has(EvidenceFlags::EXPLICIT_PROMOTED)))
            {
                r.score_trace
                    .page_guard
                    .moves
                    .set(GuardMoves::VARIANT_DEFERRED);
                variant_deferred.push(r);
            } else {
                head.push(r);
            }
        } else {
            tail.push(r);
        }
    }

    records.extend(head);
    records.extend(comp_deferred);
    records.extend(variant_deferred);
    records.extend(tail);
    if !sec_sent_deferred.is_empty() {
        let at = records.len().min(page_size);
        records.splice(at..at, sec_sent_deferred);
    }
    if records.len() >= 2
        && page_size >= 3
        && let Some(pos) = records
            .iter()
            .position(|r| r.evidence.flags.has(EvidenceFlags::TWO_LETTER_TYPO))
    {
        let desired =
            if records[pos].score_trace.scored && records[pos].score_trace.context_lift >= 2 {
                1
            } else {
                2
            }
            .min(page_size.saturating_sub(1))
            .min(records.len().saturating_sub(1));
        if pos > desired {
            let mut typo_cand = records.remove(pos);
            typo_cand
                .score_trace
                .page_guard
                .moves
                .set(GuardMoves::TYPO_REPOSITIONED);
            records.insert(desired, typo_cand);
        }
    }
    if !poly_deferred.is_empty() {
        let at = records.len().min(page_size);
        records.splice(at..at, poly_deferred);
    }
}

/// 步骤 3b：将提权英文候选移至前 2 条中文候选之后并写 `ENGLISH_REPOSITIONED`。
pub(crate) fn reposition_promoted_english_records(records: &mut Vec<CandidateRecord>) {
    if records.len() <= 1 {
        return;
    }
    let mut english: Vec<CandidateRecord> = Vec::new();
    let mut i = 0;
    while i < records.len() {
        if records[i].source == Source::English
            && records[i]
                .evidence
                .flags
                .has(EvidenceFlags::EXPLICIT_PROMOTED)
        {
            let mut r = records.remove(i);
            r.score_trace
                .page_guard
                .moves
                .set(GuardMoves::ENGLISH_REPOSITIONED);
            english.push(r);
        } else {
            i += 1;
        }
    }
    if english.is_empty() {
        return;
    }
    let base = records.len().min(2);
    for (k, r) in english.into_iter().enumerate() {
        let at = (base + k).min(records.len());
        records.insert(at, r);
    }
}

/// 步骤 3c：将拼音直出符号插入首屏固定第 5 槽并写 `SYMBOL_INSERTED`。
pub(crate) fn insert_symbol_hints_records(
    records: &mut Vec<CandidateRecord>,
    active_pinyin: &str,
) -> bool {
    let hints = symbol::hints_for_pinyin(active_pinyin);
    if hints.is_empty() {
        return false;
    }
    for sym in hints.iter().take(1) {
        if records.iter().any(|r| r.text == *sym) {
            continue;
        }
        let at = SYMBOL_HINT_SLOT.min(records.len());
        let mut sym_rec =
            CandidateRecord::new((*sym).to_string(), Source::Symbol, StageId::SYMBOL_HINT);
        sym_rec.score_trace.page_guard = PageGuardTrace {
            rank_after_score: u16::MAX,
            rank_final: at.min(usize::from(u16::MAX)) as u16,
            moves: GuardMoves(GuardMoves::SYMBOL_INSERTED),
        };
        records.insert(at, sym_rec);
    }
    true
}

/// 过滤与呈现总入口（固定四步：全序排序 → 配额裁剪 → 首屏保护/组词预算 → 唯一展示投影）。
#[allow(dead_code)]
pub(crate) fn filter_and_present(
    ctx: &FilterCtx<'_>,
    mut records: Vec<CandidateRecord>,
) -> PresentationModel {
    sort_records_by_score_trace(&mut records);
    apply_quotas_and_cap(
        &mut records,
        ctx.cluster_slot_limit,
        ctx.page_size,
        ctx.max_pages,
        ctx.truncate_to_cap,
    );

    let symbol_hint_inserted = apply_mode_guards(ctx, &mut records);
    let candidates = present_records(records, ctx.cap_state, ctx.traditional_mode, ctx.ascii_mode);
    PresentationModel {
        candidates,
        symbol_hint_inserted,
    }
}

/// 步骤 3：模式化首屏保护 / 组词态预算，并回填 `rank_final`。返回是否插入了符号提示。
pub(crate) fn apply_mode_guards(ctx: &FilterCtx<'_>, records: &mut Vec<CandidateRecord>) -> bool {
    let mut symbol_hint_inserted = false;
    match ctx.mode {
        FilterMode::Compose {
            char_first,
            chars_empty,
        } => {
            let multi_budget = ctx.page_size.saturating_mul(3);
            let mut multi_seen = 0usize;
            records.retain(|r| {
                if r.text.chars().count() > 1 {
                    multi_seen += 1;
                    multi_seen <= multi_budget
                } else {
                    true
                }
            });
            if char_first
                && chars_empty
                && let Some(pos) = records.iter().position(|r| r.text.chars().count() == 1)
                && pos > 0
            {
                let mut first_char = records.remove(pos);
                first_char
                    .score_trace
                    .page_guard
                    .moves
                    .set(GuardMoves::COMPOSE_CHAR_FIRST);
                records.insert(0, first_char);
            }
        }
        FilterMode::Standard {
            exact_has_credible,
            reposition_english,
            allow_symbol_hints,
        } => {
            apply_first_page_protections_records(records, ctx.page_size, exact_has_credible);
            if reposition_english {
                reposition_promoted_english_records(records);
            }
            if allow_symbol_hints {
                symbol_hint_inserted = insert_symbol_hints_records(records, ctx.active_pinyin);
            }
        }
    }

    for (idx, r) in records.iter_mut().enumerate() {
        r.score_trace.page_guard.rank_final = idx.min(usize::from(u16::MAX)) as u16;
        // 兜底归因：任何位置变化都必须能从 `GuardMoves` 读出原因。
        // 具体规则（提权/推迟/让位/手误/符号槽）已在执行现场置位；这里只补
        // 「由其他候选的整体移动被动带位移」的条目。
        if r.score_trace.page_guard.rank_final != r.score_trace.page_guard.rank_after_score
            && r.score_trace.page_guard.moves.0 == 0
        {
            r.score_trace
                .page_guard
                .moves
                .set(GuardMoves::POSITION_SHIFTED);
        }
    }
    symbol_hint_inserted
}

/// 唯一展示投影（合并全拼与双拼原本重复的 44 行转换代码）。
pub(crate) fn present_records(
    records: Vec<CandidateRecord>,
    cap_state: CapState,
    traditional_mode: bool,
    ascii_mode: bool,
) -> Vec<PresentationCandidate> {
    records
        .into_iter()
        .map(|r| {
            let display = if r.source == Source::English {
                apply_cap(&r.text, cap_state)
            } else if traditional_mode && !trad::is_traditional(&r.text) {
                trad::to_traditional(&r.text)
            } else {
                r.text.clone()
            };
            let kind = source_to_kind(r.source);
            let learnable = !ascii_mode
                && !matches!(
                    r.source,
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
            let is_sentence = r.is_sentence();
            let is_completion = r.source == Source::Completion;
            let tier = r
                .score_trace
                .diag_tier(r.source, is_sentence, is_completion);
            let match_level = r
                .score_trace
                .scored
                .then_some(r.score_trace.match_level.rank());
            let form = r.form.rank();
            let score = r
                .raw_freq
                .exact_key_freq
                .map(|f| f.min(i32::MAX as u32) as i32);
            PresentationCandidate {
                text: display,
                raw_word: r.text,
                comment: None,
                kind,
                source: r.source,
                tier,
                match_level,
                form,
                score,
                learnable,
                consumed_syllables: r.length.consumed_syllables,
                reasons: r.evidence.reasons,
                score_trace: r.score_trace,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_scored_record(text: &str, source: Source, tier: u8, freq: u32) -> CandidateRecord {
        let mut r = CandidateRecord::new(text.to_string(), source, StageId::DICT_EXACT_AND_PREFIX);
        r.score_trace = ScoreTrace {
            scored: true,
            effective_match_tier: tier,
            lexicon_freq: freq,
            match_level: Match::Exact,
            ..ScoreTrace::default()
        };
        r
    }

    #[test]
    fn displaced_candidates_always_have_attributable_guard_moves_in_pool() {
        let mut c_comp = make_scored_record("你好吗", Source::Completion, 0, 5000);
        c_comp.score_trace.match_level = Match::Extension;
        let c_word = make_scored_record("你好", Source::Dictionary, 1, 3000);
        let mut c_poly = make_scored_record("尼豪", Source::Correction, 1, 2000);
        c_poly.evidence.reasons |= reason::POLYPHONE;
        let mut c_eng = make_scored_record("hello", Source::English, 0, 9999);
        c_eng
            .evidence
            .flags
            .set(EvidenceFlags::EXPLICIT_PROMOTED, true);

        let ctx = FilterCtx {
            page_size: 5,
            max_pages: 4,
            cluster_slot_limit: 2,
            truncate_to_cap: true,
            mode: FilterMode::Standard {
                exact_has_credible: true,
                reposition_english: true,
                allow_symbol_hints: true,
            },
            cap_state: CapState::Lower,
            traditional_mode: false,
            ascii_mode: false,
            active_pinyin: "dian",
        };
        let model = filter_and_present(&ctx, vec![c_comp, c_word, c_poly, c_eng]);
        assert!(model.symbol_hint_inserted);

        let any_displaced = model.candidates.iter().any(|c| {
            c.score_trace.page_guard.rank_final != c.score_trace.page_guard.rank_after_score
        });
        assert!(
            any_displaced,
            "构造样例应至少触发一条首页位移，否则本测试失去意义"
        );

        // 逐条归因：凡发生位移的候选，必须至少有一个 GuardMoves 位解释其位移。
        for c in &model.candidates {
            let displaced =
                c.score_trace.page_guard.rank_final != c.score_trace.page_guard.rank_after_score;
            if displaced {
                assert!(
                    c.score_trace.page_guard.moves.0 != 0,
                    "候选 {:?} 位移了却没有 GuardMoves 归因",
                    c.text
                );
            }
        }

        // 插入位（符号/组词首字）不能单独充当位移归因：位移候选必须带位移类位。
        const DISPLACEMENT_MOVES: u16 = GuardMoves::PROMOTED_OVER_COMPLETION
            | GuardMoves::POLYPHONE_DEFERRED
            | GuardMoves::SECONDARY_SENTENCE_DEFERRED
            | GuardMoves::COMPLETION_DEFERRED
            | GuardMoves::VARIANT_DEFERRED
            | GuardMoves::TYPO_REPOSITIONED
            | GuardMoves::ENGLISH_REPOSITIONED
            | GuardMoves::DEMOTED_TAIL
            | GuardMoves::POSITION_SHIFTED;
        let displaced_with_move_bit = model.candidates.iter().filter(|c| {
            c.score_trace.page_guard.rank_final != c.score_trace.page_guard.rank_after_score
                && c.score_trace.page_guard.moves.0 & DISPLACEMENT_MOVES != 0
        });
        assert!(
            displaced_with_move_bit.count() > 0,
            "位移动因必须落在位移类 GuardMoves 位上，而不是仅靠插入位"
        );
        // 核对符号槽位标记与提权英文标记
        assert!(model.candidates.iter().any(|c| {
            c.score_trace
                .page_guard
                .moves
                .has(GuardMoves::SYMBOL_INSERTED)
        }));
        assert!(model.candidates.iter().any(|c| {
            c.score_trace
                .page_guard
                .moves
                .has(GuardMoves::ENGLISH_REPOSITIONED)
        }));
    }

    #[test]
    fn compose_mode_char_first_sets_guard_move() {
        let r_word = make_scored_record("你好", Source::Dictionary, 0, 5000);
        let r_char = make_scored_record("你", Source::Dictionary, 1, 4000);
        let ctx = FilterCtx {
            page_size: 5,
            max_pages: 4,
            cluster_slot_limit: 2,
            truncate_to_cap: false,
            mode: FilterMode::Compose {
                char_first: true,
                chars_empty: true,
            },
            cap_state: CapState::Lower,
            traditional_mode: false,
            ascii_mode: false,
            active_pinyin: "nihao",
        };
        let model = filter_and_present(&ctx, vec![r_word, r_char]);
        assert_eq!(model.candidates[0].raw_word, "你");
        assert!(
            model.candidates[0]
                .score_trace
                .page_guard
                .moves
                .has(GuardMoves::COMPOSE_CHAR_FIRST)
        );
        assert_eq!(
            model.candidates[0].score_trace.page_guard.rank_after_score,
            1
        );
        assert_eq!(model.candidates[0].score_trace.page_guard.rank_final, 0);
    }

    #[test]
    fn prop_apply_quotas_and_cap_preserves_all_exempt_single_chars_and_n10_order() {
        struct Lcg(u64);
        impl Lcg {
            fn next_u64(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0
            }
            fn usize_in(&mut self, lo: usize, hi: usize) -> usize {
                let span = (hi - lo + 1) as u64;
                lo + (self.next_u64() % span) as usize
            }
        }

        let mut lcg = Lcg(0xC0DE_2026_1225);
        for trial in 0..200 {
            let page_size = lcg.usize_in(1, 9);
            let max_pages = lcg.usize_in(1, 8);
            let cap = page_size * max_pages;
            let multi_count = lcg.usize_in(0, 90);
            let tail_foreign_count = lcg.usize_in(0, 20);
            let prefix_single_count = lcg.usize_in(1, 70);
            let exact_single_count = lcg.usize_in(0, 70);
            let demoted_count = lcg.usize_in(0, 16);
            let has_pin = (lcg.next_u64() & 1) == 1;

            let mut records: Vec<CandidateRecord> = Vec::new();
            let mut expected_exempt: Vec<String> = Vec::new();

            if has_pin {
                let mut pin = make_scored_record("置顶词", Source::Dictionary, 1, 100);
                pin.score_trace.explicit_rank = ranking::explicit::PINNED;
                records.push(pin);
            }
            for i in 0..multi_count {
                let text = alloc::format!("多词{i:03}");
                let mut r = make_scored_record(
                    &text,
                    Source::Dictionary,
                    5,
                    5000u32.saturating_sub(i as u32),
                );
                r.score_trace.match_level = Match::Extension;
                records.push(r);
            }
            for i in 0..tail_foreign_count {
                let text = alloc::format!("tail{i:02}");
                let mut r =
                    make_scored_record(&text, Source::English, 9, 1000u32.saturating_sub(i as u32));
                r.score_trace.match_level = Match::Foreign;
                records.push(r);
            }
            for i in 0..prefix_single_count {
                let ch = char::from_u32(0x4E00 + (i as u32)).unwrap();
                let text = ch.to_string();
                let mut r = make_scored_record(
                    &text,
                    Source::Dictionary,
                    8,
                    3000u32.saturating_sub(i as u32),
                );
                r.score_trace.match_level = Match::Truncation;
                r.evidence.reasons |= reason::PREFIX_CHAR;
                expected_exempt.push(text);
                records.push(r);
            }
            for i in 0..exact_single_count {
                let ch = char::from_u32(0x5000 + (i as u32)).unwrap();
                let text = ch.to_string();
                let r = make_scored_record(
                    &text,
                    Source::Dictionary,
                    2,
                    4000u32.saturating_sub(i as u32),
                );
                expected_exempt.push(text);
                records.push(r);
            }
            for i in 0..demoted_count {
                let text = if i % 2 == 0 {
                    char::from_u32(0x5200 + (i as u32)).unwrap().to_string()
                } else {
                    alloc::format!("降权{i:02}")
                };
                let mut r = make_scored_record(&text, Source::Dictionary, 1, 9000);
                r.score_trace.demoted = true;
                if i % 2 == 0 {
                    r.evidence.reasons |= reason::PREFIX_CHAR;
                }
                records.push(r);
            }

            let total_non_exempt_normal = records
                .iter()
                .filter(|r| !r.score_trace.demoted && !is_paging_exempt_single_char(r))
                .count();
            let expected_normal_cap = if records.len() > cap {
                cap.saturating_sub(demoted_count.min(cap / 2))
            } else {
                total_non_exempt_normal
            };

            sort_records_by_score_trace(&mut records);
            apply_quotas_and_cap(&mut records, 2, page_size, max_pages, true);

            for ex in &expected_exempt {
                assert!(
                    records.iter().any(|r| &r.text == ex),
                    "trial={trial} cap={cap}: 单字候选 {ex} 被截断丢失"
                );
            }
            if has_pin {
                assert_eq!(
                    records[0].text, "置顶词",
                    "trial={trial}: pinned 候选必须保持首位"
                );
            }
            let first_demoted = records.iter().position(|r| r.score_trace.demoted);
            if let Some(fd) = first_demoted {
                assert!(
                    records[fd..].iter().all(|r| r.score_trace.demoted),
                    "trial={trial}: 所有非 demoted 候选必须严格排在 demoted 之前"
                );
            }
            let non_demoted_slice = match first_demoted {
                Some(fd) => &records[..fd],
                None => &records[..],
            };
            for pair in non_demoted_slice.windows(2) {
                assert!(
                    pair[0].score_trace.to_rank_key() <= pair[1].score_trace.to_rank_key(),
                    "trial={trial}: 非降权段必须保持 RankKey 单调序"
                );
            }
            let non_exempt_normal = non_demoted_slice
                .iter()
                .filter(|r| !is_paging_exempt_single_char(r))
                .count();
            assert_eq!(
                non_exempt_normal,
                total_non_exempt_normal.min(expected_normal_cap),
                "trial={trial}: 豁免单字不得挤占非单字普通候选的 normal_cap 配额"
            );
        }
    }
}
