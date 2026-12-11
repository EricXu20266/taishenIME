//! 权重敏感度扫描（A4b + WP-Q1）。
//!
//! 目的：A2b 发现 15 个可注入 tunable 字段里，只有 `neural_lm_weight_milli`
//! 在 100 条全拼子集上有梯度，其余 14 个 ±1 step 完全零影响。但全拼组零梯度
//! 不代表错拼组零梯度——本工具对同一批字段在指定语料组上逐一扰动，报出
//! `acc / kspc / objective` 三项的实测 delta，用来决定下一轮坐标下降的字段范围。
//!
//! WP-Q1：新增 `--mode article`（`article-real-2026-11-19.json`）与
//! `--mode all`（按 full → typo → article 顺序输出三组敏感度结果），
//! 堵住「只扫 full/typo、漏掉 article 组」的判据盲区（A4a 工具缺陷 1）。
//!
//! 用法：
//!   `cargo run --release -p weight_opt --bin sensitivity -- --mode typo --cases 100 --out tmp/sens-typo-100.json`
//!   `cargo run --release -p weight_opt --bin sensitivity -- --mode article --fields neural_lm_weight_milli`
//!   `cargo run --release -p weight_opt --bin sensitivity -- --mode all --cases 500`
//!
//! 硬边界：只写 `--out` 指定的文件，不触碰任何权重配置。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use protocol::{BASELINE_RANKING_WEIGHTS, RankingWeights, WEIGHT_BOUNDS};
use weight_opt::{
    CorpusEvaluator, EvalMetrics, EvalMode, UNMAPPED_TUNABLE_FIELDS, get_field, set_field,
};

fn usage() -> &'static str {
    "用法: sensitivity [--mode typo|full|article|all] [--cases N] [--out PATH] [--fields a,b,c] [--offsets 1,-1,-2,-3]"
}

/// `--mode` 参数形态：单组或三组全扫。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModeArg {
    Single(EvalMode),
    All,
}

struct Args {
    mode: ModeArg,
    cases: usize,
    out: Option<PathBuf>,
    fields: Vec<String>,
    /// 以 `WeightBound::step` 为单位的扰动倍数；空 = 默认 `[+1, -1]`。
    /// 允许 0：offset 0 只跑基线、不做扰动（冒烟路径）。
    offsets: Vec<i64>,
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = ModeArg::Single(EvalMode::TypoInjected);
    let mut cases = 100usize;
    let mut out: Option<PathBuf> = None;
    let mut fields: Vec<String> = Vec::new();
    let mut offsets: Vec<i64> = Vec::new();

    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--mode" => {
                let v = argv
                    .get(i + 1)
                    .ok_or_else(|| format!("--mode 需要值\n{}", usage()))?;
                mode = match v.as_str() {
                    "typo" | "typo_injected" => ModeArg::Single(EvalMode::TypoInjected),
                    "full" | "full_pinyin" => ModeArg::Single(EvalMode::FullPinyin),
                    "article" | "article_words" => ModeArg::Single(EvalMode::ArticleWords),
                    "all" => ModeArg::All,
                    other => return Err(format!("未知 --mode {other}\n{}", usage())),
                };
                i += 2;
            }
            "--cases" => {
                let v = argv
                    .get(i + 1)
                    .ok_or_else(|| format!("--cases 需要值\n{}", usage()))?;
                cases = v
                    .parse::<usize>()
                    .map_err(|e| format!("--cases 非法: {e}"))?;
                i += 2;
            }
            "--out" => {
                let v = argv
                    .get(i + 1)
                    .ok_or_else(|| format!("--out 需要值\n{}", usage()))?;
                out = Some(PathBuf::from(v));
                i += 2;
            }
            "--fields" => {
                let v = argv
                    .get(i + 1)
                    .ok_or_else(|| format!("--fields 需要值\n{}", usage()))?;
                fields = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--offsets" => {
                let v = argv
                    .get(i + 1)
                    .ok_or_else(|| format!("--offsets 需要值\n{}", usage()))?;
                offsets = v
                    .split(',')
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        s.parse::<i64>()
                            .map_err(|e| format!("--offsets 元素 {s} 非法: {e}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                i += 2;
            }
            "-h" | "--help" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("未知参数 {other}\n{}", usage())),
        }
    }
    if cases == 0 {
        return Err("--cases 必须 ≥ 1".to_string());
    }
    Ok(Args {
        mode,
        cases,
        out,
        fields,
        offsets,
    })
}

