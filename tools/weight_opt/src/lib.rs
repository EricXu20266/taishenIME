//! 泰深输入法语权重坐标下降优化器框架（S3-4-2）。
//!
//! 对 `protocol::WEIGHT_BOUNDS` 中 `tunable == true && step > 0` 的字段做整数 `±1 step`
//! 扰动（clamp 在 `[min, max]`），接受条件为「exam 硬约束通过 且 门禁综合分严格改进」。
//! 最终权重必须经 [`gated::GatedUpgrade::approve`] 的 N8 门禁，结果反映在
//! [`OptResult::gate`]；门禁拒绝时 `best` 不变，仅标记。
//!
//! 本 crate 含优化器框架与真实评测接入（A2a）：[`CorpusEvaluator`] 经
//! `runtime::RuntimeConfig::decode_options_override` 注入点把任意 [`RankingWeights`]
//! 映射为 `DecodeOptions` 并进程内跑 `eval::eval_pairs`；框架测试仍用 mock 评测器。
//! exam 硬约束与 objective 打分的完整接线由后续批次完成。
//!
//! WP-Q1（S3-4 工具缺陷修复）：新增 [`EvalMode::ArticleWords`] 三组语料口径与
//! [`JointEvaluator`] / [`coordinate_descent_joint`] 三组联合路径——full / typo /
//! article 三组同时评测，任一组 `top1_char_acc` 跌破基线容忍下界（基线 CI95 下界，
//! 与 `eval::check_against_baseline` 判据一致）即拒收，杜绝「单组通过、他组退化」
//! 的假阳性。门禁拒绝时 [`commit_joint`] 不触碰任何文件。

#![forbid(unsafe_code)]

use core_engine::DecodeOptions;
use eval::eval_pairs;
use gated::{GateError, GateRecord, GatedUpgrade};
use protocol::{RankingWeights, WEIGHT_BOUNDS};
use runtime::{LexiconStore, RuntimeConfig, RuntimeHost};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 单次评测结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvalResult {
    /// exam 硬约束是否通过（任一基线用例退化即 false）。
    pub exam_passed: bool,
    /// 语料反演 Top-1 字准确率（万分之一精度，如 9614 = 96.14%）。
    pub corpus_top1_char_acc: i64,
    /// 门禁综合分（Q20 定点；越大越优）。
    pub objective_score_q20: i64,
}

/// 评测器抽象：真实实现（后续批次）与 mock（本批测试）都实现它。
pub trait Evaluator {
    /// 对一组权重做评测，返回硬约束与门禁综合分。
    fn evaluate(&mut self, weights: &RankingWeights) -> EvalResult;
}

/// 一次被接受的扰动步记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepRecord {
    /// 字段名（与 `WeightBound::name` 一致）。
    pub field: &'static str,
    /// 扰动前的值。
    pub from: i64,
    /// 扰动后的值（已 clamp 到 `[min, max]`）。
    pub to: i64,
    /// 该步之后的门禁综合分（Q20）。
    pub score: i64,
}

/// 坐标下降产出。
#[derive(Clone, Debug, PartialEq)]
pub struct OptResult {
    /// 最优权重；门禁拒绝时也不变，仅由 `gate` 标记。
    pub best: RankingWeights,
    /// 基线权重的门禁综合分（Q20）。
    pub base_score_q20: i64,
    /// 最优权重的门禁综合分（Q20）。
    pub best_score_q20: i64,
    /// 基线权重的 Top-1 字准确率（万分之一）。
    pub base_corpus_top1_char_acc: i64,
    /// 最优权重的 Top-1 字准确率（万分之一）。
    pub best_corpus_top1_char_acc: i64,
    /// 每次被接受的扰动步（按接受顺序）。
    pub improvements: Vec<StepRecord>,
    /// 实际执行的轮数（含触发收敛的最后一无改进轮）。
    pub rounds: usize,
    /// 实际调用评测器的次数（成本指标：每次约 15.7s/100 条）。
    pub evaluations: usize,
    /// N8 门禁结果：`Ok(())` 放行升级；`Err` 拒绝（best 不变，仅标记）。
    pub gate: Result<(), GateError>,
}

/// 读取可调权重的整数值；非 tunable 字段返回 `None`。
pub fn get_field(weights: &RankingWeights, name: &str) -> Option<i64> {
    match name {
        "abbrev_penalty_q20" => Some(weights.abbrev_penalty_q20),
        "bigram_min_count" => Some(i64::from(weights.bigram_min_count)),
        "context_builtin_weight" => Some(i64::from(weights.context_builtin_weight)),
        "context_tier1_min_lift" => Some(i64::from(weights.context_tier1_min_lift)),
        "context_weight_cap" => Some(i64::from(weights.context_weight_cap)),
        "credible_exact_freq" => Some(i64::from(weights.credible_exact_freq)),
        "credible_single_char_freq" => Some(i64::from(weights.credible_single_char_freq)),
        "edit_cost_q20" => Some(weights.edit_cost_q20),
        "low_freq_cutoff" => Some(i64::from(weights.low_freq_cutoff)),
        "low_freq_exact_word_threshold" => Some(i64::from(weights.low_freq_exact_word_threshold)),
        "low_freq_penalty_q20" => Some(weights.low_freq_penalty_q20),
        "neural_lm_weight_milli" => Some(weights.neural_lm_weight_milli),
        "neural_sentence_lm_floor_q20" => Some(weights.neural_sentence_lm_floor_q20),
        "phrase_group_consensus_lift_q20" => Some(weights.phrase_group_consensus_lift_q20),
        "sentence_abbrev_delta_limit_q20" => Some(weights.sentence_abbrev_delta_limit_q20),
        "sentence_alt_split_delta_limit_q20" => Some(weights.sentence_alt_split_delta_limit_q20),
        "sentence_delta_limit_q20" => Some(weights.sentence_delta_limit_q20),
        "sentence_lm_floor_q20" => Some(weights.sentence_lm_floor_q20),
        "single_initial_common_top100_bonus" => {
            Some(i64::from(weights.single_initial_common_top100_bonus))
        }
        "single_initial_user_log_scale" => Some(i64::from(weights.single_initial_user_log_scale)),
        "two_char_margin_score_q20" => Some(weights.two_char_margin_score_q20),
        "two_char_strong_score_q20" => Some(weights.two_char_strong_score_q20),
        "w_ctx_lift_milli" => Some(i64::from(weights.w_ctx_lift_milli)),
        "w_lex_freq_milli" => Some(i64::from(weights.w_lex_freq_milli)),
        "w_neural_milli" => Some(i64::from(weights.w_neural_milli)),
        "w_user_decay_milli" => Some(i64::from(weights.w_user_decay_milli)),
        _ => None,
    }
}

/// 写入可调权重字段。
///
/// 非 tunable 字段、`WEIGHT_BOUNDS` 未登记的字段、或越出 `[min, max]` 的值返回 `false`。
pub fn set_field(weights: &mut RankingWeights, name: &str, v: i64) -> bool {
    let Some(bound) = WEIGHT_BOUNDS.iter().find(|b| b.name == name) else {
        return false;
    };
    if !bound.tunable || v < bound.min || v > bound.max {
        return false;
    }
    match name {
        "abbrev_penalty_q20" => weights.abbrev_penalty_q20 = v,
        "bigram_min_count" => weights.bigram_min_count = v as u32,
        "context_builtin_weight" => weights.context_builtin_weight = v as u32,
        "context_tier1_min_lift" => weights.context_tier1_min_lift = v as u8,
        "context_weight_cap" => weights.context_weight_cap = v as u32,
        "credible_exact_freq" => weights.credible_exact_freq = v as u32,
        "credible_single_char_freq" => weights.credible_single_char_freq = v as u32,
        "edit_cost_q20" => weights.edit_cost_q20 = v,
        "low_freq_cutoff" => weights.low_freq_cutoff = v as u32,
        "low_freq_exact_word_threshold" => weights.low_freq_exact_word_threshold = v as u32,
        "low_freq_penalty_q20" => weights.low_freq_penalty_q20 = v,
        "neural_lm_weight_milli" => weights.neural_lm_weight_milli = v,
        "neural_sentence_lm_floor_q20" => weights.neural_sentence_lm_floor_q20 = v,
        "phrase_group_consensus_lift_q20" => weights.phrase_group_consensus_lift_q20 = v,
        "sentence_abbrev_delta_limit_q20" => weights.sentence_abbrev_delta_limit_q20 = v,
        "sentence_alt_split_delta_limit_q20" => weights.sentence_alt_split_delta_limit_q20 = v,
        "sentence_delta_limit_q20" => weights.sentence_delta_limit_q20 = v,
        "sentence_lm_floor_q20" => weights.sentence_lm_floor_q20 = v,
        "single_initial_common_top100_bonus" => {
            weights.single_initial_common_top100_bonus = v as u32
        }
        "single_initial_user_log_scale" => weights.single_initial_user_log_scale = v as u32,
        "two_char_margin_score_q20" => weights.two_char_margin_score_q20 = v,
        "two_char_strong_score_q20" => weights.two_char_strong_score_q20 = v,
        "w_ctx_lift_milli" => weights.w_ctx_lift_milli = v as i32,
        "w_lex_freq_milli" => weights.w_lex_freq_milli = v as i32,
        "w_neural_milli" => weights.w_neural_milli = v as i32,
        "w_user_decay_milli" => weights.w_user_decay_milli = v as i32,
        _ => return false,
    }
    true
}

