//! 符号输入 v 模式与拼音直出符号表（单真源重导出，实现已下沉至 `core_engine::symbol`）。

pub use core_engine::symbol::{
    PINYIN_SYMBOL_HINTS, SYMBOL_TABLE, hints_for_pinyin, hot_symbols, query,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_arrow() {
        let s = query("jt");
        // 雾凇全量箭头表（顺序对齐 rime symbols_v.yaml）
        assert!(s.contains(&"↑") && s.contains(&"↓") && s.contains(&"←") && s.contains(&"→"));
        assert!(s.contains(&"↔") && s.contains(&"⇒") && s.contains(&"➜") && s.contains(&"↵"));
        assert!(s.len() >= 100, "箭头符号应 >= 100, got {}", s.len());
    }

    #[test]
    fn test_query_math() {
        let s = query("sx");
        assert!(s.contains(&"≈"));
        assert!(s.contains(&"≠"));
        assert!(s.contains(&"≤"));
    }

    #[test]
    fn test_query_unit() {
        let s = query("dw");
        assert!(s.contains(&"℃"));
        assert!(s.contains(&"㎡"));
    }

    #[test]
    fn test_query_punct() {
        let s = query("bd");
        // 雾凇 bd 标点表：句号/引号/括号齐全；· 在 vdian 分类
        assert!(s.contains(&"。"));
        assert!(s.contains(&"「") && s.contains(&"《"));
        assert!(s.contains(&"【"));
    }

    #[test]
    fn test_query_unknown_category_empty() {
        assert!(query("zz").is_empty());
        assert!(query("").is_empty());
        assert!(query("j").is_empty()); // 分类码必须完整匹配
    }

    // ─── P1-5 扩充分类测试 ───

    #[test]
    fn test_query_categories_count() {
        assert!(
            SYMBOL_TABLE.len() >= 150,
            "符号分类应 >= 150（对齐雾凇全量）, got {}",
            SYMBOL_TABLE.len()
        );
    }

    #[test]
    fn test_query_szq() {
        let s = query("szq");
        assert!(s.contains(&"①") && s.contains(&"⑩"));
    }

    #[test]
    fn test_query_lm() {
        assert!(query("lm").contains(&"ⅰ"));
        assert!(query("lmd").contains(&"Ⅰ"));
    }

    #[test]
    fn test_query_xl() {
        assert!(query("xl").contains(&"α"));
        assert!(query("xld").contains(&"Ω"));
    }

    #[test]
    fn test_query_tg_dz() {
        assert!(query("tg").contains(&"甲"));
        assert!(query("dz").contains(&"子"));
        assert!(query("gz").contains(&"甲子"));
    }

    #[test]
    fn test_query_jq_hb() {
        assert!(query("jq").contains(&"立春"));
        assert!(query("hb").contains(&"¥"));
    }

    #[test]
    fn test_query_fs_sb_xb() {
        assert!(query("fs").contains(&"½"));
        assert!(query("sb").contains(&"²"));
        assert!(query("xb").contains(&"₂"));
    }

    #[test]
    fn test_query_kx() {
        assert!(query("kx").contains(&"一"));
    }

    #[test]
    fn test_query_jp_kana() {
        // 常用日文假名短码（0.2.31）
        assert_eq!(query("no"), vec!["の"], "vno 应为 の（之的日文版）");
        assert_eq!(query("ha"), vec!["は"]);
        assert_eq!(query("ni"), vec!["に"]);
        // 完整假名分类仍在
        assert!(query("jm").contains(&"の"));
        assert!(query("pjm").contains(&"ノ"));
    }

    #[test]
    fn test_query_digit_alias() {
        // v+数字别名（0.2.32，对标 QQ v1-v9）
        let s1 = query("1"); // 序号
        assert!(s1.contains(&"①") && s1.contains(&"⑴") && s1.contains(&"⒈"));
        assert!(s1.contains(&"ⅰ") && s1.contains(&"Ⅰ"), "v1 应含罗马序号");
        let s2 = query("2"); // 数学
        assert!(s2.contains(&"±") && s2.contains(&"√"));
        let s4 = query("4"); // 箭头
        assert!(s4.contains(&"→") && s4.len() >= 100);
        let s6 = query("6"); // 希腊
        assert!(s6.contains(&"α") && s6.contains(&"Ω"));
        let s7 = query("7"); // 特殊符号
        assert!(s7.contains(&"©") && s7.len() >= 100);
        let s9 = query("9"); // 部首笔画
        assert!(s9.contains(&"一") && s9.contains(&"㇀"));
    }

    #[test]
    fn test_hot_symbols() {
        let s = hot_symbols();
        assert!(s.contains(&"→"));
        assert!(s.contains(&"℃"));
        assert!(s.contains(&"「"));
        assert!(s.contains(&"《"));
        assert!(s.len() >= 15, "热门符号应 >= 15, got {}", s.len());
    }

    #[test]
    fn test_pinyin_hints_exact_match() {
        assert_eq!(hints_for_pinyin("dian"), &["·"]);
        assert_eq!(hints_for_pinyin("genhao"), &["√"]);
        assert_eq!(hints_for_pinyin("chenghao"), &["×"]);
        assert_eq!(hints_for_pinyin("chuhao"), &["÷"]);
        assert_eq!(hints_for_pinyin("cheng"), &["×"]);
        assert_eq!(hints_for_pinyin("chu"), &["÷"]);
        assert!(hints_for_pinyin("dui").contains(&"✓"));
        assert!(hints_for_pinyin("cuo").contains(&"✗"));
    }

    #[test]
    fn test_pinyin_hints_no_partial_match() {
        // 前缀 / 长串 / 带分隔符 / 大写都不命中，避免误伤正常拼音输入
        assert!(hints_for_pinyin("dianj").is_empty());
        assert!(hints_for_pinyin("dianji").is_empty());
        assert!(hints_for_pinyin("dian'").is_empty());
        assert!(hints_for_pinyin("Dian").is_empty());
        assert!(hints_for_pinyin("").is_empty());
        assert!(hints_for_pinyin("gen").is_empty());
    }

    #[test]
    fn test_pinyin_hints_empty_lookup_is_stable() {
        // 未收录的合法拼音返回空切片（不 panic、不误命中）
        assert!(hints_for_pinyin("zhongguo").is_empty());
        assert!(hints_for_pinyin("a").is_empty());
    }
}