fn main() {
    if let Err(e) = run() {
        eprintln!("[sensitivity] 失败: {e}");
        std::process::exit(1);
    }
}

/// 单组扫描的完整产出（报告 JSON 的数据源）。
struct ScanOutput {
    mode: EvalMode,
    requested_cases: usize,
    samples: usize,
    baseline: EvalMetrics,
    evaluated: usize,
    elapsed: Duration,
    scanned_fields: Vec<&'static str>,
    gradient: Vec<&'static str>,
    flat: Vec<&'static str>,
    rows: Vec<serde_json::Value>,
}

/// 在单一语料组上逐字段扰动扫描，边扫边打印，返回报告数据。
fn scan_mode(root: &Path, mode: EvalMode, args: &Args) -> Result<ScanOutput, String> {
    let ev = CorpusEvaluator::with_mode(root, args.cases, true, mode)
        .map_err(|e| format!("构造评测器: {e}"))?;
    println!(
        "[sensitivity] root={} mode={} cases={} samples={}",
        root.display(),
        mode.as_str(),
        args.cases,
        ev.samples()
    );
    println!(
        "[sensitivity] 跳过 {} 个无 DecodeOptions 承载的 tunable 字段: {}",
        UNMAPPED_TUNABLE_FIELDS.len(),
        UNMAPPED_TUNABLE_FIELDS.join(", ")
    );

    let t0 = Instant::now();
    let base = ev.evaluate_metrics(&BASELINE_RANKING_WEIGHTS);
    let base_elapsed = t0.elapsed();
    println!(
        "[sensitivity] baseline acc={:.2}% kspc={:.3} score_q20={} ({:.1?})",
        base.top1_char_acc_pct, base.kspc, base.objective_score_q20, base_elapsed
    );

    let mut rows: Vec<serde_json::Value> = Vec::new();
    let mut evaluated = 1usize;
    let mut scanned_fields: Vec<&'static str> = Vec::new();

    for bound in WEIGHT_BOUNDS {
        if !bound.tunable || bound.step <= 0 {
            continue;
        }
        if UNMAPPED_TUNABLE_FIELDS.contains(&bound.name) {
            continue;
        }
        if !args.fields.is_empty() && !args.fields.iter().any(|f| f == bound.name) {
            continue;
        }
        let cur = match get_field(&BASELINE_RANKING_WEIGHTS, bound.name) {
            Some(v) => v,
            None => continue,
        };
        scanned_fields.push(bound.name);

        let offsets: &[i64] = if args.offsets.is_empty() {
            &[1, -1]
        } else {
            &args.offsets
        };
        for off in offsets {
            let val = cur
                .saturating_add(bound.step.saturating_mul(*off))
                .clamp(bound.min, bound.max);
            if val == cur {
                rows.push(serde_json::json!({
                    "field": bound.name,
                    "from": cur,
                    "to": val,
                    "offset": off,
                    "delta": 0,
                    "clamped": true,
                }));
                continue;
            }
            let mut w: RankingWeights = BASELINE_RANKING_WEIGHTS;
            if !set_field(&mut w, bound.name, val) {
                continue;
            }
            let m = ev.evaluate_metrics(&w);
            evaluated += 1;
            let d_acc = m.top1_char_acc_pct - base.top1_char_acc_pct;
            let d_kspc = m.kspc - base.kspc;
            let d_score = m.objective_score_q20 - base.objective_score_q20;
            println!(
                "[sensitivity] #{:<3} {:<36} {:>+6} acc={:>7.2}% (Δ{:+.2}) kspc={:.3} (Δ{:+.3}) score={} (Δ{:+})",
                evaluated,
                bound.name,
                val - cur,
                m.top1_char_acc_pct,
                d_acc,
                m.kspc,
                d_kspc,
                m.objective_score_q20,
                d_score
            );
            rows.push(serde_json::json!({
                "field": bound.name,
                "from": cur,
                "to": val,
                "offset": off,
                "delta": val - cur,
                "clamped": false,
                "top1_char_acc_pct": m.top1_char_acc_pct,
                "kspc": m.kspc,
                "objective_score_q20": m.objective_score_q20,
                "d_acc": d_acc,
                "d_kspc": d_kspc,
                "d_score": d_score,
                "changed": d_score != 0 || d_acc.abs() > 1e-9 || d_kspc.abs() > 1e-9,
            }));
        }
    }

    let mut gradient: Vec<&str> = Vec::new();
    let mut flat: Vec<&str> = Vec::new();
    for field in &scanned_fields {
        let changed = rows.iter().any(|r| {
            r.get("field").and_then(|v| v.as_str()) == Some(field)
                && r.get("changed").and_then(|v| v.as_bool()).unwrap_or(false)
        });
        if changed {
            gradient.push(field)
        } else {
            flat.push(field)
        }
    }

    println!();
    println!(
        "[sensitivity] 扫描完成：{} 字段 × {} 方向，评测 {} 次，耗时 {:.1?}",
        scanned_fields.len(),
        if args.offsets.is_empty() {
            2
        } else {
            args.offsets.len()
        },
        evaluated,
        t0.elapsed()
    );
    println!(
        "[sensitivity] 有梯度 {} 个：{}",
        gradient.len(),
        if gradient.is_empty() {
            "（无）".to_string()
        } else {
            gradient.join(", ")
        }
    );
    println!(
        "[sensitivity] 零梯度 {} 个：{}",
        flat.len(),
        if flat.is_empty() {
            "（无）".to_string()
        } else {
            flat.join(", ")
        }
    );

    Ok(ScanOutput {
        mode,
        requested_cases: args.cases,
        samples: ev.samples(),
        baseline: base,
        evaluated,
        elapsed: t0.elapsed(),
        scanned_fields,
        gradient,
        flat,
        rows,
    })
}