/// 坐标下降优化器。
///
/// 对每个 `tunable && step > 0` 的字段尝试 `±1 step`（clamp 到 `[min, max]`），
/// 取「exam 通过且门禁综合分严格大于当前最优」的候选；两方向都改进时取分高者
/// （平分取 `+step`，保证确定性）。一整轮无改进即提前收敛，至多 `max_rounds` 轮。
///
/// 最终 `best` 经 [`GatedUpgrade::approve`] 做 N8 门禁，结果写入 [`OptResult::gate`]。
pub fn coordinate_descent<E: Evaluator>(
    eval: &mut E,
    base: RankingWeights,
    max_rounds: usize,
) -> OptResult {
    coordinate_descent_filtered(eval, base, max_rounds, &[])
}

/// 与 [`coordinate_descent`] 相同，但跳过 `skip` 列出的字段（不扰动、不评测）。
///
/// 用途（A2b）：[`UNMAPPED_TUNABLE_FIELDS`] 里的 11 个字段在 `DecodeOptions` 无同名承载，
/// 扰动它们不会改变评测结果——不跳过就是纯烧预算（22 次白评测 ≈ 5.7 分钟）。
/// `coordinate_descent` 传空切片，行为与改造前逐字一致。
pub fn coordinate_descent_filtered<E: Evaluator>(
    eval: &mut E,
    base: RankingWeights,
    max_rounds: usize,
    skip: &[&str],
) -> OptResult {
    let base_result = eval.evaluate(&base);
    let base_score = base_result.objective_score_q20;
    let mut evaluations = 1usize;

    let mut best = base;
    let mut best_score = base_score;
    let mut best_acc = base_result.corpus_top1_char_acc;
    let mut best_exam = base_result.exam_passed;
    let mut improvements: Vec<StepRecord> = Vec::new();
    let mut rounds = 0usize;

    for _ in 0..max_rounds {
        let mut improved = false;
        for bound in WEIGHT_BOUNDS {
            if !bound.tunable || bound.step <= 0 || skip.contains(&bound.name) {
                continue;
            }
            let cur = match get_field(&best, bound.name) {
                Some(v) => v,
                None => continue,
            };
            let mut candidate: Option<(i64, EvalResult)> = None;
            for delta in [bound.step, -bound.step] {
                let cand_val = cur.saturating_add(delta).clamp(bound.min, bound.max);
                if cand_val == cur {
                    continue;
                }
                let mut cand = best;
                if !set_field(&mut cand, bound.name, cand_val) {
                    continue;
                }
                let result = eval.evaluate(&cand);
                evaluations += 1;
                if !result.exam_passed {
                    continue;
                }
                let keep = match candidate {
                    Some((_, prev)) => result.objective_score_q20 > prev.objective_score_q20,
                    None => true,
                };
                if keep {
                    candidate = Some((cand_val, result));
                }
            }
            if let Some((cand_val, result)) = candidate
                && result.objective_score_q20 > best_score
                && set_field(&mut best, bound.name, cand_val)
            {
                best_score = result.objective_score_q20;
                best_acc = result.corpus_top1_char_acc;
                best_exam = result.exam_passed;
                improvements.push(StepRecord {
                    field: bound.name,
                    from: cur,
                    to: cand_val,
                    score: best_score,
                });
                improved = true;
            }
        }
        rounds += 1;
        if !improved {
            break;
        }
    }

    let record = GateRecord {
        exam_passed: best_exam,
        corpus_top1_not_decreasing: best_acc >= base_result.corpus_top1_char_acc,
        objective_score_q20: best_score,
    };
    let gate = GatedUpgrade::approve(best, record, base_score).map(|_| ());

    OptResult {
        best,
        base_score_q20: base_score,
        best_score_q20: best_score,
        base_corpus_top1_char_acc: base_result.corpus_top1_char_acc,
        best_corpus_top1_char_acc: best_acc,
        improvements,
        rounds,
        evaluations,
        gate,
    }
}

/// `WEIGHT_BOUNDS` 中 tunable 但 `DecodeOptions` 无同名、无法经 [`decode_options_for`] 注入的 11 个字段。
/// 这些字段经核心引擎其他路径生效，不经过 `DecodeOptions`。
/// `WEIGHT_BOUNDS` 新增 tunable 字段时必须同步审计本表
/// （单测 `every_tunable_field_is_mapped_or_explicitly_unmapped` 会拦截遗漏）。
pub const UNMAPPED_TUNABLE_FIELDS: &[&str] = &[
    "context_tier1_min_lift",
    "credible_single_char_freq",
    "low_freq_exact_word_threshold",
    "phrase_group_consensus_lift_q20",
    "sentence_alt_split_delta_limit_q20",
    "single_initial_common_top100_bonus",
    "single_initial_user_log_scale",
    "w_ctx_lift_milli",
    "w_lex_freq_milli",
    "w_neural_milli",
    "w_user_decay_milli",
];

/// 把 `RankingWeights` 的 19 个同名同类型字段映射到 `DecodeOptions`（A2a 注入路径）。
///
/// 映射集合 = `RankingWeights` 与 `DecodeOptions` 字段名交集（19 项）；
/// `cluster_slot_limit` / `neural_rerank_top_n` / `neural_beam_width` 的钳制口径与
/// `tuning::Tuning::apply_to_decode_options` 一致（1..=5 / 1..=64 / 4..=64）。
/// `DecodeOptions` 中无同名对应的字段（page_size / fuzzy / sort_mode 等）保持
/// `DecodeOptions::default()` 值；无同名字段的 tunable 权重见 [`UNMAPPED_TUNABLE_FIELDS`]。
pub fn decode_options_for(weights: &RankingWeights) -> DecodeOptions {
    DecodeOptions {
        cluster_slot_limit: weights.cluster_slot_limit.clamp(1, 5),
        credible_exact_freq: weights.credible_exact_freq,
        context_weight_cap: weights.context_weight_cap,
        context_builtin_weight: weights.context_builtin_weight,
        english_prefix_demote_oov: weights.english_prefix_demote_oov,
        sentence_delta_limit_q20: weights.sentence_delta_limit_q20,
        sentence_abbrev_delta_limit_q20: weights.sentence_abbrev_delta_limit_q20,
        sentence_lm_floor_q20: weights.sentence_lm_floor_q20,
        neural_sentence_lm_floor_q20: weights.neural_sentence_lm_floor_q20,
        abbrev_penalty_q20: weights.abbrev_penalty_q20,
        edit_cost_q20: weights.edit_cost_q20,
        low_freq_cutoff: weights.low_freq_cutoff,
        low_freq_penalty_q20: weights.low_freq_penalty_q20,
        bigram_min_count: weights.bigram_min_count,
        two_char_strong_score_q20: weights.two_char_strong_score_q20,
        two_char_margin_score_q20: weights.two_char_margin_score_q20,
        neural_lm_weight_milli: weights.neural_lm_weight_milli,
        neural_rerank_top_n: weights.neural_rerank_top_n.clamp(1, 64),
        neural_beam_width: weights.neural_beam_width.clamp(4, 64),
        ..DecodeOptions::default()
    }
}

/// 把权重序列化成 `crates/schema/ranking_weights.toml` 同构的 TOML 文本。
///
/// 只写 `runtime::tuning::Tuning::parse_toml` 会消费的 19 个键（分节名逐字一致），
/// 外加 `[meta].schema_version = 1` 与 `[invariants].respect_user_pin_demote = true`
/// （缺这两项 `parse_toml` 会拒绝加载或回退默认值）。`[bounds.*]` 不写——
/// 搜索空间真源仍在 schema 文件，产物只承载数值。
pub fn to_toml(w: &RankingWeights) -> String {
    format!(
        r#"# 泰深输入法候选排序权重（weight_opt 坐标下降产出）
# 由 tools/weight_opt --bin optimize 生成；分节与 crates/schema/ranking_weights.toml 同构，
# 可被 runtime::tuning::parse_toml 解析。零浮点：Q20 = 1_048_576，milli = 1000。

[meta]
schema_version = 1

[invariants]
respect_user_pin_demote = true

[credibility]
credible_exact_freq = {credible_exact_freq}
english_prefix_demote_oov = {english_prefix_demote_oov}

[context]
context_weight_cap = {context_weight_cap}
context_builtin_weight = {context_builtin_weight}
bigram_min_count = {bigram_min_count}

[sentence]
abbrev_penalty_q20 = {abbrev_penalty_q20}
edit_cost_q20 = {edit_cost_q20}
low_freq_cutoff = {low_freq_cutoff}
low_freq_penalty_q20 = {low_freq_penalty_q20}
two_char_strong_score_q20 = {two_char_strong_score_q20}
two_char_margin_score_q20 = {two_char_margin_score_q20}
sentence_delta_limit_q20 = {sentence_delta_limit_q20}
sentence_abbrev_delta_limit_q20 = {sentence_abbrev_delta_limit_q20}
sentence_lm_floor_q20 = {sentence_lm_floor_q20}

[neural_lm]
neural_lm_weight_milli = {neural_lm_weight_milli}
neural_rerank_top_n = {neural_rerank_top_n}
neural_beam_width = {neural_beam_width}
neural_sentence_lm_floor_q20 = {neural_sentence_lm_floor_q20}

[filter]
cluster_slot_limit = {cluster_slot_limit}
"#,
        credible_exact_freq = w.credible_exact_freq,
        english_prefix_demote_oov = w.english_prefix_demote_oov,
        context_weight_cap = w.context_weight_cap,
        context_builtin_weight = w.context_builtin_weight,
        bigram_min_count = w.bigram_min_count,
        abbrev_penalty_q20 = w.abbrev_penalty_q20,
        edit_cost_q20 = w.edit_cost_q20,
        low_freq_cutoff = w.low_freq_cutoff,
        low_freq_penalty_q20 = w.low_freq_penalty_q20,
        two_char_strong_score_q20 = w.two_char_strong_score_q20,
        two_char_margin_score_q20 = w.two_char_margin_score_q20,
        sentence_delta_limit_q20 = w.sentence_delta_limit_q20,
        sentence_abbrev_delta_limit_q20 = w.sentence_abbrev_delta_limit_q20,
        sentence_lm_floor_q20 = w.sentence_lm_floor_q20,
        neural_lm_weight_milli = w.neural_lm_weight_milli,
        neural_rerank_top_n = w.neural_rerank_top_n,
        neural_beam_width = w.neural_beam_width,
        neural_sentence_lm_floor_q20 = w.neural_sentence_lm_floor_q20,
        cluster_slot_limit = w.cluster_slot_limit,
    )
}

