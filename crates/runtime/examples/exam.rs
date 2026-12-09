//! 输入法考试工具（基于 `runtime::RuntimeHost` + `core::step`，S1-6）。
//!
//! 用法：
//!   `cargo run --release -p runtime --example exam`
//!   `cargo run --release -p runtime --example exam -- --cases tools/eval/exam-cases.tsv`
//!   `cargo run --release -p runtime --example exam -- --dict <词库绝对路径> --top 9`
//!   `cargo run --release -p runtime --example exam -- --dump zei ji nihao`
//!   `cargo run --release -p runtime --example exam -- --dump-cases --top 9`
//!   `cargo run --release -p runtime --example exam -- --explain nihao searc`
//!   `cargo run --release -p runtime --example exam -- --no-completion`
//!   `cargo run --release -p runtime --example exam -- --user-db <user_dict.db> --dump ces shi`

use std::path::{Path, PathBuf};

use runtime::RuntimeHost;
use runtime::host::FUZZY_ALL_FLAGS;
use runtime::protocol::ModeBits;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmp {
    Eq,
    Ge,
    Le,
    Gt,
    Lt,
}

impl Cmp {
    fn test(self, actual: usize, bound: usize) -> bool {
        match self {
            Cmp::Eq => actual == bound,
            Cmp::Ge => actual >= bound,
            Cmp::Le => actual <= bound,
            Cmp::Gt => actual > bound,
            Cmp::Lt => actual < bound,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Cmp::Eq => "=",
            Cmp::Ge => ">=",
            Cmp::Le => "<=",
            Cmp::Gt => ">",
            Cmp::Lt => "<",
        }
    }
}

#[derive(Clone, Debug)]
enum Assertion {
    Word(String),
    NotWords(Vec<String>),
    Order(Vec<String>),
    AllSrc(String),
    HasSrc(String),
    NoSrc(Vec<String>),
    Multi(Cmp, usize),
    Count(Cmp, usize),
    PageStable(usize),
}

struct Case {
    section: String,
    input: String,
    raw: String,
    assertion: Assertion,
    max_rank: usize,
    note: String,
    completion: bool,
    traditional: bool,
}

struct Outcome {
    section: String,
    input: String,
    raw: String,
    max_rank: usize,
    note: String,
    ok: bool,
    total: usize,
    top: Vec<(String, String)>,
    reason: String,
}

