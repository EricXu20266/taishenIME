//! `#![no_std] + alloc` 错音错字静态提示表。

use alloc::vec::Vec;

pub const MISTAKE_TABLE: &[(&str, &[(&str, &str)])] = &[
    ("cancha", &[("cenci", "参差")]),
    ("canchaci", &[("cenci", "参差")]),
    ("chancha", &[("cenci", "参差")]),
    ("jiaose", &[("juese", "角色")]),
    ("jiaoseban", &[("jueseban", "角色扮演")]),
    ("zhujiao", &[("zhujue", "主角")]),
    ("nuanhe", &[("nuanhuo", "暖和")]),
    ("polu", &[("baolu", "暴露")]),
    ("guopu", &[("guofu", "果脯")]),
    ("biaoshi", &[("biaozhi", "标识")]),
    ("faxiao", &[("fajiao", "发酵")]),
    ("geiyu", &[("jiyu", "给予")]),
    ("geiyile", &[("jiyile", "给予了")]),
    ("guilie", &[("junlie", "龟裂")]),
    ("maiyuan", &[("manyuan", "埋怨")]),
    ("moyang", &[("muyang", "模样")]),
    ("xuebo", &[("xuepo", "血泊")]),
    ("bini", &[("pini", "睥睨")]),
    ("tongchou", &[("tongxiu", "铜臭")]),
    ("weixia", &[("weihe", "威吓")]),
    ("zecai", &[("zhaicai", "择菜")]),
    ("weiji", &[("weijie", "慰藉")]),
    ("guanka", &[("guanqia", "关卡")]),
    ("kangding", &[("gangding", "扛鼎")]),
];

pub fn lookup(wrong_pinyin: &str) -> Vec<(&'static str, &'static str)> {
    MISTAKE_TABLE
        .iter()
        .find(|(wrong, _)| *wrong == wrong_pinyin)
        .map(|(_, entries)| entries.to_vec())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistake_table_lookup_hit_and_miss() {
        assert!(!MISTAKE_TABLE.is_empty());
        let (k, expected) = MISTAKE_TABLE[0];
        assert_eq!(lookup(k).as_slice(), expected);
        assert!(lookup("definitely_not_a_mistake_key").is_empty());
    }
}
