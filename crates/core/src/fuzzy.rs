//! `#![no_std] + alloc` 模糊音模块（9 组独立开关 + 音节边界替换，零 `HashSet`）。

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::pinyin;

#[allow(dead_code)]
pub const FUZZY_NONE: u32 = 0;
pub const FUZZY_Z_ZH: u32 = 1 << 0;
pub const FUZZY_C_CH: u32 = 1 << 1;
pub const FUZZY_S_SH: u32 = 1 << 2;
pub const FUZZY_AN_ANG: u32 = 1 << 3;
pub const FUZZY_EN_ENG: u32 = 1 << 4;
pub const FUZZY_IN_ING: u32 = 1 << 5;
pub const FUZZY_N_L: u32 = 1 << 6;
pub const FUZZY_F_H: u32 = 1 << 7;
pub const FUZZY_R_L: u32 = 1 << 8;
pub const FUZZY_ALL: u32 = 0x1FF;

pub fn may_have_fuzzy_with_flags(input: &str, flags: u32) -> bool {
    let flags = flags & FUZZY_ALL;
    if flags == 0 || input.is_empty() {
        return false;
    }
    let bytes = input.as_bytes();
    if (flags & FUZZY_Z_ZH) != 0 && bytes.contains(&b'z') {
        return true;
    }
    if (flags & FUZZY_C_CH) != 0 && bytes.contains(&b'c') {
        return true;
    }
    if (flags & FUZZY_S_SH) != 0 && bytes.contains(&b's') {
        return true;
    }
    if (flags & FUZZY_AN_ANG) != 0 && input.contains("an") {
        return true;
    }
    if (flags & FUZZY_EN_ENG) != 0 && input.contains("en") {
        return true;
    }
    if (flags & FUZZY_IN_ING) != 0 && input.contains("in") {
        return true;
    }
    if (flags & FUZZY_N_L) != 0 && (bytes.contains(&b'n') || bytes.contains(&b'l')) {
        return true;
    }
    if (flags & FUZZY_F_H) != 0 && (bytes.contains(&b'f') || bytes.contains(&b'h')) {
        return true;
    }
    if (flags & FUZZY_R_L) != 0 && (bytes.contains(&b'r') || bytes.contains(&b'l')) {
        return true;
    }
    false
}

fn split_initial_final(syl: &str) -> (&str, &str) {
    if syl.starts_with("zh") || syl.starts_with("ch") || syl.starts_with("sh") {
        return (&syl[..2], &syl[2..]);
    }
    if let Some(&b) = syl.as_bytes().first()
        && matches!(
            b,
            b'b' | b'p'
                | b'm'
                | b'f'
                | b'd'
                | b't'
                | b'n'
                | b'l'
                | b'g'
                | b'k'
                | b'h'
                | b'j'
                | b'q'
                | b'x'
                | b'r'
                | b'z'
                | b'c'
                | b's'
                | b'y'
                | b'w'
        )
    {
        return (&syl[..1], &syl[1..]);
    }
    ("", syl)
}

fn push_if_valid_syllable(out: &mut Vec<String>, cand: String) {
    if pinyin::is_valid_syllable(&cand) && !out.contains(&cand) {
        out.push(cand);
    }
}

fn swap_final_suffix(fin: &str, long_sfx: &str, short_sfx: &str) -> Option<String> {
    if let Some(stem) = fin.strip_suffix(long_sfx) {
        Some(format!("{stem}{short_sfx}"))
    } else {
        fin.strip_suffix(short_sfx)
            .map(|stem| format!("{stem}{long_sfx}"))
    }
}

