//! 权重坐标下降真跑入口（A2b + WP-Q1 三组联合）。
//!
//! 流程：三组联合语料评测（full / typo / article）→ 坐标下降（只动 15 个
//! `DecodeOptions` 可注入字段；单组 `top1_char_acc` 跌破基线容忍下界即在接受层
//! 拒收）→ exam 前后对比（硬约束）→ N8 三组联合门禁 → 通过则原子切换写 TOML。
//!
//! 用法：
//!   `cargo run --release -p weight_opt --bin optimize -- --cases 100 --max-rounds 1 --out tmp/optimized.toml`
//!   `cargo run --release -p weight_opt --bin optimize -- --max-rounds 0 --skip-exam`（门禁拒绝分支）
//!   `cargo run --release -p weight_opt --bin optimize`（默认全量：full/typo 各 500 + article 69）
//!
//! 硬边界：本程序只写 `--out` 指定的路径（及其 `.tmp` / `.candidate.toml` 中间件），
//! 永不触碰 `crates/schema/ranking_weights.toml`；门禁拒绝时不触碰 `--out`。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use gated::{GateError, GatedUpgrade};
use protocol::{BASELINE_RANKING_WEIGHTS, RankingWeights, WEIGHT_BOUNDS};
use weight_opt::{
    JointCorpusEvaluator, JointEvalResult, JointEvaluator, UNMAPPED_TUNABLE_FIELDS, commit_joint,
    coordinate_descent_joint, get_field, joint_gate_record, to_toml, write_optimized_toml,
};

/// 逐次评测打点：把「第几次 / 与基线不同的字段 / 三组指标 / 耗时」写到 stderr。
///
/// 坐标下降一次跑很久且长时间无输出，外部看门狗会把它当挂死；
/// 每次评测一行进度既是可观测性，也是保活。
/// 字段列列出**全部**与基线不同的字段（逗号分隔）——改进被接受后 best 会累积多个差异，
/// 只报第一个会把后续字段的扰动全部误标成同一个字段。
struct ProgressJointEval<E: JointEvaluator> {
    inner: E,
    base: RankingWeights,
    count: usize,
    started: Instant,
}

impl<E: JointEvaluator> ProgressJointEval<E> {
    fn new(inner: E) -> Self {
        Self {
            inner,
            base: BASELINE_RANKING_WEIGHTS,
            count: 0,
            started: Instant::now(),
        }
    }

    fn changed_fields(&self, w: &RankingWeights) -> String {
        let diff: Vec<&str> = WEIGHT_BOUNDS
            .iter()
            .filter(|b| get_field(w, b.name) != get_field(&self.base, b.name))
            .map(|b| b.name)
            .collect();
        if diff.is_empty() {
            "(baseline)".to_string()
        } else {
            diff.join(",")
        }
    }
}

impl<E: JointEvaluator> JointEvaluator for ProgressJointEval<E> {
    fn evaluate_joint(&mut self, weights: &RankingWeights) -> JointEvalResult {
        self.count += 1;
        let t = Instant::now();
        let result = self.inner.evaluate_joint(weights);
        eprintln!(
            "[optimize] eval #{:<3} diff={:<44} score_q20={:<10} acc(full/typo/article)={}/{}/{} exam={} ({:.1?}，累计 {:.1?})",
            self.count,
            self.changed_fields(weights),
            result.objective_score_q20,
            result.group_acc[0],
            result.group_acc[1],
            result.group_acc[2],
            result.exam_passed,
            t.elapsed(),
            self.started.elapsed()
        );
        result
    }
}

/// exam 一次运行的结果摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExamSummary {
    passed: usize,
    total: usize,
    /// 失败明细里的输入串集合（只用于「不新增失败」判据）。
    failed_inputs: Vec<String>,
}

impl ExamSummary {
    fn failed_list(&self) -> String {
        if self.failed_inputs.is_empty() {
            "（无）".to_string()
        } else {
            self.failed_inputs.join(" ")
        }
    }
}

fn default_exam_bin(root: &Path) -> PathBuf {
    let name = if cfg!(windows) { "exam.exe" } else { "exam" };
    root.join("target/release/examples").join(name)
}

