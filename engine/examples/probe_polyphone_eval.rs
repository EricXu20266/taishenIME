//! P2-1 多音字误读表评估：正例召回 + 正常输入首屏误纠率。
//!
//! 用法：
//!   cargo run --release --example probe_polyphone_eval -- [page_size] [pos_n] [neg_n]
//!
//! 正例取自 `resources/polyphone_misread.txt`（等距抽样），判定目标词落在第几页；
//! 负例取自 `system_dict` 高频词条的规范拼音，判定首屏是否出现 POLYPHONE 候选。

use std::path::Path;

use taishen_engine::{Engine, reason};

fn run_input(engine: &mut Engine, input: &str) -> Vec<(String, u32)> {
    engine.reset();
    for ch in input.chars() {
        engine.process_key(ch);
    }
    let n = engine.total_candidate_count();
    (0..n)
        .filter_map(|i| {
            let text = engine.candidate_global(i)?.to_string();
            let reasons = engine
                .candidate_meta_global(i)
                .map(|m| m.reasons)
                .unwrap_or(0);
            Some((text, reasons))
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let page_size: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(5);
    let pos_n: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
    let neg_n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1000);

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let dict = root.join("resources/system_dict.db");
    taishen_engine::dictionary::init(Some(dict.as_path()));
    for _ in 0..600 {
        if taishen_engine::dictionary::is_ready() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !taishen_engine::dictionary::is_ready() {
        eprintln!("词库未就绪，退出");
        std::process::exit(1);
    }

    if args.first().map(|s| s.as_str()) == Some("--lookup") {
        for k in args.iter().skip(1) {
            println!(
                "{k} -> {:?}",
                taishen_engine::dictionary::lookup_polyphone_misread(k, 4)
            );
        }
        return;
    }

    if args.first().map(|s| s.as_str()) == Some("--diag") {
        let key = args.get(1).map(|s| s.as_str()).unwrap_or("");
        println!(
            "{key}: complete_pinyin={} combo_plausible={}",
            taishen_engine::pinyin::is_complete_pinyin(key),
            taishen_engine::pinyin::is_combo_syllable_plausible(key)
        );
        let mut e = Engine::new();
        e.set_candidate_limit(page_size);
        println!(
            "correction={} polyphone={}",
            e.correction_enabled(),
            e.polyphone_correction_enabled()
        );
        let cands = run_input(&mut e, key);
        for (i, (t, r)) in cands.iter().enumerate() {
            if (r & reason::POLYPHONE) != 0 {
                println!("  poly  #{i}\t{t}\t{r:#x}");
            }
        }
        println!("  total={}", cands.len());
        return;
    }

    // ---- 正例：误读键 -> 目标词 ----
    let poly_path = root.join("resources/polyphone_misread.txt");
    let content = std::fs::read_to_string(&poly_path).expect("读取 polyphone_misread.txt 失败");
    let mut cases: Vec<(String, String)> = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 {
            continue;
        }
        let key: String = cols[1]
            .bytes()
            .filter(|b| b.is_ascii_alphabetic())
            .map(|b| b as char)
            .collect();
        if key.is_empty() {
            continue;
        }
        cases.push((cols[0].to_string(), key));
    }
    let step = (cases.len() / pos_n.max(1)).max(1);
    let positives: Vec<(String, String)> =
        cases.iter().step_by(step).take(pos_n).cloned().collect();

    let mut engine = Engine::new();
    engine.set_candidate_limit(page_size);

    let mut buckets = [0usize; 5]; // 1页 / 2页 / 3页+ / 缺失 / 无 poly 候选
    let mut pos_with_poly = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for (word, key) in &positives {
        let cands = run_input(&mut engine, key);
        let poly_pos = cands
            .iter()
            .position(|(_, r)| (r & reason::POLYPHONE) != 0 && r != &0);
        let target_pos = cands.iter().position(|(t, _)| t == word);
        if poly_pos.is_some() {
            pos_with_poly += 1;
        }
        match target_pos {
            Some(p) if p < page_size => buckets[0] += 1,
            Some(p) if p < page_size * 2 => buckets[1] += 1,
            Some(p) if p < page_size * 3 => buckets[2] += 1,
            Some(_) => buckets[3] += 1,
            None => buckets[4] += 1,
        }
        if failures.len() < 12 && target_pos.is_none_or(|p| p >= page_size * 2) {
            failures.push(format!(
                "{word} <= {key} (pos={:?}, poly={:?}, total={})",
                target_pos,
                poly_pos,
                cands.len()
            ));
        }
    }
    println!(
        "正例 {} 条 | 首屏 {} | 二屏 {} | 三屏 {} | 更后/缺失 {} | 含 poly 候选 {}",
        positives.len(),
        buckets[0],
        buckets[1],
        buckets[2],
        buckets[3] + buckets[4],
        pos_with_poly
    );
    for f in &failures {
        println!("  未进前两屏: {f}");
    }

    // ---- 负例：正常输入首屏误纠 ----
    let conn = rusqlite::Connection::open(&dict).expect("打开 system_dict.db 失败");
    let mut stmt = conn
        .prepare(
            "SELECT pinyin FROM system_dict \
             WHERE frequency >= 800 AND length(word) BETWEEN 2 AND 4 \
             ORDER BY id LIMIT 20000",
        )
        .expect("prepare 失败");
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .expect("query 失败")
        .filter_map(|r| r.ok())
        .map(|p| {
            p.bytes()
                .filter(|b| b.is_ascii_alphabetic())
                .map(|b| b as char)
                .collect::<String>()
        })
        .filter(|p| !p.is_empty())
        .collect();
    let neg_step = (rows.len() / neg_n.max(1)).max(1);
    let negatives: Vec<&String> = rows.iter().step_by(neg_step).take(neg_n).collect();

    let mut neg_bad = 0usize;
    let mut neg_first_page_poly = 0usize;
    let mut skipped = 0usize;
    for key in &negatives {
        let cands = run_input(&mut engine, key);
        if cands.is_empty() {
            skipped += 1;
            continue;
        }
        let has_poly_top = cands
            .iter()
            .take(page_size)
            .any(|(_, r)| (r & reason::POLYPHONE) != 0);
        if has_poly_top {
            neg_bad += 1;
        }
        if cands
            .iter()
            .take(page_size)
            .any(|(_, r)| (r & reason::POLYPHONE) != 0)
        {
            neg_first_page_poly += 1;
        }
    }
    let denom = negatives.len().saturating_sub(skipped).max(1);
    println!(
        "负例 {} 条（跳过 {}）| 首屏出现 poly 候选 {} 条 = {:.2}%",
        negatives.len(),
        skipped,
        neg_first_page_poly,
        (neg_first_page_poly as f64) * 100.0 / denom as f64
    );
    if neg_bad != neg_first_page_poly {
        println!("[warn] 计数不一致 {} vs {}", neg_bad, neg_first_page_poly);
    }
}
