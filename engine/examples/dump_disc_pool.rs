//! 二期 §5.4 / §5.5 判别式微调与软标签蒸馏真实粗排难负例池多线程导出器。
//!
//! 用法：
//!   TS_NEURAL_LM_OFF=1 TAISHEN_LM_FILE=tmp/lm_b2_multi/lm_b2_multi.bin TS_BEAM_WIDTH=12 \
//!     cargo run --release --example dump_disc_pool --manifest-path engine/Cargo.toml -- \
//!     --file tmp/lm_p2/disc_train_sents.tsv --out tmp/lm_p2/disc_train_pool.jsonl --top-n 16
//!
//! 强约束（手册 §5.4）：
//! - 严禁在开启神经 LM 重排状态下导出（启动时 fail-closed 拦截，确保写入的是纯净 `s_coarse`）；
//! - 默认仅保留 `expected ∈ Top-N` 且候选数 `>= 2` 的可达多候选竞争样本（跳过不可达样本）。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct InputCase {
    id: String,
    category: String,
    pinyin: String,
    expected: String,
}

#[derive(Default, Clone, Copy)]
struct CatStat {
    total: usize,
    reachable: usize,
    kept: usize,
    b2_top1: usize,
}

impl CatStat {
    fn add_assign(&mut self, other: CatStat) {
        self.total += other.total;
        self.reachable += other.reachable;
        self.kept += other.kept;
        self.b2_top1 += other.b2_top1;
    }
}

fn load_cases(path: &Path, limit: usize) -> Result<Vec<InputCase>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读取输入 TSV 失败 {}: {e}", path.display()))?;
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
        out.push(InputCase {
            id: id.to_string(),
            category: cat.to_string(),
            pinyin: py.to_string(),
            expected: exp.to_string(),
        });
        if limit > 0 && out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