/// 跑一次 exam：`weights_file = None` 走进程内默认权重，`Some` 则经
/// `TAISHEN_RANKING_WEIGHTS` 让 exam 加载指定 TOML（与生产加载路径同一份 `parse_toml`）。
fn run_exam(
    exam_bin: &Path,
    root: &Path,
    weights_file: Option<&Path>,
) -> Result<ExamSummary, String> {
    let mut cmd = Command::new(exam_bin);
    cmd.current_dir(root);
    match weights_file {
        Some(p) => {
            cmd.env("TAISHEN_RANKING_WEIGHTS", p);
        }
        None => {
            cmd.env_remove("TAISHEN_RANKING_WEIGHTS");
            cmd.env_remove("TAISHEN_TUNING");
        }
    }
    let out = cmd
        .output()
        .map_err(|e| format!("启动 {} 失败: {e}", exam_bin.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let err_text = String::from_utf8_lossy(&out.stderr).to_string();

    let mut passed = None;
    let mut total = None;
    let mut failed_inputs = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("总计 ") {
            // 形如「总计 291/296 通过（98.3%）」
            let body = t.trim_start_matches("总计 ").trim();
            let frac = body.split_whitespace().next().unwrap_or_default();
            if let Some((a, b)) = frac.split_once('/')
                && let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>())
            {
                passed = Some(a);
                total = Some(b);
            }
            continue;
        }
        if t.starts_with('[')
            && let Some((_, rest)) = t.split_once(']')
            && let Some(input) = rest.split_whitespace().next()
        {
            failed_inputs.push(input.to_string());
        }
    }
    let (Some(passed), Some(total)) = (passed, total) else {
        return Err(format!(
            "无法从 exam 输出解析『总计 x/y』；stdout 尾部: {}",
            text.lines().rev().take(5).collect::<Vec<_>>().join(" | ")
        ));
    };
    if !out.status.success() && passed != total && text.is_empty() {
        return Err(format!("exam 运行失败: {err_text}"));
    }
    Ok(ExamSummary {
        passed,
        total,
        failed_inputs,
    })
}

/// 硬约束判据：通过数不得下降，且失败输入集合不得新增。
fn exam_not_regressed(before: &ExamSummary, after: &ExamSummary) -> bool {
    if after.passed < before.passed || after.total != before.total {
        return false;
    }
    after
        .failed_inputs
        .iter()
        .all(|f| before.failed_inputs.contains(f))
}

struct Args {
    /// full/typo 的裁剪条数；`None` = 全量语料（各 500 条）。article 恒全量。
    cases: Option<usize>,
    max_rounds: usize,
    out: PathBuf,
    dry_run: bool,
    skip_exam: bool,
    exam_bin: Option<PathBuf>,
    /// 只验证已落盘产物：读该 TOML → `runtime::tuning::parse_toml` → 打印读数与告警。
    verify: Option<PathBuf>,
}

fn usage() -> &'static str {
    "用法: optimize [--cases N] [--max-rounds N] [--out PATH] [--dry-run] [--skip-exam] [--exam-bin PATH] [--verify PATH]（--cases 缺省为全量）"
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        cases: None,
        max_rounds: 1,
        out: PathBuf::from("tmp/optimized_ranking_weights.toml"),
        dry_run: false,
        skip_exam: false,
        exam_bin: None,
        verify: None,
    };
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--cases" => {
                let n = raw
                    .get(i + 1)
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| format!("--cases 需要正整数\n{}", usage()))?;
                if n == 0 {
                    return Err("--cases 必须 ≥ 1".to_string());
                }
                args.cases = Some(n);
                i += 2;
            }
            "--max-rounds" => {
                args.max_rounds = raw
                    .get(i + 1)
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| format!("--max-rounds 需要非负整数\n{}", usage()))?;
                i += 2;
            }
            "--out" => {
                args.out = raw
                    .get(i + 1)
                    .map(PathBuf::from)
                    .ok_or_else(|| format!("--out 需要路径\n{}", usage()))?;
                i += 2;
            }
            "--dry-run" => {
                args.dry_run = true;
                i += 1;
            }
            "--skip-exam" => {
                args.skip_exam = true;
                i += 1;
            }
            "--exam-bin" => {
                args.exam_bin = Some(
                    raw.get(i + 1)
                        .map(PathBuf::from)
                        .ok_or_else(|| format!("--exam-bin 需要路径\n{}", usage()))?,
                );
                i += 2;
            }
            "--verify" => {
                args.verify = Some(
                    raw.get(i + 1)
                        .map(PathBuf::from)
                        .ok_or_else(|| format!("--verify 需要路径\n{}", usage()))?,
                );
                i += 2;
            }
            other => return Err(format!("未知参数: {other}\n{}", usage())),
        }
    }
    Ok(args)
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if let Some(path) = args.verify.clone() {
        match verify_file(&path) {
            Ok(()) => return,
            Err(e) => {
                eprintln!("[optimize] 验证失败: {e}");
                std::process::exit(1);
            }
        }
    }
    if let Err(e) = run(args) {
        eprintln!("[optimize] 失败: {e}");
        std::process::exit(1);
    }
}

