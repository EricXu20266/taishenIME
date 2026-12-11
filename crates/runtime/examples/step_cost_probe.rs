//! V2a 收益评估探针：正常按键路径 `step_event` 的真实单次成本。
//!
//! 投机链的收益 = 省掉 server 端一次 `step`（DLL 命中后仍走一次 IPC 往返，
//! 只跳过计算）。所以「是否开启投机」等价于「单次 step 有多贵」。
//!
//! 用法：`cargo run --release -p runtime --example step_cost_probe`

use protocol::{InputEvent, KeyIntent};
use runtime::RuntimeHost;
use std::time::Instant;

const PHRASES: [&str; 6] = [
    "zhongguo",
    "nihao",
    "shurufa",
    "jintiantianqi",
    "beijingdaxue",
    "womendeshenghuo",
];

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() {
    let host = RuntimeHost::new();
    let sid = host.create_session();

    // 预热：首轮含 LM 懒加载与分支预测建立，不计入统计。
    for (round, p) in PHRASES.iter().enumerate() {
        for ch in p.chars() {
            let _ = host.step_event(
                sid,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
        }
        let _ = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        let _ = round;
    }

    let mut char_ms: Vec<f64> = Vec::new();
    let mut confirm_ms: Vec<f64> = Vec::new();
    const ROUNDS: usize = 60;
    for round in 0..ROUNDS {
        let p = PHRASES[round % PHRASES.len()];
        for ch in p.chars() {
            let t = Instant::now();
            let _ = host.step_event(
                sid,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            char_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = Instant::now();
        let _ = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        );
        confirm_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    fn report(name: &str, mut v: Vec<f64>) {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = v.len();
        let sum: f64 = v.iter().sum();
        println!(
            "{name}: n={n} avg={:.2}ms p50={:.2}ms p90={:.2}ms p99={:.2}ms max={:.2}ms",
            sum / n as f64,
            pct(&v, 0.50),
            pct(&v, 0.90),
            pct(&v, 0.99),
            v[n - 1]
        );
    }

    println!("=== 正常按键 step_event 单次成本（release，真实词库 + 真实 LM 路径）===");
    report("Char 键", char_ms);
    report("Confirm 键", confirm_ms);
    println!("\n投机收益上限 = server 端省掉的那次 step（上表数值）；IPC 往返照旧。");
}
