//! `#![no_std] + alloc` 双拼多方案编解码模块（微软 mspy / 小鹤 flypy / 搜狗 sogou / 自然码 zrm）。
//!
//! 从 `engine/src/shuangpin.rs` 下沉至 `crates/core`，零 `std`、零 `HashMap`、零浮点，
//! 供 `core::pipeline` 与 `core::step` 在全平台共享唯一双拼语义。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::pinyin;

/// 单字母声母集合
const SINGLE_SHENGMU: &str = "bpmfdtnlgkhjqxrzcsyw";

/// 双拼方案定义
pub struct Scheme {
    /// 方案 ID（配置用）：mspy/flypy/sogou/zrm
    pub id: &'static str,
    /// 声母 zh/ch/sh → 键
    pub shengmu: &'static [(&'static str, char)],
    /// 韵母 → 键（正向：全拼→双拼）
    pub yunmu_to_key: &'static [(&'static str, char)],
    /// 键 → 韵母列表（反向，一键可多韵母）
    pub key_to_yunmu: &'static [(char, &'static [&'static str])],
}

/// 声母表（zh/ch/sh 映射，微软系通用）
const SM_MS: &[(&str, char)] = &[("zh", 'v'), ("ch", 'i'), ("sh", 'u')];

// ── 微软 / 搜狗双拼（mspy / sogou，二者键位完全相同）──
const MS_Y2K: &[(&str, char)] = &[
    ("a", 'a'),
    ("ai", 'l'),
    ("an", 'j'),
    ("ang", 'h'),
    ("ao", 'k'),
    ("e", 'e'),
    ("ei", 'z'),
    ("en", 'f'),
    ("eng", 'g'),
    ("er", 'r'),
    ("i", 'i'),
    ("ia", 'w'),
    ("ian", 'm'),
    ("iang", 'd'),
    ("iao", 'c'),
    ("ie", 'x'),
    ("in", 'n'),
    ("ing", ';'),
    ("iong", 's'),
    ("iu", 'q'),
    ("o", 'o'),
    ("ong", 's'),
    ("ou", 'b'),
    ("u", 'u'),
    ("ua", 'w'),
    ("uai", 'y'),
    ("uan", 'r'),
    ("uang", 'd'),
    ("ue", 't'),
    ("ui", 'v'),
    ("un", 'p'),
    ("uo", 'o'),
    ("v", 'y'),
    ("ve", 't'),
];
const MS_K2Y: &[(char, &[&str])] = &[
    ('a', &["a"]),
    ('b', &["ou"]),
    ('c', &["iao"]),
    ('d', &["iang", "uang"]),
    ('e', &["e"]),
    ('f', &["en"]),
    ('g', &["eng"]),
    ('h', &["ang"]),
    ('i', &["i"]),
    ('j', &["an"]),
    ('k', &["ao"]),
    ('l', &["ai"]),
    ('m', &["ian"]),
    ('n', &["in"]),
    ('o', &["o", "uo"]),
    ('p', &["un"]),
    ('q', &["iu"]),
    ('r', &["er", "uan"]),
    ('s', &["ong", "iong"]),
    ('t', &["ue", "ve"]),
    ('u', &["u"]),
    ('v', &["ui", "ve", "ue"]),
    ('w', &["ia", "ua"]),
    ('x', &["ie"]),
    ('y', &["uai", "v"]),
    ('z', &["ei"]),
    (';', &["ing"]),
];

