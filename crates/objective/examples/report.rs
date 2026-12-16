//! S3-5 目标函数消费入口：运行时读取 `objective.toml`、`corpus_invert.json` 与 `exam` 结果，
//! 输出三项原始指标、各自贡献项、加权总分与硬约束判定（支持 `key=value` 与 `--json`）。
//!
//! 用法：
//!   `cargo run -p objective --example report`
//!   `cargo run -p objective --example report -- --baseline`
//!   `cargo run -p objective --example report -- --corpus tmp/corpus-s3-5.json --baseline`
//!   `cargo run -p objective --example report -- --exam tmp/exam.txt --json`

use objective::{
    CorpusMetricsBreakdown, CorpusReport, ExamGateVerdict, ExamSummary, Objective, ScoreBreakdown,
    evaluate_exam_hard_constraint,
};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Deserialize)]
struct BaselineJsonFile {
    exam: BaselineExamNode,
}

#[derive(Deserialize)]
struct BaselineExamNode {
    total: BaselineExamTotal,
    #[serde(default)]
    failed_cases: Vec<String>,
}

#[derive(Deserialize)]
struct BaselineExamTotal {
    pass: usize,
    all: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Kv,
    Json,
}

#[derive(Serialize)]
struct BaselineCheckSummary {
    repeat_consistent: bool,
    baseline_kspc_norm: f64,
    baseline_regret_raw: f64,
    baseline_score_total: f64,
    delta_kspc_norm: f64,
    delta_regret_raw: f64,
    delta_score_total: f64,
    exact_match: bool,
}

#[derive(Serialize)]
struct JsonReport {
    config_path: String,
    corpus_path: String,
    baseline_corpus_path: String,
    exam_path: String,
    baseline_exam_path: String,
    weights: WeightsView,
    exam_hard_constraint_required: bool,
    metrics: CorpusMetricsBreakdown,
    stability_status: &'static str,
    stability_note: &'static str,
    breakdown: ScoreBreakdown,
    score_direction: &'static str,
    exam: ExamGateVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_check: Option<BaselineCheckSummary>,
    overall_verdict: &'static str,
}

#[derive(Serialize)]
struct WeightsView {
    kspc: f64,
    regret: f64,
    stability: f64,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("objective crate sits in crates/")
        .parent()
        .expect("crates/ sits in repo root")
        .to_path_buf()
}

fn load_corpus(path: &Path) -> Result<CorpusReport, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("读取 corpus_invert 报告失败（{}）: {e}", path.display()))?;
    serde_json::from_str(&raw)
        .map_err(|e| format!("解析 corpus_invert 报告失败（{}）: {e}", path.display()))
}

fn load_exam_summary(path: &Path) -> Result<ExamSummary, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("读取 exam 结果失败（{}）: {e}", path.display()))?;
    let trimmed = raw.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('{') {
        let parsed: BaselineJsonFile = serde_json::from_str(trimmed).map_err(|e| {
            format!(
                "解析 baseline.json exam 字段失败（{}）: {e}",
                path.display()
            )
        })?;
        let summary = ExamSummary {
            pass: parsed.exam.total.pass,
            all: parsed.exam.total.all,
            failed_cases: parsed.exam.failed_cases,
        };
        summary
            .validate()
            .map_err(|e| format!("exam 摘要校验失败（{}）: {e}", path.display()))?;
        Ok(summary)
    } else {
        ExamSummary::parse_exam_stdout(&raw)
            .map_err(|e| format!("解析 exam 输出失败（{}）: {e}", path.display()))
    }
}

fn print_usage() {
    println!(
        "用法: report [--config <objective.toml>] [--corpus <corpus_invert.json>] \
[--baseline [baseline_corpus.json]] [--baseline-corpus <path>] \
[--exam <baseline.json|exam_stdout.txt>] [--baseline-exam <baseline.json>] \
[--format kv|json] [--json]"
    );
}

