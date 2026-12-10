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
    /// 每次被接受的扰动步（按接受顺序）。
    pub improvements: Vec<StepRecord>,
    /// 实际执行的轮数（含触发收敛的最后一无改进轮）。
    pub rounds: usize,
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
    let base_result = eval.evaluate(&base);
    let base_score = base_result.objective_score_q20;

    let mut best = base;
    let mut best_score = base_score;
    let mut best_acc = base_result.corpus_top1_char_acc;
    let mut best_exam = base_result.exam_passed;
    let mut improvements: Vec<StepRecord> = Vec::new();
    let mut rounds = 0usize;

    for _ in 0..max_rounds {
        let mut improved = false;
        for bound in WEIGHT_BOUNDS {
            if !bound.tunable || bound.step <= 0 {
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
        improvements,
        rounds,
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

/// 读 `<root>/tools/eval/sentence-blind-500.tsv` 前 `limit` 条，返回 `(pinyin, expected)`。
///
/// 列解析与 `eval::run_full_corpus` 相同：跳过 `#` 注释与空行，要求 ≥4 个 tab 列，
/// 第 3 列为拼音、第 4 列为期望文本。
pub fn load_cases(root: &Path, limit: usize) -> Result<Vec<(String, String)>, String> {
    let path = root.join("tools/eval/sentence-blind-500.tsv");
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut cases = Vec::new();
    for line in raw.lines() {
        if cases.len() >= limit {
            break;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            cases.push((cols[2].to_string(), cols[3].to_string()));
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
}

impl CorpusEvaluator {
    /// 构造评测器：读 `<root>/tools/eval/sentence-blind-500.tsv` 前 `limit` 条。
    ///
    /// `exam_passed` 为调用方传入的硬约束标志——本批未接 exam 评测，
    /// 优化器把它当作门禁开关（true 时候选仅按综合分严格改进接受）。
    pub fn new(root: &Path, limit: usize, exam_passed: bool) -> Result<Self, String> {
        let cases = load_cases(root, limit)?;
        Ok(Self {
            root: root.to_path_buf(),
            cases,
            exam_passed,
        })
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
        let host = self.build_host(decode_options_for(weights));
        init_eval_dict(&host, &self.root);
        let sid = host.create_session();
        let metrics = eval_pairs(&host, sid, &self.cases);
        host.destroy_session(sid);
        let acc_q20 = (metrics.top1_char_acc_pct / 100.0 * 1_048_576.0).round() as i64;
        let kspc_q20 = (metrics.kspc / 10.0 * 1_048_576.0).round() as i64;
        EvalResult {
            exam_passed: self.exam_passed,
            corpus_top1_char_acc: (metrics.top1_char_acc_pct * 100.0) as i64,
            objective_score_q20: acc_q20 - kspc_q20,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::BASELINE_RANKING_WEIGHTS;
    use std::time::Instant;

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
}
