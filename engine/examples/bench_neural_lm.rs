//! 神经 LM (`TSNL0001`) 真机性能基准、真实模型黄金校验与离线重排一致性探针（G3-3）。
//!
//! 用法：
//! ```powershell
//! cargo run --release --example bench_neural_lm --manifest-path engine/Cargo.toml -- `
//!   --model tmp/lm_runs/g3/neural_lm_e5_hybrid.bin `
//!   --golden tmp/lm_runs/g3/e5_hybrid_golden.json `
//!   --nbest tmp/lm_g3_eval/eval_dev2000_b2_multi/blind_nbest.jsonl `
//!   --top-n 16 --weight 1.2
//! ```

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::Instant;

use serde::Deserialize;
use taishen_engine::neural_lm::{DEFAULT_LRU_CAPACITY, NeuralLm, SimdBackend};

#[derive(Deserialize)]
struct GoldenPayload {
    vocab_size: usize,
    vocab_sha256: String,
    sequences: Vec<GoldenSequence>,
    trie_batches: Vec<GoldenTrieBatch>,
}

#[derive(Deserialize)]
struct GoldenSequence {
    id: String,
    context: String,
    text: String,
    step_logprobs: Vec<f32>,
    step_log_z: Vec<f32>,
    total_logprob: f32,
}

#[derive(Deserialize)]
struct GoldenTrieBatch {
    batch_id: String,
    context: String,
    candidates: Vec<String>,
    trie_nodes: usize,
    scores: Vec<f32>,
}

#[derive(Deserialize)]
struct NbestCase {
    expected: String,
    candidates: Vec<NbestCand>,
}