fn find_dict() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("TAISHEN_DICT") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    for cand in [
        "resources/system_dict.db",
        "../resources/system_dict.db",
        "../../resources/system_dict.db",
    ] {
        let pb = PathBuf::from(cand);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn default_cases_path() -> PathBuf {
    for cand in [
        "tools/eval/exam-cases.tsv",
        "../tools/eval/exam-cases.tsv",
        "../../tools/eval/exam-cases.tsv",
    ] {
        let pb = PathBuf::from(cand);
        if pb.is_file() {
            return pb;
        }
    }
    PathBuf::from("tools/eval/exam-cases.tsv")
}

fn split_list(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw.split(',') {
        let w = item.trim();
        if !w.is_empty() && !out.iter().any(|x| x == w) {
            out.push(w.to_string());
        }
    }
    out
}

fn parse_cmp_num(raw: &str) -> Result<(Cmp, usize), String> {
    let s = raw.trim();
    let (cmp, rest) = if let Some(v) = s.strip_prefix(">=") {
        (Cmp::Ge, v)
    } else if let Some(v) = s.strip_prefix("<=") {
        (Cmp::Le, v)
    } else if let Some(v) = s.strip_prefix('=') {
        (Cmp::Eq, v)
    } else if let Some(v) = s.strip_prefix('>') {
        (Cmp::Gt, v)
    } else if let Some(v) = s.strip_prefix('<') {
        (Cmp::Lt, v)
    } else {
        (Cmp::Eq, s)
    };
    let n = rest
        .trim()
        .parse::<usize>()
        .map_err(|_| format!("数值不合法: {s}"))?;
    Ok((cmp, n))
}

fn parse_assertion(raw: &str) -> Result<Assertion, String> {
    if let Some(rest) = raw.strip_prefix('!') {
        let words = split_list(rest);
        if words.is_empty() {
            return Err(format!("反向断言缺少词: {raw}"));
        }
        return Ok(Assertion::NotWords(words));
    }
    if let Some(rest) = raw.strip_prefix('>') {
        let mut words: Vec<String> = Vec::new();
        if !rest.trim().is_empty() {
            for w in rest.split('>') {
                let w = w.trim();
                if !w.is_empty() && !words.iter().any(|x| x == w) {
                    words.push(w.to_string());
                }
            }
        }
        if words.len() < 2 {
            return Err(format!("顺序断言至少两个词: {raw}"));
        }
        return Ok(Assertion::Order(words));
    }
    if let Some(rest) = raw.strip_prefix('@') {
        const KEYS: [&str; 6] = ["has_src", "no_src", "src", "multi", "count", "page_stable"];
        let (key, val) = KEYS
            .iter()
            .find_map(|k| {
                rest.strip_prefix(k)
                    .map(|v| (*k, v.trim_start_matches('=').trim()))
            })
            .ok_or_else(|| format!("未知断言键: {raw}"))?;
        return match key {
            "src" => {
                if val.is_empty() {
                    Err(format!("@src 缺少来源名: {raw}"))
                } else {
                    Ok(Assertion::AllSrc(val.to_string()))
                }
            }
            "has_src" => {
                if val.is_empty() {
                    Err(format!("@has_src 缺少来源名: {raw}"))
                } else {
                    Ok(Assertion::HasSrc(val.to_string()))
                }
            }
            "no_src" => {
                let names = split_list(val);
                if names.is_empty() {
                    Err(format!("@no_src 缺少来源名: {raw}"))
                } else {
                    Ok(Assertion::NoSrc(names))
                }
            }
            "multi" => parse_cmp_num(val).map(|(c, n)| Assertion::Multi(c, n)),
            "count" => parse_cmp_num(val).map(|(c, n)| Assertion::Count(c, n)),
            "page_stable" => val
                .trim()
                .parse::<usize>()
                .map(|n| Assertion::PageStable(n.max(1)))
                .map_err(|_| format!("@page_stable 需要正整数: {raw}")),
            other => Err(format!("未知断言键 @{other}: {raw}")),
        };
    }
    Ok(Assertion::Word(raw.to_string()))
}

fn load_cases(path: &Path) -> Result<Vec<Case>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读不到用例文件 {}: {e}", path.display()))?;
    let mut out = Vec::new();
    let mut section = String::from("未分组");
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].to_string();
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 2 {
            return Err(format!(
                "第 {} 行格式不对（需要 拼音<TAB>断言）: {line}",
                lineno + 1
            ));
        }
        let expect = cols[1].trim();
        if expect.is_empty() {
            return Err(format!("第 {} 行断言为空", lineno + 1));
        }
        let max_rank = cols
            .get(2)
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        let note = cols
            .get(3)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let assertion =
            parse_assertion(expect).map_err(|e| format!("第 {} 行解析失败: {e}", lineno + 1))?;
        out.push(Case {
            section: section.clone(),
            input: cols[0].trim().to_string(),
            raw: expect.to_string(),
            assertion,
            max_rank,
            completion: !note.replace(' ', "").contains("completion=off"),
            traditional: note.replace(' ', "").contains("traditional=on"),
            note,
        });
    }
    Ok(out)
}