fn syllable_variants(syl: &str, flags: u32, out: &mut Vec<String>) {
    out.clear();
    if flags == 0 || syl.is_empty() {
        return;
    }
    let (ini, fin) = split_initial_final(syl);

    let mut try_swap_ini = |a: &str, b: &str| {
        let next = if ini == a {
            b
        } else if ini == b {
            a
        } else {
            return;
        };
        push_if_valid_syllable(out, format!("{next}{fin}"));
    };
    if (flags & FUZZY_Z_ZH) != 0 {
        try_swap_ini("z", "zh");
    }
    if (flags & FUZZY_C_CH) != 0 {
        try_swap_ini("c", "ch");
    }
    if (flags & FUZZY_S_SH) != 0 {
        try_swap_ini("s", "sh");
    }
    if (flags & FUZZY_N_L) != 0 {
        try_swap_ini("n", "l");
    }
    if (flags & FUZZY_F_H) != 0 {
        try_swap_ini("f", "h");
    }
    if (flags & FUZZY_R_L) != 0 {
        try_swap_ini("r", "l");
    }

    for (bit, long_sfx, short_sfx) in [
        (FUZZY_AN_ANG, "ang", "an"),
        (FUZZY_EN_ENG, "eng", "en"),
        (FUZZY_IN_ING, "ing", "in"),
    ] {
        if (flags & bit) != 0
            && let Some(new_fin) = swap_final_suffix(fin, long_sfx, short_sfx)
        {
            push_if_valid_syllable(out, format!("{ini}{new_fin}"));
        }
    }
}

fn push_unique_variant(
    variants: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    input: &str,
    cand: String,
) {
    if cand != input && seen.insert(cand.clone()) {
        variants.push(cand);
    }
}

pub fn fuzzy_variants_with_flags(input: &str, flags: u32) -> Vec<String> {
    let flags = flags & FUZZY_ALL;
    if flags == 0 || input.is_empty() {
        return Vec::new();
    }

    let mut variants = Vec::new();
    let mut seen = BTreeSet::new();
    let mut tmp = Vec::new();

    let mut stack_buf = [""; 16];
    let segmented_count = pinyin::split_syllables_into(input, &mut stack_buf);
    let long_seg: Option<Vec<&str>> = if segmented_count.is_none() && input.len() > 63 {
        pinyin::split_syllables_slices(input)
    } else {
        None
    };
    let syls: Option<&[&str]> = match (&segmented_count, &long_seg) {
        (Some(n), _) => Some(&stack_buf[..*n]),
        (None, Some(v)) => Some(v.as_slice()),
        _ => None,
    };

    if let Some(syls) = syls {
        for i in 0..syls.len() {
            syllable_variants(syls[i], flags, &mut tmp);
            for rep in &tmp {
                let mut joined = String::with_capacity(input.len() + 2);
                for (j, &s) in syls.iter().enumerate() {
                    joined.push_str(if j == i { rep.as_str() } else { s });
                }
                push_unique_variant(&mut variants, &mut seen, input, joined);
            }
        }
        return variants;
    }

    if input.len() <= 7 && input.bytes().all(|b| b.is_ascii_lowercase()) {
        syllable_variants(input, flags, &mut tmp);
        for cand in tmp.drain(..) {
            push_unique_variant(&mut variants, &mut seen, input, cand);
        }
    }
    variants
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_flags_and_variants_are_deduplicated_and_isolated() {
        assert!(!may_have_fuzzy_with_flags("zang", FUZZY_NONE));
        assert!(may_have_fuzzy_with_flags("zang", FUZZY_Z_ZH));
        assert!(!may_have_fuzzy_with_flags("bao", FUZZY_N_L));

        let v_z = fuzzy_variants_with_flags("zang", FUZZY_Z_ZH);
        assert!(v_z.iter().any(|v| v == "zhang"));
        assert!(!v_z.iter().any(|v| v == "zang"));

        let v_nl = fuzzy_variants_with_flags("nin", FUZZY_N_L | FUZZY_IN_ING);
        assert!(v_nl.iter().any(|v| v == "lin"));
        assert!(v_nl.iter().any(|v| v == "ning"));

        // 无重复项
        let mut sorted = v_nl.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), v_nl.len());
    }
}