/// 原子切换：先写 `<path>.tmp`，`fs::sync_all` 后 `fs::rename` 覆盖目标。
///
/// `rename` 在同一目录内是原子的（Windows 走 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`），
/// 因此目标文件要么是旧内容、要么是完整新内容，不会出现半截写。
pub fn write_optimized_toml(path: &Path, w: &RankingWeights) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(to_toml(w).as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// 读 `<root>/tools/eval/sentence-blind-500.tsv` 前 `limit` 条，返回 `(pinyin, expected)`。
///
/// 列解析与 `eval::run_full_corpus` 相同：跳过 `#` 注释与空行，要求 ≥4 个 tab 列，
/// 第 3 列为拼音、第 4 列为期望文本。
pub fn load_cases(root: &Path, limit: usize) -> Result<Vec<(String, String)>, String> {
    load_cases_with_mode(root, limit, EvalMode::FullPinyin)
}

/// 评测模式（A4b）：决定 `sentence-blind-500.tsv` 的拼音列是否注入错拼。
/// WP-Q1：新增 `ArticleWords`（读 `article-real-2026-11-19.json`，与
/// `eval::run_full_corpus` 的 `article_words` 组同口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalMode {
    /// 原始全拼，对应 `CorpusReport::full_pinyin`。
    FullPinyin,
    /// 逐行注入邻键错拼，对应 `CorpusReport::typo_injected`。
    TypoInjected,
    /// 真实文章词，对应 `CorpusReport::article_words`。
    ArticleWords,
}

impl EvalMode {
    /// 三组联合评测的固定顺序：full → typo → article（与 `CorpusReport` 字段序一致）。
    pub const ALL: [EvalMode; 3] = [
        EvalMode::FullPinyin,
        EvalMode::TypoInjected,
        EvalMode::ArticleWords,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EvalMode::FullPinyin => "full_pinyin",
            EvalMode::TypoInjected => "typo_injected",
            EvalMode::ArticleWords => "article_words",
        }
    }
}

/// 按 `mode` 读前 `limit` 条。
///
/// `TypoInjected` 的种子取 `raw.lines().enumerate()` 的原始行号（含注释与空行），
/// 与 `eval::run_full_corpus` 的 `inject_typo(&py, idx)` 完全同口径——种子差一行就会
/// 得到不同的错拼串，两边指标不可比。
///
/// `ArticleWords` 读 `tools/eval/article-real-2026-11-19.json`，反序列化复用
/// `eval::ArticleFile`（与 `eval::run_full_corpus` 同一套结构），过滤口径逐字一致：
/// 按 segments → words 顺序，跳过 `pinyin` 或 `text` 为空的词。
pub fn load_cases_with_mode(
    root: &Path,
    limit: usize,
    mode: EvalMode,
) -> Result<Vec<(String, String)>, String> {
    if mode == EvalMode::ArticleWords {
        return load_article_cases(root, limit);
    }
    let path = root.join("tools/eval/sentence-blind-500.tsv");
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut cases = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        if cases.len() >= limit {
            break;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            let pinyin = match mode {
                EvalMode::FullPinyin => cols[2].to_string(),
                EvalMode::TypoInjected => eval::inject_typo(cols[2], idx),
                EvalMode::ArticleWords => unreachable!(),
            };
            cases.push((pinyin, cols[3].to_string()));
        }
    }
    Ok(cases)
}

/// 读 `article-real-2026-11-19.json` 前 `limit` 个有效词（`usize::MAX` = 全量）。
fn load_article_cases(root: &Path, limit: usize) -> Result<Vec<(String, String)>, String> {
    let path = root.join("tools/eval/article-real-2026-11-19.json");
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let article: eval::ArticleFile =
        serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let mut cases = Vec::new();
    'outer: for seg in &article.segments {
        for w in &seg.words {
            if cases.len() >= limit {
                break 'outer;
            }
            if !w.pinyin.is_empty() && !w.text.is_empty() {
                cases.push((w.pinyin.clone(), w.text.clone()));
            }
        }
    }
    Ok(cases)
}

/// 初始化评测词库（与 `eval::run_full_corpus` 同口径）：system_dict.db + 可选 bigram.db。
fn init_eval_dict(host: &RuntimeHost, root: &Path) {
    let dict = root.join("resources/system_dict.db");
    host.store().init_blocking(Some(dict.as_path()));
    let bigram = root.join("resources/bigram.db");
    if bigram.exists() {
        let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
    }
}

/// 真实语料评测器（A2a）：对任意 `RankingWeights` 构造独立 `RuntimeHost`，
/// 经 `RuntimeConfig::decode_options_override` 注入 [`decode_options_for`] 结果
/// （绕过进程级 `tuning()` 单例），按 `eval::run_full_corpus` 同口径计算指标。
pub struct CorpusEvaluator {
    root: PathBuf,
    cases: Vec<(String, String)>,
    exam_passed: bool,
    mode: EvalMode,
}

/// 单次评测的完整指标（A4b：敏感度扫描需要同时看准确率与 KSPC）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalMetrics {
    /// Top-1 字准确率（百分数，如 96.14）。
    pub top1_char_acc_pct: f64,
    /// 每字符键击数。
    pub kspc: f64,
    /// 门禁综合分（Q20 定点）。
    pub objective_score_q20: i64,
}

impl CorpusEvaluator {
    /// 构造评测器：读 `<root>/tools/eval/sentence-blind-500.tsv` 前 `limit` 条（全拼模式）。
    ///
    /// `exam_passed` 为调用方传入的硬约束标志——本批未接 exam 评测，
    /// 优化器把它当作门禁开关（true 时候选仅按综合分严格改进接受）。
    pub fn new(root: &Path, limit: usize, exam_passed: bool) -> Result<Self, String> {
        Self::with_mode(root, limit, exam_passed, EvalMode::FullPinyin)
    }

    /// 按指定模式构造（A4b）：`TypoInjected` 走邻键错拼语料。
    pub fn with_mode(
        root: &Path,
        limit: usize,
        exam_passed: bool,
        mode: EvalMode,
    ) -> Result<Self, String> {
        let cases = load_cases_with_mode(root, limit, mode)?;
        Ok(Self {
            root: root.to_path_buf(),
            cases,
            exam_passed,
            mode,
        })
    }

    pub fn mode(&self) -> EvalMode {
        self.mode
    }

    pub fn samples(&self) -> usize {
        self.cases.len()
    }

    /// 构造注入 DecodeOptions 的评测 host（显式关闭 EventLog，零 `%LOCALAPPDATA%` 写入）。
    fn build_host(&self, opts: DecodeOptions) -> RuntimeHost {
        let cfg = RuntimeConfig {
            event_log_enabled: false,
            decode_options_override: Some(opts),
            ..RuntimeConfig::default()
        };
        RuntimeHost::with_store_and_config(Arc::new(LexiconStore::new()), cfg)
    }

    /// 跑一次评测，返回完整指标（A4b 敏感度扫描用）。
    pub fn evaluate_metrics(&self, weights: &RankingWeights) -> EvalMetrics {
        let host = self.build_host(decode_options_for(weights));
        init_eval_dict(&host, &self.root);
        let sid = host.create_session();
        let metrics = eval_pairs(&host, sid, &self.cases);
        host.destroy_session(sid);
        let acc_q20 = (metrics.top1_char_acc_pct / 100.0 * 1_048_576.0).round() as i64;
        let kspc_q20 = (metrics.kspc / 10.0 * 1_048_576.0).round() as i64;
        EvalMetrics {
            top1_char_acc_pct: metrics.top1_char_acc_pct,
            kspc: metrics.kspc,
            objective_score_q20: acc_q20 - kspc_q20,
        }
    }
}

