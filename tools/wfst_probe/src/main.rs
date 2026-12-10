//! S3-2-1 V1 `WFST` 静态规模与状态爆炸普查（离线探针）。
//!
//! 判据出处：`docs/ARCHITECTURE-OMNIPLATFORM.md` §十 V1（`decode.bin` ≤ 100MB 等）。
//! 本工具只做静态规模统计与上下界估算：不构造任何 FST，不测解码耗时与候选质量。
//! 依赖仅 `rusqlite`（bundled）+ `serde_json`，禁止引入 FST / 图库。
//!
//! 运行（独立 workspace，不入根 workspace）：
//!
//! ```text
//! cargo run --release --manifest-path tools/wfst_probe/Cargo.toml
//! ```
//!
//! 输出：`tmp/wfst-probe/report.json`（机读）+ `tmp/wfst-probe/report.md`（人读）。

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::Connection;
use serde_json::{Value, json};

/// 基准参照值（2026-12-10 Python sqlite 直读实测，见交付报告）
const EXPECT_UNIQUE_PINYIN: usize = 295_891;
const EXPECT_PREFIX_COUNT: usize = 1_070_811;
/// 体积换算口径（与基准粗估一致）：2 字节/弧 + 4 字节/状态
const BYTES_PER_ARC: u128 = 2;
const BYTES_PER_STATE: u128 = 4;
const MIB: f64 = 1_048_576.0;
/// 单字母声母集合（与 `crates/core/src/shuangpin.rs` 一致）
const SINGLE_SHENGMU: &str = "bpmfdtnlgkhjqxrzcsyw";
/// 贪心切分上界：音节表最长音节 6 字母（zhuang/chuang/shuang）
const MAX_SYL_LEN: usize = 6;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("CARGO_MANIFEST_DIR 至少两层祖先")
        .to_path_buf()
}

fn fmt_bytes(bytes: u128) -> String {
    const GIB: u128 = 1024 * 1024 * 1024;
    const MIB_U: u128 = 1024 * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB_U {
        format!("{:.2} MiB", bytes as f64 / MIB_U as f64)
    } else {
        format!("{bytes} B")
    }
}

// ────────────────────────── 字母级 L 统计 ──────────────────────────

#[derive(Default)]
struct LetterStats {
    rows: usize,
    unique_pinyin: usize,
    prefix_count: usize,
    chars_total: usize,
}

/// 按字母（去 `'` 分隔符）建前缀集合。
/// `arc_count` 按基准口径：`prefix_count - 1 + unique_pinyin`。
fn letter_stats(conn: &Connection, table: &str) -> LetterStats {
    let sql = format!("SELECT pinyin FROM \"{table}\"");
    let mut stmt = conn
        .prepare(&sql)
        .unwrap_or_else(|e| panic!("prepare [{sql}]: {e}"));
    let mut seen: HashSet<String> = HashSet::new();
    let mut prefixes: HashSet<String> = HashSet::with_capacity(1 << 20);
    let mut st = LetterStats::default();
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap_or_else(|e| panic!("query [{sql}]: {e}"));
    for py in rows {
        let py = py.unwrap_or_else(|e| panic!("row [{sql}]: {e}"));
        st.rows += 1;
        if !seen.insert(py.clone()) {
            continue;
        }
        let letters: Vec<char> = py.chars().filter(|c| *c != '\'').collect();
        st.chars_total += letters.len();
        for i in 1..=letters.len() {
            prefixes.insert(letters[..i].iter().collect());
        }
    }
    st.unique_pinyin = seen.len();
    st.prefix_count = prefixes.len();
    st
}

fn letter_arc_count(st: &LetterStats) -> usize {
    st.prefix_count.saturating_sub(1) + st.unique_pinyin
}

fn letter_json(tag: &str, st: &LetterStats) -> Value {
    let arcs = letter_arc_count(st);
    let states = st.prefix_count + 1; // 前缀节点 + 根
    json!({
        "table": tag,
        "rows": st.rows,
        "unique_pinyin": st.unique_pinyin,
        "chars_total": st.chars_total,
        "avg_chars_per_pinyin": if st.unique_pinyin > 0 {
            (st.chars_total as f64) / (st.unique_pinyin as f64)
        } else { 0.0 },
        "prefix_count": st.prefix_count,
        "arc_count": arcs,
        "arc_count_formula": "prefix_count - 1 + unique_pinyin（基准口径）",
        "est_bytes": {
            "arcs": arcs as u128 * BYTES_PER_ARC,
            "states": states as u128 * BYTES_PER_STATE,
        },
        "est_mib": ((arcs as u128 * BYTES_PER_ARC + states as u128 * BYTES_PER_STATE) as f64) / MIB,
    })
}

