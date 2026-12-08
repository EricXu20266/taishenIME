//! 拼音音节切分与规范化（单真源重导出，实现已下沉至 `core_engine::pinyin`）。

pub use core_engine::pinyin::{
    VALID_SYLLABLES, complete_syllable_counts, hanzi_count, has_rare_hanzi,
    is_combo_syllable_plausible, is_complete_pinyin, is_hanzi, is_keyboard_run, is_pure_initials,
    is_rare_hanzi, is_valid_initials_prefix, is_valid_pinyin_prefix, is_valid_syllable,
    mixed_syllable_count, normalize_v, parse_delimited, short_pinyin_word_len,
    split_first_syllable, split_syllables_into, split_syllables_slices,
    split_variants_with_boundaries, syllable_split_variants, to_initial_full, to_initial_string,
};

pub fn all_syllables() -> &'static [&'static str] {
    VALID_SYLLABLES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_combo_syllable_gate() {
        // 完整拼音与错拼：放行
        assert!(is_combo_syllable_plausible("zhongguo"));
        assert!(is_combo_syllable_plausible("zhongguoo"));
        assert!(is_combo_syllable_plausible("dianjishiyong"));
        assert!(is_combo_syllable_plausible("huar"));
        // 混拼：含真音节，放行
        assert!(is_combo_syllable_plausible("nimzai"));
        assert!(is_combo_syllable_plausible("yaowoquz"));
        assert!(is_combo_syllable_plausible("heshenm"));
        assert!(is_combo_syllable_plausible("ganshm"));
        // 声母起头、音节为主导的混拼（bru→b+ru、zhyang→zh+yang、shurf→shu+r+f）
        assert!(is_combo_syllable_plausible("bru"));
        assert!(is_combo_syllable_plausible("zhyang"));
        assert!(is_combo_syllable_plausible("shurf"));
        // 键盘连打 / 纯声母：不从真实音节起头，拦截
        assert!(!is_combo_syllable_plausible("qwer"));
        assert!(!is_combo_syllable_plausible("sdfg"));
        assert!(!is_combo_syllable_plausible("wert"));
        assert!(!is_combo_syllable_plausible("zxcvb"));
        assert!(!is_combo_syllable_plausible("nhsj"));
        assert!(!is_combo_syllable_plausible("rgshni"));
        assert!(!is_combo_syllable_plausible("zg"));
    }

    #[test]
    fn test_keyboard_run() {
        // 键盘连打：拦
        assert!(is_keyboard_run("sdfg"));
        assert!(is_keyboard_run("qwer"));
        assert!(is_keyboard_run("wert"));
        assert!(is_keyboard_run("asdfg"));
        assert!(is_keyboard_run("zxcvb"));
        assert!(is_keyboard_run("zzz"));
        assert!(is_keyboard_run("qaz"));
        // 真实简拼：放行（含相邻对但连续段 < 3）
        assert!(!is_keyboard_run("cyl"));
        assert!(!is_keyboard_run("gyl"));
        assert!(!is_keyboard_run("aqsp"));
        assert!(!is_keyboard_run("xjzzy"));
        assert!(!is_keyboard_run("xdh"));
        assert!(!is_keyboard_run("tx"));
        assert!(!is_keyboard_run("rx"));
        assert!(!is_keyboard_run("gj"));
        assert!(!is_keyboard_run("gg"));
        assert!(!is_keyboard_run("nh"));
        assert!(!is_keyboard_run("zg"));
    }

    #[test]
    fn test_valid_prefix() {
        assert!(is_valid_pinyin_prefix("zh"));
        assert!(is_valid_pinyin_prefix("zho"));
        assert!(is_valid_pinyin_prefix("zhon"));
        assert!(is_valid_pinyin_prefix("zhong"));
        assert!(!is_valid_pinyin_prefix("zzz"));
    }

    #[test]
    fn test_valid_syllable() {
        assert!(is_valid_syllable("zhong"));
        assert!(is_valid_syllable("ni"));
        assert!(is_valid_syllable("hao"));
        assert!(!is_valid_syllable("zho"));
        // 词库实际使用、旧表遗漏的边缘音节（2026-12-05 修复）
        for syl in ["lo", "dia", "fiao"] {
            assert!(is_valid_syllable(syl), "词库音节 {syl} 必须合法");
        }
        // 靠 di+a / ce+i 兜底切分的旧行为不再成立：dia 必须整体单音节
        assert_eq!(split_first_syllable("dia"), Some(("dia", "")));
        assert_eq!(split_first_syllable("lo"), Some(("lo", "")));
    }

    #[test]
    fn test_normalize_v_ue_to_ve() {
        // 用户习惯 u 代 ü：lue→lve（略）、nue→nve（虐）
        assert_eq!(normalize_v("lue"), "lve");
        assert_eq!(normalize_v("nue"), "nve");
        assert_eq!(normalize_v("lueshuo"), "lveshuo");
        assert_eq!(normalize_v("zhanlue"), "zhanlve");
        assert_eq!(normalize_v("nuedai"), "nvedai");
        // 既有规则不受影响
        assert_eq!(normalize_v("qv"), "qu");
        assert_eq!(normalize_v("jv"), "ju");
        assert_eq!(normalize_v("xvqu"), "xuqu");
        assert_eq!(normalize_v("nv"), "nv");
        assert_eq!(normalize_v("lv"), "lv");
        assert_eq!(normalize_v("vip"), "vip");
        // lu/nu 不误伤
        assert_eq!(normalize_v("lu"), "lu");
        assert_eq!(normalize_v("nu"), "nu");
        assert_eq!(normalize_v("luo"), "luo");
    }

    #[test]
    fn test_split_first() {
        let (first, rest) = split_first_syllable("zhongguo").unwrap();
        assert_eq!(first, "zhong");
        assert_eq!(rest, "guo");
    }

    #[test]
    fn test_ambiguous_complete_path() {
        let (first, rest) = split_first_syllable("rengongzhineng").unwrap();
        assert_eq!(first, "ren");
        assert_eq!(rest, "gongzhineng");
        assert_eq!(to_initial_string("rengongzhineng"), "rgzn");
    }

    #[test]
    fn test_to_initial_string() {
        assert_eq!(to_initial_string("zhongguo"), "zg");
        assert_eq!(to_initial_string("women"), "wm");
        assert_eq!(to_initial_string("nihaoshijie"), "nhsj");
        assert_eq!(to_initial_string("ai"), "a");
        assert_eq!(to_initial_string("shichang"), "sc");
        // V0.5.2：中英混词逐字符兜底（b站→bz、up主→upz、emo→em、C位→cw、yyds→yyds）
        assert_eq!(to_initial_string("bzhan"), "bz");
        assert_eq!(to_initial_string("upzhu"), "upz");
        assert_eq!(to_initial_string("emo"), "em");
        assert_eq!(to_initial_string("cwei"), "cw");
        assert_eq!(to_initial_string("yyds"), "yyds");
    }

    #[test]
    fn test_trie_and_zero_alloc_split_equivalence() {
        for &syl in VALID_SYLLABLES {
            assert!(is_valid_syllable(syl), "syllable {syl} must be valid");
            for i in 1..=syl.len() {
                assert!(
                    is_valid_pinyin_prefix(&syl[..i]),
                    "prefix {} must be valid",
                    &syl[..i]
                );
            }
        }
        assert!(is_valid_pinyin_prefix(""));
        assert!(!is_valid_syllable(""));
        assert!(!is_valid_syllable("中文"));
        assert!(!is_valid_pinyin_prefix("中文"));

        let samples = [
            "",
            "a",
            "zhong",
            "zhongguo",
            "zhongguorenmin",
            "rengongzhineng",
            "xian",
            "xianzai",
            "yuan",
            "jintiantianqi",
            "womenyiqi",
            "zhegewomende",
            "zhchsh",
            "hello",
            "nihao123",
            "A",
            "中文",
            "ni好",
            // > 63 字节 / > 16 音节超长串
            "zhonghuarenmingongheguozhonghuarenmingongheguozhonghuarenmingongheguo",
            "aiaiaiaiaiaiaiaiaiaiaiaiaiaiaiaiai",
        ];

        for &s in &samples {
            let mut expected = Vec::new();
            let mut rest = s;
            let mut ok = !s.is_empty();
            while !rest.is_empty() {
                match split_first_syllable(rest) {
                    Some((syl, tail)) => {
                        expected.push(syl);
                        rest = tail;
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            assert_eq!(
                is_complete_pinyin(s),
                ok,
                "is_complete_pinyin mismatch on {s:?}"
            );

            let mut buf = [""; 16];
            let fast = split_syllables_into(s, &mut buf);
            let slices = split_syllables_slices(s);
            if ok {
                assert_eq!(
                    slices.as_deref(),
                    Some(expected.as_slice()),
                    "split_syllables_slices mismatch on {s:?}"
                );
                if s.len() <= 63 && expected.len() <= 16 {
                    assert_eq!(fast, Some(expected.len()), "fast count mismatch on {s:?}");
                    assert_eq!(&buf[..fast.unwrap()], expected.as_slice());
                } else {
                    assert_eq!(fast, None);
                }
            } else if s.is_empty() {
                assert_eq!(fast, Some(0));
                assert_eq!(slices.as_deref(), Some([].as_slice()));
            } else {
                assert_eq!(fast, None);
            }
        }
    }
}
