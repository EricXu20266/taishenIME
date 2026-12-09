use runtime::RuntimeHost;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Deserialize)]
struct ArticleFile {
    segments: Vec<ArticleSegment>,
}

#[derive(Deserialize)]
struct ArticleSegment {
    words: Vec<ArticleWord>,
}

#[derive(Deserialize)]
struct ArticleWord {
    text: String,
    pinyin: String,
}

#[derive(Serialize, Deserialize)]
struct CorpusReport {
    full_pinyin: ModeMetrics,
    typo_injected: ModeMetrics,
    article_words: ModeMetrics,
}

#[derive(Serialize, Deserialize)]
struct ModeMetrics {
    samples: usize,
    top1_exact_pct: f64,
    top1_char_acc_pct: f64,
    top1_char_acc_ci95: [f64; 2],
    kspc: f64,
    rank_distribution: BTreeMap<String, usize>,
}

fn edit_distance(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    let mut curr = vec![0usize; bc.len() + 1];
    for (i, &ca) in ac.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in bc.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        core::mem::swap(&mut prev, &mut curr);
    }
    prev[bc.len()]
}

fn adjacent_key(c: char) -> char {
    match c {
        'a' => 's',
        's' => 'd',
        'd' => 'f',
        'f' => 'g',
        'g' => 'h',
        'h' => 'j',
        'j' => 'k',
        'k' => 'l',
        'q' => 'w',
        'w' => 'e',
        'e' => 'r',
        'r' => 't',
        't' => 'y',
        'y' => 'u',
        'u' => 'i',
        'i' => 'o',
        'o' => 'p',
        'n' => 'm',
        'm' => 'n',
        'z' => 'x',
        'x' => 'c',
        'c' => 'v',
        'v' => 'b',
        'b' => 'n',
        other => other,
    }
}

fn inject_typo(pinyin: &str, seed: usize) -> String {
    let mut chars: Vec<char> = pinyin.chars().collect();
    if chars.len() >= 6 {
        let idx = 2 + (seed % (chars.len() - 3));
        chars[idx] = adjacent_key(chars[idx]);
    }
    chars.into_iter().collect()
}

/// 确定性 xorshift64 伪随机，用于可复现 bootstrap 95% 置信区间
struct XorShift64(u64);
impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn bootstrap_ci95(per_sample_ed_and_len: &[(usize, usize)]) -> [f64; 2] {
    if per_sample_ed_and_len.is_empty() {
        return [0.0, 0.0];
    }
    let n = per_sample_ed_and_len.len();
    let mut rng = XorShift64(0x2026_1205_CAFE_BABE);
    let mut draws = Vec::with_capacity(500);
    for _ in 0..500 {
        let mut ed_sum = 0usize;
        let mut len_sum = 0usize;
        for _ in 0..n {
            let idx = (rng.next() as usize) % n;
            let (ed, l) = per_sample_ed_and_len[idx];
            ed_sum += ed;
            len_sum += l;
        }
        let acc = if len_sum == 0 {
            0.0
        } else {
            (1.0 - (ed_sum as f64) / (len_sum as f64)).max(0.0) * 100.0
        };
        draws.push(acc);
    }
    draws.sort_by(|a, b| a.total_cmp(b));
    let lo = draws[(draws.len() as f64 * 0.025) as usize];
    let hi = draws[(draws.len() as f64 * 0.975).min((draws.len() - 1) as f64) as usize];
    [(lo * 100.0).round() / 100.0, (hi * 100.0).round() / 100.0]
}

fn eval_pairs(host: &RuntimeHost, sid: u64, pairs: &[(String, String)]) -> ModeMetrics {
    let mut exact = 0usize;
    let mut total_ed = 0usize;
    let mut total_chars = 0usize;
    let mut total_keys = 0usize;
    let mut rank_dist: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_sample: Vec<(usize, usize)> = Vec::with_capacity(pairs.len());

    for (pinyin, expected) in pairs {
        host.reset(sid);
        let mut key_count = 0usize;
        for ch in pinyin.chars() {
            if ch.is_ascii_alphabetic() {
                host.process_key(sid, ch.to_ascii_lowercase());
                key_count += 1;
            }
        }
        let cands: Vec<String> = host
            .session_all_candidates(sid)
            .into_iter()
            .take(20)
            .map(|c| c.text)
            .collect();
        let top1 = cands.first().map(|s| s.as_str()).unwrap_or("");
        let ref_len = expected.chars().count();
        let ed = edit_distance(top1, expected);
        total_ed += ed;
        total_chars += ref_len;
        per_sample.push((ed, ref_len));

        let pos = cands.iter().position(|c| c == expected);
        let bucket = match pos {
            Some(0) => {
                exact += 1;
                total_keys += key_count + 1; // +1 space
                "rank_1"
            }
            Some(1) => {
                total_keys += key_count + 1; // +1 digit
                "rank_2"
            }
            Some(2) => {
                total_keys += key_count + 1;
                "rank_3"
            }
            Some(3..=8) => {
                total_keys += key_count + 1;
                "rank_4_9"
            }
            Some(_) => {
                total_keys += key_count + 2; // page + digit
                "rank_10_plus"
            }
            None => {
                total_keys += key_count + 1;
                "miss"
            }
        };
        *rank_dist.entry(bucket.to_string()).or_insert(0) += 1;
    }

    let n = pairs.len().max(1);
    let top1_exact_pct = ((exact as f64) * 100.0 / (n as f64) * 100.0).round() / 100.0;
    let top1_char_acc_pct = if total_chars == 0 {
        0.0
    } else {
        ((1.0 - (total_ed as f64) / (total_chars as f64)).max(0.0) * 10000.0).round() / 100.0
    };
    let kspc = if total_chars == 0 {
        0.0
    } else {
        ((total_keys as f64) / (total_chars as f64) * 1000.0).round() / 1000.0
    };

    ModeMetrics {
        samples: pairs.len(),
        top1_exact_pct,
        top1_char_acc_pct,
        top1_char_acc_ci95: bootstrap_ci95(&per_sample),
        kspc,
        rank_distribution: rank_dist,
    }
}

