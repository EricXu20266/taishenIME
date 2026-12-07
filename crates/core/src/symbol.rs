//! `#![no_std] + alloc` 拼音直出符号表（普通拼音输入模式，非 v 模式）。

use crate::pinyin;

pub const PINYIN_SYMBOL_HINTS: &[(&str, &[&str])] = &[
    ("dian", &["·"]),
    ("shengluehao", &["……"]),
    ("slh", &["……"]),
    ("pozhehao", &["——"]),
    ("pzh", &["——"]),
    ("genhao", &["√"]),
    ("chenghao", &["×"]),
    ("cheng", &["×"]),
    ("chuhao", &["÷"]),
    ("chu", &["÷"]),
    ("zhengfu", &["±"]),
    ("zhengfuhao", &["±"]),
    ("budeng", &["≠"]),
    ("budengyu", &["≠"]),
    ("yuedengyu", &["≈"]),
    ("dayudengyu", &["≥"]),
    ("xiaoyudengyu", &["≤"]),
    ("wuqiong", &["∞"]),
    ("xigema", &["∑"]),
    ("leicheng", &["∏"]),
    ("pai", &["π"]),
    ("zhijing", &["⌀"]),
    ("kongji", &["∅"]),
    ("shuyu", &["∈"]),
    ("jiaoji", &["∩"]),
    ("bingji", &["∪"]),
    ("yinwei", &["∵"]),
    ("suoyi", &["∴"]),
    ("sheshidu", &["℃"]),
    ("huashidu", &["℉"]),
    ("dui", &["✓", "✔"]),
    ("cuo", &["✗", "✘"]),
    ("banquan", &["©"]),
    ("zhuce", &["®"]),
    ("shangbiao", &["™"]),
    ("wujiaoxing", &["★"]),
    ("aixin", &["♥"]),
    ("aierfa", &["α"]),
    ("beita", &["β"]),
    ("gama", &["γ"]),
    ("delta", &["δ"]),
    ("xita", &["θ"]),
    ("lamuda", &["λ"]),
    ("miu", &["μ"]),
    ("oumiga", &["ω"]),
    ("fai", &["φ"]),
];

pub fn hints_for_pinyin(input: &str) -> &'static [&'static str] {
    const EMPTY: &[&str] = &[];
    if input.is_empty() || !input.bytes().all(|b| b.is_ascii_lowercase()) {
        return EMPTY;
    }
    let norm = pinyin::normalize_v(input);
    PINYIN_SYMBOL_HINTS
        .iter()
        .find(|(key, _)| *key == norm.as_str())
        .map(|(_, symbols)| *symbols)
        .unwrap_or(EMPTY)
}
