//! 泰深输入法语权重坐标下降优化器框架（S3-4-2）。
//!
//! 对 `protocol::WEIGHT_BOUNDS` 中 `tunable == true && step > 0` 的字段做整数 `±1 step`
//! 扰动（clamp 在 `[min, max]`），接受条件为「exam 硬约束通过 且 门禁综合分严格改进」。
//! 最终权重必须经 [`gated::GatedUpgrade::approve`] 的 N8 门禁，结果反映在
//! [`OptResult::gate`]；门禁拒绝时 `best` 不变，仅标记。
//!
//! 本 crate 只含优化器框架：真实评测（exam + 语料反演 + objective 打分）由后续批次
//! 实现 [`Evaluator`] 接入，本批用 mock 评测器验证框架。

#![forbid(unsafe_code)]

use gated::{GateError, GateRecord, GatedUpgrade};
use protocol::{RankingWeights, WEIGHT_BOUNDS};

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

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::BASELINE_RANKING_WEIGHTS;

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
}
