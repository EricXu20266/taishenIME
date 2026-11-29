//! 引擎质量语料评测器（P0 测量基建）。
//!
//! 用途：给引擎改动提供"能测出细微退化"的指标。现有 `exam` 已 290/290 全绿，
//! 只能测崩溃式退化；本工具补正例变体与负例集两类样本。
//!
//! 用法：
//!   cargo run --release --manifest-path engine/Cargo.toml --example corpus_eval
//!   corpus_eval.exe [--top 5] [--dump <dir>] [--dump-failures <dir>] [--only positive|negative] [--limit N]
//!
//! 数据源（全部运行时构建，不落静态样本文件，避免词库更新后数据漂移）：
//!   A. 整句正例：`engine/tests/sentence-blind-500.tsv`（pinyin → expected）
//!   B. 词级正例：`resources/common_dict.txt`（pinyin<TAB>word）→ 全拼/简拼/混拼变体
//!   C. 英文负例：`resources/english_words.txt`（code<TAB>display<TAB>rank，rank<=2000）前缀
//!   D. 代码标识符负例：内置列表（kubectl / reqwest / useState …）前缀
//!   E. 键盘滑行负例：内置列表，另用 `pinyin::is_keyboard_run` 过滤
//!
//! 指标：
//!   正例 —— Top-1 / Top-3 / Top-5 命中率、平均命中位次（越小越好）
//!   负例 —— Top-1 中文侵入率、Top-5 中文侵入率（越低越好）
//!
//! 口径说明：
//!   - "负例中文侵入" = 该输入下 Top-N 出现中文候选的比例。负例语义是"用户不想打中文"，
//!     故任何中文候选都算侵入，不区分候选是否在词库内（比"词库外"更客观、可复现）。
//!   - "平均击键数"需模拟退格与选词交互，不是纯引擎指标，暂以"平均命中位次"替代。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use taishen_engine::Engine;

/// 单条评测用例。
struct Case {
    id: String,
    group: String,
    input: String,
    expected: Option<String>,
}

/// 单组统计。
#[derive(Default, Clone, Copy)]
struct Stats {
    total: usize,
    top1: usize,
    top3: usize,
    top5: usize,
    oracle: usize,
    full_top1: usize,
    edit_dist_sum: usize,
    ref_chars_sum: usize,
    rank_sum: usize,
    rank_hits: usize,
    /// 负例：Top-1 / Top-N 出现中文的次数
    cn_top1: usize,
    cn_topn: usize,
    /// 负例：Top-1 是「合法高频词」（常用词表命中 / 系统词库词频 ≥ 阈值）
    cn_top1_hi: usize,
    /// 负例：Top-1 是「词库查不到的拼装词或专名」——真正的垃圾
    cn_top1_oov: usize,
    /// 负例：Top-N 出现过词库查不到的中文候选
    cn_topn_oov: usize,
    /// 正例中「单字用例」的条数与 Top-1 命中数。单字共享同一全拼键，
    /// Top-1 天然只能给最高频的一个，故单列展示，不并入主指标解读。
    single_total: usize,
    single_hit1: usize,
}

impl Stats {
    fn merge(&mut self, other: Stats) {
        self.total += other.total;
        self.top1 += other.top1;
        self.top3 += other.top3;
        self.top5 += other.top5;
        self.oracle += other.oracle;
        self.full_top1 += other.full_top1;
        self.edit_dist_sum += other.edit_dist_sum;
        self.ref_chars_sum += other.ref_chars_sum;
        self.rank_sum += other.rank_sum;
        self.rank_hits += other.rank_hits;
        self.cn_top1 += other.cn_top1;
        self.cn_topn += other.cn_topn;
        self.cn_top1_hi += other.cn_top1_hi;
        self.cn_top1_oov += other.cn_top1_oov;
        self.cn_topn_oov += other.cn_topn_oov;
        self.single_total += other.single_total;
        self.single_hit1 += other.single_hit1;
    }

    fn pct(n: usize, d: usize) -> f64 {
        if d == 0 {
            0.0
        } else {
            n as f64 * 100.0 / d as f64
        }
    }

    fn mean_rank(&self) -> f64 {
        if self.rank_hits == 0 {
            0.0
        } else {
            self.rank_sum as f64 / self.rank_hits as f64
        }
    }

