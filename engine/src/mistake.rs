//! 易错读音提示表（单真源重导出，实现已下沉至 `core_engine::mistake`）。

pub use core_engine::mistake::{MISTAKE_TABLE, lookup};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_cancha() {
        let r = lookup("cancha");
        assert!(r.iter().any(|(py, w)| *py == "cenci" && *w == "参差"));
    }

    #[test]
    fn test_lookup_nuanhe() {
        let r = lookup("nuanhe");
        assert!(r.iter().any(|(_, w)| *w == "暖和"));
    }

    #[test]
    fn test_lookup_zhujiao() {
        let r = lookup("zhujiao");
        assert!(r.iter().any(|(py, _)| *py == "zhujue"));
    }

    #[test]
    fn test_lookup_miss() {
        assert!(lookup("zhongguo").is_empty());
        assert!(lookup("").is_empty());
        assert!(lookup("xxxx").is_empty());
    }

    #[test]
    fn test_table_no_duplicate_keys() {
        // 检查无重复错音键（防表错误）
        let mut seen = std::collections::HashSet::new();
        for (wrong, _) in MISTAKE_TABLE {
            assert!(seen.insert(*wrong), "重复错音键: {wrong}");
        }
    }

    #[test]
    fn test_table_wrong_differs_from_correct() {
        // 错音必须与正确拼写不同（声调差异不算——拼音输入法不区分声调）
        for (wrong, entries) in MISTAKE_TABLE {
            for &(correct, _) in entries.iter() {
                assert_ne!(*wrong, correct, "错音=正确音无意义: {wrong}");
            }
        }
    }
}