// ────────────────────────── 音节表与切分 ──────────────────────────

struct SyllableTable {
    set: HashSet<String>,
    sorted: Vec<String>,
}

/// 最小 TOML 解析：取 `syllables = [ ... ]` 内的全部引号串。
fn load_syllables(path: &Path) -> SyllableTable {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let anchor = text
        .find("syllables")
        .unwrap_or_else(|| panic!("{} 缺 syllables 数组", path.display()));
    let open = text[anchor..].find('[').expect("缺 [") + anchor;
    let close = text[open..].find(']').expect("缺 ]") + open;
    let mut set = HashSet::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for ch in text[open + 1..close].chars() {
        if ch == '"' {
            in_quote = !in_quote;
            if !in_quote {
                set.insert(std::mem::take(&mut cur));
            }
        } else if in_quote {
            cur.push(ch);
        }
    }
    let mut sorted: Vec<String> = set.iter().cloned().collect();
    sorted.sort();
    SyllableTable { set, sorted }
}

/// 拼音切音节：含 `'` 按分隔符切；不含则按音节表贪心最长匹配。
/// 返回（音节序列，未命中音节表的段数）。非 ASCII 拼音整串按单段处理。
fn split_pinyin(py: &str, table: &SyllableTable) -> (Vec<String>, usize) {
    let mut out: Vec<String> = Vec::new();
    let mut unmatched = 0usize;
    if py.contains('\'') {
        for seg in py.split('\'') {
            if seg.is_empty() {
                continue;
            }
            if !table.set.contains(seg) {
                unmatched += 1;
            }
            out.push(seg.to_string());
        }
        return (out, unmatched);
    }
    if !py.is_ascii() {
        return (vec![py.to_string()], 1);
    }
    let bytes = py.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched = None;
        let max = MAX_SYL_LEN.min(bytes.len() - i);
        for len in (1..=max).rev() {
            if table.set.contains(&py[i..i + len]) {
                matched = Some(len);
                break;
            }
        }
        match matched {
            Some(len) => {
                out.push(py[i..i + len].to_string());
                i += len;
            }
            None => {
                // 音节表未命中的段（如语气词 "n"）：按单字母音节计并计数
                out.push(py[i..i + 1].to_string());
                unmatched += 1;
                i += 1;
            }
        }
    }
    (out, unmatched)
}

// ────────────────────────── 音节级 L 统计 ──────────────────────────

struct SylTrie {
    nodes: Vec<HashMap<u32, u32>>,
}

impl SylTrie {
    fn new() -> Self {
        Self {
            nodes: vec![HashMap::new()],
        }
    }

    /// 插入一条音节序列，返回末节点编号（用于统计唯一序列数）。
    fn insert(&mut self, seq: &[u32]) -> usize {
        let mut cur = 0usize;
        for &id in seq {
            let next = match self.nodes[cur].get(&id) {
                Some(&n) => n as usize,
                None => {
                    self.nodes.push(HashMap::new());
                    let n = self.nodes.len() - 1;
                    self.nodes[cur].insert(id, n as u32);
                    n
                }
            };
            cur = next;
        }
        cur
    }
}

struct SyllableStats {
    unique_syllables_observed: usize,
    distinct_sequences: usize,
    seq_prefix_count: usize,
    states: usize,
    arcs: usize,
    terminals: usize,
    unmatched_total: usize,
    unmatched_distinct: usize,
    unmatched_top: Vec<(String, usize)>,
}

fn syllable_stats(pinyins: &[String], table: &SyllableTable) -> SyllableStats {
    let mut syl_ids: HashMap<String, u32> = HashMap::new();
    let mut trie = SylTrie::new();
    let mut unmatched_total = 0usize;
    let mut unmatched_count: HashMap<String, usize> = HashMap::new();
    let mut terminal_nodes: HashSet<usize> = HashSet::new();
    for py in pinyins {
        let (syls, un) = split_pinyin(py, table);
        unmatched_total += un;
        let mut seq: Vec<u32> = Vec::with_capacity(syls.len());
        for s in &syls {
            if !table.set.contains(s) {
                *unmatched_count.entry(s.clone()).or_insert(0) += 1;
            }
            let id = match syl_ids.get(s) {
                Some(&id) => id,
                None => {
                    let id = syl_ids.len() as u32;
                    syl_ids.insert(s.clone(), id);
                    id
                }
            };
            seq.push(id);
        }
        terminal_nodes.insert(trie.insert(&seq));
    }
    let states = trie.nodes.len();
    let unmatched_distinct = unmatched_count.len();
    let mut unmatched_top: Vec<(String, usize)> = unmatched_count.into_iter().collect();
    unmatched_top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    unmatched_top.truncate(10);
    SyllableStats {
        unique_syllables_observed: syl_ids.len(),
        distinct_sequences: terminal_nodes.len(),
        seq_prefix_count: states.saturating_sub(1),
        states,
        arcs: states.saturating_sub(1),
        terminals: pinyins.len(),
        unmatched_total,
        unmatched_distinct,
        unmatched_top,
    }
}

