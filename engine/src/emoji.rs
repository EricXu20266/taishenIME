//! Emoji 候选映射（单真源重导出，实现已下沉至 `core_engine::emoji`）。

pub use core_engine::emoji::{EMOJI_TABLE, lookup, lookup_all};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_common() {
        assert_eq!(lookup("喜欢"), Some("😍"));
        assert_eq!(lookup("谢谢"), Some("🙏"));
        assert_eq!(lookup("加油"), Some("💪"));
        assert_eq!(lookup_all("喜欢"), vec!["😍", "💕"]);
        assert_eq!(lookup_all("谢谢"), vec!["🙏"]);
        assert!(lookup_all("桌子").is_empty());
    }

    #[test]
    fn test_lookup_miss() {
        assert_eq!(lookup("桌子"), None);
        assert_eq!(lookup(""), None);
    }

    #[test]
    fn test_table_size() {
        assert!(
            EMOJI_TABLE.len() >= 100,
            "emoji 表应 >= 100, got {}",
            EMOJI_TABLE.len()
        );
    }
}