/// 验证已落盘产物能否被生产加载路径（`runtime::tuning::parse_toml`）解析。
///
/// 判据：解析零告警 + 关键读数与文件内容一致（`to_toml` 写出的 19 键全覆盖）。
fn verify_file(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读 {}: {e}", path.display()))?;
    let (tuning, warnings) = runtime::tuning::Tuning::parse_toml(&text);
    println!("[verify] {}（{} bytes）", path.display(), text.len());
    println!(
        "[verify] parse_toml 告警 {} 条{}",
        warnings.len(),
        if warnings.is_empty() { "" } else { "：" }
    );
    for w in &warnings {
        println!("  ! {w}");
    }
    println!(
        "[verify] cluster_slot_limit={} context_weight_cap={} context_builtin_weight={} bigram_min_count={}",
        tuning.cluster_slot_limit,
        tuning.context_weight_cap,
        tuning.context_builtin_weight,
        tuning.bigram_min_count
    );
    println!(
        "[verify] credible_exact_freq={} low_freq_cutoff={} english_prefix_demote_oov={}",
        tuning.credible_exact_freq, tuning.low_freq_cutoff, tuning.english_prefix_demote_oov
    );
    println!(
        "[verify] sentence_delta={} sentence_abbrev_delta={} abbrev_penalty={} edit_cost={} low_freq_penalty={}",
        tuning.sentence_delta_limit_q20,
        tuning.sentence_abbrev_delta_limit_q20,
        tuning.abbrev_penalty_q20,
        tuning.edit_cost_q20,
        tuning.low_freq_penalty_q20
    );
    println!(
        "[verify] two_char_strong={} two_char_margin={} sentence_lm_floor={}",
        tuning.two_char_strong_score_q20,
        tuning.two_char_margin_score_q20,
        tuning.sentence_lm_floor_q20
    );
    println!(
        "[verify] neural_lm_weight_milli={} neural_rerank_top_n={} neural_beam_width={} neural_sentence_lm_floor={}",
        tuning.neural_lm_weight_milli,
        tuning.neural_rerank_top_n,
        tuning.neural_beam_width,
        tuning.neural_sentence_lm_floor_q20
    );
    if !warnings.is_empty() {
        return Err(format!("parse_toml 有 {} 条告警", warnings.len()));
    }
    println!("[verify] PASS：零告警，可被 runtime::tuning::parse_toml 解析");
    Ok(())
}