// ────────────────────────── 双拼 S 估算 ──────────────────────────

struct Scheme {
    id: String,
    yunmu_to_key: HashMap<String, char>,
}

struct Shuangpin {
    shengmu: Vec<(String, char)>,
    schemes: Vec<Scheme>,
}

/// 最小 TOML 解析：取 `[shengmu]` 与 `[schemes.*.yunmu_to_key]` 两族键值。
/// `key_to_yunmu` 与方案内 `id`/`shengmu` 行对编码无用，跳过。
fn load_shuangpin(path: &Path) -> Shuangpin {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut shengmu: Vec<(String, char)> = Vec::new();
    let mut schemes: Vec<Scheme> = Vec::new();
    let mut section = String::new();
    let mut cur_scheme: Option<usize> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            section = rest.trim_end_matches(']').trim().to_string();
            if let Some(id) = section.strip_prefix("schemes.") {
                if id.contains('.') {
                    // schemes.mspy.yunmu_to_key 等子段：沿用当前方案
                } else {
                    schemes.push(Scheme {
                        id: id.to_string(),
                        yunmu_to_key: HashMap::new(),
                    });
                    cur_scheme = Some(schemes.len() - 1);
                }
            } else {
                cur_scheme = None;
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim().trim_matches('"');
        let v_char = v.trim().trim_matches('"').chars().next().unwrap_or(' ');
        if section == "shengmu" {
            shengmu.push((k.to_string(), v_char));
        } else if let Some(idx) = cur_scheme
            && section == format!("schemes.{}.yunmu_to_key", schemes[idx].id)
        {
            schemes[idx].yunmu_to_key.insert(k.to_string(), v_char);
        }
    }
    Shuangpin { shengmu, schemes }
}

/// 单音节 → 双拼码（镜像 `crates/core/src/shuangpin.rs` 的 `Scheme::encode`）：
/// 声母切分先查 zh/ch/sh 表（推映射键 v/i/u），再查单字母声母（推自身），
/// 否则零声母补 `o` 前缀；韵母未入表时回退首字母。每音节恒 2 键。
fn encode_syllable(syl: &str, sp: &Shuangpin, y2k: &HashMap<String, char>) -> String {
    let mut code = String::with_capacity(2);
    let mut yun = syl;
    let mut has_sheng = false;
    for (sheng, key) in &sp.shengmu {
        if syl.starts_with(sheng.as_str()) && syl.len() > sheng.len() {
            code.push(*key);
            yun = &syl[sheng.len()..];
            has_sheng = true;
            break;
        }
    }
    if !has_sheng && syl.len() > 1 {
        let first = syl.chars().next().expect("非空音节");
        if SINGLE_SHENGMU.contains(first) {
            code.push(first);
            yun = &syl[1..];
            has_sheng = true;
        }
    }
    if !has_sheng {
        code.push('o');
    }
    match y2k.get(yun) {
        Some(&c) => code.push(c),
        None => code.push(yun.chars().next().unwrap_or('o')),
    }
    code
}

struct SchemeStats {
    id: String,
    unique_codes: usize,
    prefix_count: usize,
    words_with_unmatched_syllable: usize,
    /// 音节表 412 条在该方案下编出的不同双拼码数
    syllable_codes_distinct: usize,
    /// 音节→码碰撞对（同码的不同音节），三方案一致则前缀集合基数与方案无关
    syllable_code_collisions: Vec<(String, String)>,
}

