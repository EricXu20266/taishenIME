//! 每键延迟探针：基于 `runtime::RuntimeHost` + `core::step` 实测单键延迟（S1-6 延迟基线门禁）。
//! 另输出 1–2 字词条候选的神经打分档（Q0：为 Q2b 提供延迟预算）。
//!
//! 用法: `cargo run --release -p runtime --example lat_probe`

use std::path::Path;
use std::time::Instant;

use runtime::RuntimeHost;
use runtime::neural_lm::DEFAULT_MAX_TRIE_NODES;

/// 排序后取索引 `(len-1)*q` 得分位。
/// Why: crates/** 禁浮点运算，分位用整数基点计算。
fn percentile_us(sorted: &mut [u128], q_num: usize) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    sorted.sort_unstable();
    sorted[(sorted.len() - 1) * q_num / 100]
}

fn fmt_ms(us: u128) -> String {
    format!("{}.{:02}ms", us / 1000, us % 1000)
}

fn main() {
    let dict = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("resources/system_dict.db");
    let host = RuntimeHost::new_without_event_log();
    host.store().init_blocking(Some(dict.as_path()));

    // 预热：排除首查建页开销
    for input in ["nihao", "shurushi"] {
        let sid = host.create_session();
        for ch in input.chars() {
            host.process_key(sid, ch);
        }
        host.destroy_session(sid);
    }

    let inputs = [
        "nihao",          // 2 音节，精确命中
        "keyima",         // 3 音节
        "shurushi",       // 3 音节，无精确命中
        "womenyiqi",      // 4 音节
        "yigezuci",       // 4 音节
        "jintiantianqi",  // 5 音节
        "zhongguorenmin", // 5 音节
    ];
    for input in inputs {
        for limit in [5u8, 9] {
            let sid = host.create_session();
            host.apply_session_config(sid, |_, opts, _| {
                opts.page_size = limit;
            });
            let mut per_key_us: Vec<u128> = Vec::new();
            let t0 = Instant::now();
            for ch in input.chars() {
                let k0 = Instant::now();
                host.process_key(sid, ch);
                per_key_us.push(k0.elapsed().as_micros());
            }
            host.destroy_session(sid);
            println!(
                "{input:>18} limit={limit} total={:>7}us peak={:>6}us keys={:?}",
                t0.elapsed().as_micros(),
                per_key_us.iter().copied().max().unwrap_or(0),
                per_key_us
            );
        }
    }

    // Q0：1–2 字词条候选神经打分档（独立计时，不影响上方延迟行）
    let lex = host.store().snapshot();
    assert!(
        lex.neural_lm_available(),
        "neural_lm.bin 未加载，探针无意义"
    );

    let cands: Vec<&str> = vec![
        "的", "地", "得", "在", "再", "是", "事", "时", "他的", "其它", "它的", "现在", "正在",
        "事实", "时候", "实际",
    ];

    // 热档：固定上下文循环 500 次，LRU 命中后的稳态成本
    let mut warm_us: Vec<u128> = Vec::with_capacity(500);
    for _ in 0..500 {
        let t0 = Instant::now();
        let scores = lex.score_neural_candidates("我们今天下午", &cands, DEFAULT_MAX_TRIE_NODES);
        let us = t0.elapsed().as_micros();
        if scores.is_none() {
            eprintln!("[neural-entry] score_neural_candidates 返回 None（热档），探针中止");
            std::process::exit(1);
        }
        warm_us.push(us);
    }

    // 冷档：轮换不同前缀（均不同于热档上下文），首次建 KV 的成本
    let cold_ctxs = [
        "他昨天说",
        "这个项目的",
        "明天上午开",
        "我们晚上去",
        "上次那个事",
        "现在这个问",
        "之前说过的话",
        "如果以后有",
    ];
    let mut cold_us: Vec<u128> = Vec::with_capacity(cold_ctxs.len());
    for ctx in cold_ctxs {
        let t0 = Instant::now();
        let scores = lex.score_neural_candidates(ctx, &cands, DEFAULT_MAX_TRIE_NODES);
        let us = t0.elapsed().as_micros();
        if scores.is_none() {
            eprintln!("[neural-entry] score_neural_candidates 返回 None（冷档 '{ctx}'），探针中止");
            std::process::exit(1);
        }
        cold_us.push(us);
    }

    let warm_p50 = percentile_us(&mut warm_us, 50);
    let warm_p99 = percentile_us(&mut warm_us, 99);
    let cold_p50 = percentile_us(&mut cold_us, 50);
    let cold_p99 = percentile_us(&mut cold_us, 99);
    println!(
        "[neural-entry] warm n={:<3} p50={} p99={}",
        warm_us.len(),
        fmt_ms(warm_p50),
        fmt_ms(warm_p99)
    );
    println!(
        "[neural-entry] cold n={:<3} p50={} p99={}",
        cold_us.len(),
        fmt_ms(cold_p50),
        fmt_ms(cold_p99)
    );
}
