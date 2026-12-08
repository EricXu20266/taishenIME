//! `#![no_std] + alloc` 拼音处理与音节切分模块（编译期常量 26 路前缀树，零 `OnceLock`、零 `HashMap`）。

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// 全部合法拼音音节表（含词库实际使用的边缘音节）。
pub const VALID_SYLLABLES: &[&str] = &[
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi",
    "bian", "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce",
    "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong",
    "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou",
    "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao", "de", "dei", "den",
    "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui",
    "dun", "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fiao",
    "fo", "fou", "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong",
    "gou", "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang",
    "hao", "he", "hei", "hen", "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui",
    "hun", "huo", "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju",
    "juan", "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke", "kei", "ken", "keng", "kong",
    "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la", "lai", "lan", "lang",
    "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu",
    "lo", "long", "lou", "lu", "luan", "lun", "luo", "lv", "lve", "ma", "mai", "man", "mang",
    "mao", "me", "mei", "men", "meng", "mi", "mian", "miao", "mie", "min", "ming", "miu", "mo",
    "mou", "mu", "na", "nai", "nan", "nang", "nao", "ne", "nei", "nen", "neng", "ni", "nian",
    "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu", "nuan", "nuo", "nv", "nve",
    "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei", "pen", "peng", "pi", "pian", "piao",
    "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia", "qian", "qiang", "qiao", "qie", "qin",
    "qing", "qiong", "qiu", "qu", "quan", "que", "qun", "ran", "rang", "rao", "re", "ren", "reng",
    "ri", "rong", "rou", "ru", "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san", "sang",
    "sao", "se", "sen", "seng", "sha", "shai", "shan", "shang", "shao", "she", "shei", "shen",
    "sheng", "shi", "shou", "shu", "shua", "shuai", "shuan", "shuang", "shui", "shun", "shuo",
    "si", "song", "sou", "su", "suan", "sui", "sun", "suo", "ta", "tai", "tan", "tang", "tao",
    "te", "tei", "teng", "ti", "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui",
    "tun", "tuo", "wa", "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wu", "xi", "xia",
    "xian", "xiang", "xiao", "xie", "xin", "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun",
    "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong", "you", "yu", "yuan",
    "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen", "zeng", "zha", "zhai",
    "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong", "zhou", "zhu", "zhua",
    "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan", "zui",
    "zun", "zuo",
];

/// 26 路平坦 ASCII 音节前缀树节点（编译期常量构造，驻留 `.rodata`）。
#[derive(Clone, Copy)]
struct TrieNode {
    next: [u16; 26],
    is_syl: bool,
}

impl TrieNode {
    const EMPTY: Self = Self {
        next: [0; 26],
        is_syl: false,
    };
}

const TRIE_CAP: usize = 600;

struct SyllableTrie {
    nodes: [TrieNode; TRIE_CAP],
    #[allow(dead_code)]
    len: usize,
}

impl SyllableTrie {
    const fn build_const() -> Self {
        let mut nodes = [TrieNode::EMPTY; TRIE_CAP];
        let mut len = 1usize;
        let mut s_idx = 0usize;
        while s_idx < VALID_SYLLABLES.len() {
            let bytes = VALID_SYLLABLES[s_idx].as_bytes();
            let mut cur = 0usize;
            let mut b_idx = 0usize;
            while b_idx < bytes.len() {
                let slot = (bytes[b_idx] - b'a') as usize;
                let mut next = nodes[cur].next[slot];
                if next == 0 {
                    assert!(len < TRIE_CAP, "SyllableTrie capacity exceeded");
                    next = len as u16;
                    len += 1;
                    nodes[cur].next[slot] = next;
                }
                cur = next as usize;
                b_idx += 1;
            }
            nodes[cur].is_syl = true;
            s_idx += 1;
        }
        Self { nodes, len }
    }