// ── 小鹤双拼（flypy）──
const FY_Y2K: &[(&str, char)] = &[
    ("a", 'a'),
    ("ai", 'd'),
    ("an", 'j'),
    ("ang", 'h'),
    ("ao", 'c'),
    ("e", 'e'),
    ("ei", 'w'),
    ("en", 'f'),
    ("eng", 'g'),
    ("er", 'r'),
    ("i", 'i'),
    ("ia", 'x'),
    ("ian", 'm'),
    ("iang", 'l'),
    ("iao", 'n'),
    ("ie", 'p'),
    ("in", 'b'),
    ("ing", 'k'),
    ("iong", 's'),
    ("iu", 'q'),
    ("o", 'o'),
    ("ong", 's'),
    ("ou", 'z'),
    ("u", 'u'),
    ("ua", 'x'),
    ("uai", 'k'),
    ("uan", 'r'),
    ("uang", 'l'),
    ("ue", 't'),
    ("ui", 'v'),
    ("un", 'y'),
    ("uo", 'o'),
    ("v", 'v'),
    ("ve", 't'),
];
const FY_K2Y: &[(char, &[&str])] = &[
    ('a', &["a"]),
    ('b', &["in"]),
    ('c', &["ao"]),
    ('d', &["ai"]),
    ('e', &["e"]),
    ('f', &["en"]),
    ('g', &["eng"]),
    ('h', &["ang"]),
    ('i', &["i"]),
    ('j', &["an"]),
    ('k', &["ing", "uai"]),
    ('l', &["iang", "uang"]),
    ('m', &["ian"]),
    ('n', &["iao"]),
    ('o', &["o", "uo"]),
    ('p', &["ie"]),
    ('q', &["iu"]),
    ('r', &["er", "uan"]),
    ('s', &["ong", "iong"]),
    ('t', &["ue", "ve"]),
    ('u', &["u"]),
    ('v', &["ui", "v"]),
    ('w', &["ei"]),
    ('x', &["ia", "ua"]),
    ('y', &["un"]),
    ('z', &["ou"]),
];

// ── 自然码（zrm）──
const ZR_Y2K: &[(&str, char)] = &[
    ("a", 'a'),
    ("ai", 'l'),
    ("an", 'j'),
    ("ang", 'h'),
    ("ao", 'k'),
    ("e", 'e'),
    ("ei", 'z'),
    ("en", 'f'),
    ("eng", 'g'),
    ("er", 'r'),
    ("i", 'i'),
    ("ia", 'w'),
    ("ian", 'm'),
    ("iang", 'd'),
    ("iao", 'c'),
    ("ie", 'x'),
    ("in", 'n'),
    ("ing", 'y'),
    ("iong", 's'),
    ("iu", 'q'),
    ("o", 'o'),
    ("ong", 's'),
    ("ou", 'b'),
    ("u", 'u'),
    ("ua", 'w'),
    ("uai", 'y'),
    ("uan", 'r'),
    ("uang", 'd'),
    ("ue", 't'),
    ("ui", 'v'),
    ("un", 'p'),
    ("uo", 'o'),
    ("v", 'v'),
    ("ve", 't'),
];
const ZR_K2Y: &[(char, &[&str])] = &[
    ('a', &["a"]),
    ('b', &["ou"]),
    ('c', &["iao"]),
    ('d', &["iang", "uang"]),
    ('e', &["e"]),
    ('f', &["en"]),
    ('g', &["eng"]),
    ('h', &["ang"]),
    ('i', &["i"]),
    ('j', &["an"]),
    ('k', &["ao"]),
    ('l', &["ai"]),
    ('m', &["ian"]),
    ('n', &["in"]),
    ('o', &["o", "uo"]),
    ('p', &["un"]),
    ('q', &["iu"]),
    ('r', &["er", "uan"]),
    ('s', &["ong", "iong"]),
    ('t', &["ue", "ve"]),
    ('u', &["u"]),
    ('v', &["ui", "v"]),
    ('w', &["ia", "ua"]),
    ('x', &["ie"]),
    ('y', &["ing", "uai"]),
    ('z', &["ei"]),
];

/// 方案表（紫光/加加映射到微软表）
pub static SCHEMES: &[Scheme] = &[
    Scheme {
        id: "mspy",
        shengmu: SM_MS,
        yunmu_to_key: MS_Y2K,
        key_to_yunmu: MS_K2Y,
    },
    Scheme {
        id: "flypy",
        shengmu: SM_MS,
        yunmu_to_key: FY_Y2K,
        key_to_yunmu: FY_K2Y,
    },
    Scheme {
        id: "sogou",
        shengmu: SM_MS,
        yunmu_to_key: MS_Y2K,
        key_to_yunmu: MS_K2Y,
    },
    Scheme {
        id: "zrm",
        shengmu: SM_MS,
        yunmu_to_key: ZR_Y2K,
        key_to_yunmu: ZR_K2Y,
    },
];

