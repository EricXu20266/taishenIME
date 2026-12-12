//! 整句 / 上下文评测器（`lm-eval` SPEC E0 + E2，基于 `runtime::RuntimeHost`）。
//!
//! 恢复 S1-6 退役的 `sentence_blind_eval` 能力，并新增上文注入与配对显著性检验。
//!
//! 用法：
//!   `cargo run --release -p runtime --example sentence_eval -- --file tools/eval/sentence-blind-500.tsv`
//!   `cargo run --release -p runtime --example sentence_eval -- --file <ctx.tsv> --paired`
//!   `cargo run --release -p runtime --example sentence_eval -- --file <ctx.tsv> --paired --shadow-neural-short`
//!   `TAISHEN_TUNING=<wide.json> cargo run --release -p runtime --example sentence_eval -- ...`
//!
//! 输入：`id<TAB>category<TAB>pinyin<TAB>expected[<TAB>ctx]`，第 5 列可选（缺省 = 无上文）。
//! 会话配置与 `corpus_invert` 一致（默认 `SessionSettings` + `bigram.db`），保证 T1 口径可对拍。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use runtime::RuntimeHost;
use runtime::protocol::InputEvent;

struct Case {
    id: String,
    category: String,
    pinyin: String,
    expected: String,
    ctx: String,
}

/// 单条用例在单一条件（有 / 无上文）下的结果。
#[derive(Clone)]
struct Run {
    rank: Option<usize>,
    top1: String,
    edit_dist: usize,
    ctx_chars: usize,
    elapsed_us: u128,
    /// 完整候选列表（rank 序）；Q2a 影子重排消费，其余路径不读。
    cands: Vec<String>,
}

#[derive(Default, Clone, Copy)]
struct Stats {
    total: usize,
    t1: usize,
    t3: usize,
    t5: usize,
    oracle: usize,
    edit_dist: usize,
    ref_chars: usize,
}

impl Stats {
    fn add(&mut self, run: &Run, ref_len: usize) {
        self.total += 1;
        self.t1 += usize::from(run.rank == Some(0));
        self.t3 += usize::from(run.rank.is_some_and(|r| r < 3));
        self.t5 += usize::from(run.rank.is_some_and(|r| r < 5));
        self.oracle += usize::from(run.rank.is_some());
        self.edit_dist += run.edit_dist;
        self.ref_chars += ref_len;
    }

    fn pct(n: usize, d: usize) -> f64 {
        if d == 0 {
            0.0
        } else {
            n as f64 * 100.0 / d as f64
        }
    }

    fn print_row(&self, label: &str) {
        let cer = if self.ref_chars == 0 {
            0.0
        } else {
            (1.0 - self.edit_dist as f64 / self.ref_chars as f64) * 100.0
        };
        println!(
            "{label:<28} | {:>5} | {:>5} ({:>5.1}%) | {:>5.1}% | {:>5.1}% | {:>5} ({:>5.1}%) | {:>6.1}% | {:>6.2}%",
            self.total,
            self.t1,
            Self::pct(self.t1, self.total),
            Self::pct(self.t3, self.total),
            Self::pct(self.t5, self.total),
            self.oracle,
            Self::pct(self.oracle, self.total),
            Self::pct(self.t1, self.oracle),
            cer,
        );
    }
}

/// 配对计数（McNemar）：`b` = A 对 B 错，`c` = A 错 B 对。
#[derive(Default, Clone, Copy)]
struct Paired {
    n: usize,
    a_hit: usize,
    b_hit: usize,
    b: usize,
    c: usize,
}

impl Paired {
    fn add(&mut self, a_ok: bool, b_ok: bool) {
        self.n += 1;
        self.a_hit += usize::from(a_ok);
        self.b_hit += usize::from(b_ok);
        if a_ok && !b_ok {
            self.b += 1;
        } else if !a_ok && b_ok {
            self.c += 1;
        }
    }

    fn print_row(&self, label: &str) {
        let pct = |x: usize| Stats::pct(x, self.n);
        println!(
            "{label:<28} | {:>5} | {:>5.1}% | {:>5.1}% | {:>+6.2}pp | {:>4} | {:>4} | {:>10.3e}",
            self.n,
            pct(self.a_hit),
            pct(self.b_hit),
            pct(self.a_hit) - pct(self.b_hit),
            self.b,
            self.c,
            mcnemar_exact_p(self.b, self.c),
        );
    }
}