/// 单组报告 JSON（结构与 WP-Q1 之前逐字兼容）。
fn report_json(scan: &ScanOutput) -> serde_json::Value {
    serde_json::json!({
        "mode": scan.mode.as_str(),
        "requested_cases": scan.requested_cases,
        "samples": scan.samples,
        "baseline": {
            "top1_char_acc_pct": scan.baseline.top1_char_acc_pct,
            "kspc": scan.baseline.kspc,
            "objective_score_q20": scan.baseline.objective_score_q20,
        },
        "evaluations": scan.evaluated,
        "elapsed_seconds": scan.elapsed.as_secs_f64(),
        "scanned_fields": scan.scanned_fields,
        "gradient_fields": scan.gradient,
        "flat_fields": scan.flat,
        "rows": scan.rows,
    })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap_or(root);

    let report = match args.mode {
        ModeArg::Single(mode) => report_json(&scan_mode(&root, mode, &args)?),
        ModeArg::All => {
            let mut groups = Vec::new();
            for mode in EvalMode::ALL {
                let scan = scan_mode(&root, mode, &args)?;
                groups.push(report_json(&scan));
            }
            serde_json::json!({
                "mode": "all",
                "requested_cases": args.cases,
                "groups": groups,
            })
        }
    };

    let mode_tag = match args.mode {
        ModeArg::Single(m) => m.as_str(),
        ModeArg::All => "all",
    };
    let out = args.out.unwrap_or_else(|| {
        PathBuf::from(format!(
            "tmp/sens-{}-{}{}.json",
            mode_tag,
            args.cases,
            if args.offsets.is_empty() {
                String::new()
            } else {
                "-mult".to_string()
            }
        ))
    });
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("建目录 {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&report).map_err(|e| format!("序列化: {e}"))? + "\n";
    std::fs::write(&out, text).map_err(|e| format!("写 {}: {e}", out.display()))?;
    println!("[sensitivity] 报告写入 {}", out.display());
    Ok(())
}
