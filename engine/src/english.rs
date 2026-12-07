//! 英文词模块 — 中英混输的英文候选（只读词表权威实现已下沉至 `crates/dict::english`）。

/// 英文前缀查询：精确匹配置首，其余按频次降序，最多 8 个。
/// 空前缀 / 无匹配返回空。
pub fn query(prefix: &str) -> Vec<String> {
    dict::english::query(prefix)
}

/// 英文强前缀判定：输入是否为某常用英文词（`rank <= max_rank`）的严格前缀，
/// 且覆盖率 `len(input) / len(word) >= min_ratio`。
pub fn is_strong_prefix(input: &str, min_ratio: f64, max_rank: u32) -> bool {
    dict::english::is_strong_prefix(input, min_ratio, max_rank)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_hello() {
        let r = query("hel");
        assert!(
            r.iter().any(|w| w == "hello"),
            "hel 应命中 hello, got {r:?}"
        );
    }

    #[test]
    fn test_query_world() {
        let r = query("wor");
        assert!(
            r.iter().any(|w| w == "world"),
            "wor 应命中 world, got {r:?}"
        );
    }

    #[test]
    fn test_query_mixed_word() {
        // 混合词：ai → AI
        let r = query("ai");
        assert!(r.iter().any(|w| w == "AI"), "ai 应命中 AI, got {r:?}");
    }

    #[test]
    fn test_query_app() {
        let r = query("app");
        assert!(
            r.iter().any(|w| w.eq_ignore_ascii_case("app")),
            "app 应命中 app, got {r:?}"
        );
    }

    #[test]
    fn test_query_limit() {
        // 短前缀命中多，截断 8
        let r = query("a");
        assert!(r.len() <= 8, "应截断 8 个, got {}", r.len());
    }

    #[test]
    fn test_query_empty() {
        assert!(query("").is_empty());
        assert!(query("zzzz").is_empty());
    }

    #[test]
    fn test_query_case_insensitive() {
        let r1 = query("Hello");
        let r2 = query("hello");
        assert!(r1.iter().any(|w| w == "hello"));
        assert_eq!(r1, r2, "大小写不应影响结果");
    }

    #[test]
    fn test_freq_desc() {
        // the > and（频率序）
        let r = query("t");
        let the_pos = r.iter().position(|w| w == "the").unwrap_or(99);
        let r2 = query("a");
        let and_pos = r2.iter().position(|w| w == "and").unwrap_or(99);
        assert!(the_pos < 5, "the 应靠前, got {r:?}");
        assert!(and_pos < 5, "and 应靠前, got {r2:?}");
    }

    #[test]
    fn test_is_strong_prefix_matches_common_english_prefixes() {
        for s in [
            "releas", "succe", "succes", "funct", "pyth", "syst", "handl",
        ] {
            assert!(
                is_strong_prefix(s, 0.5, 5000),
                "{s} 应命中常用英文强前缀（ratio>=0.5, rank<=5000）"
            );
        }
        // 大小写无关
        assert!(is_strong_prefix("PYTH", 0.5, 5000));
        assert!(is_strong_prefix("Releas", 0.5, 5000));
    }

    #[test]
    fn test_is_strong_prefix_filters_ratio_rank_and_non_english() {
        // 空串与非 ASCII 不触发
        assert!(!is_strong_prefix("", 0.5, 5000));
        assert!(!is_strong_prefix("中文测试", 0.5, 5000));
        // 覆盖率不足（avai 仅命中 available(9)/availability(12)，4/9 < 0.5；多打一位 avail 为 5/9 >= 0.5）
        assert!(!is_strong_prefix("avai", 0.5, 5000));
        assert!(is_strong_prefix("avail", 0.5, 5000));
        // 完整词无更长常用派生词时，严格前缀判定返回 false（完整词由精确英文闸门处理）
        assert!(!is_strong_prefix("python", 0.5, 5000));
        // 低频/超 rank 阈值不触发（deployment rank 6278，deepmind rank 10026）
        assert!(!is_strong_prefix("depl", 0.5, 5000));
        assert!(!is_strong_prefix("deepm", 0.5, 5000));
        // 正常中文混拼与简拼不误命中
        for cn in [
            "gxuqiu",
            "kzhibo",
            "mkafei",
            "nimzai",
            "shurus",
            "jtws",
            "zhrmghg",
            "haisyouxi",
        ] {
            assert!(
                !is_strong_prefix(cn, 0.5, 5000),
                "中文混拼/简拼 {cn} 不应误命中英文强前缀"
            );
        }
    }
}