/// McNemar 精确二项检验（双侧）：`p = min(1, 2·Σ_{k≤min(b,c)} C(n,k)/2^n)`，`n = b + c`。
fn mcnemar_exact_p(b: usize, c: usize) -> f64 {
    let n = b + c;
    if n == 0 {
        return 1.0;
    }
    let k_max = b.min(c);
    let ln2 = std::f64::consts::LN_2;
    // ln C(n,k) 递推，避免阶乘溢出
    let mut ln_comb = 0.0f64;
    let mut sum = 0.0f64;
    for k in 0..=k_max {
        if k > 0 {
            ln_comb += ((n - k + 1) as f64).ln() - (k as f64).ln();
        }
        sum += (ln_comb - n as f64 * ln2).exp();
    }
    (2.0 * sum).min(1.0)
}

/// 影子重排计数（Q2a）：原 top1 vs 神经分 shadow top1 的配对比较。
#[derive(Default, Clone, Copy)]
struct ShadowStats {
    n: usize,
    orig_hit: usize,
    shadow_hit: usize,
    saved: usize,
    hurt: usize,
}

impl ShadowStats {
    fn add(&mut self, orig_ok: bool, shadow_ok: bool) {
        self.n += 1;
        self.orig_hit += usize::from(orig_ok);
        self.shadow_hit += usize::from(shadow_ok);
        if !orig_ok && shadow_ok {
            self.saved += 1;
        } else if orig_ok && !shadow_ok {
            self.hurt += 1;
        }
    }

    fn print_row(&self, label: &str) {
        let pct = |x: usize| Stats::pct(x, self.n);
        println!(
            "[shadow] {label:<24} {:>5}  {:>6.1}%  {:>6.1}%  {:>+6.1}pp  {:>5}  {:>4}  {:>9.2e}",
            self.n,
            pct(self.orig_hit),
            pct(self.shadow_hit),
            pct(self.shadow_hit) - pct(self.orig_hit),
            self.saved,
            self.hurt,
            mcnemar_exact_p(self.saved, self.hurt),
        );
    }
}

/// 影子 top1 索引：按（分数降序、原索引升序）取最优；平局保留更小索引。
fn shadow_best_index(scores: &[i32]) -> usize {
    let mut best = 0usize;
    for (i, s) in scores.iter().enumerate().skip(1) {
        if *s > scores[best] {
            best = i;
        }
    }
    best
}

fn char_edit_distance(a: &str, b: &str) -> usize {
    let va: Vec<char> = a.chars().collect();
    let vb: Vec<char> = b.chars().collect();
    if va.is_empty() {
        return vb.len();
    }
    if vb.is_empty() {
        return va.len();
    }
    let mut prev: Vec<usize> = (0..=vb.len()).collect();
    let mut curr = vec![0usize; vb.len() + 1];
    for (i, &ca) in va.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in vb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[vb.len()]
}

fn load_cases(path: &Path, filter_cat: Option<&str>) -> Result<Vec<Case>, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("读取用例失败 {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            return Err(format!(
                "格式错误 {}:{}（至少 4 列）: {line}",
                path.display(),
                lineno + 1
            ));
        }
        if let Some(target) = filter_cat
            && !cols[1].starts_with(target)
        {
            continue;
        }
        out.push(Case {
            id: cols[0].trim().to_string(),
            category: cols[1].trim().to_string(),
            pinyin: cols[2].trim().to_string(),
            expected: cols[3].trim().to_string(),
            ctx: cols
                .get(4)
                .map(|s| s.trim().to_string())
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

fn run_one(host: &RuntimeHost, sid: u64, case: &Case, with_ctx: bool, top_n: usize) -> Run {
    // `reset`（`KeyIntent::Cancel`）按产品设计保留已上屏 `rolling_cjk`；
    // 评测隔离与 `--paired` 无上文对照必须显式 `clear_context` 清空滚动上文。
    host.reset(sid);
    host.clear_context(sid);
    if with_ctx && !case.ctx.is_empty() {
        host.step_event(
            sid,
            InputEvent::SurroundingSync {
                before: case.ctx.clone(),
                after: String::new(),
            },
        );
    }
    let ctx_chars = host.session_edit_state(sid).rolling_cjk.len();
    assert!(
        with_ctx || ctx_chars == 0,
        "无上文对照必须清空 rolling_cjk，实际残留 {ctx_chars} 字"
    );
    let t0 = Instant::now();
    for ch in case.pinyin.chars() {
        if ch.is_ascii_alphabetic() {
            host.process_key(sid, ch.to_ascii_lowercase());
        }
    }
    let elapsed_us = t0.elapsed().as_micros();
    let cands: Vec<String> = host
        .session_all_candidates(sid)
        .into_iter()
        .take(top_n)
        .map(|c| c.text)
        .collect();
    host.reset(sid);
    let top1 = cands.first().cloned().unwrap_or_default();
    Run {
        rank: cands.iter().position(|c| c == &case.expected),
        edit_dist: char_edit_distance(&top1, &case.expected),
        top1,
        ctx_chars,
        elapsed_us,
        cands,
    }
}

fn is_abbrev(case: &Case) -> bool {
    case.category.contains("abbrev")
}

fn find_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn percentile_ms(sorted_us: &[u128], q: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_us.len() - 1) as f64 * q).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)] as f64 / 1000.0
}