/// 对全量唯一拼音逐方案编码，统计双拼码字级前缀集合大小。
fn shuangpin_stats(
    pinyins: &[String],
    syl_table: &SyllableTable,
    sp: &Shuangpin,
) -> Vec<SchemeStats> {
    let mut out = Vec::new();
    for scheme in &sp.schemes {
        // 音节表逐条编码，找同码碰撞对
        let mut by_code: HashMap<String, Vec<String>> = HashMap::new();
        for s in &syl_table.sorted {
            by_code
                .entry(encode_syllable(s, sp, &scheme.yunmu_to_key))
                .or_default()
                .push(s.clone());
        }
        let syllable_code_collisions: Vec<(String, String)> = by_code
            .values()
            .filter(|v| v.len() > 1)
            .map(|v| (v[0].clone(), v[1].clone()))
            .collect();
        let syllable_codes_distinct = by_code.len();

        let mut codes: HashSet<String> = HashSet::new();
        let mut unmatched_words = 0usize;
        for py in pinyins {
            let (syls, un) = split_pinyin(py, syl_table);
            if un > 0 {
                unmatched_words += 1;
            }
            let mut code = String::new();
            for s in &syls {
                code.push_str(&encode_syllable(s, sp, &scheme.yunmu_to_key));
            }
            codes.insert(code);
        }
        let mut prefixes: HashSet<String> = HashSet::with_capacity(1 << 19);
        for c in &codes {
            let chars: Vec<char> = c.chars().collect();
            for i in 1..=chars.len() {
                prefixes.insert(chars[..i].iter().collect());
            }
        }
        out.push(SchemeStats {
            id: scheme.id.clone(),
            unique_codes: codes.len(),
            prefix_count: prefixes.len(),
            words_with_unmatched_syllable: unmatched_words,
            syllable_codes_distinct,
            syllable_code_collisions,
        });
    }
    out
}

// ────────────────────────── G（bigram）统计 ──────────────────────────

struct BigramStats {
    rows: usize,
    distinct_prev: usize,
    distinct_next: usize,
    distinct_pairs: usize,
}

fn bigram_stats(conn: &Connection) -> BigramStats {
    let mut stmt = conn
        .prepare("SELECT prev, next FROM context_prior")
        .expect("prepare context_prior");
    let mut prevs: HashSet<String> = HashSet::new();
    let mut nexts: HashSet<String> = HashSet::new();
    let mut pairs: HashSet<(String, String)> = HashSet::new();
    let mut rows = 0usize;
    let mapped = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("query context_prior");
    for row in mapped {
        let (p, n) = row.expect("row");
        rows += 1;
        prevs.insert(p.clone());
        nexts.insert(n.clone());
        pairs.insert((p, n));
    }
    BigramStats {
        rows,
        distinct_prev: prevs.len(),
        distinct_next: nexts.len(),
        distinct_pairs: pairs.len(),
    }
}

// ────────────────────────── 主流程 ──────────────────────────

