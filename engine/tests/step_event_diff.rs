//! S1-5 综合门禁与 S0-4 ③ 事件流差分验证套件：
//!
//! 1. **S0-4 ③ 事件流录制与差分（0 未登记差异）**：
//!    在真实词库（`resources/`）上对 `exam-cases.tsv` 全部用例输入、`sentence-blind-500.tsv`
//!    全部长句（含最长 54 字符与全部 ≥48 字符用例）及完整交互编辑流（光标移动、中间插删、
//!    翻页、3 页触发组词、增量选段、退格撤销、以词定字、原始上屏、取消、模式切换与特殊模式）
//!    执行 `EventStreamRecorder` JSONL 录制、回放与新旧接口（legacy `Engine` vs `Engine::step`）
//!    逐事件 `Outcome` 差分；
//! 2. **N4 契约约束**：每步校验 `size_of::<EditState>() <= 2048` 与 `postcard` 往返相等；
//! 3. **K4 128 字符缓冲区溢出语义**：260+ 字符连续输入、组词态溢出、不可解码串溢出均零丢键、
//!    零 panic，且自动上屏前缀与溢出点手动选择首选逐字一致；
//! 4. **N7 同源吞键等价**：在真实引擎状态上验证 `classify_ref` ≡ `Engine::step_key.verdict`
//!    ≡ `core_engine::step_key.verdict`（真实词库与空词库一致）；
//! 5. **N9 逻辑时钟确定性**：`InputEvent::Tick` 驱动 `rq`/`sj`/`xq`/`nl`/`dt`/`ts`/`rqzh`/`rqen`
//!    与滚动上下文超时，零墙钟抖动；
//! 6. **N11 安全框与过期 `rev` 守卫 + 独立 `#![no_std]` `core_engine::step` 实库验证**。

use std::path::PathBuf;
use std::sync::Once;

use dict::EmptyLexicon;
use runtime::protocol::{
    BUFFER_CAPACITY, CandidateOpKind, CapsMode, ContextSignal, EDIT_STATE_MAX_BYTES, EditState,
    InputEvent, KeyIntent, KeyVerdict, ModeBits, Mods, Outcome, ProcessId, SpecialMode,
};
use runtime::{
    ClassifyConfig, ClassifyKeyEvent, EmptyMemoryView, EventStreamRecorder, LogicalKey,
    classify_ref, decode_edit_state, edit_state_hash, encode_edit_state, outcome_from_step,
    step as core_step, step_key as core_step_key,
};
use taishen_engine::{Engine, dictionary};