#[derive(Deserialize)]
struct NbestCand {
    text: String,
    score: f32,
    rank: usize,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats_line(label: &str, mut vals: Vec<f64>) {
    vals.sort_by(|a, b| a.total_cmp(b));
    let avg = vals.iter().sum::<f64>() / vals.len().max(1) as f64;
    println!(
        "{label:<28} n={:<5} avg={:.3}ms  p50={:.3}ms  p95={:.3}ms  p99={:.3}ms  max={:.3}ms",
        vals.len(),
        avg,
        percentile(&vals, 0.50),
        percentile(&vals, 0.95),
        percentile(&vals, 0.99),
        vals.last().copied().unwrap_or(0.0),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut model_path: Option<PathBuf> = None;
    let mut golden_path: Option<PathBuf> = None;
    let mut nbest_path: Option<PathBuf> = None;
    let mut top_n: usize = 16;
    let mut weight: f32 = 1.2;
    let mut limit: usize = usize::MAX;
    let mut force_scalar = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--model" => {
                i += 1;
                model_path = args.get(i).map(PathBuf::from);
            }
            "--golden" => {
                i += 1;
                golden_path = args.get(i).map(PathBuf::from);
            }
            "--nbest" => {
                i += 1;
                nbest_path = args.get(i).map(PathBuf::from);
            }
            "--top-n" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    top_n = v.parse().unwrap_or(16);
                }
            }
            "--weight" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    weight = v.parse().unwrap_or(1.2);
                }
            }
            "--limit" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    limit = v.parse().unwrap_or(usize::MAX);
                }
            }
            "--scalar" => {
                force_scalar = true;
            }
            _ => {}
        }
        i += 1;
    }

    let model_path = model_path.expect("必须提供 --model <path>");

    // 1. 冷启动耗时评测（10 次 mmap + 头部与 vocab SHA-256 校验）
    let mut open_ms = Vec::with_capacity(10);
    let mut lm_opt = None;
    for _ in 0..10 {
        let t0 = Instant::now();
        let loaded = NeuralLm::open(&model_path).expect("加载 TSNL0001 失败");
        open_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        lm_opt = Some(loaded);
    }
    let lm = lm_opt.expect("模型已加载");
    let file_bytes = std::fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);
    let backend = if force_scalar {
        SimdBackend::Scalar
    } else {
        lm.backend()
    };

    println!("=== TSNL0001 Model Info ===");
    println!(
        "arch={} d={} L={} H={} max_len={} V={} quant={} mmap={} file={:.3}MB resident_heap={:.2}KB backend={:?}",
        lm.meta().arch_id,
        lm.meta().d_model,
        lm.meta().n_layers,
        lm.meta().n_heads,
        lm.meta().max_seq_len,
        lm.meta().vocab_size,
        lm.meta().quant_scheme,
        lm.is_mmap(),
        file_bytes as f64 / (1024.0 * 1024.0),
        lm.resident_heap_bytes() as f64 / 1024.0,
        backend,
    );
    stats_line("Cold open (mmap+sha256)", open_ms);

    // 2. 真实模型跨端黄金一致性校验（标量 + AVX2 双路径）
    if let Some(gpath) = golden_path {
        let raw = std::fs::read_to_string(&gpath).expect("读取 golden json 失败");
        let golden: GoldenPayload = serde_json::from_str(&raw).expect("解析 golden json 失败");
        assert_eq!(lm.vocab_size(), golden.vocab_size);
        assert_eq!(lm.meta().vocab_sha256_hex(), golden.vocab_sha256);

        let mut s_scalar = lm.new_session_with_config(64, SimdBackend::Scalar);
        let mut s_avx2 = lm.new_session_with_config(64, SimdBackend::Avx2FmaF16c);
        let has_avx2 = SimdBackend::is_avx2_fma_f16c_available();

        let mut max_seq_py_avx2 = 0.0f32;
        let mut max_seq_py_scalar = 0.0f32;
        let mut max_seq_avx2_scalar = 0.0f32;
        let mut max_lz_diff = 0.0f32;

        for seq in &golden.sequences {
            let es = s_scalar.eval_sequence(&lm, &seq.context, &seq.text);
            for (&g, &e) in es.step_logprobs.iter().zip(&seq.step_logprobs) {
                max_seq_py_scalar = max_seq_py_scalar.max((g - e).abs());
            }
            for (&g, &e) in es.step_log_z.iter().zip(&seq.step_log_z) {
                max_lz_diff = max_lz_diff.max((g - e).abs());
            }
            let _ = seq.total_logprob;
            let _ = &seq.id;
            if has_avx2 {
                let ea = s_avx2.eval_sequence(&lm, &seq.context, &seq.text);
                for (&ga, &e) in ea.step_logprobs.iter().zip(&seq.step_logprobs) {
                    max_seq_py_avx2 = max_seq_py_avx2.max((ga - e).abs());
                }
                for (&ga, &gs) in ea.step_logprobs.iter().zip(&es.step_logprobs) {
                    max_seq_avx2_scalar = max_seq_avx2_scalar.max((ga - gs).abs());
                }
            }
        }

        let mut max_trie_py = 0.0f32;
        let mut max_trie_avx2_scalar = 0.0f32;
        for b in &golden.trie_batches {
            let refs: Vec<&str> = b.candidates.iter().map(|s| s.as_str()).collect();
            let rs = s_scalar.score_candidates(&lm, &b.context, &refs);
            assert_eq!(rs.trie_nodes, b.trie_nodes, "batch {}", b.batch_id);
            for (&g, &e) in rs.scores.iter().zip(&b.scores) {
                max_trie_py = max_trie_py.max((g - e).abs());
            }
            if has_avx2 {
                let ra = s_avx2.score_candidates(&lm, &b.context, &refs);
                for (&ga, &gs) in ra.scores.iter().zip(&rs.scores) {
                    max_trie_avx2_scalar = max_trie_avx2_scalar.max((ga - gs).abs());
                }
            }
        }

        println!(
            "\n=== Real Model Golden Parity ({} seqs + {} tries) ===",
            golden.sequences.len(),
            golden.trie_batches.len()
        );
        println!(
            "max_abs_err: scalar_vs_py={max_seq_py_scalar:.2e}  avx2_vs_py={max_seq_py_avx2:.2e}  avx2_vs_scalar={max_seq_avx2_scalar:.2e}  logZ_vs_py={max_lz_diff:.2e}"
        );
        println!(
            "trie_max_abs_err: vs_py={max_trie_py:.2e}  avx2_vs_scalar={max_trie_avx2_scalar:.2e}"
        );
        assert!(max_seq_py_scalar < 1e-4, "scalar_vs_py >= 1e-4");
        if has_avx2 {
            assert!(max_seq_py_avx2 < 1e-4, "avx2_vs_py >= 1e-4");
            assert!(max_seq_avx2_scalar < 1e-5, "avx2_vs_scalar >= 1e-5");
        }
    }

    // 3. 真实 Top-N 候选池延迟与重排 Top-1 基准
    if let Some(npath) = nbest_path {
        let f = File::open(&npath).expect("打开 nbest jsonl 失败");
        let mut cases = Vec::new();
        for line in BufReader::new(f).lines() {
            let line = line.expect("读取行失败");
            if line.trim().is_empty() {
                continue;
            }
            let mut c: NbestCase = serde_json::from_str(&line).expect("解析 nbest 失败");
            c.candidates.truncate(top_n);
            cases.push(c);
            if cases.len() >= limit {
                break;
            }
        }

        // 热身 10 条消除冷页缺页噪声
        let mut sess_cold = lm.new_session_with_config(0, backend);
        for c in cases.iter().take(10) {
            let refs: Vec<&str> = c.candidates.iter().map(|x| x.text.as_str()).collect();
            let _ = sess_cold.score_candidates(&lm, "", &refs);
        }

        // Mode A: 全量冷 Trie 重排（关闭跨按键缓存）+ 统计 Top-1 准确率
        let mut cold_ms = Vec::with_capacity(cases.len());
        let mut trie_nodes = Vec::with_capacity(cases.len());
        let mut base_hits = 0usize;
        let mut nn_hits = 0usize;
        for c in &cases {
            if c.candidates.is_empty() {
                continue;
            }
            if c.candidates[0].text == c.expected {
                base_hits += 1;
            }
            let refs: Vec<&str> = c.candidates.iter().map(|x| x.text.as_str()).collect();
            let t0 = Instant::now();
            let rep = sess_cold.score_candidates(&lm, "", &refs);
            cold_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            trie_nodes.push(rep.trie_nodes as f64);

            let mut best_idx = 0usize;
            let mut best_score = c.candidates[0].score + weight * rep.scores[0];
            let mut best_rank = c.candidates[0].rank;
            for j in 1..c.candidates.len() {
                let sc = c.candidates[j].score + weight * rep.scores[j];
                let rk = c.candidates[j].rank;
                if sc > best_score || (sc == best_score && rk < best_rank) {
                    best_score = sc;
                    best_rank = rk;
                    best_idx = j;
                }
            }
            if c.candidates[best_idx].text == c.expected {
                nn_hits += 1;
            }
        }

        println!(
            "\n=== Real N-best Benchmark (top_n={top_n}, w={weight}, cases={}) ===",
            cases.len()
        );
        stats_line("Cold Trie (no LRU cache)", cold_ms);
        trie_nodes.sort_by(|a, b| a.total_cmp(b));
        let avg_m = trie_nodes.iter().sum::<f64>() / trie_nodes.len().max(1) as f64;
        println!(
            "Trie internal nodes M        avg={:.1}  p50={:.0}  p95={:.0}  p99={:.0}  max={:.0}",
            avg_m,
            percentile(&trie_nodes, 0.50),
            percentile(&trie_nodes, 0.95),
            percentile(&trie_nodes, 0.99),
            trie_nodes.last().copied().unwrap_or(0.0),
        );
        println!(
            "Offline Rerank Top-1         base={}/{} ({:.2}%) -> rust_nn={}/{} ({:.2}%)",
            base_hits,
            cases.len(),
            100.0 * base_hits as f64 / cases.len().max(1) as f64,
            nn_hits,
            cases.len(),
            100.0 * nn_hits as f64 / cases.len().max(1) as f64,
        );

        // Mode B: 模拟真实逐字增量打字（每句从 2 字递增到整句长度，共享 512 槽跨按键 LRU 缓存）
        let mut sess_lru = lm.new_session_with_config(DEFAULT_LRU_CAPACITY, backend);
        let sim_n = cases.len().min(300);
        let mut inc_ms = Vec::new();
        let mut total_hits = 0usize;
        let mut total_misses = 0usize;
        for c in cases.iter().take(sim_n) {
            let max_chars = c
                .candidates
                .iter()
                .map(|x| x.text.chars().count())
                .max()
                .unwrap_or(0);
            if max_chars < 2 {
                continue;
            }
            for step_len in 2..=max_chars {
                let mut seen = HashSet::new();
                let mut prefix_cands: Vec<String> = Vec::with_capacity(c.candidates.len());
                for cand in &c.candidates {
                    let s: String = cand.text.chars().take(step_len).collect();
                    if !s.is_empty() && seen.insert(s.clone()) {
                        prefix_cands.push(s);
                    }
                }
                let refs: Vec<&str> = prefix_cands.iter().map(|s| s.as_str()).collect();
                let t0 = Instant::now();
                let rep = sess_lru.score_candidates(&lm, "", &refs);
                inc_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                total_hits += rep.cache_hits;
                total_misses += rep.cache_misses;
            }
        }
        stats_line("Incremental typing (LRU=512)", inc_ms);
        let hit_rate = 100.0 * total_hits as f64 / (total_hits + total_misses).max(1) as f64;
        println!(
            "LRU stats (cap={DEFAULT_LRU_CAPACITY})         hits={total_hits}  misses={total_misses}  hit_rate={hit_rate:.1}%  slots={}",
            sess_lru.cache_len(),
        );
        println!(
            "Memory footprint             mmap={:.2}MB  lm_heap={:.2}MB  session_heap(LRU+scratch)={:.2}MB  total_heap={:.2}MB",
            file_bytes as f64 / (1024.0 * 1024.0),
            lm.resident_heap_bytes() as f64 / (1024.0 * 1024.0),
            sess_lru.approx_memory_bytes() as f64 / (1024.0 * 1024.0),
            (lm.resident_heap_bytes() + sess_lru.approx_memory_bytes()) as f64 / (1024.0 * 1024.0),
        );
    }
}
