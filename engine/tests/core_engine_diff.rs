//! S1-5 / S1-6 全量硬门禁：`core::step` 与生产 `Engine::step` 的端到端差分探针。
//!
//! 本文件用同一只读词库与同一 `MemoryView` 驱动两条路径，并显式注入固定 `InputEvent::Tick`
//! 逻辑时钟（N9 确定性，零墙钟），逐键比对 `Outcome`（上屏文本 + 候选序列 + 组词态）：
//! 1. `probe_core_step_commit_text_only`：全量 298 条纯 ASCII `exam-cases.tsv` 上屏文本零差异；
//! 2. `probe_core_step_vs_engine_step`：全量 298 条纯 ASCII `exam-cases.tsv` 逐键完整 `Outcome`（候选序列+组合区+上屏）零差异；
//! 3. `probe_core_step_compose_parity`：增量组词态（`in_compose` 进入/多段推进/退格撤销/最终提交）与 `v` 符号模式逐键 `Outcome` 零差异。

use std::path::PathBuf;
use std::sync::{Mutex, Once};

use runtime::protocol::{EditState, InputEvent, KeyIntent};
use runtime::{outcome_from_step, step as core_step};
use taishen_engine::{Engine, dictionary};

static INIT: Once = Once::new();
static SERIAL: Mutex<()> = Mutex::new(());

/// 固定 N9 逻辑时钟（2024-12-06 00:00:00 UTC+8），使 `sj`/`rq` 等日期时间简码在任意时刻与任意执行顺序下严格确定。
const FIXED_TICK_MS: u64 = 1_733_414_400_000;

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

    let cases = exam_ascii_cases(usize::MAX);
    assert!(
        cases.len() >= 290,
        "全量 ASCII 用例门禁不得缩水，当前仅加载 {} 条",
        cases.len()
    );
    let mut diff_cases = 0usize;
    let mut compared_steps = 0usize;
    let mut samples: Vec<String> = Vec::new();

    for case in &cases {
        // N9 组合边界契约：每条用例视为一次新组合，刷新到与 Engine 相同的 memory_epoch 视图，并注入确定性 Tick。
        let view = memory.latest_view();
        let mut engine = Engine::new();
        let mut st = EditState::default();
        let tick = InputEvent::Tick {
            at_ms: FIXED_TICK_MS,
        };
        let _ = engine.step(tick.clone());
        st = core_step(&lex, &view, &st, tick).next_state;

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
                if samples.len() < 40 {
                    samples.push(format!(
                        "case={case} ch={ch} eng_commit={:?} core_commit={:?}",
                        eng_out.commit, core_out.commit
                    ));
                }
            }
            st = core_raw.next_state;
        }
        // 末尾显式确认：只有确认才真正触发上屏文本（A1 的文本层），部分选段则同步切入 in_compose
        let ev = InputEvent::Key {
            intent: KeyIntent::Confirm,
        };
        let eng_step = engine.step(ev.clone());
        let eng_out = outcome_from_step(&eng_step);
        let core_raw = core_step(&lex, &view, &st, ev);
        let core_out = outcome_from_step(&core_raw);
        compared_steps += 1;
        if eng_out.commit != core_out.commit
            || eng_step.next_state.in_compose != core_raw.next_state.in_compose
        {
            case_diff = true;
            if samples.len() < 40 {
                samples.push(format!(
                    "case={case} confirm eng_commit={:?} core_commit={:?} eng_compose={} core_compose={}",
                    eng_out.commit,
                    core_out.commit,
                    eng_step.next_state.in_compose,
                    core_raw.next_state.in_compose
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

    let cases = exam_ascii_cases(usize::MAX);
    assert!(
        cases.len() >= 290,
        "全量 ASCII 用例门禁不得缩水，当前仅加载 {} 条",
        cases.len()
    );
    let mut diffs: Vec<String> = Vec::new();
    let mut compared_steps = 0usize;

    for case in &cases {
        let view = memory.latest_view();
        let mut engine = Engine::new();
        let mut st = EditState::default();
        let tick = InputEvent::Tick {
            at_ms: FIXED_TICK_MS,
        };
        let _ = engine.step(tick.clone());
        st = core_step(&lex, &view, &st, tick).next_state;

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

#[test]
fn probe_core_step_compose_parity() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !ensure_resources_loaded() {
        eprintln!("skip: resources/system_dict.db 缺失");
        return;
    }
    let lex = dictionary::current_lexicon_snapshot();
    let memory = dictionary::global_user_memory().expect("UserMemory 未初始化");

    // 覆盖审计 P2（增量组词 `in_compose` 进入 / 推进 / 退格撤销 / 最终上屏）与 `v` 符号模式
    let scenarios: Vec<(&str, Vec<KeyIntent>)> = vec![
        (
            "nihaoa_compose_commit",
            vec![
                KeyIntent::Char('n'),
                KeyIntent::Char('i'),
                KeyIntent::Char('h'),
                KeyIntent::Char('a'),
                KeyIntent::Char('o'),
                KeyIntent::Char('a'),
                KeyIntent::Confirm,
                KeyIntent::Confirm,
            ],
        ),
        (
            "zhongguoo_compose_undo_commit",
            vec![
                KeyIntent::Char('z'),
                KeyIntent::Char('h'),
                KeyIntent::Char('o'),
                KeyIntent::Char('n'),
                KeyIntent::Char('g'),
                KeyIntent::Char('g'),
                KeyIntent::Char('u'),
                KeyIntent::Char('o'),
                KeyIntent::Char('o'),
                KeyIntent::Confirm,
                KeyIntent::Backspace,
                KeyIntent::Confirm,
                KeyIntent::Confirm,
            ],
        ),
        (
            "erty_partial_compose",
            vec![
                KeyIntent::Char('e'),
                KeyIntent::Char('r'),
                KeyIntent::Char('t'),
                KeyIntent::Char('y'),
                KeyIntent::Confirm,
                KeyIntent::Confirm,
            ],
        ),
        (
            "v_symbol_prefix_and_category",
            vec![
                KeyIntent::Char('v'),
                KeyIntent::Char('j'),
                KeyIntent::Char('t'),
                KeyIntent::Confirm,
            ],
        ),
    ];

    let mut entered_compose_count = 0usize;
    for (name, intents) in scenarios {
        let view = memory.latest_view();
        let mut engine = Engine::new();
        let mut st = EditState::default();
        let tick = InputEvent::Tick {
            at_ms: FIXED_TICK_MS,
        };
        let _ = engine.step(tick.clone());
        st = core_step(&lex, &view, &st, tick).next_state;

        for (step_idx, intent) in intents.into_iter().enumerate() {
            let ev = InputEvent::Key { intent };
            let eng_raw = engine.step(ev.clone());
            let core_raw = core_step(&lex, &view, &st, ev);
            let eng_out = outcome_from_step(&eng_raw);
            let core_out = outcome_from_step(&core_raw);
            assert_eq!(
                eng_raw.next_state.in_compose, core_raw.next_state.in_compose,
                "scenario={name} step={step_idx}: in_compose 不一致"
            );
            assert_eq!(
                eng_out, core_out,
                "scenario={name} step={step_idx}: Outcome 不一致"
            );
            if core_raw.next_state.in_compose {
                entered_compose_count += 1;
            }
            st = core_raw.next_state;
        }
    }
    assert!(
        entered_compose_count >= 2,
        "增量组词门禁应真实触发 in_compose 分支，实际触发次数={entered_compose_count}"
    );
}