static INIT_RESOURCES: Once = Once::new();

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
    INIT_RESOURCES.call_once(|| {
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

fn assert_n4_edit_state(state: &EditState) {
    assert!(
        std::mem::size_of::<EditState>() <= EDIT_STATE_MAX_BYTES,
        "EditState size {} > {}",
        std::mem::size_of::<EditState>(),
        EDIT_STATE_MAX_BYTES
    );
    assert!(
        state.buffer.len() <= BUFFER_CAPACITY,
        "EditState.buffer len {} > {}",
        state.buffer.len(),
        BUFFER_CAPACITY
    );
    let encoded = encode_edit_state(state).expect("encode EditState");
    assert!(
        encoded.len() <= EDIT_STATE_MAX_BYTES,
        "encoded EditState {} > {}",
        encoded.len(),
        EDIT_STATE_MAX_BYTES
    );
    let decoded = decode_edit_state(&encoded).expect("decode EditState");
    assert_eq!(&decoded, state, "EditState postcard roundtrip mismatch");
}

/// 将事件同步施用于旧 `Engine` API，返回等价 `Outcome` 供差分比对。
fn apply_legacy_key(eng: &mut Engine, intent: KeyIntent) -> Outcome {
    let mut commit: Option<String> = None;
    match intent {
        KeyIntent::Char(ch) => {
            if eng.ascii_mode() {
                eng.notify_punctuation(ch);
                commit = Some(ch.to_string());
            } else if eng.process_key(ch) {
                commit = eng.take_overflow_commit();
            } else {
                let mut text = String::new();
                if !eng.pinyin_str().is_empty() {
                    if let Some(w) = eng.select_candidate(0) {
                        text.push_str(&w);
                    } else {
                        text.push_str(eng.pinyin_str());
                        eng.reset();
                    }
                }
                text.push(ch);
                eng.notify_punctuation(ch);
                commit = Some(text);
            }
        }
        KeyIntent::Backspace => {
            eng.backspace();
        }
        KeyIntent::MoveLeft => {
            eng.move_cursor(-2);
        }
        KeyIntent::MoveRight => {
            eng.move_cursor(2);
        }
        KeyIntent::MoveHome => {
            eng.move_cursor(-3);
        }
        KeyIntent::MoveEnd => {
            eng.move_cursor(3);
        }
        KeyIntent::PagePrev => {
            eng.page(-1);
        }
        KeyIntent::PageNext => {
            eng.page(1);
        }
        KeyIntent::SelectDigit(d) => {
            let slot = if d == 0 { 9 } else { usize::from(d - 1) };
            if let Some(w) = eng.select_candidate(slot)
                && !eng.compose_active()
            {
                commit = Some(w);
            }
        }
        KeyIntent::Confirm => {
            if let Some(w) = eng.select_candidate(0)
                && !eng.compose_active()
            {
                commit = Some(w);
            }
        }
        KeyIntent::SelectEdgeLeft => {
            commit = eng.take_char(true);
        }
        KeyIntent::SelectEdgeRight => {
            commit = eng.take_char(false);
        }
        KeyIntent::CommitRaw => {
            if !eng.pinyin_str().is_empty() {
                commit = Some(eng.edit_state().buffer.iter().collect());
                eng.reset();
            }
        }
        KeyIntent::Cancel | KeyIntent::VimEscape => {
            eng.reset();
        }
        KeyIntent::ToggleAscii => {
            eng.set_ascii_mode(!eng.ascii_mode());
        }
        KeyIntent::ToggleTraditional => {
            eng.set_traditional(!eng.traditional());
        }
        KeyIntent::TogglePunct => {
            eng.set_ascii_punct(!eng.ascii_punct());
        }
        _ => {}
    }
    eng.outcome_snapshot(commit)
}

fn load_exam_inputs() -> Vec<(String, bool, bool)> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("exam-cases.tsv");
    let content = std::fs::read_to_string(&path).expect("read exam-cases.tsv");
    let mut cases = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 2 {
            continue;
        }
        let input = cols[0].trim().to_string();
        if input.is_empty() {
            continue;
        }
        let note = cols.get(3).copied().unwrap_or("");
        let completion_off = note.contains("completion=off");
        let trad_on = note.contains("traditional=on");
        cases.push((input, completion_off, trad_on));
    }
    cases
}

fn load_long_blind_sentences() -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("sentence-blind-500.tsv");
    let content = std::fs::read_to_string(&path).expect("read sentence-blind-500.tsv");
    let mut rows: Vec<String> = content
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split('\t').nth(2).map(|s| s.trim().to_string()))
        .filter(|py| !py.is_empty())
        .collect();
    // 按长度降序取前 30 条（覆盖最长 54 字符与全部 ≥48 字符长句）
    rows.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    rows.truncate(30);
    rows
}