impl Evaluator for CorpusEvaluator {
    /// 评测一组权重：独立 host + 词库初始化 + `eval_pairs(&host, sid, &self.cases)`。
    ///
    /// 返回口径：
    /// - `exam_passed`：构造时传入的硬约束标志；
    /// - `corpus_top1_char_acc`：Top-1 字准确率，万分之一（96.14% → 9614）；
    /// - `objective_score_q20`：`Q20(top1_char_acc_pct / 100) − Q20(kspc / 10)`，
    ///   其中 `Q20(x) = round(x × 1_048_576)`；字准确率越高、每字符键击越少，分越高。
    fn evaluate(&mut self, weights: &RankingWeights) -> EvalResult {
        let m = self.evaluate_metrics(weights);
        EvalResult {
            exam_passed: self.exam_passed,
            corpus_top1_char_acc: (m.top1_char_acc_pct * 100.0) as i64,
            objective_score_q20: m.objective_score_q20,
        }
    }
}

/// 三组联合评测的单次结果（WP-Q1）：一次调用同时评 full / typo / article 三组。
///
/// 数组顺序一律为 [`EvalMode::ALL`]：`[full_pinyin, typo_injected, article_words]`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointEvalResult {
    /// exam 硬约束是否通过。
    pub exam_passed: bool,
    /// 每组 Top-1 字准确率（万分之一，9614 = 96.14%）。
    pub group_acc: [i64; 3],
    /// 每组 Top-1 字准确率 CI95 下界（万分之一）。
    ///
    /// 基线评测返回的下界即该组的「基线容忍下界」——联合门禁要求候选各组
    /// `group_acc >= 基线下界`，判据与 `eval::check_against_baseline` 一致。
    pub group_ci95_lo: [i64; 3],
    /// 联合综合分（Q20 定点）：三组各自 `Q20(acc/100) − Q20(kspc/10)` 之和。
    pub objective_score_q20: i64,
}

/// 三组联合评测器抽象：真实实现（[`JointCorpusEvaluator`]）与 mock（测试）都实现它。
pub trait JointEvaluator {
    /// 对一组权重同时评测三组语料，返回联合结果。
    fn evaluate_joint(&mut self, weights: &RankingWeights) -> JointEvalResult;
}

/// 三组联合坐标下降产出（WP-Q1）。
#[derive(Clone, Debug, PartialEq)]
pub struct JointOptResult {
    /// 最优权重；门禁拒绝时也不变，仅由 `gate` 标记。
    pub best: RankingWeights,
    /// 基线权重的联合综合分（Q20）。
    pub base_score_q20: i64,
    /// 最优权重的联合综合分（Q20）。
    pub best_score_q20: i64,
    /// 基线权重的三组 Top-1 字准确率（万分之一），顺序 = [`EvalMode::ALL`]。
    pub base_group_acc: [i64; 3],
    /// 最优权重的三组 Top-1 字准确率（万分之一）。
    pub best_group_acc: [i64; 3],
    /// 每组基线容忍下界（基线 CI95 下界，万分之一），顺序 = [`EvalMode::ALL`]。
    pub group_floors: [i64; 3],
    /// 每次被接受的扰动步（按接受顺序）。
    pub improvements: Vec<StepRecord>,
    /// 实际执行的轮数（含触发收敛的最后一无改进轮）。
    pub rounds: usize,
    /// 实际调用评测器的次数（每次 = 三组全量评测）。
    pub evaluations: usize,
    /// N8 门禁结果：`Ok(())` 放行升级；`Err` 拒绝（best 不变，仅标记）。
    pub gate: Result<(), GateError>,
}

/// 三组联合门禁记录构造（纯函数）。
///
/// `corpus_top1_not_decreasing` 承载三组联合语义：三组 `acc` 全部 >= 基线容忍下界
/// 才为 `true`——任一组跌破下界即 false，[`GatedUpgrade::approve`] 随之拒绝。
pub fn joint_gate_record(
    exam_passed: bool,
    group_acc: [i64; 3],
    floors: [i64; 3],
    objective_score_q20: i64,
) -> GateRecord {
    GateRecord {
        exam_passed,
        corpus_top1_not_decreasing: group_acc.into_iter().zip(floors).all(|(a, f)| a >= f),
        objective_score_q20,
    }
}

/// 三组是否全部不低于容忍下界。
fn groups_within_floors(acc: &[i64; 3], floors: &[i64; 3]) -> bool {
    acc.iter().zip(floors).all(|(a, f)| a >= f)
}

/// 三组联合坐标下降（WP-Q1）。
///
/// 与 [`coordinate_descent_filtered`] 同构，差异在三处：
/// 1. 每次评测返回三组指标（[`JointEvaluator`]）；
/// 2. 候选接受额外要求三组 `acc` 均不低于基线容忍下界（基线 CI95 下界）——
///    单组退化在**接受层**即被拒收，不会进入 best；
/// 3. 门禁记录由 [`joint_gate_record`] 构造，`corpus_top1_not_decreasing`
///    承载三组联合判据。
pub fn coordinate_descent_joint<E: JointEvaluator>(
    eval: &mut E,
    base: RankingWeights,
    max_rounds: usize,
    skip: &[&str],
) -> JointOptResult {
    let base_result = eval.evaluate_joint(&base);
    let base_score = base_result.objective_score_q20;
    let floors = base_result.group_ci95_lo;
    let mut evaluations = 1usize;

    let mut best = base;
    let mut best_score = base_score;
    let mut best_acc = base_result.group_acc;
    let mut best_exam = base_result.exam_passed;
    let mut improvements: Vec<StepRecord> = Vec::new();
    let mut rounds = 0usize;

    for _ in 0..max_rounds {
        let mut improved = false;
        for bound in WEIGHT_BOUNDS {
            if !bound.tunable || bound.step <= 0 || skip.contains(&bound.name) {
                continue;
            }
            let cur = match get_field(&best, bound.name) {
                Some(v) => v,
                None => continue,
            };
            let mut candidate: Option<(i64, JointEvalResult)> = None;
            for delta in [bound.step, -bound.step] {
                let cand_val = cur.saturating_add(delta).clamp(bound.min, bound.max);
                if cand_val == cur {
                    continue;
                }
                let mut cand = best;
                if !set_field(&mut cand, bound.name, cand_val) {
                    continue;
                }
                let result = eval.evaluate_joint(&cand);
                evaluations += 1;
                if !result.exam_passed {
                    continue;
                }
                // Why: 单组退化必须在接受层拒收——若只靠最终门禁，优化器会带着
                // 退化组走完整个搜索，最终整体拒收，白烧全部评测预算。
                if !groups_within_floors(&result.group_acc, &floors) {
                    continue;
                }
                let keep = match candidate {
                    Some((_, prev)) => result.objective_score_q20 > prev.objective_score_q20,
                    None => true,
                };
                if keep {
                    candidate = Some((cand_val, result));
                }
            }
            if let Some((cand_val, result)) = candidate
                && result.objective_score_q20 > best_score
                && set_field(&mut best, bound.name, cand_val)
            {
                best_score = result.objective_score_q20;
                best_acc = result.group_acc;
                best_exam = result.exam_passed;
                improvements.push(StepRecord {
                    field: bound.name,
                    from: cur,
                    to: cand_val,
                    score: best_score,
                });
                improved = true;
            }
        }
        rounds += 1;
        if !improved {
            break;
        }
    }

    let record = joint_gate_record(best_exam, best_acc, floors, best_score);
    let gate = GatedUpgrade::approve(best, record, base_score).map(|_| ());

    JointOptResult {
        best,
        base_score_q20: base_score,
        best_score_q20: best_score,
        base_group_acc: base_result.group_acc,
        best_group_acc: best_acc,
        group_floors: floors,
        improvements,
        rounds,
        evaluations,
        gate,
    }
}

/// 落盘失败原因。
#[derive(Debug)]
pub enum CommitError {
    /// 门禁拒绝：未写任何文件。
    Gate(GateError),
    /// 原子写入的 IO 失败。
    Io(std::io::Error),
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommitError::Gate(e) => write!(f, "门禁拒绝: {e:?}"),
            CommitError::Io(e) => write!(f, "原子写入失败: {e}"),
        }
    }
}

/// 三组联合门禁的唯一落盘入口。
///
/// 门禁拒绝 → 返回 [`CommitError::Gate`]，**不触碰任何文件**（含 `.tmp` 中间件）；
/// `dry_run` → 不写，返回 `Ok(())`；门禁通过 → 经 [`write_optimized_toml`] 原子写 `out`。
pub fn commit_joint(
    gate: &Result<(), GateError>,
    best: &RankingWeights,
    out: &Path,
    dry_run: bool,
) -> Result<(), CommitError> {
    match gate {
        Err(e) => Err(CommitError::Gate(*e)),
        Ok(()) if dry_run => Ok(()),
        Ok(()) => write_optimized_toml(out, best).map_err(CommitError::Io),
    }
}

/// 三组联合评测器（WP-Q1）：一次 `evaluate_joint` 同时评 full / typo / article。
///
/// `full` / `typo` 按 `cases_limit` 裁剪（`usize::MAX` = 全量 500 条）；
/// `article` 恒为全量——语料仅 69 条，再裁剪会削弱门禁的 article 判据。
/// 三组共用一个 host 与一个 session（与 `eval::run_full_corpus` 同构），
/// 权重经 [`decode_options_for`] 注入 `DecodeOptions`。
pub struct JointCorpusEvaluator {
    root: PathBuf,
    cases_full: Vec<(String, String)>,
    cases_typo: Vec<(String, String)>,
    cases_article: Vec<(String, String)>,
    exam_passed: bool,
}