    #[inline]
    fn walk(&self, bytes: &[u8]) -> Option<usize> {
        let mut cur = 0usize;
        for &b in bytes {
            if !b.is_ascii_lowercase() {
                return None;
            }
            let next = self.nodes[cur].next[(b - b'a') as usize];
            if next == 0 {
                return None;
            }
            cur = next as usize;
        }
        Some(cur)
    }

    #[inline]
    fn contains_prefix(&self, bytes: &[u8]) -> bool {
        self.walk(bytes).is_some()
    }

    #[inline]
    fn contains_syllable(&self, bytes: &[u8]) -> bool {
        !bytes.is_empty() && self.walk(bytes).is_some_and(|idx| self.nodes[idx].is_syl)
    }
}

static SYLLABLE_TRIE: SyllableTrie = SyllableTrie::build_const();

pub fn is_valid_pinyin_prefix(input: &str) -> bool {
    if input.is_empty() {
        return true;
    }
    SYLLABLE_TRIE.contains_prefix(input.as_bytes())
}

pub fn is_valid_syllable(input: &str) -> bool {
    SYLLABLE_TRIE.contains_syllable(input.as_bytes())
}

#[inline]
fn segment_reachability_u64(bytes: &[u8]) -> u64 {
    let n = bytes.len();
    debug_assert!(n < 64);
    let mut reachable: u64 = 1u64 << n;
    for start in (0..n).rev() {
        let mut cur = 0usize;
        let max_end = (start + 6).min(n);
        for end in (start + 1)..=max_end {
            let b = bytes[end - 1];
            if !b.is_ascii_lowercase() {
                break;
            }
            let next = SYLLABLE_TRIE.nodes[cur].next[(b - b'a') as usize];
            if next == 0 {
                break;
            }
            cur = next as usize;
            if SYLLABLE_TRIE.nodes[cur].is_syl && (reachable & (1u64 << end)) != 0 {
                reachable |= 1u64 << start;
                break;
            }
        }
    }
    reachable
}

fn can_segment_completely(input: &str) -> bool {
    if input.is_empty() {
        return true;
    }
    let bytes = input.as_bytes();
    let n = bytes.len();
    if n < 64 {
        return segment_reachability_u64(bytes) & 1 != 0;
    }
    let mut reachable = vec![false; n + 1];
    reachable[n] = true;
    for start in (0..n).rev() {
        let mut cur = 0usize;
        let max_end = (start + 6).min(n);
        for end in (start + 1)..=max_end {
            let b = bytes[end - 1];
            if !b.is_ascii_lowercase() {
                break;
            }
            let next = SYLLABLE_TRIE.nodes[cur].next[(b - b'a') as usize];
            if next == 0 {
                break;
            }
            cur = next as usize;
            if SYLLABLE_TRIE.nodes[cur].is_syl && reachable[end] {
                reachable[start] = true;
                break;
            }
        }
    }
    reachable[0]
}

pub fn split_first_syllable(input: &str) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    let max_len = bytes.len().min(6);
    if max_len == 0 {
        return None;
    }
    let mut lens = [0usize; 6];
    let mut len_count = 0usize;
    let mut cur = 0usize;
    for (i, &b) in bytes[..max_len].iter().enumerate() {
        if !b.is_ascii_lowercase() {
            break;
        }
        let next = SYLLABLE_TRIE.nodes[cur].next[(b - b'a') as usize];
        if next == 0 {
            break;
        }
        cur = next as usize;
        if SYLLABLE_TRIE.nodes[cur].is_syl {
            lens[len_count] = i + 1;
            len_count += 1;
        }
    }
    if len_count == 0 {
        return None;
    }
    let fallback_len = lens[len_count - 1];
    for &len in lens[..len_count].iter().rev() {
        let rest = &input[len..];
        if can_segment_completely(rest) {
            return Some((&input[..len], rest));
        }
    }
    Some((&input[..fallback_len], &input[fallback_len..]))
}

