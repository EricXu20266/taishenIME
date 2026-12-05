//! 拼音直出符号（对标微软拼音）：普通拼音输入下，候选首屏直接给符号。
//!
//! 微软拼音输入 `dian` 第 5 位是 `·`，`genhao` 出 `√`，`chenghao` 出 `×`。
//! 本组用例守护三件事：符号出现的位置、前 4 位中文候选不被打乱、符号不被学习进用户词库。

use std::path::Path;

use taishen_engine::Engine;

fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dict = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("resources/system_dict.db");
        taishen_engine::dictionary::init(Some(dict.as_path()));
        for _ in 0..600 {
            if taishen_engine::dictionary::is_ready()
                && taishen_engine::dictionary::is_common_word("你好")
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(taishen_engine::dictionary::is_ready(), "真实词库应就绪");
    });
}

fn top(input: &str, n: usize) -> Vec<String> {
    let mut e = Engine::new();
    for ch in input.chars() {
        e.process_key(ch);
    }
    (0..n)
        .filter_map(|i| e.candidate(i).map(|s| s.to_string()))
        .collect()
}

#[test]
fn dian_fifth_candidate_is_middle_dot() {
    init();
    let c = top("dian", 7);
    assert_eq!(
        c.get(4).map(String::as_str),
        Some("·"),
        "dian 首屏第 5 位应为 ·：{c:?}"
    );
    assert_eq!(
        c.first().map(String::as_str),
        Some("点"),
        "插入符号不能打乱前 4 位中文候选：{c:?}"
    );
}

#[test]
fn math_symbols_are_direct_candidates() {
    init();
    let genhao = top("genhao", 7);
    assert!(genhao.iter().any(|s| s == "√"), "genhao 应出 √：{genhao:?}");
    let chenghao = top("chenghao", 7);
    assert!(
        chenghao.iter().any(|s| s == "×"),
        "chenghao 应出 ×：{chenghao:?}"
    );
    let chuhao = top("chuhao", 7);
    assert!(chuhao.iter().any(|s| s == "÷"), "chuhao 应出 ÷：{chuhao:?}");
    // 与微软拼音一致的单音节捷径
    let cheng = top("cheng", 7);
    assert_eq!(
        cheng.get(4).map(String::as_str),
        Some("×"),
        "cheng 第 5 位应为 ×：{cheng:?}"
    );
    let chu = top("chu", 7);
    assert_eq!(
        chu.get(4).map(String::as_str),
        Some("÷"),
        "chu 第 5 位应为 ÷：{chu:?}"
    );
}

#[test]
fn partial_pinyin_does_not_inject_symbol() {
    init();
    let c = top("dianji", 7);
    assert!(
        !c.iter().any(|s| s == "·"),
        "dianji 不是完整符号读音，不应插入符号：{c:?}"
    );
}

#[test]
fn symbol_candidate_is_not_learned() {
    init();
    let mut e = Engine::new();
    for ch in "dian".chars() {
        e.process_key(ch);
    }
    let out = e.select_candidate(4);
    assert_eq!(out.as_deref(), Some("·"), "第 5 位应上屏 ·");

    // 再次输入 dian：符号不能被学成用户词顶到首位
    let again = top("dian", 3);
    assert_ne!(
        again.first().map(String::as_str),
        Some("·"),
        "符号不应进入用户词库：{again:?}"
    );
}
