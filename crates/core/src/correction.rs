//! `#![no_std] + alloc` 键盘邻键/拼写/删字/插字纠错模块（零 `HashMap`/`HashSet`、零 `OnceLock`）。

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::pinyin;

/// 编译期 QWERTY 键盘相邻键静态表（与 `engine/src/correction.rs::build_nearby_map` 完全一致，已去重升序）。
#[inline]
pub fn nearby_keys_bytes(ch: char) -> &'static [u8] {
    match ch {
        'a' => b"qswz",
        'b' => b"ghnv",
        'c' => b"dfvx",
        'd' => b"cefrsx",
        'e' => b"drsw",
        'f' => b"cdgrtv",
        'g' => b"bfhtvy",
        'h' => b"bgjnuy",
        'i' => b"jkou",
        'j' => b"hikmnu",
        'k' => b"ijlmo",
        'l' => b"kop",
        'm' => b"jkn",
        'n' => b"bhjm",
        'o' => b"iklp",
        'p' => b"lo",
        'q' => b"aw",
        'r' => b"deft",
        's' => b"adewxz",
        't' => b"fgry",
        'u' => b"hijy",
        'v' => b"bcfg",
        'w' => b"aeqs",
        'x' => b"cdsz",
        'y' => b"ghtu",
        'z' => b"asx",
        _ => b"",
    }
}

const MAX_VARIANTS: usize = 24;
#[cfg_attr(not(feature = "engine-compat"), allow(dead_code))]
pub const MAX_INSERT_VARIANTS: usize = 24;

fn illegal_boundary_window(input: &str) -> (usize, usize) {
    let n = input.len();
    if n == 0 || !input.is_ascii() {
        return (0, n);
    }
    if pinyin::is_complete_pinyin(input) {
        return (0, n);
    }
    let mut prefix_ok = 0usize;
    let mut rest = input;
    while !rest.is_empty() {
        if let Some((syl, tail)) = pinyin::split_first_syllable(rest) {
            prefix_ok += syl.len();
            rest = tail;
        } else {
            break;
        }
    }
    let mut err_end = n;
    for split in (prefix_ok.max(1)..n).rev() {
        let suffix = &input[split..];
        if suffix.len() >= 2 && pinyin::is_complete_pinyin(suffix) {
            err_end = split + 1;
        }
    }
    let err_start = prefix_ok.saturating_sub(1).min(n);
    let err_end = err_end.max(err_start.saturating_add(1)).min(n);
    (err_start, err_end)
}

fn prioritized_positions(n: usize, err_start: usize, err_end: usize) -> Vec<usize> {
    let mut pos = Vec::with_capacity(n);
    for i in (err_start..err_end.min(n)).rev() {
        pos.push(i);
    }
    for i in 0..err_start.min(n) {
        pos.push(i);
    }
    for i in err_end.min(n)..n {
        pos.push(i);
    }
    pos
}

/// 生成键盘相邻交换 + 单键邻键替换变体（非法音节边界窗口优先）。
pub fn correction_variants(input: &str) -> Vec<String> {
    if input.len() < 3 {
        return Vec::new();
    }
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let (err_start, err_end) = illegal_boundary_window(input);
    let prio_pos = prioritized_positions(n, err_start, err_end);
    let prio_swaps: Vec<usize> = {
        let mut s = Vec::with_capacity(n.saturating_sub(1));
        for i in err_start..err_end.min(n.saturating_sub(1)) {
            s.push(i);
        }
        for i in 0..n.saturating_sub(1) {
            if !s.contains(&i) {
                s.push(i);
            }
        }
        s
    };

    let mut variants: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut fallback: Vec<String> = Vec::new();

    for &i in &prio_swaps {
        if i + 1 >= n {
            continue;
        }
        let mut v: String = chars[..i].iter().collect();
        v.push(chars[i + 1]);
        v.push(chars[i]);
        v.extend(chars[i + 2..].iter());
        if v != input && seen.insert(v.clone()) {
            if pinyin::is_complete_pinyin(&v) {
                variants.push(v);
                if variants.len() >= MAX_VARIANTS {
                    return variants;
                }
            } else if fallback.len() < MAX_VARIANTS {
                fallback.push(v);
            }
        }
    }

    for &idx in &prio_pos {
        let ch = chars[idx];
        for &near_b in nearby_keys_bytes(ch) {
            let near = near_b as char;
            let mut v = String::with_capacity(input.len());
            for &c in &chars[..idx] {
                v.push(c);
            }
            v.push(near);
            for &c in &chars[idx + 1..] {
                v.push(c);
            }
            if v != input && seen.insert(v.clone()) {
                if pinyin::is_complete_pinyin(&v) {
                    variants.push(v);
                    if variants.len() >= MAX_VARIANTS {
                        return variants;
                    }
                } else if fallback.len() < MAX_VARIANTS {
                    fallback.push(v);
                }
            }
        }
    }

    for v in fallback {
        if variants.len() >= MAX_VARIANTS {
            break;
        }
        variants.push(v);
    }

    variants
}