pub fn split_syllables_into<'a>(input: &'a str, out: &mut [&'a str; 16]) -> Option<usize> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    if n == 0 {
        return Some(0);
    }
    if n > 63 {
        return None;
    }
    let reachable = segment_reachability_u64(bytes);
    if reachable & 1 == 0 {
        return None;
    }
    let mut pos = 0usize;
    let mut count = 0usize;
    while pos < n {
        if count >= out.len() {
            return None;
        }
        let mut cur = 0usize;
        let max_end = (pos + 6).min(n);
        let mut best_end = 0usize;
        for end in (pos + 1)..=max_end {
            let b = bytes[end - 1];
            if !b.is_ascii_lowercase() {
                break;
            }
            let next = SYLLABLE_TRIE.nodes[cur].next[(b - b'a') as usize];
            if next == 0 {
                break;
            }
            cur = next as usize;
            if SYLLABLE_TRIE.nodes[cur].is_syl && (reachable & (1u64 << end)) != 0 {
                best_end = end;
            }
        }
        if best_end == 0 {
            return None;
        }
        out[count] = &input[pos..best_end];
        count += 1;
        pos = best_end;
    }
    Some(count)
}

pub fn split_syllables_slices(input: &str) -> Option<Vec<&str>> {
    let mut res = Vec::new();
    let mut rest = input;
    while !rest.is_empty() {
        let (syl, tail) = split_first_syllable(rest)?;
        res.push(syl);
        rest = tail;
    }
    Some(res)
}

pub fn syllable_split_variants(input: &str, limit: usize) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    if input.is_empty() || limit == 0 || !input.bytes().all(|b| b.is_ascii_lowercase()) {
        return out;
    }
    let n = input.len();
    // O(n) 后缀可达性预处理：消除不可达尾缀上的指数级死胡同回溯（如 128 字节 K4 溢出测试串），
    // 同时严格保持合法路径的输出集合与展开顺序与原 DFS 100% 一致。
    let mut reachable = vec![false; n + 1];
    reachable[n] = true;
    for pos in (0..n).rev() {
        let max_len = (n - pos).min(6);
        for len in 1..=max_len {
            if reachable[pos + len] && is_valid_syllable(&input[pos..pos + len]) {
                reachable[pos] = true;
                break;
            }
        }
    }
    if !reachable[0] {
        return out;
    }
    let mut path: Vec<String> = Vec::new();
    collect_split_variants(input, 0, &reachable, &mut path, &mut out, limit);
    out
}

fn collect_split_variants(
    input: &str,
    pos: usize,
    reachable: &[bool],
    path: &mut Vec<String>,
    out: &mut Vec<Vec<String>>,
    limit: usize,
) {
    if out.len() >= limit {
        return;
    }
    if pos == input.len() {
        out.push(path.clone());
        return;
    }
    let max_len = (input.len() - pos).min(6);
    for i in (1..=max_len).rev() {
        if !reachable[pos + i] {
            continue;
        }
        let seg = &input[pos..pos + i];
        if !is_valid_syllable(seg) {
            continue;
        }
        path.push(seg.to_string());
        collect_split_variants(input, pos + i, reachable, path, out, limit);
        path.pop();
        if out.len() >= limit {
            return;
        }
    }
}

pub fn parse_delimited(input: &str) -> (String, Vec<usize>) {
    if !input.contains('\'') {
        return (input.to_string(), Vec::new());
    }
    let mut stripped = String::with_capacity(input.len());
    let mut raw_bounds: Vec<usize> = Vec::new();
    for ch in input.chars() {
        if ch == '\'' {
            let pos = stripped.len();
            if pos > 0 && raw_bounds.last().copied() != Some(pos) {
                raw_bounds.push(pos);
            }
        } else {
            stripped.push(ch);
        }
    }
    raw_bounds.retain(|&b| b > 0 && b < stripped.len());
    (stripped, raw_bounds)
}

