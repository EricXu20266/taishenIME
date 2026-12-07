//! S1-5 / S1-6 前置门禁：`core::step` 与生产 `Engine::step` 的端到端差分探针。
//!
//! `step_event_diff.rs` 只对比 `Engine` 的两种包装入口，无法发现 `core::step`
//! 与生产引擎的语义分歧。本文件用同一只读词库与同一 `MemoryView` 驱动两条路径，
//! 逐键比对 `Outcome`（上屏文本 + 候选序列 + 组词态），输出差异清单供 S1-6 切换前收敛。
//!
//! 当前已升级为硬门禁（0/60 上屏差异、0/60 候选序列差异），直接阻塞回归。

use std::path::PathBuf;
use std::sync::{Mutex, Once};

use runtime::protocol::{EditState, InputEvent, KeyIntent};
use runtime::{outcome_from_step, step as core_step};
use taishen_engine::{Engine, dictionary};

static INIT: Once = Once::new();
static SERIAL: Mutex<()> = Mutex::new(());

fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("engine parent")
        .join("resources")
}

fn ensure_resources_loaded() -> bool {
    let res = resources_dir();
    let db = res.join("system_dict.db");
    if !db.exists() {
        return false;
    }
    INIT.call_once(|| {
        dictionary::init_blocking(Some(&db));
        let bg = res.join("bigram.db");
        if bg.exists() {
            let _ = dictionary::set_bigram(&bg, 1, usize::MAX);
        }
        let dom = res.join("domains");
        if dom.exists() {
            dictionary::set_domain_dict_path(Some(&dom));
        }
        let poly = res.join("polyphone_misread.txt");
        if poly.exists() {
            let _ = dictionary::load_polyphone_misread_file(&poly);
        }
    });
    true
}

/// 取 `exam-cases.tsv` 中纯小写字母（含分隔符）的用例，避免模式/繁体开关干扰。
fn exam_ascii_cases(limit: usize) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("exam-cases.tsv");
    let content = std::fs::read_to_string(&path).expect("read exam-cases.tsv");
    let mut out = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(pinyin) = line.split('\t').next() else {
            continue;
        };
        if !pinyin
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'\'' || b == b';')
        {
            continue;
        }
        out.push(pinyin.to_string());
        if out.len() >= limit {
            break;
        }
    }
    out
}

#[test]
fn probe_core_step_commit_text_only() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !ensure_resources_loaded() {
        eprintln!("skip: resources/system_dict.db 缺失");
        return;
    }
    let lex = dictionary::current_lexicon_snapshot();
    let memory = dictionary::global_user_memory().expect("UserMemory 未初始化");
    let view = memory.latest_view();

    let cases = exam_ascii_cases(60);
    let mut diff_cases = 0usize;
    let mut compared_steps = 0usize;
    let mut samples: Vec<String> = Vec::new();

    for case in &cases {
        let mut engine = Engine::new();
        let mut st = EditState::default();
        let mut case_diff = false;
        for ch in case.chars() {
            let ev = InputEvent::Key {
                intent: KeyIntent::Char(ch),
            };
            let eng_out = outcome_from_step(&engine.step(ev.clone()));
            let core_raw = core_step(&lex, &view, &st, ev);
            let core_out = outcome_from_step(&core_raw);
            compared_steps += 1;
            if eng_out.commit != core_out.commit {
                case_diff = true;
                if samples.len() < 15 {
                    samples.push(format!(
                        "case={case} ch={ch} eng_commit={:?} core_commit={:?}",
                        eng_out.commit, core_out.commit
                    ));
                }
            }
            st = core_raw.next_state;
        }
        // 末尾显式确认：只有确认才真正触发上屏文本（A1 的文本层）
        let ev = InputEvent::Key {
            intent: KeyIntent::Confirm,
        };
        let eng_out = outcome_from_step(&engine.step(ev.clone()));
        let core_raw = core_step(&lex, &view, &st, ev);
        let core_out = outcome_from_step(&core_raw);
        compared_steps += 1;
        if eng_out.commit != core_out.commit {
            case_diff = true;
            if samples.len() < 15 {
                samples.push(format!(
                    "case={case} confirm eng_commit={:?} core_commit={:?}",
                    eng_out.commit, core_out.commit
                ));
            }
        }
        st = core_raw.next_state;
        if case_diff {
            diff_cases += 1;
        }
    }

    eprintln!("== core vs Engine（仅上屏文本） ==");
    eprintln!(
        "用例 {} / 步数 {} / 有差异用例 {}",
        cases.len(),
        compared_steps,
        diff_cases
    );
    for s in &samples {
        eprintln!("- {s}");
    }
    assert_eq!(
        diff_cases,
        0,
        "core::step 与 Engine::step 上屏文本存在 {diff_cases}/{} 条用例差异: {samples:?}",
        cases.len()
    );
}

#[test]
fn probe_core_step_vs_engine_step() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !ensure_resources_loaded() {
        eprintln!("skip: resources/system_dict.db 缺失");
        return;
    }
    let lex = dictionary::current_lexicon_snapshot();
    let memory = dictionary::global_user_memory().expect("UserMemory 未初始化");
    let view = memory.latest_view();

    let cases = exam_ascii_cases(60);
    let mut diffs: Vec<String> = Vec::new();
    let mut compared_steps = 0usize;

    for case in &cases {
        let mut engine = Engine::new();
        let mut st = EditState::default();
        for ch in case.chars() {
            let ev = InputEvent::Key {
                intent: KeyIntent::Char(ch),
            };
            let eng_out = outcome_from_step(&engine.step(ev.clone()));
            let core_raw = core_step(&lex, &view, &st, ev);
            let core_out = outcome_from_step(&core_raw);
            compared_steps += 1;
            if eng_out != core_out {
                let eng_cands: Vec<&str> =
                    eng_out.candidates.iter().map(|c| c.text.as_str()).collect();
                let core_cands: Vec<&str> = core_out
                    .candidates
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect();
                diffs.push(format!(
                    "case={case} ch={ch} eng_commit={:?} core_commit={:?} eng_cands={eng_cands:?} core_cands={core_cands:?}",
                    eng_out.commit, core_out.commit
                ));
                break;
            }
            st = core_raw.next_state;
        }
    }

    eprintln!("== core::step vs Engine::step 差分 ==");
    eprintln!(
        "用例 {} / 步数 {} / 有差异用例 {}",
        cases.len(),
        compared_steps,
        diffs.len()
    );
    for d in diffs.iter().take(20) {
        eprintln!("- {d}");
    }
    assert!(
        diffs.is_empty(),
        "core::step 与 Engine::step 候选序列/状态存在 {}/{} 条用例差异: {:?}",
        diffs.len(),
        cases.len(),
        &diffs[..diffs.len().min(10)]
    );
}