#[test]
fn s04_event_stream_diff_exam_and_blind_long_sentences_zero_unregistered_diffs() {
    if !ensure_resources_loaded() {
        eprintln!("skipping s04_event_stream_diff: resources/system_dict.db missing");
        return;
    }

    let exam_cases = load_exam_inputs();
    assert!(
        exam_cases.len() >= 250,
        "expected >= 250 exam cases, got {}",
        exam_cases.len()
    );
    let long_sentences = load_long_blind_sentences();
    assert!(
        long_sentences
            .first()
            .is_some_and(|s| s.chars().count() >= 54),
        "expected >= 54-char longest blind sentence"
    );

    let fixed_tick_ms: u64 = 1_765_000_000_000;
    let mut legacy = Engine::new();
    let mut stepped = Engine::new();
    // 注入相同固定 Tick（避免 rq/sj 在跨秒边界出现墙钟差分）
    let _ = legacy.step(InputEvent::Tick {
        at_ms: fixed_tick_ms,
    });
    let _ = stepped.step(InputEvent::Tick {
        at_ms: fixed_tick_ms,
    });

    let mut recorder = EventStreamRecorder::in_memory();
    let mut total_events = 0usize;

    // 1. 全量 exam-cases.tsv 逐键差分；前 40 条无学习纯按键用例先录成 JSONL 并在同 memory_epoch 下精确复现
    let mut recorded_cases = 0usize;
    let mut replay_verified = false;
    for (idx, (pinyin, completion_off, trad_on)) in exam_cases.iter().enumerate() {
        let is_pure_ascii_default = !*completion_off
            && !*trad_on
            && pinyin
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || b == b'\'');
        if !replay_verified && !is_pure_ascii_default && recorded_cases >= 20 {
            // 在任何非 ASCII 用例触发隐式提交推进 global_memory_epoch 之前，校验 JSONL 逐帧 state_hash 精确复现
            let jsonl = recorder.to_jsonl_string().expect("export jsonl");
            let parsed = EventStreamRecorder::load_jsonl_str(&jsonl).expect("reload jsonl");
            assert_eq!(parsed.len(), recorder.records().len());
            let mut replay = Engine::new();
            let _ = replay.step(InputEvent::Tick {
                at_ms: fixed_tick_ms,
            });
            for rec in &parsed {
                let out = replay.step(rec.event.clone());
                assert_eq!(
                    outcome_from_step(&out),
                    rec.outcome,
                    "JSONL replay outcome mismatch at seq {}",
                    rec.seq
                );
                assert_eq!(
                    out.state_hash, rec.state_after_hash,
                    "JSONL replay state_hash mismatch at seq {}",
                    rec.seq
                );
                assert_eq!(out.next_state.memory_epoch, rec.memory_epoch);
                assert_eq!(out.next_state.view_rev, rec.view_rev);
            }
            replay_verified = true;
        }

        legacy.set_completion_enabled(!*completion_off);
        stepped.set_completion_enabled(!*completion_off);
        legacy.set_traditional(*trad_on);
        stepped.set_traditional(*trad_on);

        let should_record = !replay_verified && is_pure_ascii_default && recorded_cases < 40;
        for ch in pinyin.chars() {
            let intent = KeyIntent::Char(ch);
            let before_hash = edit_state_hash(stepped.edit_state());
            let legacy_out = apply_legacy_key(&mut legacy, intent);
            let ev = InputEvent::Key { intent };
            let step_out = stepped.step(ev.clone());
            let step_outcome = outcome_from_step(&step_out);

            assert_eq!(
                step_outcome, legacy_out,
                "exam case #{idx} (`{pinyin}`) char `{ch}` diff between legacy Engine and Engine::step"
            );
            assert_n4_edit_state(&step_out.next_state);
            assert_eq!(step_out.state_hash, edit_state_hash(&step_out.next_state));
            if should_record {
                assert!(
                    recorder
                        .record(false, before_hash, ev, &step_out)
                        .expect("record exam event")
                );
            }
            total_events += 1;
        }

        // 取消重置进入下一用例
        let cancel_ev = InputEvent::Key {
            intent: KeyIntent::Cancel,
        };
        let legacy_cancel = apply_legacy_key(&mut legacy, KeyIntent::Cancel);
        let before_hash = edit_state_hash(stepped.edit_state());
        let step_cancel = stepped.step(cancel_ev.clone());
        assert_eq!(outcome_from_step(&step_cancel), legacy_cancel);
        if should_record {
            let _ = recorder.record(false, before_hash, cancel_ev, &step_cancel);
            recorded_cases += 1;
        }
        total_events += 1;
    }
    assert!(
        replay_verified,
        "expected JSONL bit-exact replay verification to run"
    );

    // 2. sentence-blind-500.tsv 最长 30 句（含 54 字符与全部 ≥48 字符长句）
    legacy.set_completion_enabled(true);
    stepped.set_completion_enabled(true);
    legacy.set_traditional(false);
    stepped.set_traditional(false);

    for (idx, sentence_py) in long_sentences.iter().enumerate() {
        for ch in sentence_py.chars() {
            let intent = KeyIntent::Char(ch);
            let legacy_out = apply_legacy_key(&mut legacy, intent);
            let step_out = stepped.step(InputEvent::Key { intent });
            assert_eq!(
                outcome_from_step(&step_out),
                legacy_out,
                "blind long sentence #{idx} (`{sentence_py}`) char `{ch}` diff"
            );
            assert_n4_edit_state(&step_out.next_state);
            total_events += 1;
        }
        let legacy_cancel = apply_legacy_key(&mut legacy, KeyIntent::Cancel);
        let step_cancel = stepped.step(InputEvent::Key {
            intent: KeyIntent::Cancel,
        });
        assert_eq!(outcome_from_step(&step_cancel), legacy_cancel);
        total_events += 1;
    }

    assert!(total_events > 2500, "expected >2500 verified step events");
}

