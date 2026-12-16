//! wfst_probe 共享库：S3-2-1 普查与 S3-2-2 S∘L 实验的可复用资产。
//!
//! 仅离线探针资产，不进解码路径、不引用生产代码。
//! 依赖仅 `rusqlite`（bundled）+ `serde_json`，禁止引入 FST / 图库。

pub mod bench;
pub mod sl;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// 体积换算口径（与 S3-2-1 基准粗估一致）：2 字节/弧 + 4 字节/状态
pub const BYTES_PER_ARC: u128 = 2;
pub const BYTES_PER_STATE: u128 = 4;
/// S3-2-2 新增口径：每条词尾输出 4 字节
pub const BYTES_PER_OUTPUT: u128 = 4;
pub const MIB: f64 = 1_048_576.0;
/// 单字母声母集合（与 `crates/core/src/shuangpin.rs` 一致）
pub const SINGLE_SHENGMU: &str = "bpmfdtnlgkhjqxrzcsyw";
/// 贪心切分上界：音节表最长音节 6 字母（zhuang/chuang/shuang）
pub const MAX_SYL_LEN: usize = 6;

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("CARGO_MANIFEST_DIR 至少两层祖先")
        .to_path_buf()
}

pub fn fmt_bytes(bytes: u128) -> String {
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

// ────────────────────────── 音节表与切分 ──────────────────────────

pub struct SyllableTable {
    pub set: HashSet<String>,
    pub sorted: Vec<String>,
}

/// 最小 TOML 解析：取 `syllables = [ ... ]` 内的全部引号串。
pub fn load_syllables(path: &Path) -> SyllableTable {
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
pub fn split_pinyin(py: &str, table: &SyllableTable) -> (Vec<String>, usize) {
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

// ────────────────────────── 双拼方案 ──────────────────────────

pub struct Scheme {
    pub id: String,
    pub yunmu_to_key: HashMap<String, char>,
}

pub struct Shuangpin {
    pub shengmu: Vec<(String, char)>,
    pub schemes: Vec<Scheme>,
}

/// 最小 TOML 解析：取 `[shengmu]` 与 `[schemes.*.yunmu_to_key]` 两族键值。
/// `key_to_yunmu` 与方案内 `id`/`shengmu` 行对编码无用，跳过。
pub fn load_shuangpin(path: &Path) -> Shuangpin {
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
pub fn encode_syllable(syl: &str, sp: &Shuangpin, y2k: &HashMap<String, char>) -> String {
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