fn is_han(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

fn han_count(s: &str) -> usize {
    s.chars().filter(|c| is_han(*c)).count()
}

fn judge(
    assertion: &Assertion,
    top: &[(String, String)],
    max_rank: usize,
    total: usize,
) -> (bool, String) {
    let window_len = max_rank.min(top.len());
    let window = &top[..window_len];
    match assertion {
        Assertion::Word(w) => match top.iter().position(|(text, _)| text == w) {
            Some(p) => {
                let rank = p + 1;
                (
                    rank <= max_rank,
                    if rank <= max_rank {
                        format!("#{rank}")
                    } else {
                        format!("排在 #{rank}，超出 #{max_rank}")
                    },
                )
            }
            None => (false, format!("未进前 {} 候选", top.len())),
        },
        Assertion::NotWords(words) => {
            let hits: Vec<String> = window
                .iter()
                .enumerate()
                .filter(|(_, (text, _))| words.iter().any(|w| w == text))
                .map(|(i, (text, _))| format!("#{} {text}", i + 1))
                .collect();
            (
                hits.is_empty(),
                if hits.is_empty() {
                    format!("前 {window_len} 无排除词")
                } else {
                    format!("出现排除词 {}", hits.join(", "))
                },
            )
        }
        Assertion::Order(words) => {
            let mut positions: Vec<Option<usize>> = Vec::new();
            for w in words {
                positions.push(top.iter().position(|(text, _)| text == w));
            }
            let missing: Vec<&str> = words
                .iter()
                .zip(positions.iter())
                .filter(|(_, p)| p.is_none())
                .map(|(w, _)| w.as_str())
                .collect();
            if !missing.is_empty() {
                return (false, format!("未进候选: {}", missing.join(", ")));
            }
            let ranks: Vec<usize> = positions.iter().map(|p| p.unwrap() + 1).collect();
            let over: Vec<String> = words
                .iter()
                .zip(ranks.iter())
                .filter(|(_, r)| **r > max_rank)
                .map(|(w, r)| format!("{w}=#{r}"))
                .collect();
            if !over.is_empty() {
                return (false, format!("超出 #{max_rank}: {}", over.join(", ")));
            }
            let ordered = ranks.windows(2).all(|pair| pair[0] < pair[1]);
            let desc: Vec<String> = words
                .iter()
                .zip(ranks.iter())
                .map(|(w, r)| format!("{w}=#{r}"))
                .collect();
            (
                ordered,
                if ordered {
                    desc.join(" < ")
                } else {
                    format!("顺序不符: {}", desc.join(", "))
                },
            )
        }
        Assertion::AllSrc(src) => {
            if window.is_empty() {
                return (false, "前 N 无候选".to_string());
            }
            let bad: Vec<String> = window
                .iter()
                .enumerate()
                .filter(|(_, (_, s))| s != src)
                .map(|(i, (text, s))| format!("#{} {text}({s})", i + 1))
                .collect();
            (
                bad.is_empty(),
                if bad.is_empty() {
                    format!("前 {window_len} 全是 {src}")
                } else {
                    format!("非 {src} 来源: {}", bad.join(", "))
                },
            )
        }
        Assertion::HasSrc(src) => {
            let hit = window.iter().position(|(_, s)| s == src);
            (
                hit.is_some(),
                match hit {
                    Some(i) => format!("#{} 为 {src}", i + 1),
                    None => format!("前 {window_len} 无 {src} 来源"),
                },
            )
        }
        Assertion::NoSrc(names) => {
            let hits: Vec<String> = window
                .iter()
                .enumerate()
                .filter(|(_, (_, s))| names.iter().any(|n| n == s))
                .map(|(i, (text, s))| format!("#{} {text}({s})", i + 1))
                .collect();
            (
                hits.is_empty(),
                if hits.is_empty() {
                    format!("前 {window_len} 无 {}", names.join("/"))
                } else {
                    format!("命中禁用来源: {}", hits.join(", "))
                },
            )
        }
        Assertion::Multi(cmp, bound) => {
            let n = window
                .iter()
                .filter(|(text, _)| han_count(text) >= 2)
                .count();
            (
                cmp.test(n, *bound),
                format!("多字词 {n} 个（要求 {} {}）", cmp.label(), bound),
            )
        }
        Assertion::Count(cmp, bound) => (
            cmp.test(total, *bound),
            format!("候选总数 {total}（要求 {} {}）", cmp.label(), bound),
        ),
        Assertion::PageStable(n) => (true, format!("窗宽 @{n} 待复核")),
    }
}

fn eval_input(
    host: &RuntimeHost,
    input: &str,
    top_n: usize,
    completion: bool,
    traditional: bool,
) -> (usize, Vec<runtime::CandidateDiag>) {
    let sid = host.create_session();
    let page_sz = top_n.clamp(1, 9) as u8;
    host.apply_session_config(sid, |state, opts, _| {
        opts.fuzzy_flags = FUZZY_ALL_FLAGS;
        opts.page_size = page_sz;
        opts.completion_enabled = completion;
        state.mode.set(ModeBits::TRADITIONAL, traditional);
    });
    // 预热：排除首查建页开销（与真实输入路径一致）
    host.process_key(sid, 'a');
    host.reset(sid);
    for ch in input.chars() {
        host.process_key(sid, ch);
    }
    let snap = host.session_snapshot(sid);
    let all = host.session_all_candidates(sid);
    host.destroy_session(sid);
    // `candidate_count` 与旧版对齐：当前页内候选数（受 top_n 上限截断）
    let page_count = snap.page_candidates.len().min(top_n);
    let total = if top_n <= 9 {
        page_count
    } else {
        all.len().min(top_n)
    };
    (total, all)
}

fn run_case(
    host: &RuntimeHost,
    case: &Case,
    top_n: usize,
    completion_default: bool,
    traditional_default: bool,
) -> Outcome {
    let eff_comp = completion_default && case.completion;
    let eff_trad = traditional_default || case.traditional;
    let (total, all) = eval_input(host, &case.input, top_n, eff_comp, eff_trad);
    let top: Vec<(String, String)> = all
        .iter()
        .take(top_n)
        .map(|d| (d.text.clone(), d.source_name.to_string()))
        .collect();
    let (mut ok, mut reason) = judge(&case.assertion, &top, case.max_rank, total);
    if let Assertion::PageStable(n) = &case.assertion {
        let n = *n;
        let (_, narrow_all) = eval_input(host, &case.input, n, eff_comp, eff_trad);
        let prefix: Vec<String> = narrow_all.iter().take(n).map(|d| d.text.clone()).collect();
        let head: Vec<String> = top.iter().take(n).map(|(t, _)| t.clone()).collect();
        ok = !prefix.is_empty() && prefix == head;
        reason = if ok {
            format!("窗宽 {} 与 {} 前 {} 候选一致", top_n, n, prefix.len())
        } else {
            format!(
                "窗宽不一致：宽 {} / 窄 {}",
                head.join(" "),
                prefix.join(" ")
            )
        };
    }
    Outcome {
        section: case.section.clone(),
        input: case.input.clone(),
        raw: case.raw.clone(),
        max_rank: case.max_rank,
        note: case.note.clone(),
        ok,
        total,
        top,
        reason,
    }
}

fn level_of(section: &str) -> String {
    match section.split_once('-') {
        Some((head, _)) if !head.trim().is_empty() => head.trim().to_string(),
        _ => section.to_string(),
    }
}

fn is_known_defect(section: &str) -> bool {
    section.contains("已知缺陷")
}

fn format_reasons(bits: u32) -> String {
    const TABLE: &[(u32, &str)] = &[
        (1 << 0, "pin"),
        (1 << 1, "user_phrase"),
        (1 << 2, "eng_top"),
        (1 << 3, "exact_py"),
        (1 << 4, "user"),
        (1 << 5, "common"),
        (1 << 6, "high_freq"),
        (1 << 7, "credible"),
        (1 << 8, "corr_promoted"),
        (1 << 9, "context"),
        (1 << 10, "ambig"),
        (1 << 11, "completion"),
        (1 << 12, "domain"),
        (1 << 13, "demoted"),
        (1 << 14, "fuzzy"),
        (1 << 15, "polyphone"),
    ];
    let tags: Vec<&'static str> = TABLE
        .iter()
        .filter(|(bit, _)| bits & *bit != 0)
        .map(|(_, name)| *name)
        .collect();
    tags.join(",")
}

fn dump_inputs(
    host: &RuntimeHost,
    inputs: &[String],
    top_n: usize,
    completion: bool,
    traditional: bool,
) {
    println!(
        "# dump（补全{}，繁体{}，每输入取前 {} 个候选）",
        if completion { "开" } else { "关" },
        if traditional { "开" } else { "关" },
        top_n
    );
    for input in inputs {
        let (total, all) = eval_input(host, input, top_n, completion, traditional);
        let row: Vec<String> = all
            .iter()
            .take(top_n)
            .enumerate()
            .map(|(i, d)| format!("#{} {}({})", i + 1, d.text, d.source_name))
            .collect();
        println!("{input}\tcount={total}\t{}", row.join("  "));
    }
}

fn dump_cases(
    host: &RuntimeHost,
    cases: &[Case],
    top_n: usize,
    completion_default: bool,
    traditional_default: bool,
) {
    let escape = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('\t', "\\t")
            .replace('\r', "\\r")
            .replace('\n', "\\n")
    };
    for (idx, case) in cases.iter().enumerate() {
        let outcome = run_case(host, case, top_n, completion_default, traditional_default);
        let eff_comp = usize::from(completion_default && case.completion);
        let eff_trad = usize::from(traditional_default || case.traditional);
        let cands: Vec<String> = outcome
            .top
            .iter()
            .map(|(text, src)| format!("{}({})", escape(text), escape(src)))
            .collect();
        println!(
            "CASE\t{:03}\tc={},t={}\t{}\tcount={}\t{}",
            idx + 1,
            eff_comp,
            eff_trad,
            escape(&case.input),
            outcome.total,
            cands.join(" | ")
        );
    }
}

