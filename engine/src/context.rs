//! 常用词上下文搭配表（单真源薄封装，实现已下沉至 `core_engine::context`）。

pub fn lookup(prev: &str) -> Vec<String> {
    core_engine::context::lookup(prev)
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_context_lookup_hit() {
        let v = lookup("北京");
        assert!(v.contains(&"大学".to_string()), "北京 应含 大学 搭配");
        assert!(v.contains(&"市".to_string()));
    }

    #[test]
    fn test_context_lookup_miss() {
        let v = lookup("不存在的词xyz");
        assert!(v.is_empty(), "未知前词应返回空");
    }
}