    fn one_minus_cer(&self) -> f64 {
        if self.ref_chars_sum == 0 {
            0.0
        } else {
            (1.0 - self.edit_dist_sum as f64 / self.ref_chars_sum as f64) * 100.0
        }
    }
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

/// 候选是否含中文（CJK 统一表意文字）。
fn has_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF))
}

/// 中文候选分档：区分「合法高频词」与「真正的垃圾」。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum CnClass {
    #[default]
    None,
    /// 命中常用词表（common_dict）—— 必定是用户常用的合法词
    Common,
    /// 系统词库词频 ≥ `HIGH_FREQ_CUTOFF` —— 可信常用词
    High,
    /// 系统词库有，但词频偏低（生僻字 / 低频词）
    Low,
    /// 系统词库查不到（拼装词 / 专名）—— 真正的垃圾
    Oov,
}

/// 与 `Tuning.credible_exact_freq` 默认值一致：引擎认为「可信」的词频门槛。
const HIGH_FREQ_CUTOFF: u32 = 1600;

/// 加载「词 → 系统词库最高词频」。只读打开词库，不影响引擎初始化。
fn load_word_freqs(db: &Path) -> Result<std::collections::HashMap<String, u32>, String> {
    let t = Instant::now();
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("只读打开词库失败 {}: {e}", db.display()))?;
    let mut stmt = conn
        .prepare("SELECT word, MAX(frequency) FROM system_dict GROUP BY word")
        .map_err(|e| format!("准备词频查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))
        .map_err(|e| format!("词频查询失败: {e}"))?;
    let mut map = std::collections::HashMap::new();
    for row in rows.flatten() {
        map.insert(row.0, row.1);
    }
    eprintln!(
        "词频表就绪 {} 条 / {}ms",
        map.len(),
        t.elapsed().as_millis()
    );
    Ok(map)
}

/// 候选分档：常用词表优先，其次按系统词库词频。
fn classify_cn(word: &str, freqs: &std::collections::HashMap<String, u32>) -> CnClass {
    if taishen_engine::dictionary::is_common_word(word) {
        return CnClass::Common;
    }
    match freqs.get(word) {
        Some(&f) if f >= HIGH_FREQ_CUTOFF => CnClass::High,
        Some(_) => CnClass::Low,
        None => CnClass::Oov,
    }
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn resources_dir() -> PathBuf {
    manifest_dir()
        .parent()
        .expect("engine 上级目录")
        .join("resources")
}

/// 读 TSV，跳过空行与 `#` 注释。
fn read_rows(path: &Path) -> Result<Vec<Vec<String>>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("读取失败 {}: {e}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').map(str::to_string).collect())
        .collect())
}

/// A. 整句正例。
fn load_sentence_cases() -> Result<Vec<Case>, String> {
    let path = manifest_dir().join("tests/sentence-blind-500.tsv");
    let rows = read_rows(&path)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        if r.len() < 4 {
            continue;
        }
        out.push(Case {
            id: r[0].clone(),
            group: format!("sentence/{}", r[1]),
            input: r[2].clone(),
            expected: Some(r[3].clone()),
        });
    }
    Ok(out)
}

/// 把无分隔全拼拆成音节；拆不出唯一解时返回 None（只保留全拼变体会失真，故跳过）。
fn syllables_of(pinyin: &str) -> Option<Vec<String>> {
    use taishen_engine::pinyin;
    let variants = pinyin::syllable_split_variants(pinyin, 2);
    if variants.len() != 1 {
        return None;
    }
    Some(variants.into_iter().next().unwrap())
}