fn run() -> Result<ExitCode, String> {
    let root = repo_root();
    let mut config_path = root.join("crates").join("schema").join("objective.toml");
    let mut baseline_corpus_path = root
        .join("tools")
        .join("baseline")
        .join("2026-12")
        .join("corpus_invert.json");
    let mut corpus_path: Option<PathBuf> = None;
    let mut baseline_exam_path = root
        .join("tools")
        .join("baseline")
        .join("2026-12")
        .join("baseline.json");
    let mut exam_path: Option<PathBuf> = None;
    let mut baseline_mode = false;
    let mut format = OutputFormat::Kv;

    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "--config 缺少路径参数".to_string())?;
                config_path = PathBuf::from(v);
                i += 2;
            }
            "--corpus" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "--corpus 缺少路径参数".to_string())?;
                corpus_path = Some(PathBuf::from(v));
                i += 2;
            }
            "--baseline-corpus" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "--baseline-corpus 缺少路径参数".to_string())?;
                baseline_corpus_path = PathBuf::from(v);
                i += 2;
            }
            "--baseline" => {
                baseline_mode = true;
                if let Some(next) = args.get(i + 1)
                    && !next.starts_with('-')
                {
                    baseline_corpus_path = PathBuf::from(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--exam" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "--exam 缺少路径参数".to_string())?;
                exam_path = Some(PathBuf::from(v));
                i += 2;
            }
            "--baseline-exam" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "--baseline-exam 缺少路径参数".to_string())?;
                baseline_exam_path = PathBuf::from(v);
                i += 2;
            }
            "--json" => {
                format = OutputFormat::Json;
                i += 1;
            }
            "--format" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "--format 缺少参数（支持 kv 或 json）".to_string())?;
                format = match v.as_str() {
                    "kv" => OutputFormat::Kv,
                    "json" => OutputFormat::Json,
                    other => return Err(format!("不支持的输出格式: {other}（仅支持 kv 或 json）")),
                };
                i += 2;
            }
            "--help" | "-h" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }

    let effective_corpus_path = corpus_path.unwrap_or_else(|| baseline_corpus_path.clone());
    let effective_exam_path = exam_path.unwrap_or_else(|| baseline_exam_path.clone());

    // 1. 运行时读取并校验 objective.toml（禁止内置默认权重兜底）
    let obj = Objective::load(&config_path).map_err(|e| e.to_string())?;

    // 2. 读取语料反演结果与冻结基线，推导 kspc_norm 与 regret
    let baseline_corpus = load_corpus(&baseline_corpus_path)?;
    let current_corpus = load_corpus(&effective_corpus_path)?;
    let cur_metrics = obj
        .compute_corpus_metrics(&current_corpus, &baseline_corpus)
        .map_err(|e| e.to_string())?;

    // 3. S3-5 阶段无跨权重对比，stability 显式传 None，由 kspc + regret 重归一（严禁填假值）
    let breakdown = obj
        .score(&cur_metrics.to_metrics(None))
        .map_err(|e| e.to_string())?;

    // 4. 读取 exam 结果并判定硬约束（291/296 逐用例零新增失败）
    let baseline_exam = load_exam_summary(&baseline_exam_path)?;
    let current_exam = load_exam_summary(&effective_exam_path)?;
    let exam_verdict =
        evaluate_exam_hard_constraint(&current_exam, &baseline_exam).map_err(|e| e.to_string())?;

    // 5. --baseline 模式：重复计算校验（同一份数据算两次必须完全一致）并与冻结基线自身对比
    let baseline_check = if baseline_mode {
        let cur_metrics_repeat = obj
            .compute_corpus_metrics(&current_corpus, &baseline_corpus)
            .map_err(|e| e.to_string())?;
        let breakdown_repeat = obj
            .score(&cur_metrics_repeat.to_metrics(None))
            .map_err(|e| e.to_string())?;

        let base_metrics_1 = obj
            .compute_corpus_metrics(&baseline_corpus, &baseline_corpus)
            .map_err(|e| e.to_string())?;
        let base_metrics_2 = obj
            .compute_corpus_metrics(&baseline_corpus, &baseline_corpus)
            .map_err(|e| e.to_string())?;
        let base_breakdown = obj
            .score(&base_metrics_1.to_metrics(None))
            .map_err(|e| e.to_string())?;

        let repeat_consistent = cur_metrics == cur_metrics_repeat
            && breakdown == breakdown_repeat
            && base_metrics_1 == base_metrics_2
            && (base_metrics_1.kspc_norm - 1.0).abs() <= 1e-12;

        let delta_kspc_norm = cur_metrics.kspc_norm - base_metrics_1.kspc_norm;
        let delta_regret_raw = cur_metrics.regret_mean - base_metrics_1.regret_mean;
        let delta_score_total = breakdown.total - base_breakdown.total;
        let exact_match = delta_kspc_norm.abs() <= 1e-12 && delta_regret_raw.abs() <= 1e-12;

        Some(BaselineCheckSummary {
            repeat_consistent,
            baseline_kspc_norm: base_metrics_1.kspc_norm,
            baseline_regret_raw: base_metrics_1.regret_mean,
            baseline_score_total: base_breakdown.total,
            delta_kspc_norm,
            delta_regret_raw,
            delta_score_total,
            exact_match,
        })
    } else {
        None
    };

    let repeat_ok = baseline_check.as_ref().is_none_or(|b| b.repeat_consistent);
    let passed = exam_verdict.passed && repeat_ok;
    let overall_verdict = if passed { "PASS" } else { "FAIL" };
    let stability_status = "excluded_in_s3_5";
    let stability_note =
        "stability 未参与本轮计算（S3-4 后启用），已剔除该项并将 kspc/regret 权重重新归一";

    match format {
        OutputFormat::Kv => {
            println!("config_path={}", config_path.display());
            println!("corpus_path={}", effective_corpus_path.display());
            println!("baseline_corpus_path={}", baseline_corpus_path.display());
            println!("exam_path={}", effective_exam_path.display());
            println!("weight_kspc={:.6}", obj.kspc);
            println!("weight_regret={:.6}", obj.regret);
            println!("weight_stability={:.6}", obj.stability);
            println!("exam_hard_constraint_required={}", obj.exam_hard_constraint);
            println!(
                "effective_weight_kspc={:.6}",
                breakdown.effective_kspc_weight
            );
            println!(
                "effective_weight_regret={:.6}",
                breakdown.effective_regret_weight
            );
            println!(
                "effective_weight_stability={:.6}",
                breakdown.effective_stability_weight
            );
            println!("kspc_full_pinyin={:.6}", cur_metrics.kspc_full_pinyin);
            println!("kspc_typo_injected={:.6}", cur_metrics.kspc_typo_injected);
            println!("kspc_article_words={:.6}", cur_metrics.kspc_article_words);
            println!("kspc_raw_mean={:.6}", cur_metrics.kspc_raw_mean);
            println!("kspc_baseline_mean={:.6}", cur_metrics.kspc_baseline_mean);
            println!("kspc_norm={:.6}", cur_metrics.kspc_norm);
            println!("regret_full_pinyin={:.6}", cur_metrics.regret_full_pinyin);
            println!(
                "regret_typo_injected={:.6}",
                cur_metrics.regret_typo_injected
            );
            println!(
                "regret_article_words={:.6}",
                cur_metrics.regret_article_words
            );
            println!("regret_raw={:.6}", cur_metrics.regret_mean);
            println!("stability_raw=excluded");
            println!("stability_status={stability_status}");
            println!("stability_note={stability_note}");
            println!("term_kspc={:.6}", breakdown.kspc_term);
            println!("term_regret={:.6}", breakdown.regret_term);
            match breakdown.stability_term {
                Some(v) => println!("term_stability={v:.6}"),
                None => println!("term_stability=excluded"),
            }
            println!("score_total={:.6}", breakdown.total);
            println!("score_direction=lower_is_better");
            println!("exam_pass={}", exam_verdict.current_pass);
            println!("exam_all={}", exam_verdict.current_all);
            println!("exam_baseline_pass={}", exam_verdict.baseline_pass);
            println!("exam_new_failures={}", exam_verdict.new_failures.len());
            println!("exam_hard_constraint_passed={}", exam_verdict.passed);
            if let Some(ref b) = baseline_check {
                println!("baseline_repeat_consistent={}", b.repeat_consistent);
                println!("baseline_kspc_norm={:.6}", b.baseline_kspc_norm);
                println!("baseline_regret_raw={:.6}", b.baseline_regret_raw);
                println!("baseline_score_total={:.6}", b.baseline_score_total);
                println!("delta_kspc_norm={:+.6}", b.delta_kspc_norm);
                println!("delta_regret_raw={:+.6}", b.delta_regret_raw);
                println!("delta_score_total={:+.6}", b.delta_score_total);
                println!("baseline_exact_match={}", b.exact_match);
            }
            println!("overall_verdict={overall_verdict}");
        }
        OutputFormat::Json => {
            let payload = JsonReport {
                config_path: config_path.display().to_string(),
                corpus_path: effective_corpus_path.display().to_string(),
                baseline_corpus_path: baseline_corpus_path.display().to_string(),
                exam_path: effective_exam_path.display().to_string(),
                baseline_exam_path: baseline_exam_path.display().to_string(),
                weights: WeightsView {
                    kspc: obj.kspc,
                    regret: obj.regret,
                    stability: obj.stability,
                },
                exam_hard_constraint_required: obj.exam_hard_constraint,
                metrics: cur_metrics,
                stability_status,
                stability_note,
                breakdown,
                score_direction: "lower_is_better",
                exam: exam_verdict,
                baseline_check,
                overall_verdict,
            };
            let json = serde_json::to_string_pretty(&payload)
                .map_err(|e| format!("序列化 JSON 报告失败: {e}"))?;
            println!("{json}");
        }
    }

    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("[FAIL] objective report: {msg}");
            ExitCode::FAILURE
        }
    }
}
