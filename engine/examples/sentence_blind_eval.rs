//! 整句盲测集只读评测器（支持全量名次、吃满分组、宽束 Top-N 导出与 1-CER）。
//!
//! 用法：
//!   cargo run --release --example sentence_blind_eval --manifest-path engine/Cargo.toml
//!   sentence_blind_eval.exe [--file <path>] [--category <name>] [--decode-top <N>]
//!       [--dump-cases <path>] [--dump-nbest <path>]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use taishen_engine::Engine;

struct BlindCase {
    id: String,
    category: String,
    pinyin: String,
    expected: String,
}

#[derive(Default, Clone, Copy)]
struct Stats {
    total: usize,
    eng_top1: usize,
    eng_top3: usize,
    eng_top5: usize,
    eng_oracle: usize,
    eng_full_top1: usize,
    eng_edit_dist: usize,
    ref_chars: usize,
    dec_top1: usize,
    dec_top10: usize,
    dec_top20: usize,
    dec_topn: usize,
    dec_edit_dist: usize,
    elapsed_us: u128,
}

impl Stats {
    fn add_assign(&mut self, other: Stats) {
        self.total += other.total;
        self.eng_top1 += other.eng_top1;
        self.eng_top3 += other.eng_top3;
        self.eng_top5 += other.eng_top5;
        self.eng_oracle += other.eng_oracle;
        self.eng_full_top1 += other.eng_full_top1;
        self.eng_edit_dist += other.eng_edit_dist;
        self.ref_chars += other.ref_chars;
        self.dec_top1 += other.dec_top1;
        self.dec_top10 += other.dec_top10;
        self.dec_top20 += other.dec_top20;
        self.dec_topn += other.dec_topn;
        self.dec_edit_dist += other.dec_edit_dist;
        self.elapsed_us += other.elapsed_us;
    }

    fn pct(n: usize, d: usize) -> f64 {
        if d == 0 {
            0.0
        } else {
            (n as f64) * 100.0 / (d as f64)
        }
    }

    fn one_minus_cer(&self, edit_dist: usize) -> f64 {
        if self.ref_chars == 0 {
            0.0
        } else {
            (1.0 - (edit_dist as f64) / (self.ref_chars as f64)) * 100.0
        }
    }

    fn print_row(&self, label: &str) {
        let avg_ms = if self.total == 0 {
            0.0
        } else {
            (self.elapsed_us as f64) / 1000.0 / (self.total as f64)
        };
        println!(
            "{label:<16} | {:>4} | {:>3}/{:<3} ({:>5.1}%) | {:>5.1}% | {:>5.1}% | {:>3}/{:<3} ({:>5.1}%) | {:>6.1}% | {:>6.1}% | {:>5.1}% | {:>5.1}% | {:>5.1}% | {:>5.1}% | {:>5.1}% | {:>6.1}% | {:>6.1}% | {:>6.2}",
            self.total,
            self.eng_top1,
            self.total,
            Self::pct(self.eng_top1, self.total),
            Self::pct(self.eng_top3, self.total),
            Self::pct(self.eng_top5, self.total),
            self.eng_oracle,
            self.total,
            Self::pct(self.eng_oracle, self.total),
            Self::pct(self.eng_top1, self.eng_oracle),
            Self::pct(self.eng_full_top1, self.total),
            self.one_minus_cer(self.eng_edit_dist),
            Self::pct(self.dec_top1, self.total),
            Self::pct(self.dec_top10, self.total),
            Self::pct(self.dec_top20, self.total),
            Self::pct(self.dec_topn, self.total),
            Self::pct(self.dec_top1, self.dec_topn),
            self.one_minus_cer(self.dec_edit_dist),
            avg_ms,
        );
    }
}

fn default_blind_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sentence-blind-500.tsv")
}

fn load_cases(path: &Path, filter_cat: Option<&str>) -> Result<Vec<BlindCase>, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("读取盲测集失败 {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        let (Some(id), Some(cat), Some(py), Some(exp)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!(
                "格式错误 {}:{}: {line}",
                path.display(),
                lineno + 1
            ));
        };
        if let Some(target) = filter_cat
            && cat != target
        {
            continue;
        }
        out.push(BlindCase {
            id: id.to_string(),
            category: cat.to_string(),
            pinyin: py.to_string(),
            expected: exp.to_string(),
        });
    }
    Ok(out)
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

fn clean_tsv_cell(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

fn format_rank_1based(rank: Option<usize>) -> String {
    rank.map(|r| (r + 1).to_string())
        .unwrap_or_else(|| "INF".to_string())
}

fn percentile_us(sorted_us: &[u128], q: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_us.len() - 1) as f64 * q).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)] as f64 / 1000.0
}