/// B. 词级正例：全拼 / 简拼 / 混拼（首音节全拼 + 其余声母）。
fn load_word_cases() -> Result<Vec<Case>, String> {
    let path = resources_dir().join("common_dict.txt");
    let rows = read_rows(&path)?;
    let mut out = Vec::new();
    let mut idx_by_group: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut next_id = |g: &'static str| -> String {
        let idx = idx_by_group.entry(g).or_insert(0);
        let id = format!("{g}:{}", *idx);
        *idx += 1;
        id
    };
    for r in rows {
        if r.len() < 2 {
            continue;
        }
        let (pinyin, word) = (&r[0], &r[1]);
        if pinyin.is_empty() || word.is_empty() || !has_cjk(word) {
            continue;
        }
        let Some(syls) = syllables_of(pinyin) else {
            continue;
        };
        if syls.is_empty() {
            continue;
        }
        // 全拼
        out.push(Case {
            id: next_id("word/full"),
            group: "word/full".to_string(),
            input: syls.concat(),
            expected: Some(word.clone()),
        });
        if syls.len() < 2 {
            continue;
        }
        // 简拼
        let initials: String = syls.iter().map(|s| s.chars().next().unwrap()).collect();
        out.push(Case {
            id: next_id("word/initial"),
            group: "word/initial".to_string(),
            input: initials,
            expected: Some(word.clone()),
        });
        // 混拼：首音节全拼 + 其余声母
        let mut mixed = syls[0].clone();
        for s in &syls[1..] {
            mixed.push(s.chars().next().unwrap());
        }
        out.push(Case {
            id: next_id("word/mixed"),
            group: "word/mixed".to_string(),
            input: mixed,
            expected: Some(word.clone()),
        });
    }
    Ok(out)
}

/// C. 英文负例：rank<=2000 且长度>=4 的词，取 4..len-1 的前缀。
fn load_english_negative(max_rank: u32) -> Result<Vec<Case>, String> {
    let path = resources_dir().join("english_words.txt");
    let rows = read_rows(&path)?;
    let mut out = Vec::new();
    let mut seq = 0usize;
    for r in rows {
        if r.len() < 3 {
            continue;
        }
        let code = &r[0];
        let Ok(rank) = r[2].parse::<u32>() else {
            continue;
        };
        if rank > max_rank || code.len() < 5 {
            continue;
        }
        for cut in 4..code.len() {
            out.push(Case {
                id: format!("neg/english_prefix:{seq}"),
                group: "neg/english_prefix".to_string(),
                input: code[..cut].to_string(),
                expected: None,
            });
            seq += 1;
        }
    }
    Ok(out)
}

/// D. 代码标识符负例：标识符与其前缀。
const CODE_IDENTS: &[&str] = &[
    "kubectl",
    "reqwest",
    "serde",
    "unwrap",
    "impl",
    "typeof",
    "usestate",
    "useeffect",
    "usememo",
    "webpack",
    "vite",
    "pnpm",
    "biome",
    "tsconfig",
    "package",
    "dockerfile",
    "kubernetes",
    "middleware",
    "controller",
    "repository",
    "serialize",
    "deserialize",
    "stringify",
    "parseint",
    "settimeout",
    "addEventListener",
    "queryselector",
    "innerhtml",
];

fn load_code_negative() -> Vec<Case> {
    let mut out = Vec::new();
    let mut seq = 0usize;
    for ident in CODE_IDENTS {
        for cut in 3..=ident.len() {
            out.push(Case {
                id: format!("neg/code_ident:{seq}"),
                group: "neg/code_ident".to_string(),
                input: ident[..cut].to_string(),
                expected: None,
            });
            seq += 1;
        }
    }
    out
}

/// E. 键盘滑行负例：内置序列 + 引擎自身判定补充。
const KEYBOARD_RUNS: &[&str] = &[
    "qwerty",
    "asdfgh",
    "zxcvbn",
    "qwertyuiop",
    "asdfghjkl",
    "zxcvbnm",
    "qazwsx",
    "wsxedc",
    "edcrfv",
    "rfvtgb",
    "tgbnhy",
    "yhnujm",
    "qweasdzxc",
    "poiuytrewq",
];

fn load_keyboard_negative() -> Vec<Case> {
    let mut out = Vec::new();
    let mut seq = 0usize;
    for run in KEYBOARD_RUNS {
        for cut in 3..=run.len() {
            let s = &run[..cut];
            if !taishen_engine::pinyin::is_keyboard_run(s) {
                continue;
            }
            out.push(Case {
                id: format!("neg/keyboard_run:{seq}"),
                group: "neg/keyboard_run".to_string(),
                input: s.to_string(),
                expected: None,
            });
            seq += 1;
        }
    }
    out
}

struct PosEval {
    global_rank: Option<usize>,
    full_rank: Option<usize>,
    top1_text: String,
    edit_dist: usize,
    ref_len: usize,
}