/// 按数值编号取双拼方案（0=mspy, 1=flypy, 2=sogou, 3=zrm, 4/5=ziguang/jiajia→mspy）。
pub fn scheme_by_index(idx: u8) -> &'static Scheme {
    match idx {
        1 => &SCHEMES[1],
        2 => &SCHEMES[2],
        3 => &SCHEMES[3],
        _ => &SCHEMES[0],
    }
}

/// 按 ID 查找方案（ziguang/jiajia 别名映射到 mspy）。
#[allow(dead_code)]
pub fn find_scheme(id: &str) -> Option<&'static Scheme> {
    match id {
        "ziguang" | "jiajia" => SCHEMES.iter().find(|s| s.id == "mspy"),
        _ => SCHEMES.iter().find(|s| s.id == id),
    }
}

/// 是否为双拼模式下的合法声母键（v/i/u = zh/ch/sh，其余单声母）
fn is_shengmu_key(c: char) -> bool {
    c == 'v' || c == 'i' || c == 'u' || SINGLE_SHENGMU.contains(c)
}

/// 双拼解码后的音节格：每个已完成 2 键槽位保留全部合法全拼音节分支（单键多韵母不丢弃），
/// 若输入为奇数键则额外保留末尾声母提示（`v→zh`、`i→ch`、`u→sh`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShuangpinLattice {
    pub slots: Vec<Vec<String>>,
    pub tail_initial: Option<String>,
}

impl ShuangpinLattice {
    pub fn primary_syllables(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter_map(|opts| opts.first().cloned())
            .collect()
    }

    pub fn primary_joined(&self) -> String {
        self.primary_syllables().concat()
    }

    pub fn primary_delimited(&self) -> String {
        self.primary_syllables().join("'")
    }

    pub fn primary_boundaries(&self) -> Vec<usize> {
        let mut bounds = Vec::with_capacity(self.slots.len().saturating_sub(1));
        let mut off = 0usize;
        for (idx, opts) in self.slots.iter().enumerate() {
            if let Some(syl) = opts.first() {
                off += syl.len();
                if idx + 1 < self.slots.len() {
                    bounds.push(off);
                }
            }
        }
        bounds
    }

    pub fn expand_paths(&self, limit: usize) -> Vec<(String, Vec<usize>, Vec<String>)> {
        if self.slots.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut out: Vec<(String, Vec<usize>, Vec<String>)> = Vec::new();
        let mut chosen: Vec<&str> = Vec::with_capacity(self.slots.len());
        fn dfs<'a>(
            slots: &'a [Vec<String>],
            idx: usize,
            chosen: &mut Vec<&'a str>,
            out: &mut Vec<(String, Vec<usize>, Vec<String>)>,
            limit: usize,
        ) {
            if out.len() >= limit {
                return;
            }
            if idx == slots.len() {
                let mut joined = String::new();
                let mut bounds = Vec::with_capacity(chosen.len().saturating_sub(1));
                let mut syls = Vec::with_capacity(chosen.len());
                for (i, &s) in chosen.iter().enumerate() {
                    joined.push_str(s);
                    syls.push(s.to_string());
                    if i + 1 < chosen.len() {
                        bounds.push(joined.len());
                    }
                }
                out.push((joined, bounds, syls));
                return;
            }
            for opt in &slots[idx] {
                chosen.push(opt.as_str());
                dfs(slots, idx + 1, chosen, out, limit);
                chosen.pop();
                if out.len() >= limit {
                    return;
                }
            }
        }
        dfs(&self.slots, 0, &mut chosen, &mut out, limit);
        out
    }
}