fn main() {
    let mut file_path = default_blind_file();
    let mut filter_cat: Option<String> = None;
    let mut decode_top: usize = 50;
    let mut dump_cases_path: Option<PathBuf> = None;
    let mut dump_nbest_path: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--file" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--file 缺少路径参数");
                    std::process::exit(2);
                });
                file_path = PathBuf::from(val);
            }
            "--category" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--category 缺少分类名称");
                    std::process::exit(2);
                });
                filter_cat = Some(val);
            }
            "--decode-top" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--decode-top 缺少整数参数");
                    std::process::exit(2);
                });
                decode_top = val
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| v > 0)
                    .unwrap_or_else(|| {
                        eprintln!("--decode-top 必须为正整数: {val}");
                        std::process::exit(2);
                    });
            }
            "--dump-cases" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--dump-cases 缺少路径参数");
                    std::process::exit(2);
                });
                dump_cases_path = Some(PathBuf::from(val));
            }
            "--dump-nbest" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("--dump-nbest 缺少路径参数");
                    std::process::exit(2);
                });
                dump_nbest_path = Some(PathBuf::from(val));
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }

    let cases = match load_cases(&file_path, filter_cat.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    let tuning_env = std::env::var("TAISHEN_TUNING").unwrap_or_else(|_| "<unset>".to_string());
    let lm_env = std::env::var("TAISHEN_LM_FILE").unwrap_or_else(|_| "<default>".to_string());
    let beam_env = std::env::var("TS_BEAM_WIDTH").unwrap_or_else(|_| "12(default)".to_string());
    eprintln!(
        "env: TAISHEN_TUNING={tuning_env} | TAISHEN_LM_FILE={lm_env} | TS_BEAM_WIDTH={beam_env} | decode_top={decode_top} | cases={}",
        cases.len()
    );

    let dict = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("resources/system_dict.db");
    taishen_engine::dictionary::init_blocking(Some(dict.as_path()));
    let bigram = dict.with_file_name("bigram.db");
    if bigram.exists() {
        let t = Instant::now();
        let pairs = taishen_engine::dictionary::set_bigram(&bigram, 1, usize::MAX);
        eprintln!(
            "bigram: {pairs} 对, {}ms | mode={} | cases={}",
            t.elapsed().as_millis(),
            if std::env::var_os("TS_SENTENCE_LEGACY").is_some() {
                "LEGACY"
            } else {
                "ACTIVE"
            },
            cases.len()
        );
    }

    let mut cases_writer = dump_cases_path.as_ref().map(|p| {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).expect("创建 dump-cases 父目录失败");
        }
        let f = File::create(p).expect("创建 dump-cases 文件失败");
        let mut w = BufWriter::new(f);
        writeln!(
            w,
            "case_id\tcategory\tpinyin\texpected\teng_rank\teng_full_rank\teng_total\teng_top1\teng_top1_full\teng_edit_dist\tref_len\tdec_rank\tdec_count\tdec_top1\tdec_top1_score\tdec_edit_dist\telapsed_us"
        )
        .expect("写 dump-cases 表头失败");
        w
    });

    let mut nbest_writer = dump_nbest_path.as_ref().map(|p| {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).expect("创建 dump-nbest 父目录失败");
        }
        let f = File::create(p).expect("创建 dump-nbest 文件失败");
        BufWriter::new(f)
    });

    let mut engine = Engine::new();
    let mut by_cat: BTreeMap<String, Stats> = BTreeMap::new();
    let mut full_sub = Stats::default();
    let mut abbrev_sub = Stats::default();
    let mut pure_init_sub = Stats::default();
    let mut mixed_sub = Stats::default();
    let mut total = Stats::default();
    let mut latencies_us: Vec<u128> = Vec::with_capacity(cases.len());

    for c in &cases {
        engine.reset();
        let t0 = Instant::now();
        for ch in c.pinyin.chars() {
            engine.process_key(ch);
        }
        let elapsed_us = t0.elapsed().as_micros();
        latencies_us.push(elapsed_us);

        let eng_total = engine.total_candidate_count();
        let mut eng_rank: Option<usize> = None;
        let mut eng_full_rank: Option<usize> = None;
        let mut full_pos = 0usize;
        for i in 0..eng_total {
            let text = engine.candidate_global(i);
            let is_full = engine.candidate_consumes_full_input(i);
            if eng_rank.is_none() && text == Some(c.expected.as_str()) {
                eng_rank = Some(i);
                if is_full {
                    eng_full_rank = Some(full_pos);
                }
            }
            if is_full {
                full_pos += 1;
            }
        }
        let eng_top1 = engine.candidate_global(0).unwrap_or("").to_string();
        let eng_top1_full = eng_total > 0 && engine.candidate_consumes_full_input(0);
        let ref_len = c.expected.chars().count();
        let eng_edit_dist = char_edit_distance(&eng_top1, &c.expected);

        let decoded = taishen_engine::sentence::decode_meta(&c.pinyin, None, decode_top);
        let dec_rank = decoded.iter().position(|e| e.text == c.expected);
        let dec_top1 = decoded.first().map(|e| e.text.as_str()).unwrap_or("");
        let dec_top1_score_str = decoded
            .first()
            .map(|e| format!("{:.6}", e.score))
            .unwrap_or_else(|| "NONE".to_string());
        let dec_edit_dist = char_edit_distance(dec_top1, &c.expected);

        if let Some(w) = cases_writer.as_mut() {
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                clean_tsv_cell(&c.id),
                clean_tsv_cell(&c.category),
                clean_tsv_cell(&c.pinyin),
                clean_tsv_cell(&c.expected),
                format_rank_1based(eng_rank),
                format_rank_1based(eng_full_rank),
                eng_total,
                clean_tsv_cell(&eng_top1),
                u8::from(eng_top1_full),
                eng_edit_dist,
                ref_len,
                format_rank_1based(dec_rank),
                decoded.len(),
                clean_tsv_cell(dec_top1),
                dec_top1_score_str,
                dec_edit_dist,
                elapsed_us,
            )
            .expect("写 dump-cases 行失败");
        }

        if let Some(w) = nbest_writer.as_mut() {
            let cands_json: Vec<serde_json::Value> = decoded
                .iter()
                .enumerate()
                .map(|(idx, e)| {
                    serde_json::json!({
                        "rank": idx + 1,
                        "text": e.text,
                        "score": e.score,
                        "ref_score": e.ref_score,
                        "segment_count": e.segment_count,
                        "clean_coverage": e.clean_coverage,
                        "seg_mask": e.seg_mask,
                    })
                })
                .collect();
            let row = serde_json::json!({
                "case_id": c.id,
                "category": c.category,
                "pinyin": c.pinyin,
                "expected": c.expected,
                "eng_rank": eng_rank.map(|r| r + 1),
                "dec_rank": dec_rank.map(|r| r + 1),
                "candidates": cands_json,
            });
            writeln!(w, "{}", row).expect("写 dump-nbest 行失败");
        }

        let one = Stats {
            total: 1,
            eng_top1: usize::from(eng_rank == Some(0)),
            eng_top3: usize::from(eng_rank.is_some_and(|r| r < 3)),
            eng_top5: usize::from(eng_rank.is_some_and(|r| r < 5)),
            eng_oracle: usize::from(eng_rank.is_some()),
            eng_full_top1: usize::from(eng_full_rank == Some(0)),
            eng_edit_dist,
            ref_chars: ref_len,
            dec_top1: usize::from(dec_rank == Some(0)),
            dec_top10: usize::from(dec_rank.is_some_and(|r| r < 10)),
            dec_top20: usize::from(dec_rank.is_some_and(|r| r < 20)),
            dec_topn: usize::from(dec_rank.is_some()),
            dec_edit_dist,
            elapsed_us,
        };

        by_cat
            .entry(c.category.clone())
            .or_default()
            .add_assign(one);
        if c.category == "abbrev_mixed" {
            abbrev_sub.add_assign(one);
            let is_pure = !c
                .pinyin
                .bytes()
                .any(|b| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'v'));
            if is_pure {
                pure_init_sub.add_assign(one);
            } else {
                mixed_sub.add_assign(one);
            }
        } else {
            full_sub.add_assign(one);
        }
        total.add_assign(one);
    }

    if let Some(mut w) = cases_writer {
        w.flush().expect("刷新 dump-cases 失败");
    }
    if let Some(mut w) = nbest_writer {
        w.flush().expect("刷新 dump-nbest 失败");
    }

    let dec_top_col = format!("DecT{decode_top}");
    println!(
        "{:<16} | {:>4} | {:^16} | {:>6} | {:>6} | {:^16} | {:>7} | {:>7} | {:>6} | {:>6} | {:>6} | {:>6} | {:>6} | {:>7} | {:>7} | {:>6}",
        "Category",
        "N",
        "Eng T1",
        "EngT3",
        "EngT5",
        "Oracle",
        "InPool1",
        "FullT1",
        "1-CER",
        "DecT1",
        "Dec10",
        "Dec20",
        dec_top_col,
        "DecInP",
        "DecCER",
        "AvgMs",
    );
    let sep_len = 176usize;
    println!("{}", "-".repeat(sep_len));
    for (cat, st) in &by_cat {
        st.print_row(cat);
    }
    println!("{}", "-".repeat(sep_len));
    full_sub.print_row("full_pinyin");
    abbrev_sub.print_row("abbrev_mixed");
    mixed_sub.print_row("  abbrev:mixed");
    pure_init_sub.print_row("  abbrev:pure");
    println!("{}", "=".repeat(sep_len));
    total.print_row("TOTAL");

    latencies_us.sort_unstable();
    let avg_ms = if latencies_us.is_empty() {
        0.0
    } else {
        latencies_us.iter().sum::<u128>() as f64 / 1000.0 / latencies_us.len() as f64
    };
    println!(
        "Latency: avg={avg_ms:.2}ms  p50={:.2}ms  p95={:.2}ms  p99={:.2}ms",
        percentile_us(&latencies_us, 0.50),
        percentile_us(&latencies_us, 0.95),
        percentile_us(&latencies_us, 0.99),
    );
}