fn print_header() {
    println!(
        "{:<28} | {:>5} | {:^14} | {:>6} | {:>6} | {:^14} | {:>7} | {:>7}",
        "Category", "N", "T1", "T3", "T5", "Oracle@N", "T1|Orc", "1-CER"
    );
    println!("{}", "-".repeat(112));
}

fn print_paired_header() {
    println!(
        "{:<28} | {:>5} | {:>6} | {:>6} | {:>8} | {:>4} | {:>4} | {:>10}",
        "Category", "N", "ctx", "no-ctx", "delta", "b", "c", "p(McNemar)"
    );
    println!("{}", "-".repeat(96));
}

/// 分组键：类别本身 + 冒号前缀（如 `ctx_short:daily_chat` 归入 `ctx_short`）。
fn group_keys(category: &str) -> Vec<String> {
    let mut keys = vec![category.to_string()];
    if let Some((head, _)) = category.split_once(':') {
        keys.push(format!("{head}:*"));
    }
    keys
}

fn usage() -> ! {
    eprintln!(
        "用法: sentence_eval [--file <tsv>] [--top N] [--category <前缀>] [--no-ctx] [--paired] [--shadow-neural-short] [--dump-cases <tsv>] [--dict <db>]"
    );
    std::process::exit(2);
}