fn main() {
    let mut file_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut top_n: usize = 16;
    let mut threads: usize = std::thread::available_parallelism()
        .map(|n| n.get().min(12))
        .unwrap_or(4);
    let mut include_all = false;
    let mut limit: usize = 0;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--file" => {
                file_path = Some(PathBuf::from(args.next().expect("--file 缺少路径")));
            }
            "--out" => {
                out_path = Some(PathBuf::from(args.next().expect("--out 缺少路径")));
            }
            "--top-n" => {
                top_n = args
                    .next()
                    .expect("--top-n 缺少整数")
                    .parse::<usize>()
                    .expect("--top-n 必须为正整数");
            }
            "--threads" => {
                threads = args
                    .next()
                    .expect("--threads 缺少整数")
                    .parse::<usize>()
                    .expect("--threads 必须为正整数")
                    .max(1);
            }
            "--limit" => {
                limit = args
                    .next()
                    .expect("--limit 缺少整数")
                    .parse::<usize>()
                    .expect("--limit 必须为非负整数");
            }
            "--all" => {
                include_all = true;
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }

    let file_path = file_path.unwrap_or_else(|| {
        eprintln!("必须提供 --file <input.tsv>");
        std::process::exit(2);
    });
    let out_path = out_path.unwrap_or_else(|| {
        eprintln!("必须提供 --out <output.jsonl>");
        std::process::exit(2);
    });

    let cases = load_cases(&file_path, limit).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    if cases.is_empty() {
        eprintln!("输入用例数为 0");
        std::process::exit(2);
    }

    let dict = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("resources/system_dict.db");
    taishen_engine::dictionary::init_blocking(Some(dict.as_path()));

    // Fail-closed：严禁在神经 LM 启用状态下导出粗排分 s_coarse
    if taishen_engine::neural_lm::available() {
        eprintln!(
            "错误：检测到神经 LM 已启用！导出粗排难负例池必须设置 TS_NEURAL_LM_OFF=1 或 TAISHEN_NEURAL_LM_FILE=off，避免 s_coarse 混入一期神经分数。"
        );
        std::process::exit(3);
    }

    let bigram = dict.with_file_name("bigram.db");
    if bigram.exists() {
        let pairs = taishen_engine::dictionary::set_bigram(&bigram, 1, usize::MAX);
        eprintln!("bigram loaded: {pairs} pairs");
    }

    let lm_env = std::env::var("TAISHEN_LM_FILE").unwrap_or_else(|_| "<default>".to_string());
    let beam_env = std::env::var("TS_BEAM_WIDTH").unwrap_or_else(|_| "12(default)".to_string());
    eprintln!(
        "[dump_disc_pool] cases={} top_n={} threads={} only_reachable={} lm={} beam={}",
        cases.len(),
        top_n,
        threads,
        !include_all,
        lm_env,
        beam_env
    );

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).expect("创建输出目录失败");
    }
    let out_file = File::create(&out_path).expect("创建输出文件失败");
    let writer = Mutex::new(BufWriter::with_capacity(1 << 20, out_file));
    let processed = AtomicUsize::new(0);
    let kept_atomic = AtomicUsize::new(0);
    let t0 = Instant::now();
    let total_cases = cases.len();

    let chunk_size = total_cases.div_ceil(threads).max(1);
    let partial_stats: Vec<BTreeMap<String, CatStat>> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for chunk in cases.chunks(chunk_size) {
            let writer_ref = &writer;
            let proc_ref = &processed;
            let kept_ref = &kept_atomic;
            handles.push(s.spawn(move || {
                let mut local_stats: BTreeMap<String, CatStat> = BTreeMap::new();
                let mut buf = String::with_capacity(64 * 1024);
                let mut local_kept = 0usize;
                for c in chunk {
                    let decoded = taishen_engine::sentence::decode_meta(&c.pinyin, None, top_n);
                    let gold_idx = decoded.iter().position(|e| e.text == c.expected);
                    let st = local_stats.entry(c.category.clone()).or_default();
                    st.total += 1;
                    if gold_idx.is_some() {
                        st.reachable += 1;
                    }
                    if gold_idx == Some(0) {
                        st.b2_top1 += 1;
                    }

                    let keep = if include_all {
                        !decoded.is_empty()
                    } else {
                        gold_idx.is_some() && decoded.len() >= 2
                    };
                    if keep {
                        st.kept += 1;
                        local_kept += 1;
                        let cands: Vec<serde_json::Value> = decoded
                            .iter()
                            .map(|e| {
                                let sc = (e.score * 10000.0).round() / 10000.0;
                                serde_json::json!([e.text, sc])
                            })
                            .collect();
                        let row = serde_json::json!({
                            "id": c.id,
                            "cat": c.category,
                            "py": c.pinyin,
                            "gold_idx": gold_idx,
                            "cands": cands,
                        });
                        buf.push_str(&row.to_string());
                        buf.push('\n');
                        if buf.len() >= 60 * 1024 {
                            let mut guard = writer_ref.lock().expect("锁写入器失败");
                            guard.write_all(buf.as_bytes()).expect("写入 JSONL 失败");
                            buf.clear();
                        }
                    }

                    let done = proc_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    if done.is_multiple_of(20_000) || done == total_cases {
                        let k = kept_ref.load(Ordering::Relaxed) + local_kept;
                        let secs = t0.elapsed().as_secs_f64().max(1e-6);
                        eprintln!(
                            "[dump_disc_pool] {done}/{total_cases} ({:.1}%) | kept≈{k} | {:.0} sent/s | {:.1}s",
                            done as f64 * 100.0 / total_cases as f64,
                            done as f64 / secs,
                            secs
                        );
                    }
                }
                if !buf.is_empty() {
                    let mut guard = writer_ref.lock().expect("锁写入器失败");
                    guard.write_all(buf.as_bytes()).expect("写入尾部 JSONL 失败");
                }
                kept_ref.fetch_add(local_kept, Ordering::Relaxed);
                local_stats
            }));
        }
        handles
            .into_iter()
            .map(|h| h.join().expect("工作线程 panic"))
            .collect()
    });

    {
        let mut guard = writer.lock().expect("刷新锁失败");
        guard.flush().expect("刷新输出文件失败");
    }

    let mut merged: BTreeMap<String, CatStat> = BTreeMap::new();
    let mut tot = CatStat::default();
    for map in partial_stats {
        for (k, v) in map {
            merged.entry(k).or_default().add_assign(v);
            tot.add_assign(v);
        }
    }

    let secs = t0.elapsed().as_secs_f64();
    println!(
        "{:<20} | {:>8} | {:>16} | {:>16} | {:>16}",
        "Category", "Total", "Reachable", "Kept(>=2)", "B2_Top1(in_reach)"
    );
    println!("{}", "-".repeat(86));
    for (cat, st) in &merged {
        let r_pct = st.reachable as f64 * 100.0 / st.total.max(1) as f64;
        let k_pct = st.kept as f64 * 100.0 / st.total.max(1) as f64;
        let b2_pct = st.b2_top1 as f64 * 100.0 / st.reachable.max(1) as f64;
        println!(
            "{cat:<20} | {:>8} | {:>8} ({:>5.1}%) | {:>8} ({:>5.1}%) | {:>8} ({:>5.1}%)",
            st.total, st.reachable, r_pct, st.kept, k_pct, st.b2_top1, b2_pct
        );
    }
    println!("{}", "=".repeat(86));
    let r_pct = tot.reachable as f64 * 100.0 / tot.total.max(1) as f64;
    let k_pct = tot.kept as f64 * 100.0 / tot.total.max(1) as f64;
    let b2_pct = tot.b2_top1 as f64 * 100.0 / tot.reachable.max(1) as f64;
    println!(
        "{:<20} | {:>8} | {:>8} ({:>5.1}%) | {:>8} ({:>5.1}%) | {:>8} ({:>5.1}%)",
        "TOTAL", tot.total, tot.reachable, r_pct, tot.kept, k_pct, tot.b2_top1, b2_pct
    );
    println!(
        "Done in {:.2}s ({:.0} sent/s) -> {}",
        secs,
        tot.total as f64 / secs.max(1e-6),
        out_path.display()
    );
}