/// 跑单条正例：全量扫描 `candidate_global`，返回真实全局名次、吃满输入名次、Top-1 与编辑距离。
fn eval_positive(engine: &mut Engine, c: &Case) -> PosEval {
    let expected = c.expected.as_deref().unwrap_or("");
    engine.reset();
    for ch in c.input.chars() {
        engine.process_key(ch);
    }
    let total = engine.total_candidate_count();
    let mut global_rank: Option<usize> = None;
    let mut full_rank: Option<usize> = None;
    let mut full_pos = 0usize;
    for i in 0..total {
        let text = engine.candidate_global(i);
        let is_full = engine.candidate_consumes_full_input(i);
        if global_rank.is_none() && text == Some(expected) {
            global_rank = Some(i);
            if is_full {
                full_rank = Some(full_pos);
            }
        }
        if is_full {
            full_pos += 1;
        }
    }
    let top1_text = engine.candidate_global(0).unwrap_or("").to_string();
    let edit_dist = char_edit_distance(&top1_text, expected);
    let ref_len = expected.chars().count();
    PosEval {
        global_rank,
        full_rank,
        top1_text,
        edit_dist,
        ref_len,
    }
}

/// 单条负例的命中详情。
#[derive(Default, Clone, Copy)]
struct NegHit {
    cn_top1: bool,
    cn_topn: bool,
    /// Top-1 中文候选的分档（Top-1 非中文时为 `None`）
    top1_class: CnClass,
    /// Top-N 出现过词库查不到的中文候选
    oov_topn: bool,
}

/// 跑单条负例：返回侵入详情（含候选分档）。
fn eval_negative(
    engine: &mut Engine,
    c: &Case,
    top: usize,
    freqs: &std::collections::HashMap<String, u32>,
) -> NegHit {
    engine.reset();
    for ch in c.input.chars() {
        engine.process_key(ch);
    }
    let n = engine.candidate_count().min(top);
    let mut hit = NegHit::default();
    for i in 0..n {
        if let Some(cand) = engine.candidate(i)
            && has_cjk(&cand)
        {
            hit.cn_topn = true;
            let cls = classify_cn(&cand, freqs);
            if cls == CnClass::Oov {
                hit.oov_topn = true;
            }
            if i == 0 {
                hit.cn_top1 = true;
                hit.top1_class = cls;
            }
        }
    }
    hit
}

/// 格式化前 5 个候选：`文本[来源:T层级]`；空槽位为空串。
fn format_top_candidates(engine: &Engine) -> [String; 5] {
    std::array::from_fn(|i| match engine.candidate(i) {
        Some(text) => {
            let clean = text.replace(['\t', '\r', '\n'], " ");
            let src = engine.candidate_source_name(i).unwrap_or("?");
            match engine.candidate_explain(i).map(|m| m.tier) {
                Some(tier) => format!("{clean}[{src}:T{tier}]"),
                None => format!("{clean}[{src}:-]"),
            }
        }
        None => String::new(),
    })
}

fn format_failure_row(
    kind: &str,
    group: &str,
    input: &str,
    expected: &str,
    rank: &str,
    tops: &[String; 5],
) -> String {
    format!(
        "{kind}\t{group}\t{input}\t{expected}\t{rank}\t{}\t{}\t{}\t{}\t{}\n",
        tops[0], tops[1], tops[2], tops[3], tops[4]
    )
}

fn print_positive_row(label: &str, st: &Stats) {
    println!(
        "{label:<26} | {:>6} | {:>5.1}% | {:>5.1}% | {:>5.1}% | {:>6.1}% | {:>7.1}% | {:>6.1}% | {:>6.1}% | {:>6.2}",
        st.total,
        Stats::pct(st.top1, st.total),
        Stats::pct(st.top3, st.total),
        Stats::pct(st.top5, st.total),
        Stats::pct(st.oracle, st.total),
        Stats::pct(st.top1, st.oracle),
        Stats::pct(st.full_top1, st.total),
        st.one_minus_cer(),
        st.mean_rank()
    );
    if st.single_total > 0 {
        let multi = st.total - st.single_total;
        let multi_hit = st.top1 - st.single_hit1;
        println!(
            "  |- 单字  N={:<6} Top-1 {:>5.1}%   ※同音共享键，不反映能力",
            st.single_total,
            Stats::pct(st.single_hit1, st.single_total)
        );
        println!(
            "  |- 多字  N={:<6} Top-1 {:>5.1}%   <= 真实能力",
            multi,
            Stats::pct(multi_hit, multi)
        );
    }
}