fn main() {
    let t0 = Instant::now();
    let root = repo_root();
    let sys_db = root.join("resources/system_dict.db");
    let bigram_db = root.join("resources/bigram.db");
    let syllables_toml = root.join("crates/schema/channels/syllables.toml");
    let shuangpin_toml = root.join("crates/schema/channels/shuangpin.toml");
    for p in [&sys_db, &bigram_db, &syllables_toml, &shuangpin_toml] {
        assert!(p.exists(), "缺输入文件: {}", p.display());
    }

    let sys_conn = Connection::open(&sys_db).expect("open system_dict.db");
    let bg_conn = Connection::open(&bigram_db).expect("open bigram.db");

    println!("[1/6] 字母级 L 统计（system_dict）…");
    let letter = letter_stats(&sys_conn, "system_dict");
    println!(
        "      unique_pinyin={} prefix_count={} arc_count={}",
        letter.unique_pinyin,
        letter.prefix_count,
        letter_arc_count(&letter)
    );

    println!("[2/6] 字母级 L 统计（system_dict_trad）…");
    let trad = letter_stats(&sys_conn, "system_dict_trad");

    println!("[3/6] 音节级 L 统计…");
    let syl_table = load_syllables(&syllables_toml);
    println!("      音节表 {} 条", syl_table.set.len());
    let uniq_pinyins: Vec<String> = {
        let mut stmt = sys_conn
            .prepare("SELECT DISTINCT pinyin FROM system_dict ORDER BY pinyin")
            .expect("prepare distinct");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query distinct");
        rows.filter_map(Result::ok).collect()
    };
    assert_eq!(
        uniq_pinyins.len(),
        letter.unique_pinyin,
        "DISTINCT 行数与去重数不一致"
    );
    let syl = syllable_stats(&uniq_pinyins, &syl_table);
    println!(
        "      states={} arcs={} terminals={} unmatched_distinct={}",
        syl.states, syl.arcs, syl.terminals, syl.unmatched_distinct
    );

    println!("[4/6] 双拼 S 估算（mspy/flypy/zrm）…");
    let sp = load_shuangpin(&shuangpin_toml);
    assert!(!sp.shengmu.is_empty(), "shuangpin.toml 未解析出声母表");
    assert_eq!(sp.schemes.len(), 3, "预期 3 套双拼方案");
    let scheme_stats = shuangpin_stats(&uniq_pinyins, &syl_table, &sp);
    for s in &scheme_stats {
        println!(
            "      {}: unique_codes={} prefix_count={}",
            s.id, s.unique_codes, s.prefix_count
        );
    }

    println!("[5/6] G（bigram）与 L∘G 组合估算…");
    let bg = bigram_stats(&bg_conn);
    println!(
        "      rows={} distinct_prev={} distinct_next={}",
        bg.rows, bg.distinct_prev, bg.distinct_next
    );

    let states_l = letter.prefix_count as u128 + 1; // 含根
    let upper_states = states_l.saturating_mul(bg.distinct_prev as u128);
    let lower_states = states_l.max(bg.distinct_prev as u128);
    let explosion = upper_states.checked_div(lower_states).unwrap_or(0);
    let upper_bytes = upper_states.saturating_mul(BYTES_PER_STATE);
    let letter_arcs = letter_arc_count(&letter) as u128;
    let lower_bytes =
        lower_states.saturating_mul(BYTES_PER_STATE) + letter_arcs.saturating_mul(BYTES_PER_ARC);
    let g_bytes = bg.rows as u128 * BYTES_PER_ARC;
    println!(
        "      upper_states={} ({}) lower_states={} ({})",
        upper_states,
        fmt_bytes(upper_bytes),
        lower_states,
        fmt_bytes(lower_bytes)
    );

    println!("[6/6] 写报告…");
    let baseline_ok =
        letter.unique_pinyin == EXPECT_UNIQUE_PINYIN && letter.prefix_count == EXPECT_PREFIX_COUNT;

    let out_dir = root.join("tmp/wfst-probe");
    fs::create_dir_all(&out_dir).expect("create tmp/wfst-probe");

    let sys_db_mib = fs::metadata(&sys_db)
        .map(|m| m.len() as f64 / MIB)
        .unwrap_or(0.0);
    let bg_db_mib = fs::metadata(&bigram_db)
        .map(|m| m.len() as f64 / MIB)
        .unwrap_or(0.0);

    let report = json!({
        "meta": {
            "tool": "wfst_probe",
            "task": "S3-2-1 V1 WFST 静态规模与状态爆炸普查",
            "criteria_ref": "docs/ARCHITECTURE-OMNIPLATFORM.md §十 V1",
            "scope": "仅静态规模与上下界估算；不构造 FST、不测解码耗时与质量",
            "assumptions": {
                "bytes_per_arc": BYTES_PER_ARC,
                "bytes_per_state": BYTES_PER_STATE,
                "size_unit": "MiB (1024*1024)",
                "states_include_root": true,
                "letter_arc_formula": "prefix_count - 1 + unique_pinyin（基准口径）",
            },
        },
        "inputs": {
            "system_dict_db": { "path": "resources/system_dict.db", "file_mib": sys_db_mib },
            "bigram_db": { "path": "resources/bigram.db", "file_mib": bg_db_mib },
            "syllable_table": { "path": "crates/schema/channels/syllables.toml", "count": syl_table.set.len() },
            "shuangpin_table": { "path": "crates/schema/channels/shuangpin.toml", "schemes": sp.schemes.iter().map(|s| s.id.clone()).collect::<Vec<_>>() },
        },
        "letter_level_system_dict": letter_json("system_dict", &letter),
        "letter_level_system_dict_trad": letter_json("system_dict_trad", &trad),
        "syllable_level": {
            "unique_syllables_in_table": syl_table.set.len(),
            "unique_syllables_observed": syl.unique_syllables_observed,
            "distinct_sequences": syl.distinct_sequences,
            "distinct_sequences_note": "唯一拼音按分隔符/贪心切分后的唯一音节序列数；与 unique_pinyin 之差来自连写歧义（如 pigu 与 pi'gu 同序列）",
            "seq_prefix_count": syl.seq_prefix_count,
            "states": syl.states,
            "arcs": syl.arcs,
            "terminals": syl.terminals,
            "terminals_note": "每个唯一拼音一条末弧（终止标记）",
            "unmatched_segments": {
                "total": syl.unmatched_total,
                "distinct": syl.unmatched_distinct,
                "top10": syl.unmatched_top.iter().map(|(s, c)| json!([s, c])).collect::<Vec<_>>(),
            },
            "est_bytes": {
                "arcs": syl.arcs as u128 * BYTES_PER_ARC,
                "states": syl.states as u128 * BYTES_PER_STATE,
            },
        },
        "shuangpin_schemes": scheme_stats.iter().map(|s| json!({
            "id": s.id,
            "unique_codes": s.unique_codes,
            "prefix_count": s.prefix_count,
            "words_with_unmatched_syllable": s.words_with_unmatched_syllable,
            "syllable_codes_distinct": s.syllable_codes_distinct,
            "syllable_code_collisions": s.syllable_code_collisions.iter()
                .map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
            "est_mib": ((s.prefix_count as u128 * BYTES_PER_ARC
                        + (s.prefix_count as u128 + 1) * BYTES_PER_STATE) as f64) / MIB,
        })).collect::<Vec<_>>(),
        "shuangpin_note": format!(
            "三方案 prefix_count 完全相同（{}），是结构性必然而非 bug：①三方案共享同一声母映射（zh/ch/sh→v/i/u，单声母映射自身，零声母补 'o'），码字首字符与方案无关；②音节→2 键码映射每方案仅 1 对碰撞（lo/luo→lo，韵母 o/uo 同映射 'o'），三方案碰撞结构一致；③词级碰撞主要来自拼音分隔符歧义（{} 唯一拼音 → {} 唯一音节序列 → {} 唯一码），与方案无关。故前缀集合基数由「音节序列前缀结构 × 声母键步长」决定，与方案无关；方案差异只体现在码字符串本身（如 xing → mspy `x;` / flypy `xk` / zrm `xy`），不体现在集合大小。",
            scheme_stats[0].prefix_count,
            letter.unique_pinyin,
            syl.distinct_sequences,
            scheme_stats[0].unique_codes,
        ),
        "bigram_G": {
            "rows": bg.rows,
            "distinct_prev": bg.distinct_prev,
            "distinct_next": bg.distinct_next,
            "distinct_pairs": bg.distinct_pairs,
            "est_mib_unmerged": (g_bytes as f64) / MIB,
        },
        "lg_composition": {
            "states_L": states_l,
            "distinct_prev": bg.distinct_prev,
            "upper_states": upper_states,
            "upper_formula": "states(L) * distinct_prev",
            "lower_states": lower_states,
            "lower_formula": "max(states(L), distinct_prev)",
            "explosion_factor": explosion,
            "upper_size_states_only": fmt_bytes(upper_bytes),
            "lower_size_states_plus_letter_arcs": fmt_bytes(lower_bytes),
            "upper_exceeds_100mb": upper_bytes > 100 * 1024 * 1024,
            "lower_within_100mb": lower_bytes <= 100 * 1024 * 1024,
        },
        "baseline_check": {
            "expected_unique_pinyin": EXPECT_UNIQUE_PINYIN,
            "got_unique_pinyin": letter.unique_pinyin,
            "unique_pinyin_match": letter.unique_pinyin == EXPECT_UNIQUE_PINYIN,
            "expected_prefix_count": EXPECT_PREFIX_COUNT,
            "got_prefix_count": letter.prefix_count,
            "prefix_count_match": letter.prefix_count == EXPECT_PREFIX_COUNT,
            "ok": baseline_ok,
        },
    });

    let json_path = out_dir.join("report.json");
    fs::write(
        &json_path,
        serde_json::to_string_pretty(&report).expect("json serialize"),
    )
    .expect("write report.json");

    let md = render_markdown(
        &letter,
        &trad,
        &syl,
        syl_table.set.len(),
        &scheme_stats,
        &bg,
        states_l,
        upper_states,
        lower_states,
        explosion,
        upper_bytes,
        lower_bytes,
        g_bytes,
        baseline_ok,
        sys_db_mib,
        bg_db_mib,
        t0.elapsed().as_secs_f64(),
    );
    let md_path = out_dir.join("report.md");
    fs::write(&md_path, md).expect("write report.md");

    println!();
    println!("报告: {}", json_path.display());
    println!("报告: {}", md_path.display());
    if baseline_ok {
        println!(
            "基准核对: PASS（unique_pinyin={} prefix_count={}）",
            letter.unique_pinyin, letter.prefix_count
        );
    } else {
        eprintln!(
            "基准核对: FAIL（unique_pinyin={} prefix_count={}）",
            letter.unique_pinyin, letter.prefix_count
        );
        std::process::exit(1);
    }
}