/// 2 字母高频手滑误触白名单（P1-A3）。
pub fn two_letter_typo_variants(input: &str) -> &'static [(&'static str, &'static str)] {
    match input {
        "lr" | "lw" => &[("le", "了")],
        "dr" | "dw" => &[("de", "的")],
        "wp" => &[("wo", "我")],
        _ => &[],
    }
}

pub fn may_need_correction(input: &str) -> bool {
    input.len() >= 3 && input.chars().all(|c| c.is_ascii_alphabetic())
}

const SUFFIX_RULES: &[(&str, &str, &str)] = &[
    ("wghktzcs", "ia", "ai"),
    ("wfghkz", "ie", "ei"),
    ("jqx", "ei", "ie"),
    ("rtypsdghklzcbnm", "oa", "ao"),
    ("ypfm", "uo", "ou"),
    ("wrtypsdfghklzcbnm", "nag", "ang"),
    ("wrtypsdfghklzcbnm", "agn", "ang"),
    ("wrtpsdfghklzcbnm", "neg", "eng"),
    ("wrtpsdfghklzcbnm", "egn", "eng"),
    ("qtypdjlxbnm", "nig", "ing"),
    ("qtypdjlxbnm", "ign", "ing"),
    ("rtysdghklzcn", "nog", "ong"),
    ("rtysdghklzcn", "ogn", "ong"),
    ("qtpdjlxbnm", "ioa", "iao"),
    ("qtpdjlxbnm", "oia", "iao"),
    ("rtsghkzc", "iu", "ui"),
    ("qjlxnm", "ui", "iu"),
    ("qjlxn", "aing", "iang"),
    ("qjlxn", "inag", "iang"),
    ("ghkshzh", "au", "ua"),
    ("ghkshzh", "aui", "uai"),
    ("qrtysdghjklzxcn", "aun", "uan"),
    ("nlyjqx", "eu", "ue"),
    ("ghkshzh", "aung", "uang"),
    ("ghkshzh", "uagn", "uang"),
    ("ghkshzh", "unag", "uang"),
    ("ghkshzh", "augn", "uang"),
    ("jqx", "inog", "iong"),
    ("jqx", "oing", "iong"),
    ("jqx", "iogn", "iong"),
    ("jqx", "oign", "iong"),
];