fn print_negative_row(label: &str, st: &Stats) {
    println!(
        "{label:<26} | {:>6} | {:>6.1}% | {:>6.1}% | {:>6.1}% | {:>6.1}% | {:>7.1}%",
        st.total,
        Stats::pct(st.cn_top1, st.total),
        Stats::pct(st.cn_top1_hi, st.total),
        Stats::pct(st.cn_top1_oov, st.total),
        Stats::pct(st.cn_topn, st.total),
        Stats::pct(st.cn_topn_oov, st.total)
    );
}

fn main() {
    let mut top = 5usize;
    let mut dump_dir: Option<PathBuf> = None;
    let mut dump_failures_dir: Option<PathBuf> = None;
    let mut dump_ranks_path: Option<PathBuf> = None;
    let mut only: Option<String> = None;
    let mut limit: Option<usize> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--top" => {
                top = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--top 需要整数");
                    std::process::exit(2);
                });
            }
            "--dump" => {
                dump_dir = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--dump 需要目录");
                    std::process::exit(2);
                })));
            }
            "--dump-failures" => {
                dump_failures_dir = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--dump-failures 需要目录");
                    std::process::exit(2);
                })));
            }
            "--dump-ranks" => {
                dump_ranks_path = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                    eprintln!("--dump-ranks 需要路径");
                    std::process::exit(2);
                })));
            }
            "--only" => only = args.next(),
            "--limit" => {
                limit = args.next().and_then(|v| v.parse().ok());
            }
            other => {
                eprintln!("未知参数: {other}");
                std::process::exit(2);
            }
        }
    }

    let mut positives = Vec::new();
    let mut negatives = Vec::new();
    if only.as_deref() != Some("negative") {
        match load_sentence_cases() {
            Ok(v) => positives.extend(v),
            Err(e) => {
                eprintln!("整句正例加载失败: {e}");
                std::process::exit(2);
            }
        }
        match load_word_cases() {
            Ok(v) => positives.extend(v),
            Err(e) => {
                eprintln!("词级正例加载失败: {e}");
                std::process::exit(2);
            }
        }
    }
    if only.as_deref() != Some("positive") {
        match load_english_negative(2000) {
            Ok(v) => negatives.extend(v),
            Err(e) => {
                eprintln!("英文负例加载失败: {e}");
                std::process::exit(2);
            }
        }
        negatives.extend(load_code_negative());
        negatives.extend(load_keyboard_negative());
    }
    if let Some(n) = limit {
        /// 每个分组各取前 n 条（冒烟用，保证覆盖所有分组而非只测第一组）。
        fn cap_by_group(cases: Vec<Case>, n: usize) -> Vec<Case> {
            let mut seen: BTreeMap<String, usize> = BTreeMap::new();
            cases
                .into_iter()
                .filter(|c| {
                    let e = seen.entry(c.group.clone()).or_insert(0);
                    *e += 1;
                    *e <= n
                })
                .collect()
        }
        positives = cap_by_group(positives, n);
        negatives = cap_by_group(negatives, n);
    }

    let dict = resources_dir().join("system_dict.db");
    if !dict.exists() {
        eprintln!("词库不存在: {}", dict.display());
        std::process::exit(2);
    }
    let t_init = Instant::now();
    taishen_engine::dictionary::init_blocking(Some(dict.as_path()));
    // 探针支持：TAISHEN_BIGRAM 可指向副本 db，用于验证搭配表补充链路而不碰正式词库。
    let bigram = match std::env::var_os("TAISHEN_BIGRAM") {
        Some(p) => PathBuf::from(p),
        None => dict.with_file_name("bigram.db"),
    };
    eprintln!("搭配表: {}", bigram.display());
    if bigram.exists() {
        let pairs = taishen_engine::dictionary::set_bigram(&bigram, 1, usize::MAX);
        if std::env::var_os("TAISHEN_BIGRAM").is_some() {
            // 探针自检：确认「插入 db → 载入表 → 可查询」三段链路。
            eprintln!(
                "探针自检: 装载 {pairs} 对 | 今天→有雨 {:?} | 今天→由于 {:?} | 回家→休息 {:?} | 无关键→X {:?}",
                taishen_engine::dictionary::bigram_scores("今天", &["有雨"]),
                taishen_engine::dictionary::bigram_scores("今天", &["由于"]),
                taishen_engine::dictionary::bigram_scores("回家", &["休息"]),
                taishen_engine::dictionary::bigram_scores("绝不存在的词甲", &["绝不存在的词乙"]),
            );
        }
    }
    eprintln!(
        "词库就绪 {}ms | 正例 {} | 负例 {} | top={}",
        t_init.elapsed().as_millis(),
        positives.len(),
        negatives.len(),
        top
    );

    let word_freqs = if negatives.is_empty() {
        Default::default()
    } else {
        match load_word_freqs(dict.as_path()) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("词频表加载失败: {e}");
                std::process::exit(2);
            }
        }
    };

    let mut engine = Engine::new();
    let collect_failures = dump_failures_dir.is_some();
    let failure_header = "kind\tgroup\tinput\texpected\trank\ttop1\ttop2\ttop3\ttop4\ttop5\n";
    let mut failures_out = String::from(failure_header);
    let mut failures_top1_out = String::from(failure_header);
    let mut failures_count = 0usize;
    let mut failures_top1_count = 0usize;

    let mut ranks_writer = dump_ranks_path.as_ref().map(|p| {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).expect("创建 dump-ranks 父目录失败");
        }
        let f = File::create(p).expect("创建 dump-ranks 文件失败");
        let mut w = BufWriter::new(f);
        writeln!(
            w,
            "case_id\tgroup\tinput\texpected\trank\tfull_rank\ttop1\tedit_dist\tref_len"
        )
        .expect("写 dump-ranks 表头失败");
        w
    });

    let mut pos_by_group: BTreeMap<String, Stats> = BTreeMap::new();
    let mut pos_total = Stats::default();
    let t_pos = Instant::now();
    for c in &positives {
        let ev = eval_positive(&mut engine, c);
        let rank_within_top = ev.global_rank.filter(|&r| r < top);
        let mut one = Stats {
            total: 1,
            oracle: usize::from(ev.global_rank.is_some()),
            full_top1: usize::from(ev.full_rank == Some(0)),
            edit_dist_sum: ev.edit_dist,
            ref_chars_sum: ev.ref_len,
            ..Default::default()
        };
        if let Some(r) = ev.global_rank {
            one.top1 = usize::from(r == 0);
            one.top3 = usize::from(r < 3);
            one.top5 = usize::from(r < 5);
        }
        if let Some(r) = rank_within_top {
            one.rank_sum = r + 1;
            one.rank_hits = 1;
        }
        if c.expected
            .as_deref()
            .is_some_and(|e| e.chars().count() == 1)
        {
            one.single_total = 1;
            one.single_hit1 = usize::from(ev.global_rank == Some(0));
        }
        if let Some(w) = ranks_writer.as_mut() {
            let fmt_rank = |rk: Option<usize>| -> String {
                rk.map(|r| (r + 1).to_string())
                    .unwrap_or_else(|| "INF".to_string())
            };
            let clean_top1 = ev.top1_text.replace(['\t', '\r', '\n'], " ");
            let expected = c.expected.as_deref().unwrap_or("");
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                c.id,
                c.group,
                c.input,
                expected,
                fmt_rank(ev.global_rank),
                fmt_rank(ev.full_rank),
                clean_top1,
                ev.edit_dist,
                ev.ref_len,
            )
            .expect("写 dump-ranks 行失败");
        }
        if collect_failures {
            let global_rank = ev.global_rank.map(|i| i + 1);
            let miss_top = rank_within_top.is_none();
            let miss_top1 = global_rank != Some(1);
            if miss_top || miss_top1 {
                let rank_str = global_rank
                    .map(|r| r.to_string())
                    .unwrap_or_else(|| "None".to_string());
                let expected = c.expected.as_deref().unwrap_or("");
                let tops = format_top_candidates(&engine);
                let row = format_failure_row("pos", &c.group, &c.input, expected, &rank_str, &tops);
                if miss_top {
                    failures_out.push_str(&row);
                    failures_count += 1;
                }
                if miss_top1 {
                    failures_top1_out.push_str(&row);
                    failures_top1_count += 1;
                }
            }
        }
        pos_by_group.entry(c.group.clone()).or_default().merge(one);
        pos_total.merge(one);
    }
    if let Some(mut w) = ranks_writer {
        w.flush().expect("刷新 dump-ranks 失败");
    }
    let pos_ms = t_pos.elapsed().as_millis();

    let mut neg_by_group: BTreeMap<String, Stats> = BTreeMap::new();
    let mut neg_total = Stats::default();
    let t_neg = Instant::now();
    for c in &negatives {
        let hit = eval_negative(&mut engine, c, top, &word_freqs);
        let cn1 = hit.cn_top1;
        let cnn = hit.cn_topn;
        let one = Stats {
            total: 1,
            cn_top1: usize::from(hit.cn_top1),
            cn_topn: usize::from(hit.cn_topn),
            cn_top1_hi: usize::from(matches!(hit.top1_class, CnClass::Common | CnClass::High)),
            cn_top1_oov: usize::from(hit.top1_class == CnClass::Oov),
            cn_topn_oov: usize::from(hit.oov_topn),
            ..Default::default()
        };
        if collect_failures && cnn {
            let n = engine.candidate_count().min(top);
            let first_cn_rank = (0..n)
                .find(|&i| engine.candidate(i).is_some_and(has_cjk))
                .map(|i| i + 1)
                .expect("cnn 为 true 时必存在中文候选");
            let rank_str = first_cn_rank.to_string();
            let tops = format_top_candidates(&engine);
            let row = format_failure_row("neg", &c.group, &c.input, "", &rank_str, &tops);
            failures_out.push_str(&row);
            failures_count += 1;
            if cn1 {
                failures_top1_out.push_str(&row);
                failures_top1_count += 1;
            }
        }
        neg_by_group.entry(c.group.clone()).or_default().merge(one);
        neg_total.merge(one);
    }
    let neg_ms = t_neg.elapsed().as_millis();

    println!();
    println!("=== 正例（越接近 100% 越好，平均位次越小越好）===");
    println!(
        "{:<26} | {:>6} | {:>6} | {:>6} | {:>6} | {:>7} | {:>8} | {:>7} | {:>7} | {:>6}",
        "分组", "N", "Top-1", "Top-3", "Top-5", "Oracle", "InPoolT1", "FullT1", "1-CER", "均位次"
    );
    println!("{}", "-".repeat(118));
    for (g, st) in &pos_by_group {
        print_positive_row(g, st);
    }
    println!("{}", "-".repeat(118));
    print_positive_row("STOTAL", &pos_total);

    println!();
    println!(
        "=== 负例（越低越好；合法=常用词表或词频≥{HIGH_FREQ_CUTOFF}，OOV=词库查不到的拼装/专名）==="
    );
    println!(
        "{:<26} | {:>6} | {:>7} | {:>7} | {:>7} | {:>7} | {:>8}",
        "分组", "N", "T1侵", "T1合法", "T1-OOV", "T5侵", "T5-OOV"
    );
    println!("{}", "-".repeat(88));
    for (g, st) in &neg_by_group {
        print_negative_row(g, st);
    }
    println!("{}", "-".repeat(88));
    print_negative_row("STOTAL", &neg_total);
    println!();
    println!("耗时 正例 {pos_ms}ms / 负例 {neg_ms}ms | 退出码 0");

    if let Some(dir) = dump_dir {
        let _ = std::fs::create_dir_all(&dir);
        let mut out = String::from("kind\tgroup\tinput\texpected\n");
        for c in &positives {
            out.push_str(&format!(
                "pos\t{}\t{}\t{}\n",
                c.group,
                c.input,
                c.expected.as_deref().unwrap_or("")
            ));
        }
        for c in &negatives {
            out.push_str(&format!("neg\t{}\t{}\t\n", c.group, c.input));
        }
        let path = dir.join("corpus-dump.tsv");
        if let Err(e) = std::fs::write(&path, out) {
            eprintln!("dump 写入失败: {e}");
        } else {
            println!("已导出 {}", path.display());
        }
    }

    if let Some(dir) = dump_failures_dir {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("dump-failures 创建目录失败: {e}");
            std::process::exit(2);
        }
        for (filename, content, count) in [
            ("failures.tsv", &failures_out, failures_count),
            ("failures-top1.tsv", &failures_top1_out, failures_top1_count),
        ] {
            let path = dir.join(filename);
            if let Err(e) = std::fs::write(&path, content) {
                eprintln!("dump-failures 写入失败 {}: {e}", path.display());
            } else {
                println!("已导出 {} ({count} 条)", path.display());
            }
        }
    }
}