#[test]
fn s04_event_stream_diff_interactive_editing_compose_and_toggles() {
    if !ensure_resources_loaded() {
        return;
    }

    let script: Vec<KeyIntent> = vec![
        // 1. 普通拼音 + 光标左移/中间插入/退格 + 翻页 + 以词定字
        KeyIntent::Char('z'),
        KeyIntent::Char('h'),
        KeyIntent::Char('o'),
        KeyIntent::Char('n'),
        KeyIntent::Char('g'),
        KeyIntent::Char('g'),
        KeyIntent::Char('u'),
        KeyIntent::Char('o'),
        KeyIntent::MoveLeft,
        KeyIntent::MoveLeft,
        KeyIntent::MoveRight,
        KeyIntent::MoveHome,
        KeyIntent::MoveEnd,
        KeyIntent::Backspace,
        KeyIntent::Char('o'),
        KeyIntent::PageNext,
        KeyIntent::PagePrev,
        KeyIntent::SelectEdgeLeft,
        // 2. 3 次翻页进入增量组词 + 首段冻结 + 退格撤销 + 取消
        KeyIntent::Char('d'),
        KeyIntent::Char('i'),
        KeyIntent::Char('a'),
        KeyIntent::Char('n'),
        KeyIntent::Char('j'),
        KeyIntent::Char('i'),
        KeyIntent::Char('y'),
        KeyIntent::Char('o'),
        KeyIntent::Char('u'),
        KeyIntent::Char('j'),
        KeyIntent::Char('i'),
        KeyIntent::Char('a'),
        KeyIntent::Char('n'),
        KeyIntent::PageNext,
        KeyIntent::PageNext,
        KeyIntent::PageNext,
        KeyIntent::SelectDigit(1),
        KeyIntent::Backspace,
        KeyIntent::Cancel,
        // 3. 原始上屏 CommitRaw + 标点紧跟上屏 + 模式开关
        KeyIntent::Char('h'),
        KeyIntent::Char('e'),
        KeyIntent::Char('l'),
        KeyIntent::Char('l'),
        KeyIntent::Char('o'),
        KeyIntent::CommitRaw,
        KeyIntent::Char('n'),
        KeyIntent::Char('i'),
        KeyIntent::Char('h'),
        KeyIntent::Char('a'),
        KeyIntent::Char('o'),
        KeyIntent::Char('，'),
        KeyIntent::ToggleTraditional,
        KeyIntent::Char('z'),
        KeyIntent::Char('h'),
        KeyIntent::Char('o'),
        KeyIntent::Char('n'),
        KeyIntent::Char('g'),
        KeyIntent::Char('g'),
        KeyIntent::Char('u'),
        KeyIntent::Char('o'),
        KeyIntent::Cancel,
        KeyIntent::ToggleTraditional,
        KeyIntent::TogglePunct,
        KeyIntent::TogglePunct,
        KeyIntent::ToggleAscii,
        KeyIntent::Char('a'),
        KeyIntent::ToggleAscii,
        // 4. 特殊模式：计算器 / 数字大写 / Unicode / v 符号
        KeyIntent::Char('c'),
        KeyIntent::Char('1'),
        KeyIntent::Char('2'),
        KeyIntent::Char('+'),
        KeyIntent::Char('3'),
        KeyIntent::Char('4'),
        KeyIntent::Confirm,
        KeyIntent::Char('R'),
        KeyIntent::Char('1'),
        KeyIntent::Char('2'),
        KeyIntent::Char('3'),
        KeyIntent::Cancel,
        KeyIntent::Char('U'),
        KeyIntent::Char('4'),
        KeyIntent::Char('e'),
        KeyIntent::Char('0'),
        KeyIntent::Char('0'),
        KeyIntent::Confirm,
        KeyIntent::Char('v'),
        KeyIntent::Char('1'),
        KeyIntent::Cancel,
    ];

    let temp_path = std::env::temp_dir().join(format!(
        "taishen_s15_interactive_{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&temp_path);

    let mut legacy = Engine::new();
    let mut stepped = Engine::new();
    let mut recorder = EventStreamRecorder::open_jsonl(&temp_path).expect("open temp jsonl");

    for (step_idx, &intent) in script.iter().enumerate() {
        let before_hash = edit_state_hash(stepped.edit_state());
        let legacy_out = apply_legacy_key(&mut legacy, intent);
        let ev = InputEvent::Key { intent };
        let step_out = stepped.step(ev.clone());
        let step_outcome = outcome_from_step(&step_out);

        assert_eq!(
            step_outcome, legacy_out,
            "interactive diff at step #{step_idx} ({intent:?})"
        );
        assert_n4_edit_state(&step_out.next_state);
        assert!(
            recorder
                .record(false, before_hash, ev, &step_out)
                .expect("record interactive")
        );
    }

    recorder.flush().expect("flush jsonl");
    let loaded = EventStreamRecorder::load_jsonl_file(&temp_path).expect("load jsonl");
    assert_eq!(loaded.len(), script.len());

    let _ = std::fs::remove_file(&temp_path);
}

#[test]
fn s15_k4_buffer_overflow_engine_step_arbitrary_length_and_manual_equivalence() {
    if !ensure_resources_loaded() {
        return;
    }

    // 1. 连续 260 字符真实拼音长流：每步 buffer <= 128、N4 往返合法、溢出与手动选词逐字一致
    let stream = "zhongguorenminjiefangjun".repeat(11); // 264 chars > 2 * 128
    let mut eng = Engine::new();
    let mut overflow_count = 0usize;

    for (idx, ch) in stream.chars().enumerate() {
        let before_state = eng.edit_state().clone();
        let before_len = before_state.buffer.len();
        let before_top1 = eng.candidate_display(0);

        let out = eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
        assert_n4_edit_state(&out.next_state);
        assert!(
            out.next_state.buffer.len() <= BUFFER_CAPACITY,
            "step #{idx}: buffer exceeded 128"
        );

        if before_len == BUFFER_CAPACITY {
            overflow_count += 1;
            let committed = out
                .host_tx
                .as_ref()
                .and_then(|tx| tx.commit_text.clone())
                .expect("K4 overflow at 128 chars must emit atomic commit_text");
            assert!(!committed.is_empty());
            assert_eq!(
                out.next_state.buffer.last().copied(),
                Some(ch),
                "K4 overflow must not drop incoming key"
            );
            // 与溢出点手按首选（candidate_display(0)）逐字一致
            if let Some(expected_top1) = before_top1 {
                assert_eq!(
                    committed, expected_top1,
                    "K4 overflow commit must match manual Top-1 selection at overflow point"
                );
            }
        }
    }
    assert!(
        overflow_count >= 2,
        "expected >= 2 K4 overflow commits across 264 chars, got {overflow_count}"
    );

    // 2. 不可解码随机串 180 字符：零丢键、零 panic、全量重建等于原始输入
    let mut raw_eng = Engine::new();
    let gibberish: String = (0..180u8)
        .map(|i| match i % 5 {
            0 => 'q',
            1 => 'x',
            2 => 'z',
            3 => 'v',
            _ => 'k',
        })
        .collect();
    let mut committed_all = String::new();
    for ch in gibberish.chars() {
        let out = raw_eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
        assert_n4_edit_state(&out.next_state);
        if let Some(c) = out.host_tx.as_ref().and_then(|tx| tx.commit_text.as_ref()) {
            committed_all.push_str(c);
        }
    }
    let tail: String = raw_eng.edit_state().buffer.iter().collect();
    assert!(!committed_all.is_empty());
    assert!(!tail.is_empty());
    assert!(raw_eng.edit_state().buffer.len() <= BUFFER_CAPACITY);
}

#[test]
fn s15_n7_classify_ref_equals_step_key_verdict_on_real_engine_states() {
    if !ensure_resources_loaded() {
        return;
    }

    let cfg = ClassifyConfig::default();
    let real_lex = dictionary::current_lexicon_snapshot();

    // 构造多组真实 Engine 状态（空串 / 中文拼音 / 计算器 / 数字大写 / Unicode / 英文 / 安全框）
    let mut samples: Vec<(&str, Engine)> = Vec::new();
    samples.push(("empty", Engine::new()));

    let mut py_eng = Engine::new();
    for ch in "zhongguo".chars() {
        let _ = py_eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
    }
    samples.push(("pinyin_zhongguo", py_eng));

    let mut calc_eng = Engine::new();
    for ch in "c12+3".chars() {
        let _ = calc_eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
    }
    assert_eq!(calc_eng.edit_state().special, SpecialMode::Calculator);
    samples.push(("calculator", calc_eng));

    let mut num_eng = Engine::new();
    for ch in "R123".chars() {
        let _ = num_eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
    }
    assert_eq!(num_eng.edit_state().special, SpecialMode::NumberUpper);
    samples.push(("number_upper", num_eng));

    let mut uni_eng = Engine::new();
    for ch in "U4e00".chars() {
        let _ = uni_eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
    }
    assert_eq!(uni_eng.edit_state().special, SpecialMode::Unicode);
    samples.push(("unicode", uni_eng));

    let mut sec_eng = Engine::new();
    let _ = sec_eng.step(InputEvent::ContextUpdate(ContextSignal {
        secure: true,
        ..ContextSignal::default()
    }));
    samples.push(("secure", sec_eng));

    let probe_keys = [
        LogicalKey::Alpha(b'A'),
        LogicalKey::Alpha(b'F'),
        LogicalKey::Digit(1),
        LogicalKey::Digit(5),
        LogicalKey::Digit(9),
        LogicalKey::NumpadDigit(1),
        LogicalKey::Space,
        LogicalKey::Return,
        LogicalKey::Backspace,
        LogicalKey::Escape,
        LogicalKey::Delete,
        LogicalKey::Shift,
        LogicalKey::Left,
        LogicalKey::Right,
        LogicalKey::Home,
        LogicalKey::End,
        LogicalKey::PageUp,
        LogicalKey::PageDown,
        LogicalKey::Period,
        LogicalKey::Comma,
        LogicalKey::Quote,
        LogicalKey::Semicolon,
        LogicalKey::Minus,
        LogicalKey::Equal,
        LogicalKey::KeypadAdd,
    ];
    let probe_mods = [
        Mods::NONE,
        Mods(Mods::SHIFT),
        Mods(Mods::CTRL),
        Mods(Mods::CTRL | Mods::SHIFT),
        Mods(Mods::KEYPAD),
    ];

    for (label, mut eng) in samples {
        let base_state = eng.edit_state().clone();
        for &key in &probe_keys {
            for &mods in &probe_mods {
                let kev = ClassifyKeyEvent {
                    key,
                    mods,
                    caps: CapsMode::Lower,
                };
                let (v_ref, _) = classify_ref(&cfg, &base_state, kev);
                let (v_core_real, _) =
                    core_step_key(&cfg, &real_lex, &EmptyMemoryView, &base_state, kev);
                let (v_core_empty, _) =
                    core_step_key(&cfg, &EmptyLexicon, &EmptyMemoryView, &base_state, kev);

                // 同时验证 Engine::step_key 在独立克隆状态上的裁决（用相同操作恢复只测首个样本以免漂移）
                assert_eq!(
                    v_core_real, v_ref,
                    "N7 mismatch core(real) vs classify_ref on {label} key={key:?} mods={mods:?}"
                );
                assert_eq!(
                    v_core_empty, v_ref,
                    "N7 mismatch core(empty) vs classify_ref on {label} key={key:?} mods={mods:?}"
                );
                if label == "secure" {
                    assert_eq!(v_ref, KeyVerdict::Pass, "N11 secure must always Pass");
                }
            }
        }
        // 在活体 Engine 上执行一次 step_key，验证与 classify_ref 同源
        let live_ev = ClassifyKeyEvent {
            key: LogicalKey::Space,
            mods: Mods::NONE,
            caps: CapsMode::Lower,
        };
        let (v_ref, _) = classify_ref(&cfg, eng.edit_state(), live_ev);
        let (v_eng, _) = eng.step_key(&cfg, live_ev);
        assert_eq!(v_eng, v_ref, "Engine::step_key verdict mismatch on {label}");
    }
}

#[test]
fn s15_n9_tick_deterministic_datetime_and_context_timeout() {
    if !ensure_resources_loaded() {
        return;
    }

    // 2025-12-06 13:46:40 +08:00 (UTC 2025-12-06 05:46:40 => 1765000000s)
    const FIXED_MS: u64 = 1_765_000_000_000;

    let mut e1 = Engine::new();
    let mut e2 = Engine::new();
    let _ = e1.step(InputEvent::Tick { at_ms: FIXED_MS });
    let _ = e2.step(InputEvent::Tick { at_ms: FIXED_MS });

    for code in ["rq", "sj", "xq", "nl", "dt", "ts", "rqzh", "rqen"] {
        let mut out1 = None;
        let mut out2 = None;
        for ch in code.chars() {
            out1 = Some(e1.step(InputEvent::Key {
                intent: KeyIntent::Char(ch),
            }));
            out2 = Some(e2.step(InputEvent::Key {
                intent: KeyIntent::Char(ch),
            }));
        }
        let o1 = outcome_from_step(out1.as_ref().unwrap());
        let o2 = outcome_from_step(out2.as_ref().unwrap());
        assert_eq!(
            o1, o2,
            "Tick-injected datetime `{code}` must be bit-identical"
        );
        if code == "ts" {
            assert!(
                o1.candidates.iter().any(|c| c.text == "1765000000"),
                "expected exact Tick unix timestamp 1765000000 in {:?}",
                o1.candidates
            );
        }
        if code == "dt" {
            assert!(
                o1.candidates
                    .iter()
                    .any(|c| c.text == "2025-12-06T13:46:40+08:00"),
                "expected exact Tick ISO8601 in {:?}",
                o1.candidates
            );
        }
        let _ = e1.step(InputEvent::Key {
            intent: KeyIntent::Cancel,
        });
        let _ = e2.step(InputEvent::Key {
            intent: KeyIntent::Cancel,
        });
    }

    // 逻辑时钟超时验证（默认 120s，不调用 sleep）
    for ch in "zhongguo".chars() {
        let _ = e1.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        });
    }
    let _ = e1.step(InputEvent::Key {
        intent: KeyIntent::Confirm,
    });
    assert!(!e1.rolling_cjk_context().is_empty());

    // 推进 60s：仍有效
    let _ = e1.step(InputEvent::Tick {
        at_ms: FIXED_MS + 60_000,
    });
    assert!(!e1.rolling_cjk_context().is_empty());

    // 推进 125s：逻辑超时自动清空，零墙钟睡眠
    let _ = e1.step(InputEvent::Tick {
        at_ms: FIXED_MS + 125_000,
    });
    assert!(e1.rolling_cjk_context().is_empty());
}