fn zero_initial_ae_pair(sheng_key: char, yun_key: char) -> Option<&'static str> {
    match (sheng_key, yun_key) {
        ('a', 'a') => Some("a"),
        ('a', 'i') => Some("ai"),
        ('a', 'n') => Some("an"),
        ('a', 'h') => Some("ang"),
        ('a', 'o') => Some("ao"),
        ('e', 'e') => Some("e"),
        ('e', 'i') => Some("ei"),
        ('e', 'n') => Some("en"),
        ('e', 'g') => Some("eng"),
        ('e', 'r') => Some("er"),
        _ => None,
    }
}

pub fn initial_key_to_prefix(c: char) -> String {
    match c {
        'v' => "zh".to_string(),
        'i' => "ch".to_string(),
        'u' => "sh".to_string(),
        _ => c.to_string(),
    }
}

impl Scheme {
    #[allow(dead_code)]
    pub fn encode(&self, syllable: &str) -> Option<String> {
        if syllable.is_empty() {
            return None;
        }
        let (sheng, yun) = self.split(syllable);
        let mut code = String::with_capacity(2);
        if sheng.is_empty() {
            code.push('o');
        } else {
            match self.shengmu.iter().find(|(s, _)| *s == sheng) {
                Some((_, c)) => code.push(*c),
                None => code.push(sheng.chars().next()?),
            }
        }
        match self.yunmu_to_key.iter().find(|(y, _)| *y == yun) {
            Some((_, c)) => code.push(*c),
            None => code.push(yun.chars().next()?),
        }
        Some(code)
    }