impl JointCorpusEvaluator {
    pub fn new(root: &Path, cases_limit: usize, exam_passed: bool) -> Result<Self, String> {
        let cases_full = load_cases_with_mode(root, cases_limit, EvalMode::FullPinyin)?;
        let cases_typo = load_cases_with_mode(root, cases_limit, EvalMode::TypoInjected)?;
        let cases_article = load_cases_with_mode(root, usize::MAX, EvalMode::ArticleWords)?;
        Ok(Self {
            root: root.to_path_buf(),
            cases_full,
            cases_typo,
            cases_article,
            exam_passed,
        })
    }

    /// 三组样本数，顺序 = [`EvalMode::ALL`]。
    pub fn samples(&self) -> [usize; 3] {
        [
            self.cases_full.len(),
            self.cases_typo.len(),
            self.cases_article.len(),
        ]
    }

    fn build_host(&self, opts: DecodeOptions) -> RuntimeHost {
        let cfg = RuntimeConfig {
            event_log_enabled: false,
            decode_options_override: Some(opts),
            ..RuntimeConfig::default()
        };
        RuntimeHost::with_store_and_config(Arc::new(LexiconStore::new()), cfg)
    }
}

impl JointEvaluator for JointCorpusEvaluator {
    fn evaluate_joint(&mut self, weights: &RankingWeights) -> JointEvalResult {
        let host = self.build_host(decode_options_for(weights));
        init_eval_dict(&host, &self.root);
        let sid = host.create_session();
        let m_full = eval_pairs(&host, sid, &self.cases_full);
        let m_typo = eval_pairs(&host, sid, &self.cases_typo);
        let m_article = eval_pairs(&host, sid, &self.cases_article);
        host.destroy_session(sid);

        let mut group_acc = [0i64; 3];
        let mut group_ci95_lo = [0i64; 3];
        let mut score = 0i64;
        for (i, m) in [m_full, m_typo, m_article].into_iter().enumerate() {
            let acc_q20 = (m.top1_char_acc_pct / 100.0 * 1_048_576.0).round() as i64;
            let kspc_q20 = (m.kspc / 10.0 * 1_048_576.0).round() as i64;
            score += acc_q20 - kspc_q20;
            group_acc[i] = (m.top1_char_acc_pct * 100.0) as i64;
            group_ci95_lo[i] = (m.top1_char_acc_ci95[0] * 100.0) as i64;
        }
        JointEvalResult {
            exam_passed: self.exam_passed,
            group_acc,
            group_ci95_lo,
            objective_score_q20: score,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::BASELINE_RANKING_WEIGHTS;
    use std::time::Instant;

    /// 测试用仓库根（`tools/weight_opt` → 上两级）。
    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// A4b：typo 模式的种子必须是原始行号（含注释/空行），与 `eval::run_full_corpus` 同口径。
    #[test]
    fn typo_mode_uses_raw_line_index_as_seed() {
        let root = repo_root();
        let raw = std::fs::read_to_string(root.join("tools/eval/sentence-blind-500.tsv"))
            .expect("read sentence-blind-500.tsv");
        let mut expected: Vec<(String, String)> = Vec::new();
        for (idx, line) in raw.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() >= 4 {
                expected.push((eval::inject_typo(cols[2], idx), cols[3].to_string()));
                if expected.len() == 5 {
                    break;
                }
            }
        }
        assert_eq!(expected.len(), 5, "语料不足 5 条");

        let got = load_cases_with_mode(&root, 5, EvalMode::TypoInjected).expect("load typo cases");
        assert_eq!(got, expected);

        let full = load_cases_with_mode(&root, 5, EvalMode::FullPinyin).expect("load full cases");
        assert_eq!(full.len(), 5);
        assert_eq!(full[0].1, expected[0].1, "期望文本两模式应一致");
    }

    /// A4b：两种模式取同一批行，只有拼音列不同。
    #[test]
    fn typo_mode_only_rewrites_pinyin_column() {
        let root = repo_root();
        let full = load_cases_with_mode(&root, 20, EvalMode::FullPinyin).expect("full");
        let typo = load_cases_with_mode(&root, 20, EvalMode::TypoInjected).expect("typo");
        assert_eq!(full.len(), typo.len());
        for (f, t) in full.iter().zip(typo.iter()) {
            assert_eq!(f.1, t.1);
            assert_eq!(f.0.len(), t.0.len(), "注入只换字符，不改变长度");
        }
        assert!(
            full.iter().zip(typo.iter()).any(|(f, t)| f.0 != t.0),
            "20 条里至少应有 1 条拼音被注入错拼"
        );
    }

    /// 评测器构造：样本数等于 limit（受语料行数上限约束）。
    #[test]
    fn evaluator_samples_respect_limit() {
        let root = repo_root();
        let ev = CorpusEvaluator::with_mode(&root, 7, true, EvalMode::TypoInjected).expect("ctor");
        assert_eq!(ev.samples(), 7);
        assert_eq!(ev.mode(), EvalMode::TypoInjected);
    }

    /// 二次型 mock：objective = -(a-100)^2 - (b-50)^2，a/b 为真实 tunable 字段。
    struct QuadMock;

    impl Evaluator for QuadMock {
        fn evaluate(&mut self, weights: &RankingWeights) -> EvalResult {
            let a = i64::from(weights.w_ctx_lift_milli);
            let b = i64::from(weights.w_lex_freq_milli);
            EvalResult {
                exam_passed: true,
                corpus_top1_char_acc: 9000,
                objective_score_q20: -((a - 100) * (a - 100)) - ((b - 50) * (b - 50)),
            }
        }
    }

    /// exam 守门 mock：a > 80 时 exam_passed = false。
    struct ExamGuardMock;

    impl Evaluator for ExamGuardMock {
        fn evaluate(&mut self, weights: &RankingWeights) -> EvalResult {
            let a = i64::from(weights.w_ctx_lift_milli);
            let b = i64::from(weights.w_lex_freq_milli);
            EvalResult {
                exam_passed: a <= 80,
                corpus_top1_char_acc: 9000,
                objective_score_q20: -((a - 100) * (a - 100)) - ((b - 50) * (b - 50)),
            }
        }
    }

    /// 平坦 mock：永远返回同一综合分（无改进）。
    struct FlatMock;

    impl Evaluator for FlatMock {
        fn evaluate(&mut self, _weights: &RankingWeights) -> EvalResult {
            EvalResult {
                exam_passed: true,
                corpus_top1_char_acc: 9000,
                objective_score_q20: 5000,
            }
        }
    }

    /// 单调 mock：综合分 = bigram_min_count，把该字段一路推到上界（验证 clamp）。
    struct PushUpMock;

    impl Evaluator for PushUpMock {
        fn evaluate(&mut self, weights: &RankingWeights) -> EvalResult {
            let v = get_field(weights, "bigram_min_count").expect("tunable 字段必可读取");
            EvalResult {
                exam_passed: true,
                corpus_top1_char_acc: 9000,
                objective_score_q20: v,
            }
        }
    }

    #[test]
    fn converges_to_quadratic_optimum() {
        let mut eval = QuadMock;
        let opt = coordinate_descent(&mut eval, BASELINE_RANKING_WEIGHTS, 200);
        let a = get_field(&opt.best, "w_ctx_lift_milli").expect("tunable");
        let b = get_field(&opt.best, "w_lex_freq_milli").expect("tunable");
        // step = 1，容差 1 step 即精确命中。
        assert_eq!(a, 100);
        assert_eq!(b, 50);
        assert_eq!(opt.best_score_q20, 0);
        assert!(opt.gate.is_ok(), "综合分 0 > 基线 -12500，门禁应放行");
        assert!(!opt.improvements.is_empty());
        assert!(opt.rounds <= 200);
    }

    #[test]
    fn exam_hard_constraint_blocks_over_80() {
        let mut eval = ExamGuardMock;
        let opt = coordinate_descent(&mut eval, BASELINE_RANKING_WEIGHTS, 200);
        let a = get_field(&opt.best, "w_ctx_lift_milli").expect("tunable");
        assert!(a <= 80, "exam 守门线之上不得被接受，实际 a={a}");
        assert_eq!(a, 80, "应已爬到守门线（证明优化器确实工作）");
    }

    #[test]
    fn gate_rejects_when_no_improvement() {
        let mut eval = FlatMock;
        let opt = coordinate_descent(&mut eval, BASELINE_RANKING_WEIGHTS, 200);
        assert_eq!(opt.gate, Err(GateError::ObjectiveNotImproved));
        assert_eq!(opt.best, BASELINE_RANKING_WEIGHTS);
        assert!(opt.improvements.is_empty());
        assert_eq!(opt.best_score_q20, opt.base_score_q20);
    }

    #[test]
    fn deterministic_same_mock_twice() {
        let mut eval = QuadMock;
        let opt1 = coordinate_descent(&mut eval, BASELINE_RANKING_WEIGHTS, 200);
        let opt2 = coordinate_descent(&mut eval, BASELINE_RANKING_WEIGHTS, 200);
        assert_eq!(opt1, opt2);
    }

    #[test]
    fn clamp_at_upper_bound() {
        let mut eval = PushUpMock;
        // bigram_min_count: min=1, max=100, 基线=2, step=1 → 推到 100 即止。
        let opt = coordinate_descent(&mut eval, BASELINE_RANKING_WEIGHTS, 500);
        let v = get_field(&opt.best, "bigram_min_count").expect("tunable");
        assert_eq!(v, 100);
    }

    #[test]
    fn get_set_field_roundtrip_and_rejections() {
        let mut w = BASELINE_RANKING_WEIGHTS;
        assert_eq!(get_field(&w, "w_ctx_lift_milli"), Some(0));
        assert_eq!(get_field(&w, "bigram_min_count"), Some(2));
        assert_eq!(get_field(&w, "schema_version"), None);
        assert_eq!(get_field(&w, "enabled"), None);
        assert!(set_field(&mut w, "w_ctx_lift_milli", 42));
        assert_eq!(get_field(&w, "w_ctx_lift_milli"), Some(42));
        assert!(!set_field(&mut w, "schema_version", 1));
        assert!(!set_field(&mut w, "enabled", 1));
        assert!(!set_field(&mut w, "w_ctx_lift_milli", 10_001));
        assert!(!set_field(&mut w, "context_tier1_min_lift", 33));
    }

    #[test]
    fn all_tunable_fields_covered_by_get_field() {
        let w = BASELINE_RANKING_WEIGHTS;
        let mut tunable_count = 0usize;
        for bound in WEIGHT_BOUNDS {
            if bound.tunable {
                tunable_count += 1;
                assert!(
                    get_field(&w, bound.name).is_some(),
                    "tunable 字段 {} 未被 get_field 覆盖",
                    bound.name
                );
            }
        }
        assert_eq!(tunable_count, 26);
    }

    /// 把 `DecodeOptions` 的 19 个同名映射字段读成整数（仅测试交叉验证用）。
    fn decode_field(opts: &DecodeOptions, name: &str) -> Option<i64> {
        match name {
            "abbrev_penalty_q20" => Some(opts.abbrev_penalty_q20),
            "bigram_min_count" => Some(i64::from(opts.bigram_min_count)),
            "cluster_slot_limit" => Some(i64::from(opts.cluster_slot_limit)),
            "context_builtin_weight" => Some(i64::from(opts.context_builtin_weight)),
            "context_weight_cap" => Some(i64::from(opts.context_weight_cap)),
            "credible_exact_freq" => Some(i64::from(opts.credible_exact_freq)),
            "edit_cost_q20" => Some(opts.edit_cost_q20),
            "english_prefix_demote_oov" => Some(i64::from(opts.english_prefix_demote_oov)),
            "low_freq_cutoff" => Some(i64::from(opts.low_freq_cutoff)),
            "low_freq_penalty_q20" => Some(opts.low_freq_penalty_q20),
            "neural_beam_width" => Some(i64::from(opts.neural_beam_width)),
            "neural_lm_weight_milli" => Some(opts.neural_lm_weight_milli),
            "neural_rerank_top_n" => Some(i64::from(opts.neural_rerank_top_n)),
            "neural_sentence_lm_floor_q20" => Some(opts.neural_sentence_lm_floor_q20),
            "sentence_abbrev_delta_limit_q20" => Some(opts.sentence_abbrev_delta_limit_q20),
            "sentence_delta_limit_q20" => Some(opts.sentence_delta_limit_q20),
            "sentence_lm_floor_q20" => Some(opts.sentence_lm_floor_q20),
            "two_char_margin_score_q20" => Some(opts.two_char_margin_score_q20),
            "two_char_strong_score_q20" => Some(opts.two_char_strong_score_q20),
            _ => None,
        }
    }

    /// 覆盖审计：每个 tunable 字段要么有 DecodeOptions 同名映射，
    /// 要么显式登记在 `UNMAPPED_TUNABLE_FIELDS`——双向防漂移。
    #[test]
    fn every_tunable_field_is_mapped_or_explicitly_unmapped() {
        let mut tunable = 0usize;
        for bound in WEIGHT_BOUNDS {
            if !bound.tunable {
                continue;
            }
            tunable += 1;
            assert!(
                UNMAPPED_TUNABLE_FIELDS.contains(&bound.name)
                    || decode_field(&DecodeOptions::default(), bound.name).is_some(),
                "tunable 字段 {} 既无 DecodeOptions 同名映射也未登记 UNMAPPED_TUNABLE_FIELDS——覆盖审计失败",
                bound.name
            );
        }
        assert_eq!(tunable, 26);
        for name in UNMAPPED_TUNABLE_FIELDS {
            assert!(
                decode_field(&DecodeOptions::default(), name).is_none(),
                "{name} 不应有 DecodeOptions 同名映射（若已新增字段请把它移出 UNMAPPED 表）"
            );
            assert!(
                WEIGHT_BOUNDS.iter().any(|b| b.tunable && b.name == *name),
                "{name} 必须是 WEIGHT_BOUNDS 中的 tunable 字段"
            );
        }
    }

    /// 15 个有同名映射的 tunable 字段：±1 step 扰动必须改变 decode_options_for 输出，
    /// 且改变的正是同名字段（值 = 扰动后的权重值）。
    #[test]
    fn mapped_tunable_perturbation_changes_decode_options() {
        let base = decode_options_for(&BASELINE_RANKING_WEIGHTS);
        let mut mapped = 0usize;
        for bound in WEIGHT_BOUNDS {
            if !bound.tunable || UNMAPPED_TUNABLE_FIELDS.contains(&bound.name) {
                continue;
            }
            mapped += 1;
            let cur =
                get_field(&BASELINE_RANKING_WEIGHTS, bound.name).expect("tunable 字段必可读取");
            let next = (cur + bound.step).clamp(bound.min, bound.max);
            assert_ne!(next, cur, "{}: step 扰动必须可动", bound.name);
            let mut w = BASELINE_RANKING_WEIGHTS;
            assert!(set_field(&mut w, bound.name, next));
            let pert = decode_options_for(&w);
            assert_eq!(
                decode_field(&base, bound.name),
                Some(cur),
                "{}: 基线映射值不符",
                bound.name
            );
            assert_eq!(
                decode_field(&pert, bound.name),
                Some(next),
                "{}: 扰动后映射值不符",
                bound.name
            );
            assert_ne!(pert, base, "{}: 扰动必须影响 decode_options", bound.name);
        }
        assert_eq!(mapped, 15);
    }

    /// 基线权重必须逐位复现生产默认 DecodeOptions（等价性测试的前提）。
    #[test]
    fn baseline_weights_reproduce_default_decode_options() {
        assert_eq!(
            decode_options_for(&BASELINE_RANKING_WEIGHTS),
            DecodeOptions::default()
        );
    }

    /// CorpusEvaluator 冒烟：5 条样本真实评测，词库未加载或注入失效都会让 acc 归零。
    #[test]
    fn corpus_evaluator_smoke() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut eval = CorpusEvaluator::new(&root, 5, true).expect("读取 sentence-blind-500.tsv");
        let result = eval.evaluate(&BASELINE_RANKING_WEIGHTS);
        assert!(result.exam_passed);
        assert!(
            result.corpus_top1_char_acc > 0,
            "基线权重在前 5 条应有非零字准确率（acc={}），疑似词库未加载或注入失效",
            result.corpus_top1_char_acc
        );
    }