fn check_against_baseline(cur: &CorpusReport, base: &CorpusReport) -> bool {
    let checks = [
        ("full_pinyin", &cur.full_pinyin, &base.full_pinyin),
        ("typo_injected", &cur.typo_injected, &base.typo_injected),
        ("article_words", &cur.article_words, &base.article_words),
    ];
    let mut ok = true;
    for (name, c, b) in checks {
        let floor = b.top1_char_acc_ci95[0];
        if c.top1_char_acc_pct + 1e-9 < floor {
            eprintln!(
                "[FAIL] corpus_invert {name}: top1_char_acc={:.2}% < baseline CI95 下界 {:.2}% (baseline={:.2}%)",
                c.top1_char_acc_pct, floor, b.top1_char_acc_pct
            );
            ok = false;
        } else {
            println!(
                "[PASS] corpus_invert {name}: top1_char_acc={:.2}% >= baseline CI95 下界 {:.2}% (KSPC={:.3}, baseline={:.3})",
                c.top1_char_acc_pct, floor, c.kspc, b.kspc
            );
        }
    }
    ok
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut out_path: Option<PathBuf> = None;
    let mut baseline_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--out" && i + 1 < args.len() {
            out_path = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else if args[i] == "--baseline" && i + 1 < args.len() {
            baseline_path = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    let host = RuntimeHost::new_without_event_log();
    let dict = root.join("resources/system_dict.db");
    host.store().init_blocking(Some(dict.as_path()));
    let bigram = root.join("resources/bigram.db");
    if bigram.exists() {
        let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
    }

    // 1. sentence-blind-500.tsv
    let blind_raw = fs::read_to_string(root.join("tools/eval/sentence-blind-500.tsv"))
        .expect("read sentence-blind-500.tsv");
    let mut blind_pairs = Vec::new();
    let mut typo_pairs = Vec::new();
    for (idx, line) in blind_raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            let py = cols[2].to_string();
            let exp = cols[3].to_string();
            typo_pairs.push((inject_typo(&py, idx), exp.clone()));
            blind_pairs.push((py, exp));
        }
    }

    // 2. article-real-2026-11-19.json
    let article_raw = fs::read_to_string(root.join("tools/eval/article-real-2026-11-19.json"))
        .expect("read article-real-2026-11-19.json");
    let article: ArticleFile = serde_json::from_str(&article_raw).expect("parse article json");
    let mut article_pairs = Vec::new();
    for seg in article.segments {
        for w in seg.words {
            if !w.pinyin.is_empty() && !w.text.is_empty() {
                article_pairs.push((w.pinyin, w.text));
            }
        }
    }

    let sid = host.create_session();
    let report = CorpusReport {
        full_pinyin: eval_pairs(&host, sid, &blind_pairs),
        typo_injected: eval_pairs(&host, sid, &typo_pairs),
        article_words: eval_pairs(&host, sid, &article_pairs),
    };
    host.destroy_session(sid);

    let json = serde_json::to_string_pretty(&report).unwrap() + "\n";
    if let Some(path) = out_path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create out dir");
        }
        fs::write(&path, &json).expect("write report");
        println!("[OK] corpus_invert report written to {}", path.display());
    } else {
        print!("{json}");
    }

    if let Some(base_path) = baseline_path {
        let base_raw = fs::read_to_string(&base_path)
            .unwrap_or_else(|e| panic!("read baseline {}: {e}", base_path.display()));
        let base: CorpusReport = serde_json::from_str(&base_raw)
            .unwrap_or_else(|e| panic!("parse baseline {}: {e}", base_path.display()));
        if !check_against_baseline(&report, &base) {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
