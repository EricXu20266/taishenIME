//! 智能键盘纠错（单真源重导出，实现已下沉至 `core_engine::correction`）。

use std::collections::HashMap;
use std::sync::OnceLock;

pub use core_engine::correction::{
    MAX_INSERT_VARIANTS, correction_variants, deletion_variants, insertion_variants,
    may_need_correction, nearby_keys_bytes, spelling_variants, two_letter_typo_variants,
};

pub fn nearby_keys(ch: char) -> Vec<char> {
    nearby_keys_bytes(ch).iter().map(|&b| b as char).collect()
}

pub fn nearby_map() -> &'static HashMap<char, Vec<char>> {
    static MAP: OnceLock<HashMap<char, Vec<char>>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for b in b'a'..=b'z' {
            let c = b as char;
            m.insert(c, nearby_keys(c));
        }
        m
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nearby_keys() {
        // l 相邻：k、o、p（同行）+ 上方 o/p（row1）
        let l_near = nearby_keys('l');
        assert!(l_near.contains(&'k'), "l 相邻应含 k, got {l_near:?}");
        // o 相邻：i、p
        let o_near = nearby_keys('o');
        assert!(
            o_near.contains(&'i') && o_near.contains(&'p'),
            "o 相邻应含 i,p, got {o_near:?}"
        );
        // n 相邻：b、m（同行）+ 上方 h/j（row2）
        let n_near = nearby_keys('n');
        assert!(
            n_near.contains(&'b') && n_near.contains(&'m'),
            "n 相邻应含 b,m, got {n_near:?}"
        );
        assert!(
            n_near.contains(&'h'),
            "n 上方应含 h（斜邻）, got {n_near:?}"
        );
    }

    #[test]
    fn test_correction_swap_logn_to_long() {
        // logn → 相邻交换 n/g → long
        let variants = correction_variants("logn");
        assert!(
            variants.iter().any(|v| v == "long"),
            "logn 应生成 long 变体, got {variants:?}"
        );
    }

    #[test]
    fn test_correction_replace_nihap_to_nihao() {
        // nihap → p 误触（o 相邻）→ nihao
        let variants = correction_variants("nihap");
        assert!(
            variants.iter().any(|v| v == "nihao"),
            "nihap 应生成 nihao 变体, got {variants:?}"
        );
    }

    #[test]
    fn test_correction_tail_key_not_truncated_jiucup() {
        // P1-A3：词尾错键不得被 MAX_VARIANTS=24 从左截断
        for (typo, expected) in [
            ("jiucup", "jiucuo"),
            ("shurufs", "shurufa"),
            ("mingtisn", "mingtian"),
            ("pengyoi", "pengyou"),
            ("diannso", "diannao"),
            ("zhpngguo", "zhongguo"),
        ] {
            let variants = correction_variants(typo);
            assert!(
                variants.iter().any(|v| v == expected),
                "{typo} 应生成 {expected}, got {variants:?}"
            );
        }
    }

    #[test]
    fn test_spelling_tia_to_tai_and_two_letter_whitelist() {
        let v = spelling_variants("tia");
        assert!(v.iter().any(|s| s == "tai"), "tia 应纠为 tai, got {v:?}");
        assert_eq!(two_letter_typo_variants("lr"), &[("le", "了")]);
        assert_eq!(two_letter_typo_variants("dr"), &[("de", "的")]);
        assert_eq!(two_letter_typo_variants("wp"), &[("wo", "我")]);
        assert!(two_letter_typo_variants("ni").is_empty());
    }

    #[test]
    fn test_correction_short_input_no_variants() {
        // 短输入不纠错（误伤率高）
        assert!(correction_variants("ni").is_empty());
    }

    #[test]
    fn test_correction_no_duplicate() {
        let variants = correction_variants("nihao");
        let mut dedup = variants.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(variants.len(), dedup.len(), "不应有重复变体");
    }

    #[test]
    fn test_may_need_correction() {
        assert!(may_need_correction("logn"));
        assert!(may_need_correction("nihap"));
        assert!(!may_need_correction("ni"));
        assert!(!may_need_correction(""));
    }

    // ── V0.3.x 拼写纠错（对标 rime-ice derive 规则）──

    #[test]
    fn test_spelling_wia_to_wai() {
        let v = spelling_variants("wia");
        assert!(v.iter().any(|s| s == "wai"), "wia 应纠为 wai, got {v:?}");
    }

    #[test]
    fn test_spelling_hzi_to_zhi() {
        let v = spelling_variants("hzi");
        assert!(v.iter().any(|s| s == "zhi"), "hzi 应纠为 zhi, got {v:?}");
    }

    #[test]
    fn test_spelling_zih_to_zhi() {
        let v = spelling_variants("zih");
        assert!(v.iter().any(|s| s == "zhi"), "zih 应纠为 zhi, got {v:?}");
    }

    #[test]
    fn test_spelling_lng_variants() {
        let v = spelling_variants("lng");
        for expected in ["lang", "leng", "ling", "long"] {
            assert!(
                v.iter().any(|s| s == expected),
                "lng 应含 {expected}, got {v:?}"
            );
        }
    }

    #[test]
    fn test_spelling_do_variants() {
        let v = spelling_variants("do");
        assert!(
            v.iter().any(|s| s == "dou") && v.iter().any(|s| s == "dong"),
            "do 应纠为 dou/dong, got {v:?}"
        );
    }

    #[test]
    fn test_spelling_ten_to_teng() {
        let v = spelling_variants("ten");
        assert!(v.iter().any(|s| s == "teng"), "ten 应纠为 teng, got {v:?}");
    }

    #[test]
    fn test_spelling_agn_to_ang() {
        let v = spelling_variants("zagn");
        assert!(v.iter().any(|s| s == "zang"), "zagn 应纠为 zang, got {v:?}");
    }

    #[test]
    fn test_spelling_english_safe() {
        // 英文单词不产生拼写变体（模式是拼音特有的）
        assert!(spelling_variants("hello").is_empty());
        assert!(spelling_variants("world").is_empty());
        assert!(spelling_variants("welcome").is_empty());
    }

    // ── V0.4.4 多打字母容错（删除变体）──

    #[test]
    fn test_deletion_weom_to_wom() {
        let v = deletion_variants("weom");
        assert!(
            v.iter().any(|s| s == "wom"),
            "weom 应含删除变体 wom, got {v:?}"
        );
        // 4 个字符 → 4 个变体
        assert_eq!(v.len(), 4, "weom 应产生 4 个删除变体");
    }

    #[test]
    fn test_deletion_too_short() {
        // 2 字符不生成变体（误伤高）
        assert!(deletion_variants("wo").is_empty());
    }

    #[test]
    fn test_deletion_zhongg_to_zhong() {
        let v = deletion_variants("zhongg");
        assert!(
            v.iter().any(|s| s == "zhong"),
            "zhongg 应含删除变体 zhong, got {v:?}"
        );
    }

    // ── V0.5.x 漏打字母容错（插入变体）──

    #[test]
    fn test_insertion_meiganxi_to_meiguanxi() {
        // 没关系：gan 漏打 u → guan
        let v = insertion_variants("meiganxi");
        assert!(
            v.iter().any(|s| s == "meiguanxi"),
            "meiganxi 应含 meiguanxi, got {v:?}"
        );
        assert!(v.len() <= MAX_INSERT_VARIANTS);
        assert!(
            v.iter().all(|s| crate::pinyin::is_complete_pinyin(s)),
            "插入变体必须能完整切分, got {v:?}"
        );
    }

    #[test]
    fn test_insertion_bounds() {
        // 短串不纠（误伤高）
        assert!(insertion_variants("ni").is_empty());
        // 超长不纠（整句输入，代价高）
        assert!(insertion_variants("zhonghuarenmingongheguo").is_empty());
        // 非字母不纠
        assert!(insertion_variants("ni3hao").is_empty());
    }

    #[test]
    fn test_insertion_variants_matches_naive_reference() {
        fn naive(input: &str) -> Vec<String> {
            if input.len() < 3
                || input.len() > 12
                || !input.bytes().all(|c| c.is_ascii_alphabetic())
            {
                return Vec::new();
            }
            let b = input.as_bytes();
            let orig_first = crate::pinyin::split_first_syllable(input)
                .map(|(s, _)| s)
                .unwrap_or("");
            let mut out = Vec::new();
            for i in 0..=b.len() {
                for letter in b'a'..=b'z' {
                    let mut v = Vec::with_capacity(b.len() + 1);
                    v.extend_from_slice(&b[..i]);
                    v.push(letter);
                    v.extend_from_slice(&b[i..]);
                    let s = String::from_utf8(v).unwrap();
                    if !crate::pinyin::is_complete_pinyin(&s) {
                        continue;
                    }
                    if !orig_first.is_empty()
                        && crate::pinyin::split_first_syllable(&s).map(|(f, _)| f)
                            != Some(orig_first)
                    {
                        continue;
                    }
                    if !out.contains(&s) {
                        out.push(s);
                        if out.len() >= MAX_INSERT_VARIANTS {
                            return out;
                        }
                    }
                }
            }
            out
        }

        for sample in [
            "meiganxi",
            "shenm",
            "guor",
            "zhongguor",
            "zhegeweomende",
            "anli",
        ] {
            let mut got = insertion_variants(sample);
            let mut exp = naive(sample);
            got.sort();
            exp.sort();
            assert_eq!(got, exp, "insertion_variants parity mismatch on {sample}");
        }
    }
}
