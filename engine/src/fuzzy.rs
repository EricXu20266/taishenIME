//! 模糊音变体生成（单真源重导出，实现已下沉至 `core_engine::fuzzy`）。

pub use core_engine::fuzzy::{
    FUZZY_ALL, FUZZY_AN_ANG, FUZZY_C_CH, FUZZY_EN_ENG, FUZZY_F_H, FUZZY_IN_ING, FUZZY_N_L,
    FUZZY_NONE, FUZZY_R_L, FUZZY_S_SH, FUZZY_Z_ZH, fuzzy_variants_with_flags,
    may_have_fuzzy_with_flags,
};

pub fn may_have_fuzzy(input: &str) -> bool {
    may_have_fuzzy_with_flags(input, FUZZY_ALL)
}

pub fn fuzzy_variants(input: &str) -> Vec<String> {
    fuzzy_variants_with_flags(input, FUZZY_ALL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_may_have_fuzzy() {
        assert!(may_have_fuzzy("zang"));
        assert!(may_have_fuzzy("zhong"));
        assert!(may_have_fuzzy("nin"));
        assert!(!may_have_fuzzy("uoq"));
        assert!(!may_have_fuzzy_with_flags("zang", FUZZY_NONE));
    }

    #[test]
    fn test_q2_audit_zhang_and_fan_boundaries() {
        let zhang = fuzzy_variants("zhang");
        assert!(zhang.contains(&"zang".to_string()), "got {zhang:?}");
        assert!(zhang.contains(&"zhan".to_string()), "got {zhang:?}");
        assert!(!zhang.contains(&"zhhang".to_string()), "got {zhang:?}");
        assert!(!zhang.contains(&"zhangg".to_string()), "got {zhang:?}");
        assert!(!zhang.contains(&"zhalg".to_string()), "got {zhang:?}");

        let fan = fuzzy_variants("fan");
        assert!(fan.contains(&"fang".to_string()), "got {fan:?}");
        assert!(fan.contains(&"han".to_string()), "got {fan:?}");
        assert!(!fan.contains(&"fal".to_string()), "got {fan:?}");
    }

    #[test]
    fn test_z_zh_variant() {
        let variants = fuzzy_variants("zang");
        assert!(variants.contains(&"zhang".to_string()), "got {variants:?}");
        assert!(variants.contains(&"zan".to_string()), "got {variants:?}");
    }

    #[test]
    fn test_n_l_variant() {
        let variants = fuzzy_variants("nian");
        assert!(variants.contains(&"lian".to_string()), "got {variants:?}");
        assert!(variants.contains(&"niang".to_string()), "got {variants:?}");
    }

    #[test]
    fn test_multi_syllable_boundary_isolation() {
        assert_eq!(fuzzy_variants("zongguo"), vec!["zhongguo"]);
        let shanghai = fuzzy_variants("shanghai");
        assert!(
            !shanghai.contains(&"sfanghai".to_string()),
            "got {shanghai:?}"
        );
        assert!(
            !shanghai.contains(&"shhanghai".to_string()),
            "got {shanghai:?}"
        );
        assert!(
            !shanghai.contains(&"shangfai".to_string()),
            "got {shanghai:?}"
        );
        assert!(
            shanghai.contains(&"sanghai".to_string()),
            "got {shanghai:?}"
        );
        assert!(
            shanghai.contains(&"shanhai".to_string()),
            "got {shanghai:?}"
        );
    }

    #[test]
    fn test_independent_flags() {
        assert!(fuzzy_variants_with_flags("zhang", FUZZY_NONE).is_empty());
        assert_eq!(fuzzy_variants_with_flags("zhang", FUZZY_Z_ZH), vec!["zang"]);
        assert_eq!(
            fuzzy_variants_with_flags("zhang", FUZZY_AN_ANG),
            vec!["zhan"]
        );
        assert!(fuzzy_variants_with_flags("fan", FUZZY_N_L).is_empty());
        assert_eq!(fuzzy_variants_with_flags("fan", FUZZY_F_H), vec!["han"]);
        assert_eq!(fuzzy_variants_with_flags("ran", FUZZY_R_L), vec!["lan"]);
    }

    #[test]
    fn test_fallback_fuzzy_only_syllables_and_invalid() {
        assert!(fuzzy_variants("suang").contains(&"shuang".to_string()));
        assert!(fuzzy_variants("fong").contains(&"hong".to_string()));
        assert!(fuzzy_variants("ho").contains(&"fo".to_string()));
        assert!(fuzzy_variants("uoq").is_empty());
    }

    #[test]
    fn test_no_duplicate() {
        for sample in ["zang", "zhang", "fan", "shanghai", "zongguo"] {
            let variants = fuzzy_variants(sample);
            let unique: HashSet<&str> = variants.iter().map(String::as_str).collect();
            assert_eq!(
                variants.len(),
                unique.len(),
                "重复变体 in {sample}: {variants:?}"
            );
        }
    }
}