fn main() {
    let root = find_root();
    let mut file = root.join("tools/eval/sentence-blind-500.tsv");
    let mut dict = root.join("resources/system_dict.db");
    let mut top_n = 20usize;
    let mut filter_cat: Option<String> = None;
    let mut use_ctx = true;
    let mut paired = false;
    let mut shadow_neural_short = false;
    let mut dump_path: Option<PathBuf> = None;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let next = |i: usize| args.get(i + 1).cloned().unwrap_or_else(|| usage());
        match args[i].as_str() {
            "--file" => {
                file = PathBuf::from(next(i));
                i += 1;
            }
            "--dict" => {
                dict = PathBuf::from(next(i));
                i += 1;
            }
            "--top" => {
                top_n = next(i)
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| v > 0)
                    .unwrap_or_else(|| usage());
                i += 1;
            }
            "--category" => {
                filter_cat = Some(next(i));
                i += 1;
            }
            "--dump-cases" => {
                dump_path = Some(PathBuf::from(next(i)));
                i += 1;
            }
            "--no-ctx" => use_ctx = false,
            "--paired" => paired = true,
            "--shadow-neural-short" => shadow_neural_short = true,
            "--help" | "-h" => usage(),
            other => {
                eprintln!("未知参数: {other}");
                usage();
            }
        }
        i += 1;
    }

    let cases = load_cases(&file, filter_cat.as_deref()).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    if cases.is_empty() {
        eprintln!("用例为空: {}", file.display());
        std::process::exit(2);
    }
    let has_ctx = cases.iter().any(|c| !c.ctx.is_empty());
    if paired && !has_ctx {
        eprintln!("--paired 需要第 5 列上文，但用例文件中没有任何上文");
        std::process::exit(2);
    }

    let host = RuntimeHost::new();
    host.store().init_blocking(Some(dict.as_path()));
    if !host.store().is_ready() {
        eprintln!("词库未就绪: {}", dict.display());
        std::process::exit(2);
    }
    let bigram = dict.with_file_name("bigram.db");
    if bigram.exists() {
        let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
    }

    // Q2a 影子探针：神经 LM 不可用时快速失败，避免产出全 skipped 的空表。
    let lex_snapshot = if shadow_neural_short {
        let snap = host.store().snapshot();
        if !snap.neural_lm_available() {
            eprintln!(
                "--shadow-neural-short 需要神经 LM 可用：检查 TS_NEURAL_LM_OFF、TAISHEN_NEURAL_LM_FILE 与 neural_lm_weight_milli"
            );
            std::process::exit(2);
        }
        Some(snap)
    } else {
        None
    };

    let tuning_env = std::env::var("TAISHEN_TUNING").unwrap_or_else(|_| "<unset>".into());
    let nlm_env = std::env::var("TAISHEN_NEURAL_LM_FILE").unwrap_or_else(|_| "<default>".into());
    println!(
        "file={} | cases={} | top={} | ctx={} | paired={} | TAISHEN_TUNING={} | TAISHEN_NEURAL_LM_FILE={}",
        file.display(),
        cases.len(),
        top_n,
        if use_ctx && has_ctx { "on" } else { "off" },
        paired,
        tuning_env,
        nlm_env
    );

    let sid = host.create_session();
    // 预热：排除首查建页开销（与 exam 一致）
    host.process_key(sid, 'a');
    host.reset(sid);

    let mut dump = dump_path.as_ref().map(|p| {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).expect("创建 dump 目录失败");
        }
        let mut w = BufWriter::new(File::create(p).expect("创建 dump 文件失败"));
        writeln!(
            w,
            "id\tcategory\tpinyin\texpected\tctx\trank\ttop1\tctx_chars\trank_noctx\ttop1_noctx\telapsed_us"
        )
        .expect("写 dump 表头失败");
        w
    });

    let mut by_group: BTreeMap<String, Stats> = BTreeMap::new();
    let mut by_group_noctx: BTreeMap<String, Stats> = BTreeMap::new();
    let mut paired_by_group: BTreeMap<String, Paired> = BTreeMap::new();
    let mut shadow_by_group: BTreeMap<String, ShadowStats> = BTreeMap::new();
    let mut shadow_total = ShadowStats::default();
    let mut shadow_skipped = 0usize;
    let (mut full_sub, mut abbrev_sub, mut total) =
        (Stats::default(), Stats::default(), Stats::default());
    let mut paired_total = Paired::default();
    let mut latencies: Vec<u128> = Vec::with_capacity(cases.len());
    let mut ctx_injected = 0usize;
    let mut ctx_chars_sum = 0usize;

    for case in &cases {
        let ref_len = case.expected.chars().count();
        let main_run = run_one(&host, sid, case, use_ctx, top_n);
        latencies.push(main_run.elapsed_us);
        if main_run.ctx_chars > 0 {
            ctx_injected += 1;
            ctx_chars_sum += main_run.ctx_chars;
        }
        for key in group_keys(&case.category) {
            by_group.entry(key).or_default().add(&main_run, ref_len);
        }
        if is_abbrev(case) {
            abbrev_sub.add(&main_run, ref_len);
        } else {
            full_sub.add(&main_run, ref_len);
        }
        total.add(&main_run, ref_len);

        let noctx_run = if paired {
            let r = run_one(&host, sid, case, false, top_n);
            for key in group_keys(&case.category) {
                by_group_noctx
                    .entry(key.clone())
                    .or_default()
                    .add(&r, ref_len);
                paired_by_group
                    .entry(key)
                    .or_default()
                    .add(main_run.rank == Some(0), r.rank == Some(0));
            }
            paired_total.add(main_run.rank == Some(0), r.rank == Some(0));
            Some(r)
        } else {
            None
        };

        // Q2a 影子重排：只统计不改排序；无上文 / 候选不足 / 分数长度不符记 skipped。
        if let Some(lex) = lex_snapshot.as_ref() {
            if !case.ctx.is_empty() && main_run.cands.len() >= 2 {
                let refs: Vec<&str> = main_run.cands.iter().map(String::as_str).collect();
                match lex.score_neural_candidates(&case.ctx, &refs, 128) {
                    Some(scores) if scores.len() == main_run.cands.len() => {
                        let best = shadow_best_index(&scores);
                        let orig_ok = main_run.cands[0] == case.expected;
                        let shadow_ok = main_run.cands[best] == case.expected;
                        let head = match case.category.split_once(':') {
                            Some((h, _)) => h,
                            None => case.category.as_str(),
                        };
                        let nchar = case.expected.chars().count();
                        for key in group_keys(&case.category) {
                            shadow_by_group
                                .entry(key)
                                .or_default()
                                .add(orig_ok, shadow_ok);
                        }
                        shadow_by_group
                            .entry(format!("{head}:{nchar}char"))
                            .or_default()
                            .add(orig_ok, shadow_ok);
                        shadow_total.add(orig_ok, shadow_ok);
                    }
                    _ => shadow_skipped += 1,
                }
            } else {
                shadow_skipped += 1;
            }
        }

        if let Some(w) = dump.as_mut() {
            let fmt_rank = |r: Option<usize>| r.map_or("INF".to_string(), |v| (v + 1).to_string());
            let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                clean(&case.id),
                clean(&case.category),
                clean(&case.pinyin),
                clean(&case.expected),
                clean(&case.ctx),
                fmt_rank(main_run.rank),
                clean(&main_run.top1),
                main_run.ctx_chars,
                noctx_run
                    .as_ref()
                    .map_or("-".to_string(), |r| fmt_rank(r.rank)),
                noctx_run
                    .as_ref()
                    .map_or("-".to_string(), |r| clean(&r.top1)),
                main_run.elapsed_us,
            )
            .expect("写 dump 行失败");
        }
    }
    host.destroy_session(sid);
    if let Some(mut w) = dump {
        w.flush().expect("刷新 dump 失败");
    }

    println!();
    println!(
        "== 漏斗（主条件：上文 {}）==",
        if use_ctx && has_ctx { "开" } else { "关" }
    );
    print_header();
    for (k, st) in &by_group {
        st.print_row(k);
    }
    println!("{}", "-".repeat(112));
    full_sub.print_row("full_pinyin");
    abbrev_sub.print_row("abbrev");
    println!("{}", "=".repeat(112));
    total.print_row("TOTAL");

    if paired {
        println!();
        println!("== 无上文对照 ==");
        print_header();
        for (k, st) in &by_group_noctx {
            st.print_row(k);
        }
        println!();
        println!("== 配对检验（T1：有上文 vs 无上文）==");
        print_paired_header();
        for (k, p) in &paired_by_group {
            p.print_row(k);
        }
        println!("{}", "=".repeat(96));
        paired_total.print_row("TOTAL");
    }

    if shadow_neural_short {
        println!();
        println!("== 影子重排（P3_D1 神经分 · 乐观上界，未施加 tier 约束）==");
        println!(
            "[shadow] {:<24} {:>5}  {:>7}  {:>7}  {:>8}  {:>5}  {:>4}  {:>9}",
            "group", "N", "orig", "shadow", "delta", "saved", "hurt", "p"
        );
        for (k, st) in &shadow_by_group {
            st.print_row(k);
        }
        shadow_total.print_row("TOTAL");
        println!("[shadow] skipped={shadow_skipped}（无上文 / 候选<2 / 分数长度不符）");
    }

    latencies.sort_unstable();
    println!();
    if has_ctx {
        println!(
            "上文注入：{ctx_injected}/{} 条生效，平均 rolling_cjk {:.1} 字",
            cases.len(),
            if ctx_injected == 0 {
                0.0
            } else {
                ctx_chars_sum as f64 / ctx_injected as f64
            }
        );
    }
    println!(
        "Latency(逐键总耗时/条): p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms",
        percentile_ms(&latencies, 0.50),
        percentile_ms(&latencies, 0.95),
        percentile_ms(&latencies, 0.99),
        percentile_ms(&latencies, 1.0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcnemar_symmetric_is_one() {
        assert!((mcnemar_exact_p(5, 5) - 1.0).abs() < 1e-12);
        assert!((mcnemar_exact_p(0, 0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn mcnemar_known_value() {
        // b=10,c=0：p = 2 / 2^10
        assert!((mcnemar_exact_p(10, 0) - 2.0 / 1024.0).abs() < 1e-12);
    }

    #[test]
    fn shadow_best_index_prefers_higher_score_then_earlier() {
        assert_eq!(shadow_best_index(&[1, 5, 5, 2]), 1);
        assert_eq!(shadow_best_index(&[9]), 0);
        assert_eq!(shadow_best_index(&[-3, -1, -2]), 1);
        assert_eq!(shadow_best_index(&[0, 0, 0]), 0);
    }

    #[test]
    fn shadow_stats_counts_saved_and_hurt() {
        let mut st = ShadowStats::default();
        st.add(true, true);
        st.add(false, true);
        st.add(true, false);
        st.add(false, false);
        assert_eq!(st.n, 4);
        assert_eq!(st.orig_hit, 2);
        assert_eq!(st.shadow_hit, 2);
        assert_eq!(st.saved, 1);
        assert_eq!(st.hurt, 1);
    }
}