    #[allow(dead_code)]
    pub fn split<'a>(&self, syllable: &'a str) -> (&'a str, &'a str) {
        for (sheng, _) in self.shengmu {
            if syllable.starts_with(sheng) && syllable.len() > sheng.len() {
                return (sheng, &syllable[sheng.len()..]);
            }
        }
        if syllable.len() > 1 {
            let first = &syllable[..1];
            if SINGLE_SHENGMU.contains(first) {
                return (first, &syllable[1..]);
            }
        }
        ("", syllable)
    }

    pub fn decode(&self, code: &str) -> Vec<String> {
        let chars: Vec<char> = code.chars().collect();
        let mut result = Vec::new();

        if chars.len() == 1 {
            let c = chars[0];
            if let Some(yunmus) = self.key_to_yunmu.iter().find(|(k, _)| *k == c) {
                for y in yunmus.1 {
                    result.push((*y).to_string());
                }
            }
            match c {
                'v' => result.push("zh".to_string()),
                'i' => result.push("ch".to_string()),
                'u' => result.push("sh".to_string()),
                _ => {
                    if SINGLE_SHENGMU.contains(c) {
                        result.push(c.to_string());
                    }
                }
            }
            return result;
        }

        if chars.len() == 2 {
            let (sheng_key, yun_key) = (chars[0], chars[1]);
            if sheng_key == 'o' {
                if let Some(yunmus) = self.key_to_yunmu.iter().find(|(k, _)| *k == yun_key) {
                    for y in yunmus.1 {
                        result.push((*y).to_string());
                    }
                }
                if yun_key == 'u'
                    && matches!(self.id, "flypy" | "zrm")
                    && !result.iter().any(|s| s == "ou")
                {
                    result.push("ou".to_string());
                }
                return result;
            }
            if matches!(self.id, "flypy" | "zrm")
                && let Some(zero_syl) = zero_initial_ae_pair(sheng_key, yun_key)
            {
                result.push(zero_syl.to_string());
                return result;
            }
            if !is_shengmu_key(sheng_key) {
                return result;
            }
            let sheng_owned: String = match sheng_key {
                'v' => "zh".to_string(),
                'i' => "ch".to_string(),
                'u' => "sh".to_string(),
                _ => sheng_key.to_string(),
            };
            if let Some(yunmus) = self.key_to_yunmu.iter().find(|(k, _)| *k == yun_key) {
                for y in yunmus.1 {
                    result.push(format!("{sheng_owned}{y}"));
                }
            }
            return result;
        }

        result
    }

    pub fn decode_pair_valid(&self, code: &str) -> Vec<String> {
        let mut valid: Vec<String> = Vec::new();
        for raw in self.decode(code) {
            let norm = pinyin::normalize_v(&raw);
            if pinyin::is_valid_syllable(&norm) && !valid.iter().any(|s| s == &norm) {
                valid.push(norm);
            }
        }
        valid
    }

    pub fn decode_lattice(&self, input: &str) -> Option<ShuangpinLattice> {
        let chars: Vec<char> = input.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let pairs_len = chars.len() / 2 * 2;
        let mut slots: Vec<Vec<String>> = Vec::with_capacity(pairs_len / 2);
        let mut i = 0;
        while i < pairs_len {
            let pair: String = chars[i..i + 2].iter().collect();
            let valid = self.decode_pair_valid(&pair);
            if valid.is_empty() {
                return None;
            }
            slots.push(valid);
            i += 2;
        }
        let tail_initial = if pairs_len < chars.len() {
            Some(initial_key_to_prefix(chars[pairs_len]))
        } else {
            None
        };
        Some(ShuangpinLattice {
            slots,
            tail_initial,
        })
    }

    pub fn uses_semicolon(&self) -> bool {
        self.key_to_yunmu.iter().any(|(k, _)| *k == ';')
    }

    #[allow(dead_code)]
    pub fn decode_string(&self, input: &str) -> Vec<String> {
        let mut results = vec![String::new()];
        let chars: Vec<char> = input.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let end = (i + 2).min(chars.len());
            let code: String = chars[i..end].iter().collect();
            let options = if end - i == 2 {
                let valid = self.decode_pair_valid(&code);
                if valid.is_empty() {
                    self.decode(&code)
                } else {
                    valid
                }
            } else {
                self.decode(&code)
            };
            if options.is_empty() {
                return Vec::new();
            }
            let mut next = Vec::new();
            for prefix in &results {
                for opt in &options {
                    next.push(format!("{prefix}{opt}"));
                    if next.len() >= 64 {
                        break;
                    }
                }
                if next.len() >= 64 {
                    break;
                }
            }
            results = next;
            i = end;
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms() -> &'static Scheme {
        find_scheme("mspy").unwrap()
    }
    fn fy() -> &'static Scheme {
        find_scheme("flypy").unwrap()
    }
    fn sg() -> &'static Scheme {
        find_scheme("sogou").unwrap()
    }
    fn zr() -> &'static Scheme {
        find_scheme("zrm").unwrap()
    }

    #[test]
    fn every_syllable_round_trips_across_all_schemes() {
        for id in ["mspy", "sogou", "flypy", "zrm"] {
            let s = find_scheme(id).unwrap();
            for &syl in pinyin::VALID_SYLLABLES {
                let code = s
                    .encode(syl)
                    .unwrap_or_else(|| panic!("{id}: {syl} 编不出双拼码"));
                let decoded = s.decode_string(&code);
                assert!(
                    decoded.iter().any(|d| d == syl),
                    "{id}: {syl} -> {code} 解出 {decoded:?}"
                );
            }
        }
    }

    #[test]
    fn golden_vectors_and_lattice() {
        assert_eq!(ms().encode("zhong").as_deref(), Some("vs"));
        assert_eq!(ms().encode("xing").as_deref(), Some("x;"));
        assert!(ms().uses_semicolon());
        assert!(sg().uses_semicolon());
        assert!(!fy().uses_semicolon());
        assert!(!zr().uses_semicolon());

        let lat = ms().decode_lattice("jntmtmqivfhk").expect("mspy lattice");
        assert_eq!(
            lat.primary_syllables(),
            vec!["jin", "tian", "tian", "qi", "zhen", "hao"]
        );
        assert_eq!(lat.primary_delimited(), "jin'tian'tian'qi'zhen'hao");
        assert!(lat.tail_initial.is_none());

        let fy_xian = fy().decode_lattice("xian").expect("flypy xian");
        assert_eq!(fy_xian.primary_syllables(), vec!["xi", "an"]);
        assert_eq!(fy_xian.primary_boundaries(), vec![2]);
    }
}