pub fn split_variants_with_boundaries(
    stripped: &str,
    boundaries: &[usize],
    limit: usize,
) -> Vec<Vec<String>> {
    if boundaries.is_empty() {
        return syllable_split_variants(stripped, limit);
    }
    if stripped.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut segments: Vec<&str> = Vec::with_capacity(boundaries.len() + 1);
    let mut prev = 0usize;
    for &b in boundaries {
        if b > prev && b < stripped.len() {
            segments.push(&stripped[prev..b]);
            prev = b;
        }
    }
    if prev < stripped.len() {
        segments.push(&stripped[prev..]);
    }
    let mut acc: Vec<Vec<String>> = vec![Vec::new()];
    for seg in segments {
        let seg_variants = syllable_split_variants(seg, limit);
        if seg_variants.is_empty() {
            return Vec::new();
        }
        let mut next: Vec<Vec<String>> = Vec::new();
        'outer: for prefix in &acc {
            for sv in &seg_variants {
                let mut merged = prefix.clone();
                merged.extend(sv.iter().cloned());
                next.push(merged);
                if next.len() >= limit {
                    break 'outer;
                }
            }
        }
        acc = next;
    }
    acc
}

pub fn is_complete_pinyin(input: &str) -> bool {
    !input.is_empty() && can_segment_completely(input)
}

pub fn is_combo_syllable_plausible(input: &str) -> bool {
    if input.is_empty() || !input.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    if is_complete_pinyin(input) {
        return true;
    }
    if matches!(split_first_syllable(input), Some((syl, _)) if syl.len() >= 2) {
        return true;
    }
    let mut budget = 1024;
    combo_syllable_dominant(input, 0, 0, &mut budget)
}

fn combo_syllable_dominant(rest: &str, syl: usize, init: usize, budget: &mut usize) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    if rest.is_empty() {
        return syl > init;
    }
    if syl + rest.len() <= init {
        return false;
    }
    let max = rest.len().min(6);
    for i in (2..=max).rev() {
        if is_valid_syllable(&rest[..i])
            && combo_syllable_dominant(&rest[i..], syl + i, init, budget)
        {
            return true;
        }
    }
    if (rest.starts_with("zh") || rest.starts_with("ch") || rest.starts_with("sh"))
        && combo_syllable_dominant(&rest[2..], syl, init + 2, budget)
    {
        return true;
    }
    let first = rest.as_bytes()[0] as char;
    "bpmfdtnlgkhjqxzcsrwyaeo".contains(first)
        && combo_syllable_dominant(&rest[1..], syl, init + 1, budget)
}

pub fn is_keyboard_run(input: &str) -> bool {
    if input.len() < 3 || !input.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
    let pos = |c: char| -> Option<(usize, usize)> {
        ROWS.iter()
            .enumerate()
            .find_map(|(r, row)| row.find(c).map(|col| (r, col)))
    };
    let chars: Vec<char> = input.chars().collect();
    let mut run = 1usize;
    for i in 1..chars.len() {
        let continuous = match (pos(chars[i - 1]), pos(chars[i])) {
            (Some(a), Some(b)) => {
                (a == b)
                    || (a.0 == b.0 && a.1.abs_diff(b.1) == 1)
                    || (a.1 == b.1 && a.0.abs_diff(b.0) == 1)
            }
            _ => false,
        };
        run = if continuous { run + 1 } else { 1 };
        if run >= 3 {
            return true;
        }
    }
    false
}