    /// 等价性（A2a 验证项 1）：BASELINE 权重经 decode_options_for 注入的 host，
    /// 与不注入、走进程级 tuning() 默认路径的 host，对同样 100 条样本的
    /// top1_char_acc_pct 必须完全相等（基线权重 == Tuning::default() == 生产默认）。
    #[test]
    fn baseline_injection_equals_default_tuning_path() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cases = load_cases(&root, 100).expect("读取 sentence-blind-500.tsv");
        assert_eq!(cases.len(), 100);

        // 注入路径：基线权重 → decode_options_for → decode_options_override（绕过 tuning()）。
        let setup_start = Instant::now();
        let host_a = RuntimeHost::with_store_and_config(
            Arc::new(LexiconStore::new()),
            RuntimeConfig {
                event_log_enabled: false,
                decode_options_override: Some(decode_options_for(&BASELINE_RANKING_WEIGHTS)),
                ..RuntimeConfig::default()
            },
        );
        init_eval_dict(&host_a, &root);
        let setup_elapsed = setup_start.elapsed();
        let sid_a = host_a.create_session();
        let eval_start = Instant::now();
        let ma = eval_pairs(&host_a, sid_a, &cases);
        let eval_elapsed = eval_start.elapsed();
        host_a.destroy_session(sid_a);

        // 默认路径：不注入，RuntimeConfig::to_decode_options 走进程级 tuning()。
        let host_b = RuntimeHost::new_without_event_log();
        init_eval_dict(&host_b, &root);
        let sid_b = host_b.create_session();
        let mb = eval_pairs(&host_b, sid_b, &cases);
        host_b.destroy_session(sid_b);