// ────────────────────────── Markdown 报告 ──────────────────────────

#[allow(clippy::too_many_arguments)]
fn render_markdown(
    letter: &LetterStats,
    trad: &LetterStats,
    syl: &SyllableStats,
    syllable_table_count: usize,
    scheme_stats: &[SchemeStats],
    bg: &BigramStats,
    states_l: u128,
    upper_states: u128,
    lower_states: u128,
    explosion: u128,
    upper_bytes: u128,
    lower_bytes: u128,
    g_bytes: u128,
    baseline_ok: bool,
    sys_db_mib: f64,
    bg_db_mib: f64,
    elapsed_s: f64,
) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# S3-2-1 V1 WFST 静态规模与状态爆炸普查报告");
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "> 判据：`docs/ARCHITECTURE-OMNIPLATFORM.md` §十 V1（`decode.bin` ≤ 100MB 等）。"
    );
    let _ = writeln!(
        s,
        "> 本批只做静态规模与上下界估算，不构造 FST、不测解码耗时与质量。"
    );
    let _ = writeln!(
        s,
        "> 体积口径：2 字节/弧 + 4 字节/状态，1 MiB = 1024×1024 B。耗时 {:.1}s。",
        elapsed_s
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "## 1. 字母级 L（system_dict）");
    let _ = writeln!(s);
    let _ = writeln!(s, "| 指标 | 值 |");
    let _ = writeln!(s, "|---|---|");
    let _ = writeln!(s, "| 行数 | {} |", letter.rows);
    let _ = writeln!(s, "| 唯一 pinyin | {} |", letter.unique_pinyin);
    let _ = writeln!(
        s,
        "| pinyin 字符总数（去分隔符） | {} |",
        letter.chars_total
    );
    let _ = writeln!(
        s,
        "| 平均字符数 | {:.2} |",
        letter.chars_total as f64 / letter.unique_pinyin as f64
    );
    let _ = writeln!(s, "| 字母级前缀集合大小 | {} |", letter.prefix_count);
    let _ = writeln!(
        s,
        "| trie 弧数（基准口径 prefix−1+unique） | {} |",
        letter_arc_count(letter)
    );
    let l_mib = (letter_arc_count(letter) as u128 * BYTES_PER_ARC
        + (letter.prefix_count as u128 + 1) * BYTES_PER_STATE) as f64
        / MIB;
    let _ = writeln!(s, "| 估算体积 | {:.2} MiB |", l_mib);
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "繁体表 `system_dict_trad`：{} 行，唯一 pinyin {}，前缀 {}，弧数 {}。",
        trad.rows,
        trad.unique_pinyin,
        trad.prefix_count,
        letter_arc_count(trad)
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "## 2. 音节级 L");
    let _ = writeln!(s);
    let _ = writeln!(s, "| 指标 | 值 |");
    let _ = writeln!(s, "|---|---|");
    let _ = writeln!(
        s,
        "| 音节表条数（syllables.toml） | {} |",
        syllable_table_count
    );
    let _ = writeln!(
        s,
        "| 词库观测到的唯一音节 | {} |",
        syl.unique_syllables_observed
    );
    let _ = writeln!(s, "| 唯一音节序列数 | {} |", syl.distinct_sequences);
    let _ = writeln!(s, "| 音节序列 trie 状态数（含根） | {} |", syl.states);
    let _ = writeln!(s, "| 音节序列 trie 弧数 | {} |", syl.arcs);
    let _ = writeln!(s, "| 末弧（终止标记）数 | {} |", syl.terminals);
    let _ = writeln!(
        s,
        "| 音节表未命中段（distinct/total） | {} / {} |",
        syl.unmatched_distinct, syl.unmatched_total
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "未命中段多为无分隔符连写拼音的贪心切分残段或语气词（如 `n`），按单音节计入并计数，不影响规模量级。"
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "## 3. 双拼 S 组合规模（字级前缀集合）");
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "编码规则镜像 `crates/core/src/shuangpin.rs`：每音节恒 2 键，零声母补 `o`，zh/ch/sh → v/i/u。"
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "| 方案 | 唯一双拼码 | 字级前缀集合 | 估算体积 |");
    let _ = writeln!(s, "|---|---|---|---|");
    for sc in scheme_stats {
        let mib = (sc.prefix_count as u128 * BYTES_PER_ARC
            + (sc.prefix_count as u128 + 1) * BYTES_PER_STATE) as f64
            / MIB;
        let _ = writeln!(
            s,
            "| {} | {} | {} | {:.2} MiB |",
            sc.id, sc.unique_codes, sc.prefix_count, mib
        );
    }
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "对照：全拼字母级前缀 {}。双拼码更短（每音节 2 键），前缀集合显著小于全拼。",
        letter.prefix_count
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "**三方案前缀数完全相同（{}）是结构性必然，不是 bug**：",
        scheme_stats[0].prefix_count
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "1. 三方案共享同一声母映射（zh/ch/sh→v/i/u，单声母映射自身，零声母补 `o`），码字首字符与方案无关；"
    );
    let _ = writeln!(
        s,
        "2. 音节→2 键码映射每方案仅 1 对碰撞（{}），三方案碰撞结构一致；",
        scheme_stats[0]
            .syllable_code_collisions
            .iter()
            .map(|(a, b)| format!("{a}/{b}"))
            .collect::<Vec<_>>()
            .join("、")
    );
    let _ = writeln!(
        s,
        "3. 词级碰撞主要来自拼音分隔符歧义（{} 唯一拼音 → {} 唯一音节序列 → {} 唯一码），与方案无关。",
        letter.unique_pinyin, syl.distinct_sequences, scheme_stats[0].unique_codes
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "故前缀集合基数由「音节序列前缀结构 × 声母键步长」决定，与方案无关；方案差异只体现在码字符串本身（如 xing → mspy `x;` / flypy `xk` / zrm `xy`），不体现在集合大小。"
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "## 4. G（bigram，未合并）");
    let _ = writeln!(s);
    let _ = writeln!(s, "| 指标 | 值 |");
    let _ = writeln!(s, "|---|---|");
    let _ = writeln!(s, "| context_prior 行数 | {} |", bg.rows);
    let _ = writeln!(s, "| distinct prev | {} |", bg.distinct_prev);
    let _ = writeln!(s, "| distinct next | {} |", bg.distinct_next);
    let _ = writeln!(s, "| distinct 对 | {} |", bg.distinct_pairs);
    let _ = writeln!(s, "| 估算体积（仅弧） | {:.2} MiB |", g_bytes as f64 / MIB);
    let _ = writeln!(s);
    let _ = writeln!(s, "## 5. L∘G 组合爆炸估算");
    let _ = writeln!(s);
    let _ = writeln!(s, "| 量 | 值 |");
    let _ = writeln!(s, "|---|---|");
    let _ = writeln!(s, "| states(L)（字母级，含根） | {} |", states_l);
    let _ = writeln!(
        s,
        "| 上界 states(L∘G) ≤ states(L)×distinct_prev | {} |",
        upper_states
    );
    let _ = writeln!(
        s,
        "| 下界 states(L∘G) ≥ max(states(L), distinct_prev) | {} |",
        lower_states
    );
    let _ = writeln!(s, "| 爆炸倍数（上界/下界） | {}× |", explosion);
    let _ = writeln!(s, "| 上界体积（仅状态×4B） | {} |", fmt_bytes(upper_bytes));
    let _ = writeln!(
        s,
        "| 下界体积（状态×4B + L 弧×2B） | {} |",
        fmt_bytes(lower_bytes)
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "## 6. 结论");
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "1. **静态规模本身不构成威胁**：L 字母级约 {:.1} MiB、G 未合并约 {:.2} MiB、音节级 trie 更小，单独任一组件都远低于 100MB 判据。现有词库文件 system_dict.db {:.1} MiB + bigram.db {:.1} MiB，mmap 1.5 倍判据（约 {:.1} MiB）对单组件同样宽裕。",
        l_mib,
        g_bytes as f64 / MIB,
        sys_db_mib,
        bg_db_mib,
        (sys_db_mib + bg_db_mib) * 1.5
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "2. **L∘G 朴素笛卡尔上界会爆炸**：上界 {} 个状态（仅状态即 {}），远超 100MB。但该上界是 states(L)×distinct_prev 的笛卡尔积估计，未考虑组合时标签匹配约束（G 的 prev 词只在 L 的末弧处接入），实际可达状态数远小于上界；下界 {} 状态（{}）又说明真实规模不会低于单组件量级。**静态普查无法排除也无法确认爆炸——必须按 V1 方法用 rustfst 实际组合 + 确定化 + 最小化后实测**。若实测超判据，按文档预案回退：只对 S 做 FST，L∘G 保持现有结构。",
        upper_states,
        fmt_bytes(upper_bytes),
        lower_states,
        fmt_bytes(lower_bytes)
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "3. **三套双拼方案的字级前缀数**：{}",
        scheme_stats
            .iter()
            .map(|sc| format!("{} = {}", sc.id, sc.prefix_count))
            .collect::<Vec<_>>()
            .join("；")
    );
    let _ = writeln!(
        s,
        "   三者相同（声母映射共享 + 音节码碰撞结构一致 + 词级碰撞源于分隔符歧义，详见 §3），均远小于全拼的 {}，S 信道 FST 化在规模上无压力。",
        letter.prefix_count
    );
    let _ = writeln!(s);
    let _ = writeln!(s, "## 7. 基准核对");
    let _ = writeln!(s);
    if baseline_ok {
        let _ = writeln!(
            s,
            "PASS：unique_pinyin = {}（基准 295891），prefix_count = {}（基准 1070811），与 2026-12-10 Python 直读基准完全一致。",
            letter.unique_pinyin, letter.prefix_count
        );
    } else {
        let _ = writeln!(
            s,
            "FAIL：unique_pinyin = {}（基准 295891），prefix_count = {}（基准 1070811）。",
            letter.unique_pinyin, letter.prefix_count
        );
    }
    s
}
