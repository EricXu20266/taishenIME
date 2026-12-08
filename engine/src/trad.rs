//! 简繁互转（单真源重导出，实现已下沉至 `core_engine::trad`）。

pub use core_engine::trad::{is_traditional, to_simplified, to_traditional};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_char() {
        assert_eq!(to_traditional("中国"), "中國");
        assert_eq!(to_traditional("学习"), "學習");
        assert_eq!(to_traditional("你好"), "你好"); // 简繁同形
    }

    #[test]
    fn test_phrase_disambiguation() {
        // 头发 → 頭髮（单字"发"映射是 發，词组覆盖为 髮）
        assert_eq!(to_traditional("头发"), "頭髮");
        assert_eq!(to_traditional("发现"), "發現");
    }

    #[test]
    fn test_no_mapping_unchanged() {
        assert_eq!(to_traditional("abc"), "abc");
        assert_eq!(to_traditional(""), "");
    }

    #[test]
    fn test_mixed() {
        assert_eq!(to_traditional("中国软件"), "中國軟體");
    }

    #[test]
    fn test_to_simplified() {
        assert_eq!(to_simplified("中國"), "中国");
        assert_eq!(to_simplified("學習"), "学习");
        assert_eq!(to_simplified("我們"), "我们");
        assert_eq!(to_simplified("側視"), "侧视");
        assert_eq!(to_simplified("我們的出口"), "我们的出口");
        assert_eq!(to_simplified("我們的奇蹟"), "我们的奇迹");
        assert_eq!(to_simplified("你好"), "你好"); // 简繁同形
        assert_eq!(to_simplified("abc"), "abc");
        assert_eq!(to_simplified(""), "");
        // 简体输入保持原样
        assert_eq!(to_simplified("中国软件"), "中国软件");
    }

    #[test]
    fn test_simplified_roundtrip() {
        // 简→繁→简 回环
        assert_eq!(
            to_simplified(&to_traditional("中华人民共和国")),
            "中华人民共和国"
        );
        assert_eq!(to_simplified(&to_traditional("台湾地区")), "台湾地区");
    }

    #[test]
    fn test_qian_not_mapped_to_gan() {
        // 乾 是简繁同形多音字：qián 音（乾隆/乾坤/乾县）在简体词库中大量出现，
        // 若逐字映射 乾→干 会把它们错误转成 干隆/干坤/干县。
        assert_eq!(to_simplified("乾隆"), "乾隆");
        assert_eq!(to_simplified("乾坤"), "乾坤");
        assert_eq!(to_simplified("乾县"), "乾县");
        assert_eq!(to_simplified("承乾宫"), "承乾宫");
        // 其他繁体字仍正常转换
        assert_eq!(to_simplified("質"), "质");
        assert_eq!(to_simplified("我們的"), "我们的");
    }
}