        eprintln!(
            "[A2a 等价性] 100 条: 注入 acc={:.2}% kspc={:.3} | 默认 acc={:.2}% kspc={:.3} | 词库初始化 {:.1?} | 评测 {:.1?}（每条均值 {:.1?}）",
            ma.top1_char_acc_pct,
            ma.kspc,
            mb.top1_char_acc_pct,
            mb.kspc,
            setup_elapsed,
            eval_elapsed,
            eval_elapsed / 100
        );
        assert_eq!(
            ma.top1_char_acc_pct, mb.top1_char_acc_pct,
            "基线权重注入与默认 tuning 路径必须完全等价"
        );
    }

    /// 记录「本次评测的权重与基线有哪些字段不同」的 mock（验证 skip 生效）。
    struct FieldRecorder {
        seen: Vec<&'static str>,
    }

    impl Evaluator for FieldRecorder {
        fn evaluate(&mut self, weights: &RankingWeights) -> EvalResult {
            for bound in WEIGHT_BOUNDS {
                if !bound.tunable || bound.step <= 0 {
                    continue;
                }
                let (Some(a), Some(b)) = (
                    get_field(weights, bound.name),
                    get_field(&BASELINE_RANKING_WEIGHTS, bound.name),
                ) else {
                    continue;
                };
                if a != b && !self.seen.contains(&bound.name) {
                    self.seen.push(bound.name);
                }
            }
            EvalResult {
                exam_passed: true,
                corpus_top1_char_acc: 9000,
                objective_score_q20: 1000,
            }
        }
    }

    /// A2b：`coordinate_descent_filtered` 跳过 UNMAPPED 字段——不得有任何评测
    /// 携带这 11 个字段的扰动（跳过 = 不烧预算）。
    #[test]
    fn filtered_descent_skips_unmapped_fields() {
        let mut eval = FieldRecorder { seen: Vec::new() };
        let _ = coordinate_descent_filtered(
            &mut eval,
            BASELINE_RANKING_WEIGHTS,
            1,
            UNMAPPED_TUNABLE_FIELDS,
        );
        for name in UNMAPPED_TUNABLE_FIELDS {
            assert!(
                !eval.seen.contains(name),
                "{name} 在 UNMAPPED 名单中，不应被扰动评测"
            );
        }
        // 15 个已映射字段必须都真的被扰动过（含反向），证明过滤没有误杀。
        for bound in WEIGHT_BOUNDS {
            if !bound.tunable || bound.step <= 0 || UNMAPPED_TUNABLE_FIELDS.contains(&bound.name) {
                continue;
            }
            assert!(
                eval.seen.contains(&bound.name),
                "已映射字段 {} 应被扰动评测",
                bound.name
            );
        }
    }

    /// A2b：空 skip 与 `coordinate_descent` 逐字等价（改造不动原函数行为）。
    #[test]
    fn filtered_with_empty_skip_matches_unfiltered() {
        let mut a = QuadMock;
        let mut b = QuadMock;
        assert_eq!(
            coordinate_descent(&mut a, BASELINE_RANKING_WEIGHTS, 3),
            coordinate_descent_filtered(&mut b, BASELINE_RANKING_WEIGHTS, 3, &[])
        );
    }

    /// A2b：`max_rounds = 0` 不改进 → 门禁必须拒绝，且 best 保持基线。
    #[test]
    fn zero_rounds_is_rejected_by_gate() {
        let mut eval = QuadMock;
        let opt = coordinate_descent_filtered(&mut eval, BASELINE_RANKING_WEIGHTS, 0, &[]);
        assert_eq!(opt.gate, Err(GateError::ObjectiveNotImproved));
        assert_eq!(opt.best, BASELINE_RANKING_WEIGHTS);
        assert!(opt.improvements.is_empty());
        assert_eq!(opt.evaluations, 1, "零轮只应有一次基线评测");
        assert_eq!(opt.rounds, 0);
    }

    /// A2b 验证项 3：`to_toml` 产物必须能被 `runtime::tuning::parse_toml` 解析，
    /// 且解析结果与权重数值逐字段一致（基线 → Tuning::default()；扰动 → 对应变化）。
    #[test]
    fn to_toml_roundtrips_through_parse_toml() {
        let dumped = to_toml(&BASELINE_RANKING_WEIGHTS);
        let (parsed, warnings) = runtime::tuning::Tuning::parse_toml(&dumped);
        assert!(warnings.is_empty(), "解析不应有告警: {warnings:?}");
        assert_eq!(parsed, runtime::tuning::Tuning::default());

        let mut w = BASELINE_RANKING_WEIGHTS;
        assert!(set_field(&mut w, "context_weight_cap", 22));
        assert!(set_field(&mut w, "sentence_lm_floor_q20", -7340032));
        assert!(set_field(&mut w, "credible_exact_freq", 1700));
        let (parsed, warnings) = runtime::tuning::Tuning::parse_toml(&to_toml(&w));
        assert!(warnings.is_empty(), "解析不应有告警: {warnings:?}");
        assert_eq!(parsed.context_weight_cap, 22);
        assert_eq!(parsed.sentence_lm_floor_q20, -7340032);
        assert_eq!(parsed.credible_exact_freq, 1700);
        assert_ne!(parsed, runtime::tuning::Tuning::default());
    }

    /// A2b 验证项 3 附加：`to_toml` 写出的 19 个键必须覆盖 `parse_toml` 消费的全部键，
    /// 否则产物会静默丢字段。
    #[test]
    fn to_toml_covers_all_parse_toml_keys() {
        let dumped = to_toml(&BASELINE_RANKING_WEIGHTS);
        for key in [
            "credible_exact_freq",
            "english_prefix_demote_oov",
            "context_weight_cap",
            "context_builtin_weight",
            "bigram_min_count",
            "abbrev_penalty_q20",
            "edit_cost_q20",
            "low_freq_cutoff",
            "low_freq_penalty_q20",
            "two_char_strong_score_q20",
            "two_char_margin_score_q20",
            "sentence_delta_limit_q20",
            "sentence_abbrev_delta_limit_q20",
            "sentence_lm_floor_q20",
            "neural_lm_weight_milli",
            "neural_rerank_top_n",
            "neural_beam_width",
            "neural_sentence_lm_floor_q20",
            "cluster_slot_limit",
        ] {
            assert!(
                dumped.lines().any(|l| l.starts_with(&format!("{key} = "))),
                "to_toml 缺少 parse_toml 会消费的键 {key}"
            );
        }
    }

    /// A2b：原子切换（写 tmp → rename 覆盖），二次写入必须替换旧内容且不留 .tmp。
    #[test]
    fn write_optimized_toml_replaces_atomically() {
        let dir = std::env::temp_dir().join(format!("weight_opt_a2b_{}", std::process::id()));
        let path = dir.join("optimized.toml");
        let mut w = BASELINE_RANKING_WEIGHTS;
        write_optimized_toml(&path, &w).expect("首次写入");
        assert_eq!(std::fs::read_to_string(&path).expect("读取"), to_toml(&w));

        assert!(set_field(&mut w, "bigram_min_count", 3));
        write_optimized_toml(&path, &w).expect("覆盖写入");
        let text = std::fs::read_to_string(&path).expect("读取");
        assert!(text.contains("bigram_min_count = 3"), "必须覆盖为最新内容");
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        assert!(!PathBuf::from(tmp).exists(), "rename 后不应残留 .tmp");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 联合 mock：首次调用返回基线指标，后续调用一律返回候选指标。
    struct ScriptedJoint {
        base: JointEvalResult,
        candidate: JointEvalResult,
        calls: usize,
    }

    impl JointEvaluator for ScriptedJoint {
        fn evaluate_joint(&mut self, _weights: &RankingWeights) -> JointEvalResult {
            self.calls += 1;
            if self.calls == 1 {
                self.base
            } else {
                self.candidate
            }
        }
    }

    /// 测试内确定性 xorshift64（`eval::XorShift64` 字段私有，无法带种子构造）。
    fn next_rand(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    /// 三组联合门禁不变量（WP-Q1 属性测试）：
    /// `GatedUpgrade` 放行 **当且仅当** exam 通过 ∧ 三组 acc 均不低于基线容忍下界 ∧
    /// 联合综合分严格改进；任一约束失败必拒绝，且 [`commit_joint`] 不落盘。
    ///
    /// 覆盖：100 组随机扰动 + 3 组定向边界（full 涨 typo 跌破下界 /
    /// full+typo 涨 article 跌破下界 / 三组全涨但 exam 失败）。
    #[test]
    fn joint_gate_rejects_exactly_on_any_constraint_violation() {
        let out_dir =
            std::env::temp_dir().join(format!("weight_opt_wpq1_prop_{}", std::process::id()));
        let mut seed = 0x5EED_C0DE_2026_1211;

        // ---- 100 组随机扰动 ----
        for i in 0..100u64 {
            let mut floors = [0i64; 3];
            let mut base_acc = [0i64; 3];
            for g in 0..3 {
                floors[g] = 5000 + (next_rand(&mut seed) % 3000) as i64;
                // 基线自洽：acc >= 下界（下界是基线 CI95 下界，acc 是点估计）。
                base_acc[g] = floors[g] + (next_rand(&mut seed) % 2000) as i64;
            }
            let base = JointEvalResult {
                exam_passed: true,
                group_acc: base_acc,
                group_ci95_lo: floors,
                objective_score_q20: (next_rand(&mut seed) % 50000) as i64,
            };
            let mut cand_acc = [0i64; 3];
            for g in 0..3 {
                let delta = (next_rand(&mut seed) % 6001) as i64 - 3000;
                cand_acc[g] = base_acc[g] + delta;
            }
            let candidate = JointEvalResult {
                exam_passed: !next_rand(&mut seed).is_multiple_of(4),
                group_acc: cand_acc,
                group_ci95_lo: floors,
                objective_score_q20: base.objective_score_q20
                    + (next_rand(&mut seed) % 15001) as i64
                    - 5000,
            };

            let expected_pass = candidate.exam_passed
                && cand_acc.iter().copied().zip(floors).all(|(a, f)| a >= f)
                && candidate.objective_score_q20 > base.objective_score_q20;

            let mut mock = ScriptedJoint {
                base,
                candidate,
                calls: 0,
            };
            let res = coordinate_descent_joint(&mut mock, BASELINE_RANKING_WEIGHTS, 1, &[]);
            assert_eq!(
                res.gate.is_ok(),
                expected_pass,
                "随机第 {i} 组：门禁放行状态与约束合成不符 acc={:?} floors={:?} exam={} score={}",
                cand_acc,
                floors,
                candidate.exam_passed,
                candidate.objective_score_q20
            );

            let out = out_dir.join(format!("random_{i}.toml"));
            if expected_pass {
                commit_joint(&res.gate, &res.best, &out, false).expect("门禁通过应落盘");
                assert!(out.exists(), "门禁通过必须落盘");
                std::fs::remove_file(&out).ok();
            } else {
                assert_eq!(
                    res.best, BASELINE_RANKING_WEIGHTS,
                    "约束失败时候选不得进入 best（随机第 {i} 组）"
                );
                let commit = commit_joint(&res.gate, &res.best, &out, false);
                assert!(
                    matches!(commit, Err(CommitError::Gate(_))),
                    "门禁拒绝必须经 CommitError::Gate 透出（随机第 {i} 组）"
                );
                assert!(!out.exists(), "门禁拒绝时严禁落盘（随机第 {i} 组）");
            }
        }

        // ---- 3 组定向边界 ----
        let base = JointEvalResult {
            exam_passed: true,
            group_acc: [9600, 7400, 7200],
            group_ci95_lo: [9000, 7000, 6000],
            objective_score_q20: 10000,
        };
        let boundaries: [(&str, JointEvalResult); 3] = [
            (
                "full 涨但 typo 跌破下界",
                JointEvalResult {
                    exam_passed: true,
                    group_acc: [9700, 6500, 7300],
                    group_ci95_lo: [9000, 7000, 6000],
                    objective_score_q20: 20000,
                },
            ),
            (
                "full/typo 涨但 article 跌破下界",
                JointEvalResult {
                    exam_passed: true,
                    group_acc: [9700, 7500, 5500],
                    group_ci95_lo: [9000, 7000, 6000],
                    objective_score_q20: 20000,
                },
            ),
            (
                "三组全涨但 exam 失败",
                JointEvalResult {
                    exam_passed: false,
                    group_acc: [9700, 7500, 7300],
                    group_ci95_lo: [9000, 7000, 6000],
                    objective_score_q20: 20000,
                },
            ),
        ];
        for (name, candidate) in boundaries {
            let mut mock = ScriptedJoint {
                base,
                candidate,
                calls: 0,
            };
            let res = coordinate_descent_joint(&mut mock, BASELINE_RANKING_WEIGHTS, 1, &[]);
            assert!(
                res.gate.is_err(),
                "定向边界「{name}」必须被门禁拒绝，实际放行"
            );
            assert_eq!(
                res.best, BASELINE_RANKING_WEIGHTS,
                "定向边界「{name}」候选不得进入 best"
            );
            let out = out_dir.join(format!("boundary_{}.toml", name.len()));
            assert!(matches!(
                commit_joint(&res.gate, &res.best, &out, false),
                Err(CommitError::Gate(_))
            ));
            assert!(!out.exists(), "定向边界「{name}」拒绝时严禁落盘");
        }
        let _ = std::fs::remove_dir_all(&out_dir);
    }

    /// 正对照：三组全不低于下界、exam 通过、综合分严格改进 → 门禁放行且落盘。
    #[test]
    fn joint_descent_accepts_valid_improvement() {
        let base = JointEvalResult {
            exam_passed: true,
            group_acc: [9600, 7400, 7200],
            group_ci95_lo: [9000, 7000, 6000],
            objective_score_q20: 10000,
        };
        let candidate = JointEvalResult {
            exam_passed: true,
            group_acc: [9700, 7500, 7300],
            group_ci95_lo: [9000, 7000, 6000],
            objective_score_q20: 20000,
        };
        let mut mock = ScriptedJoint {
            base,
            candidate,
            calls: 0,
        };
        let res = coordinate_descent_joint(&mut mock, BASELINE_RANKING_WEIGHTS, 1, &[]);
        assert!(res.gate.is_ok(), "三组全过约束应放行");
        assert_ne!(res.best, BASELINE_RANKING_WEIGHTS, "应至少接受一步改进");
        assert!(!res.improvements.is_empty());
        assert_eq!(res.best_score_q20, 20000);

        let dir = std::env::temp_dir().join(format!("weight_opt_wpq1_pos_{}", std::process::id()));
        let out = dir.join("optimized.toml");
        commit_joint(&res.gate, &res.best, &out, false).expect("应落盘");
        assert!(out.exists());
        assert_eq!(
            std::fs::read_to_string(&out).expect("读"),
            to_toml(&res.best)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// WP-Q1 加载器 sanity：article 语料 69 个有效样本，顺序与 JSON 一致。
    #[test]
    fn article_words_loader_returns_69_samples() {
        let root = repo_root();
        let cases =
            load_cases_with_mode(&root, usize::MAX, EvalMode::ArticleWords).expect("load article");
        assert_eq!(cases.len(), 69, "article 语料应有 69 个有效样本");
        assert!(
            cases
                .iter()
                .all(|(py, tx)| !py.is_empty() && !tx.is_empty())
        );
        // limit 裁剪生效
        let trimmed =
            load_cases_with_mode(&root, 10, EvalMode::ArticleWords).expect("load trimmed");
        assert_eq!(trimmed.len(), 10);
        assert_eq!(trimmed[0], cases[0]);
    }

    /// WP-Q1 单元测试：`EvalMode::ArticleWords` 加载 `article-real-2026-11-19.json`，
    /// 默认权重下与 `eval::run_full_corpus` 的 `article_words` 指标逐项一致
    /// （同一套 `eval::ArticleFile` 解析结构、同一个 `eval::eval_pairs`、同一过滤口径）。
    #[test]
    fn article_words_matches_run_full_corpus() {
        let root = repo_root();
        let cases =
            load_cases_with_mode(&root, usize::MAX, EvalMode::ArticleWords).expect("load article");
        assert_eq!(cases.len(), 69);

        // 路径 A：ArticleWords 加载器 + 基线权重注入 + eval_pairs。
        let host_a = RuntimeHost::with_store_and_config(
            Arc::new(LexiconStore::new()),
            RuntimeConfig {
                event_log_enabled: false,
                decode_options_override: Some(decode_options_for(&BASELINE_RANKING_WEIGHTS)),
                ..RuntimeConfig::default()
            },
        );
        init_eval_dict(&host_a, &root);
        let sid_a = host_a.create_session();
        let ma = eval_pairs(&host_a, sid_a, &cases);
        host_a.destroy_session(sid_a);

        // 路径 B：eval::run_full_corpus 默认路径（full→typo→article 同 session 三组）。
        let host_b = RuntimeHost::new_without_event_log();
        let report = eval::run_full_corpus(&host_b, &root).expect("run_full_corpus");
        let wa = &report.article_words;

        assert_eq!(ma.samples, wa.samples, "样本数");
        assert_eq!(ma.top1_exact_pct, wa.top1_exact_pct, "top1 整词准确率");
        assert_eq!(ma.top1_char_acc_pct, wa.top1_char_acc_pct, "top1 字准确率");
        assert_eq!(ma.top1_char_acc_ci95, wa.top1_char_acc_ci95, "CI95 区间");
        assert_eq!(ma.kspc, wa.kspc, "KSPC");
        assert_eq!(ma.rank_distribution, wa.rank_distribution, "rank 分布");
    }

    /// WP-Q1：JointCorpusEvaluator 接线冒烟——三组样本数正确、基线三组 acc 非零。
    #[test]
    fn joint_evaluator_smoke() {
        let root = repo_root();
        let mut ev = JointCorpusEvaluator::new(&root, 10, true).expect("ctor");
        assert_eq!(
            ev.samples(),
            [10, 10, 69],
            "full/typo 裁剪到 10，article 恒全量 69"
        );
        let r = ev.evaluate_joint(&BASELINE_RANKING_WEIGHTS);
        assert!(r.exam_passed);
        for (i, acc) in r.group_acc.iter().enumerate() {
            assert!(
                *acc > 0,
                "第 {i} 组基线 acc 应非零（疑似词库未加载或注入失效）"
            );
        }
        // 基线自洽：点估计不低于自身 CI95 下界
        for g in 0..3 {
            assert!(
                r.group_acc[g] >= r.group_ci95_lo[g],
                "第 {g} 组基线 acc={} 低于自身 CI95 下界={}",
                r.group_acc[g],
                r.group_ci95_lo[g]
            );
        }
    }
}