pub fn spelling_variants(input: &str) -> Vec<String> {
    if input.len() < 2 || input.len() > 6 {
        return Vec::new();
    }
    let b = input.as_bytes();
    let n = b.len();
    if !b.iter().all(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: String| {
        if v != input && !out.contains(&v) {
            out.push(v);
        }
    };

    for i in 0..n.saturating_sub(2) {
        if b[i] == b'h' && matches!(b[i + 1], b'z' | b'c' | b's') {
            let mut v = String::with_capacity(n);
            v.push_str(&input[..i]);
            v.push(b[i + 1] as char);
            v.push('h');
            v.push_str(&input[i + 2..]);
            push(v);
        }
    }
    for i in 0..n.saturating_sub(2) {
        if matches!(b[i], b'z' | b'c' | b's') && b[i + 1] == b'i' && b[i + 2] == b'h' {
            let mut v = String::with_capacity(n);
            v.push_str(&input[..i + 1]);
            v.push('h');
            v.push('i');
            v.push_str(&input[i + 3..]);
            push(v);
        }
    }

    for (cls, err, corr) in SUFFIX_RULES {
        if input.ends_with(err) {
            let prefix = &input[..n - err.len()];
            if let Some(&last) = prefix.as_bytes().last()
                && cls.as_bytes().contains(&last)
            {
                let mut v = String::with_capacity(n + corr.len() - err.len());
                v.push_str(prefix);
                v.push_str(corr);
                push(v);
            }
        }
    }

    if n >= 2 && b[n - 1] == b'o' {
        let prefix = &input[..n - 1];
        if let Some(&last) = prefix.as_bytes().last()
            && b"rtsdghkzc".contains(&last)
        {
            push(format!("{prefix}ou"));
            push(format!("{prefix}ong"));
        }
    }
    if n >= 3 && input.ends_with("on") && !input.ends_with("ong") {
        push(format!("{input}g"));
    }
    if n >= 3 && input.ends_with("en") && !input.ends_with("eng") {
        let prefix = &input[..n - 2];
        if let Some(&last) = prefix.as_bytes().last()
            && b"tl".contains(&last)
        {
            push(format!("{input}g"));
        }
    }
    if n == 3 && input.ends_with("ng") {
        let first = b[0];
        if b"qwrtypsdfghjklzxcbnm".contains(&first) {
            for v in *b"aeio" {
                push(format!("{}{}{}", first as char, v as char, "ng"));
            }
        }
    }

    out
}

pub fn deletion_variants(input: &str) -> Vec<String> {
    if input.len() < 3 {
        return Vec::new();
    }
    let b = input.as_bytes();
    if !b.iter().all(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let n = b.len();
    let (err_start, err_end) = illegal_boundary_window(input);
    let mut order: Vec<usize> = Vec::with_capacity(n);
    for i in (1..n).rev() {
        if b[i] == b[i - 1] && !order.contains(&i) {
            order.push(i);
        }
    }
    for i in prioritized_positions(n, err_start, err_end) {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for i in order {
        let variant: String = b[..i]
            .iter()
            .chain(b[i + 1..].iter())
            .map(|&c| c as char)
            .collect();
        if variant.len() >= 2 && !out.contains(&variant) && variant != input {
            out.push(variant);
        }
    }
    out
}

pub fn insertion_variants(input: &str) -> Vec<String> {
    if input.len() < 3 || input.len() > 12 {
        return Vec::new();
    }
    let b = input.as_bytes();
    if !b.iter().all(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let n = b.len();
    let orig_first = pinyin::split_first_syllable(input)
        .map(|(s, _)| s)
        .unwrap_or("");
    let start_i = orig_first.len();
    let mut out: Vec<String> = Vec::new();
    let mut buf = [0u8; 16];
    for i in start_i..=n {
        buf[..i].copy_from_slice(&b[..i]);
        buf[i + 1..n + 1].copy_from_slice(&b[i..]);
        for letter in b'a'..=b'z' {
            buf[i] = letter;
            let Ok(cand) = core::str::from_utf8(&buf[..n + 1]) else {
                continue;
            };
            if !pinyin::is_complete_pinyin(cand) {
                continue;
            }
            if !orig_first.is_empty() {
                let same_first = pinyin::split_first_syllable(cand)
                    .map(|(f, _)| f)
                    .is_some_and(|f| f == orig_first);
                if !same_first {
                    continue;
                }
            }
            if !out.iter().any(|existing| existing == cand) {
                out.push(cand.to_string());
                if out.len() >= MAX_INSERT_VARIANTS {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_deletion_insertion_spelling_and_two_letter_variants() {
        assert!(nearby_keys_bytes('p').contains(&b'o'));
        assert!(may_need_correction("nihap"));
        assert!(!may_need_correction("a"));

        let corr = correction_variants("nihap");
        assert!(corr.iter().any(|v| v == "nihao"));
        let swap = correction_variants("logn");
        assert!(swap.iter().any(|v| v == "long"));

        let del = deletion_variants("zhongguoo");
        assert!(del.iter().any(|v| v == "zhongguo"));
        assert!(deletion_variants("ab").is_empty());

        let ins = insertion_variants("meiganxi");
        assert!(ins.len() <= MAX_INSERT_VARIANTS);
        assert!(ins.iter().any(|v| v == "meiguanxi"));

        assert!(spelling_variants("zagn").iter().any(|v| v == "zang"));
        assert!(spelling_variants("wia").iter().any(|v| v == "wai"));
        assert_eq!(two_letter_typo_variants("wp"), &[("wo", "我")]);
        assert_eq!(two_letter_typo_variants("lr"), &[("le", "了")]);
        assert_eq!(two_letter_typo_variants("dr"), &[("de", "的")]);
        assert!(two_letter_typo_variants("ab").is_empty());
    }
}