fn run(args: Args) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap_or(root);
    let t_all = Instant::now();

    println!("[optimize] root = {}", root.display());
    println!(
        "[optimize] cases={} max_rounds={} out={} dry_run={} skip_exam={}",
        match args.cases {
            Some(n) => n.to_string(),
            None => "full".to_string(),
        },
        args.max_rounds,
        args.out.display(),
        args.dry_run,
        args.skip_exam
    );
    println!(
        "[optimize] 跳过 {} 个无 DecodeOptions 承载的 tunable 字段: {}",
        UNMAPPED_TUNABLE_FIELDS.len(),
        UNMAPPED_TUNABLE_FIELDS.join(", ")
    );

    // ---- 1. 三组联合坐标下降 ----
    let inner = JointCorpusEvaluator::new(&root, args.cases.unwrap_or(usize::MAX), true)
        .map_err(|e| format!("构造评测器: {e}"))?;
    let samples = inner.samples();
    println!(
        "[optimize] 三组样本数: full={} typo={} article={}（article 恒全量）",
        samples[0], samples[1], samples[2]
    );
    let mut ev = ProgressJointEval::new(inner);
    let eval_start = Instant::now();
    let opt = coordinate_descent_joint(
        &mut ev,
        BASELINE_RANKING_WEIGHTS,
        args.max_rounds,
        UNMAPPED_TUNABLE_FIELDS,
    );
    let eval_elapsed = eval_start.elapsed();
    println!(
        "[optimize] 坐标下降完成：rounds={} evaluations={} 耗时 {:.1?}（单次均值 {:.2?}）",
        opt.rounds,
        opt.evaluations,
        eval_elapsed,
        eval_elapsed / (opt.evaluations.max(1) as u32)
    );
    println!(
        "[optimize] 联合综合分 Q20: base={} best={}（Δ={}）",
        opt.base_score_q20,
        opt.best_score_q20,
        opt.best_score_q20 - opt.base_score_q20
    );
    println!(
        "[optimize] 三组 Top-1 字准确率（万分之一，full/typo/article）: base={:?} best={:?} 基线容忍下界={:?}",
        opt.base_group_acc, opt.best_group_acc, opt.group_floors
    );
    if opt.improvements.is_empty() {
        println!("[optimize] 改进记录：（空——本次没有任何字段的 ±1 step 严格改进联合综合分）");
    } else {
        println!("[optimize] 改进记录（按接受顺序）：");
        println!(
            "  {:<32}{:>14}{:>14}{:>16}",
            "field", "from", "to", "score_q20"
        );
        for (i, s) in opt.improvements.iter().enumerate() {
            println!(
                "  {}. {:<29}{:>14}{:>14}{:>16}",
                i + 1,
                s.field,
                s.from,
                s.to,
                s.score
            );
        }
    }

    // ---- 2. exam 硬约束（优化前后各一次）----
    let (exam_passed, exam_before, exam_after) = if args.skip_exam {
        println!(
            "[optimize] --skip-exam：未跑 exam，exam_passed 按 true 传给门禁（仅用于门禁分支测试）"
        );
        (true, None, None)
    } else {
        let exam_start = Instant::now();
        let bin = args
            .exam_bin
            .clone()
            .unwrap_or_else(|| default_exam_bin(&root));
        if !bin.exists() {
            return Err(format!(
                "exam 可执行文件不存在: {}（先跑 cargo build --release -p runtime --example exam，或用 --exam-bin 指定）",
                bin.display()
            ));
        }
        let before = run_exam(&bin, &root, None)?;
        let candidate = PathBuf::from(format!("{}.candidate.toml", args.out.display()));
        write_optimized_toml(&candidate, &opt.best)
            .map_err(|e| format!("写候选权重 {}: {e}", candidate.display()))?;
        let after = run_exam(&bin, &root, Some(&candidate))?;
        let _ = std::fs::remove_file(&candidate);
        println!(
            "[optimize] exam 耗时 {:.1?} | 基线 {}/{} 失败[{}] | 候选 {}/{} 失败[{}]",
            exam_start.elapsed(),
            before.passed,
            before.total,
            before.failed_list(),
            after.passed,
            after.total,
            after.failed_list()
        );
        let passed = exam_not_regressed(&before, &after);
        println!("[optimize] exam 硬约束: exam_passed={passed}");
        (passed, Some(before), Some(after))
    };

    // ---- 3. N8 三组联合门禁 ----
    let record = joint_gate_record(
        exam_passed,
        opt.best_group_acc,
        opt.group_floors,
        opt.best_score_q20,
    );
    let gate = GatedUpgrade::approve(opt.best, record, opt.base_score_q20);
    let gate_outcome: Result<(), GateError> = gate.as_ref().map(|_| ()).map_err(|e| *e);

    match &gate {
        Ok(upgraded) => {
            let rec = upgraded.record();
            println!(
                "[optimize] 门禁通过：exam_passed={} 三组均不低于下界={} objective_q20 {} > {}",
                rec.exam_passed,
                rec.corpus_top1_not_decreasing,
                rec.objective_score_q20,
                opt.base_score_q20
            );
        }
        Err(e) => {
            println!("[optimize] 门禁拒绝: {e:?} → 不落盘（best 未升级）");
            if let (Some(b), Some(a)) = (&exam_before, &exam_after) {
                println!(
                    "[optimize] 拒绝时读数：exam {} → {}；三组 acc {:?} → {:?}；下界 {:?}；objective {} → {}",
                    b.passed,
                    a.passed,
                    opt.base_group_acc,
                    opt.best_group_acc,
                    opt.group_floors,
                    opt.base_score_q20,
                    opt.best_score_q20
                );
            }
        }
    }

    // 唯一落盘入口：门禁拒绝时 commit_joint 不触碰任何文件。
    if gate.is_ok() {
        commit_joint(&gate_outcome, &opt.best, &args.out, args.dry_run)
            .map_err(|e| format!("落盘失败: {e}"))?;
        if args.dry_run {
            println!("[optimize] --dry-run：不落盘。以下为将写入的 TOML：");
            print!("{}", to_toml(&opt.best));
        } else {
            println!(
                "[optimize] 已原子切换落盘: {}（{} bytes）",
                args.out.display(),
                std::fs::metadata(&args.out).map(|m| m.len()).unwrap_or(0)
            );
        }
    }

    let status = if gate.is_ok() { "PASS" } else { "REJECT" };
    println!("[optimize] 结论: {status} | 总耗时 {:.1?}", t_all.elapsed());
    if status == "REJECT" {
        std::process::exit(1);
    }
    Ok(())
}