pub fn normalize_v(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == 'v' && i > 0 && "jqxy".contains(chars[i - 1]) {
            out.push('u');
        } else if (c == 'l' || c == 'n')
            && i + 2 < chars.len()
            && chars[i + 1] == 'u'
            && chars[i + 2] == 'e'
        {
            out.push(c);
            out.push('v');
            i += 2;
            continue;
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

pub fn to_initial_string(pinyin_str: &str) -> String {
    let mut result = String::new();
    let mut rest = pinyin_str;
    while !rest.is_empty() {
        match split_first_syllable(rest) {
            Some((syl, remaining)) => {
                let initial = match syl.as_bytes()[0] {
                    b'z' if syl.starts_with("zh") => 'z',
                    b'c' if syl.starts_with("ch") => 'c',
                    b's' if syl.starts_with("sh") => 's',
                    b => b as char,
                };
                result.push(initial);
                rest = remaining;
            }
            None => {
                let c = rest.as_bytes()[0];
                if c.is_ascii_alphabetic() {
                    result.push(c as char);
                }
                rest = &rest[1..];
            }
        }
    }
    result
}

pub fn to_initial_full(pinyin_str: &str) -> String {
    let mut result = String::new();
    let mut rest = pinyin_str;
    while !rest.is_empty() {
        match split_first_syllable(rest) {
            Some((syl, remaining)) => {
                let bytes = syl.as_bytes();
                if bytes.len() >= 2 && matches!(&bytes[..2], b"zh" | b"ch" | b"sh") {
                    result.push_str(&syl[..2]);
                } else {
                    result.push(bytes[0] as char);
                }
                rest = remaining;
            }
            None => break,
        }
    }
    result
}

/// 判断字符串是否为纯声母简拼串（不含 `a/e/i/o/u/v`，且全为合法声母字母）。
#[inline]
pub fn is_pure_initials(input: &str) -> bool {
    !input.is_empty()
        && input.bytes().all(|b| {
            b.is_ascii_lowercase() && !matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'v')
        })
}

/// 判断字符串是否为合法的声母缩写序列前缀（`zh/ch/sh` 两字符整体 + 单声母 + 零声母 `aeo`）。
pub fn is_valid_initials_prefix(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if (c == 'z' || c == 'c' || c == 's') && i + 1 < chars.len() && chars[i + 1] == 'h' {
            i += 2;
        } else if "bpmfdtnlgkhjqxzcsrwyaeo".contains(c) {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// 隔音歧义：输入串所有过滤后的完整切分路径音节数（升序去重）。
pub fn complete_syllable_counts(input: &str) -> Option<Vec<usize>> {
    let variants = syllable_split_variants(input, 256);
    if variants.is_empty() {
        return None;
    }
    let input_is_single_syllable =
        split_first_syllable(input).is_some_and(|(_, rest)| rest.is_empty());
    let filtered: Vec<&Vec<String>> = variants
        .iter()
        .filter(|p| {
            let true_glide =
                input_is_single_syllable && p.len() == 2 && p[1] == "e" && p[0].chars().count() > 1;
            true_glide || p.len() < 2 || p.iter().all(|s| s.chars().count() > 1)
        })
        .collect();
    let all_refs: Vec<&Vec<String>> = if filtered.is_empty() {
        variants.iter().collect()
    } else {
        filtered
    };
    let mut counts: Vec<usize> = all_refs.iter().map(|p| p.len()).collect();
    counts.sort_unstable();
    counts.dedup();
    Some(counts)
}

/// 声母串 → 估算目标词长（简拼词长匹配用）。
pub fn short_pinyin_word_len(input: &str) -> Option<usize> {
    const INITIALS: &[&str] = &[
        "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x",
        "r", "z", "c", "s", "y", "w",
    ];
    if input.is_empty() || input.len() == 1 {
        return None;
    }
    let mut rest = input;
    let mut count = 0usize;
    while !rest.is_empty() {
        let init = INITIALS.iter().find(|i| rest.starts_with(*i))?;
        count += 1;
        rest = &rest[init.len()..];
    }
    (count >= 2).then_some(count)
}

/// 混合简拼 → 估算目标词长。
pub fn mixed_syllable_count(input: &str) -> Option<usize> {
    const INITIALS: &[&str] = &[
        "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x",
        "r", "z", "c", "s", "y", "w",
    ];
    if input.is_empty() {
        return None;
    }
    if !is_complete_pinyin(input) {
        for ini in INITIALS {
            if let Some(rest) = input.strip_prefix(ini)
                && !rest.is_empty()
                && let Some(rest_counts) = complete_syllable_counts(rest)
                && let Some(&rest_min) = rest_counts.first()
            {
                return Some(1 + rest_min);
            }
        }
    }
    let mut rest = input;
    let mut n = 0usize;
    let mut has_full = false;
    while !rest.is_empty() {
        match split_first_syllable(rest) {
            Some((_syl, remaining)) => {
                has_full = true;
                n += 1;
                rest = remaining;
            }
            None => {
                let initial = if rest.len() >= 2 && INITIALS.contains(&&rest[..2]) {
                    Some(&rest[..2])
                } else if INITIALS.contains(&&rest[..1]) {
                    Some(&rest[..1])
                } else {
                    None
                };
                let s = initial?;
                n += 1;
                rest = &rest[s.len()..];
            }
        }
    }
    (n >= 2 && has_full).then_some(n)
}

/// 生僻汉字区间判定（B6）：CJK 扩展 A 与扩展 B–I。
#[inline]
pub fn is_rare_hanzi(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x20000..=0x323AF)
}

#[inline]
pub fn has_rare_hanzi(w: &str) -> bool {
    w.chars().any(is_rare_hanzi)
}

#[inline]
pub fn is_hanzi(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x323AF
    )
}

#[inline]
pub fn hanzi_count(w: &str) -> usize {
    w.chars().filter(|&c| is_hanzi(c)).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn hanzi_and_rare_hanzi_ranges_cover_ext_a_compat_and_ext_b() {
        assert!(is_hanzi('你'));
        assert!(is_hanzi('\u{3400}')); // CJK Ext-A
        assert!(is_hanzi('\u{F900}')); // CJK Compatibility
        assert!(is_hanzi('𫚪')); // U+2B6AA Ext-B
        assert!(!is_hanzi('a'));
        assert!(!is_hanzi('1'));

        assert!(is_rare_hanzi('\u{3400}'));
        assert!(is_rare_hanzi('𫚪'));
        assert!(!is_rare_hanzi('中'));
        assert!(has_rare_hanzi("须𫚪"));
        assert!(!has_rare_hanzi("中国"));
        assert_eq!(hanzi_count("须𫚪abc"), 2);
    }

    #[test]
    fn normalize_delimited_and_syllable_splits() {
        assert_eq!(normalize_v("qv"), "qu");
        assert_eq!(normalize_v("nv"), "nv");
        assert_eq!(parse_delimited("xi'an"), ("xian".to_string(), vec![2]));
        assert_eq!(parse_delimited("'ni''hao'"), ("nihao".to_string(), vec![2]));

        assert_eq!(split_first_syllable("zhongguo"), Some(("zhong", "guo")));
        assert_eq!(split_first_syllable("xyz"), None);
        assert!(is_complete_pinyin("zhongguo"));
        assert!(!is_complete_pinyin("hello"));

        let yuan_counts = complete_syllable_counts("yuan").unwrap();
        assert_eq!(yuan_counts, vec![1, 2]);
        let xian_bounds = split_variants_with_boundaries("xian", &[2], 8);
        assert_eq!(xian_bounds, vec![vec!["xi".to_string(), "an".to_string()]]);

        assert_eq!(short_pinyin_word_len("zg"), Some(2));
        assert_eq!(short_pinyin_word_len("shh"), Some(2));
        assert_eq!(short_pinyin_word_len("z"), None);

        assert_eq!(mixed_syllable_count("shurf"), Some(3));
        assert_eq!(mixed_syllable_count("zhyang"), Some(2));
        assert_eq!(mixed_syllable_count("cdunfan"), Some(3));
        assert_eq!(mixed_syllable_count("zg"), None);
        assert!(is_keyboard_run("asdf"));
        assert!(!is_keyboard_run("nihao"));
    }
}