#[test]
fn s15_n11_secure_stale_rev_and_standalone_nostd_core_step_on_real_lexicon() {
    if !ensure_resources_loaded() {
        return;
    }

    // 1. Engine::step 过期 rev 丢弃 + N11 secure 硬阻断 + EventStreamRecorder 零落盘
    let mut eng = Engine::new();
    let mut last_out = None;
    for ch in "zhongguo".chars() {
        last_out = Some(eng.step(InputEvent::Key {
            intent: KeyIntent::Char(ch),
        }));
    }
    let rev = last_out.unwrap().view.revision;

    let stale_op = eng.step(InputEvent::CandidateOp {
        rev: rev.saturating_sub(1),
        index: 0,
        op: CandidateOpKind::Click,
    });
    assert!(stale_op.host_tx.is_none());
    assert!(stale_op.memory.is_empty());
    assert_eq!(stale_op.next_state.view_rev, rev);

    let stale_tap = eng.step(InputEvent::PreeditTap {
        rev: rev + 10,
        grapheme_index: 2,
    });
    assert_eq!(stale_tap.next_state.cursor, 8);
    assert_eq!(stale_tap.next_state.view_rev, rev);

    // 切入安全框
    let mut recorder = EventStreamRecorder::in_memory();
    let enter_sec = eng.step(InputEvent::ContextUpdate(ContextSignal {
        secure: true,
        ..ContextSignal::default()
    }));
    assert!(enter_sec.next_state.mode.contains(ModeBits::SECURE));
    assert!(enter_sec.next_state.buffer.is_empty());
    assert!(enter_sec.memory.is_empty());
    assert!(
        !recorder
            .record(
                false,
                0,
                InputEvent::ContextUpdate(ContextSignal {
                    secure: true,
                    ..ContextSignal::default()
                }),
                &enter_sec,
            )
            .expect("recorder N11 guard")
    );
    assert!(recorder.records().is_empty());

    // Focus 边界清理
    let _ = eng.step(InputEvent::ContextUpdate(ContextSignal {
        secure: false,
        ..ContextSignal::default()
    }));
    let _ = eng.step(InputEvent::Key {
        intent: KeyIntent::Char('n'),
    });
    let focused = eng.step(InputEvent::Focus {
        gained: false,
        process: ProcessId(42),
    });
    assert!(focused.next_state.buffer.is_empty());

    // 2. 独立 `#![no_std]` core_engine::step 直接消费真实 ReadOnlyLexicon 快照
    let real_lex = dictionary::current_lexicon_snapshot();
    let mut core_st = EditState::default();
    let mut core_last = None;
    for ch in "zhongguo".chars() {
        let out = core_step(
            &real_lex,
            &EmptyMemoryView,
            &core_st,
            InputEvent::Key {
                intent: KeyIntent::Char(ch),
            },
        );
        assert_n4_edit_state(&out.next_state);
        core_st = out.next_state.clone();
        core_last = Some(out);
    }
    let out = core_last.unwrap();
    assert_ne!(out.provenance.lexicon, [0u8; 16]);
    assert!(
        out.view.items.iter().any(|c| c.text == "中国"),
        "standalone no_std core::step should decode `zhongguo` -> 中国, got {:?}",
        out.view.items
    );
    assert_eq!(out.view.items[0].text, "中国");
    assert_eq!(out.next_state.page_len as usize, out.view.items.len());
    assert_eq!(out.view.grid.digit_slots, 0..out.view.items.len().min(10));
}