fn explain_inputs(
    host: &RuntimeHost,
    inputs: &[String],
    top_n: usize,
    completion: bool,
    traditional: bool,
) {
    println!(
        "# explain（补全{}，繁体{}，ranking_v2=on，每输入取前 {} 个候选）",
        if completion { "开" } else { "关" },
        if traditional { "开" } else { "关" },
        top_n
    );
    println!("# columns: rank\ttext\tsource\ttier\tmatch_level\treasons\tform\tconsumed\tscore");
    for input in inputs {
        let (_, all) = eval_input(host, input, top_n, completion, traditional);
        println!("# input: {input}");
        for (i, d) in all.iter().take(top_n).enumerate() {
            let reasons = format_reasons(d.reasons);
            let reasons_col = if reasons.is_empty() { "-" } else { &reasons };
            let ml = d
                .match_level
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string());
            let score = d
                .score
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string());
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                i + 1,
                d.text,
                d.source_name,
                d.tier,
                ml,
                reasons_col,
                d.form,
                d.consumed_syllables,
                score
            );
        }
    }
}

fn main() {
    let mut cases_path = default_cases_path();
    let mut top_n = 9usize;
    let mut dict_override: Option<PathBuf> = None;
    let mut completion = true;
    let mut traditional = false;
    let mut dump: Vec<String> = Vec::new();
    let mut dump_cases_mode = false;
    let mut explain: Vec<String> = Vec::new();
    let mut user_db: Option<PathBuf> = None;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cases" | "-c" => {
                if let Some(v) = args.get(i + 1) {
                    cases_path = PathBuf::from(v);
                    i += 1;
                }
            }
            "--dict" | "-d" => {
                if let Some(v) = args.get(i + 1) {
                    dict_override = Some(PathBuf::from(v));
                    i += 1;
                }
            }
            "--top" | "-t" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    top_n = v.max(1);
                    i += 1;
                }
            }
            "--no-completion" => completion = false,
            "--traditional" => traditional = true,
            "--v2" => {}
            "--user-db" => {
                if let Some(v) = args.get(i + 1) {
                    user_db = Some(PathBuf::from(v));
                    i += 1;
                }
            }
            "--dump-cases" => dump_cases_mode = true,
            "--dump" => {
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    dump.push(args[i].clone());
                    i += 1;
                }
                continue;
            }
            "--explain" => {
                i += 1;
                let start = explain.len();
                while i < args.len() && !args[i].starts_with("--") {
                    explain.push(args[i].clone());
                    i += 1;
                }
                if explain.len() == start {
                    eprintln!("--explain 缺少拼音输入（例：--explain nihao）");
                    std::process::exit(2);
                }
                continue;
            }
            "--help" | "-h" => {
                println!(
                    "用法: exam [--cases <tsv>] [--dict <db>] [--user-db <user_dict.db>] [--top <n>] [--no-completion] [--traditional] [--dump 输入...] [--dump-cases] [--explain 拼音...]"
                );
                return;
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let dict = match dict_override.or_else(find_dict) {
        Some(p) => p,
        None => {
            eprintln!("找不到词库：用 --dict 指定，或设 TAISHEN_DICT");
            std::process::exit(2);
        }
    };

    let host = RuntimeHost::new_without_event_log();
    host.store().init_blocking(Some(dict.as_path()));
    if !host.store().is_ready() {
        eprintln!("词库未就绪: {}", dict.display());
        std::process::exit(2);
    }

    if let Some(ref udb) = user_db {
        if !udb.is_file() {
            eprintln!("用户词库文件不存在: {}", udb.display());
            std::process::exit(2);
        }
        host.store().set_user_dict_path(Some(udb.as_path()));
    }

    if !explain.is_empty() {
        explain_inputs(&host, &explain, top_n, completion, traditional);
        return;
    }

    if !dump.is_empty() {
        dump_inputs(&host, &dump, top_n, completion, traditional);
        return;
    }

    let cases = match load_cases(&cases_path) {
        Ok(c) if !c.is_empty() => c,
        Ok(_) => {
            eprintln!("用例文件为空: {}", cases_path.display());
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    if dump_cases_mode {
        dump_cases(&host, &cases, top_n, completion, traditional);
        return;
    }

    println!("词库: {}", dict.display());
    if let Some(ref udb) = user_db {
        println!("用户词库: {}", udb.display());
    }
    println!(
        "用例: {}（{} 条，取前 {} 个候选，补全{}）",
        cases_path.display(),
        cases.len(),
        top_n,
        if completion { "开" } else { "关" }
    );
    if let Some(first) = cases.first() {
        println!("首条分组: {}", first.section);
    }
    println!();

    let outcomes: Vec<Outcome> = cases
        .iter()
        .map(|case| run_case(&host, case, top_n, completion, traditional))
        .collect();

    let mut levels: Vec<String> = Vec::new();
    for o in &outcomes {
        let lv = level_of(&o.section);
        if !levels.contains(&lv) {
            levels.push(lv);
        }
    }

    let mut real_failed: Vec<&Outcome> = Vec::new();
    let mut defect_failed: Vec<&Outcome> = Vec::new();
    let mut real_total = 0usize;
    let mut real_pass = 0usize;
    let mut defect_total = 0usize;
    let mut defect_pass = 0usize;
    for o in &outcomes {
        if is_known_defect(&o.section) {
            defect_total += 1;
            if o.ok {
                defect_pass += 1;
            } else {
                defect_failed.push(o);
            }
        } else {
            real_total += 1;
            if o.ok {
                real_pass += 1;
            } else {
                real_failed.push(o);
            }
        }
    }

    println!("分级统计：");
    for lv in &levels {
        let group: Vec<&Outcome> = outcomes
            .iter()
            .filter(|o| &level_of(&o.section) == lv)
            .collect();
        let pass = group.iter().filter(|o| o.ok).count();
        let pct = pass as f64 * 100.0 / group.len() as f64;
        let has_defect = group.iter().any(|o| is_known_defect(&o.section));
        let tail = if has_defect {
            "（含已知缺陷）"
        } else {
            ""
        };
        println!(
            "{:<10} 通过 {:>4}/{:<4} {:>6.1}%{}",
            lv,
            pass,
            group.len(),
            pct,
            tail
        );
        if has_defect {
            let real: Vec<&Outcome> = group
                .iter()
                .copied()
                .filter(|o| !is_known_defect(&o.section))
                .collect();
            let rp = real.iter().filter(|o| o.ok).count();
            println!(
                "  └ 不含已知缺陷 {:>4}/{:<4} {:>6.1}%",
                rp,
                real.len(),
                if real.is_empty() {
                    0.0
                } else {
                    rp as f64 * 100.0 / real.len() as f64
                }
            );
        }
    }
    println!();
    println!(
        "总计 {}/{} 通过（{:.1}%）",
        real_pass,
        real_total,
        if real_total == 0 {
            0.0
        } else {
            real_pass as f64 * 100.0 / real_total as f64
        }
    );
    println!(
        "已知缺陷 {}/{} 通过（{:.1}%，FAIL 不计入总计与退出码）",
        defect_pass,
        defect_total,
        if defect_total == 0 {
            0.0
        } else {
            defect_pass as f64 * 100.0 / defect_total as f64
        }
    );

    let print_failures = |title: &str, list: &[&Outcome]| {
        if list.is_empty() {
            return;
        }
        println!();
        println!("{title}：");
        for o in list {
            let hint = if o.note.is_empty() {
                String::new()
            } else {
                format!(" [{}]", o.note)
            };
            let actual: Vec<String> = o
                .top
                .iter()
                .enumerate()
                .map(|(i, (text, src))| format!("#{} {}({})", i + 1, text, src))
                .collect();
            println!(
                "  [{}] {} {} → 范围 {}，{} {}",
                o.section, o.input, o.raw, o.max_rank, o.reason, hint
            );
            println!("        实际: {}", actual.join("  "));
        }
    };

    print_failures("失败明细（不计已知缺陷）", &real_failed);
    print_failures("已知缺陷 FAIL 明细", &defect_failed);

    if !real_failed.is_empty() {
        std::process::exit(1);
    }
}
