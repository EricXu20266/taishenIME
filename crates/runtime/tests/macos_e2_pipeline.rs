//! macOS E2 跨平台集成测试：实跑验证 macOS `classify.bin` → `RuntimeHost::step_event` 全链路。
//!
//! Windows 宿主无法编译 objc2/AppKit（nsh crate 被 workspace exclude），故用本测试在
//! 跨平台层验证 macOS 按键语义：Carbon keycode → interp(classify.bin) → KeyIntent →
//! core::step → StepReply，与 `platform/macos/nsh/src/input_session.rs` 的单通路同构。

use std::path::Path;
use std::sync::OnceLock;

use runtime::interp::{self, ClassifyGraph};
use runtime::protocol::{CapsMode, InputEvent, KeyIntent, KeyVerdict, ModeBits, Mods};
use runtime::{ClassifyConfig, RuntimeHost, StepReply};

fn shared_host() -> &'static RuntimeHost {
    static HOST: OnceLock<RuntimeHost> = OnceLock::new();
    HOST.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let host = RuntimeHost::new_without_event_log();
        let dict = root.join("resources/system_dict.db");
        if dict.exists() {
            host.store().init_blocking(Some(dict.as_path()));
        } else {
            host.store().init_blocking(None);
        }
        let bigram = root.join("resources/bigram.db");
        if bigram.exists() {
            let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
        }
        host
    })
}

fn graph(cfg: &ClassifyConfig) -> ClassifyGraph {
    let bytes =
        runtime::compile_macos_classify_bin(cfg).expect("compile_macos_classify_bin 应成功");
    interp::load(&bytes).expect("classify.bin 应通过 interp::load")
}

/// 模拟 nsh `handle` 的单通路：权威 EditState → classify → EatAndStep 时 step_event。
/// 返回 (verdict, intent, step reply)。
fn press(
    host: &RuntimeHost,
    g: &ClassifyGraph,
    sid: u64,
    code: u32,
    mods: Mods,
    caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>, Option<StepReply>) {
    let state = host.session_edit_state(sid);
    let (verdict, intent) = interp::key(g, &state, code, mods, caps);
    let reply = match (verdict, intent) {
        (KeyVerdict::EatAndStep, Some(intent)) => {
            Some(host.step_event(sid, InputEvent::Key { intent }))
        }
        _ => None,
    };
    (verdict, intent, reply)
}

/// 依序按键（中文模式，caps=Lower），返回最后一次 step reply。
fn type_chars(host: &RuntimeHost, g: &ClassifyGraph, sid: u64, codes: &[u32]) -> Option<StepReply> {
    let mut last = None;
    for &code in codes {
        let (_, _, reply) = press(host, g, sid, code, Mods::NONE, CapsMode::Lower);
        last = reply.or(last);
    }
    last
}

// Carbon keycode 常量（与 runtime::macos_keycode_to_logical_key 对齐）
const KEY_A: u32 = 0x00;
const KEY_C: u32 = 0x08;
const KEY_E: u32 = 0x0E;
const KEY_N: u32 = 0x2D;
const KEY_I: u32 = 0x22;
const KEY_0: u32 = 0x1D;
const KEY_1: u32 = 0x12;
const KEY_2: u32 = 0x13;
const KEY_4: u32 = 0x15;
const KEY_5: u32 = 0x17;
const KEY_D: u32 = 0x02;
const KEY_PERIOD: u32 = 0x2F;
const KEY_COMMA: u32 = 0x2B;
const KEY_BACKSPACE: u32 = 0x33;
const KEY_TAB: u32 = 0x30;
const KEY_RETURN: u32 = 0x24;
const KEY_ESCAPE: u32 = 0x35;
const KEY_DELETE: u32 = 0x75;
const KEY_LEFT_BRACKET: u32 = 0x21;

const SHIFT: Mods = Mods(Mods::SHIFT);
const CTRL: Mods = Mods(Mods::CTRL);

fn dict_ready(host: &RuntimeHost) -> bool {
    host.store().is_ready()
}

/// 拼音输入 + 数字选词：1–9 选词、0 键吞而不选。
#[test]
fn pinyin_input_and_digit_selection() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();

    // 输入 ni → 候选含「你」
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let cands: Vec<String> = host
        .session_all_candidates(sid)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(cands.iter().any(|c| c == "你"), "ni 候选应含 你: {cands:?}");

    // 数字 1 → 选中第一候选
    let (_, intent, reply) = press(host, &g, sid, KEY_1, Mods::NONE, CapsMode::Lower);
    assert_eq!(
        intent,
        Some(KeyIntent::SelectDigit(1)),
        "有候选时数字 1 应判 SelectDigit(1)"
    );
    let committed = reply.as_ref().and_then(|r| r.committed_text.clone());
    assert_eq!(committed.as_deref(), Some("你"), "数字 1 应上屏第一候选 你");

    // 0 键吞而不选：重新输入 ni，按 0 → 无提交
    host.reset(sid);
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, intent0, reply0) = press(host, &g, sid, KEY_0, Mods::NONE, CapsMode::Lower);
    assert_eq!(
        intent0,
        Some(KeyIntent::SelectDigit(0)),
        "数字 0 应判 SelectDigit(0)"
    );
    let committed0 = reply0.as_ref().and_then(|r| r.committed_text.clone());
    assert!(
        committed0.is_none(),
        "数字 0 映射槽 9 越界，应吞键无提交: {committed0:?}"
    );

    host.destroy_session(sid);
}

/// 中文标点：空闲态逗号/句号产出中文标点。
#[test]
fn chinese_punctuation_idle() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();

    // 空闲态逗号 → 中文逗号「，」
    let (_, intent, reply) = press(host, &g, sid, KEY_COMMA, Mods::NONE, CapsMode::Lower);
    assert_eq!(
        intent,
        Some(KeyIntent::Char('，')),
        "空闲态逗号应判中文标点 Char('，')，实际 {intent:?}"
    );
    let committed = reply.as_ref().and_then(|r| r.committed_text.clone());
    assert_eq!(committed.as_deref(), Some("，"), "空闲态逗号应上屏「，」");

    host.destroy_session(sid);
}

/// SurroundingSync 透传数字：after_digit 置位后句号保半角。
#[test]
fn surrounding_sync_digit_keeps_halfwidth_period() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();
    host.reset(sid);

    // 透传数字 1（SurroundingSync）→ core 置 after_digit
    host.step_event(
        sid,
        InputEvent::SurroundingSync {
            before: "1".to_string(),
            after: String::new(),
        },
    );
    assert!(
        host.session_edit_state(sid).punct.after_digit,
        "SurroundingSync(before=1) 应置 after_digit"
    );

    // 按句号 → after_digit 态保半角「.」
    let (_, _, reply) = press(host, &g, sid, KEY_PERIOD, Mods::NONE, CapsMode::Lower);
    let committed = reply.as_ref().and_then(|r| r.committed_text.clone());
    assert_eq!(
        committed.as_deref(),
        Some("."),
        "after_digit 态句号应保半角「.」，实际 {committed:?}"
    );

    host.destroy_session(sid);
}

/// SurroundingSync 透传数字 + 拼音 + 句号：1 + ni + . → 你。（数字后拼音，句号恢复中文）
#[test]
fn surrounding_sync_digit_then_pinyin_period() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();
    host.reset(sid);

    // 透传数字 1 → after_digit 置位
    host.step_event(
        sid,
        InputEvent::SurroundingSync {
            before: "1".to_string(),
            after: String::new(),
        },
    );
    // 输入 ni（拼音缓冲重置 after_digit 语义由 core 维护）
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    // 按句号 → 提交首选候选 你 + 中文句号。「」
    let (_, _, reply) = press(host, &g, sid, KEY_PERIOD, Mods::NONE, CapsMode::Lower);
    let committed = reply.as_ref().and_then(|r| r.committed_text.clone());
    assert_eq!(
        committed.as_deref(),
        Some("你。"),
        "1 + ni + . 应产出 你。 ，实际 {committed:?}"
    );

    host.destroy_session(sid);
}

/// 有候选态标点：ni + , → 提交首选候选 + 中文逗号。
#[test]
fn chinese_punctuation_with_candidate() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();
    host.reset(sid);

    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, _, reply) = press(host, &g, sid, KEY_COMMA, Mods::NONE, CapsMode::Lower);
    let committed = reply
        .as_ref()
        .and_then(|r| r.committed_text.clone())
        .unwrap_or_default();
    assert!(
        committed.contains("你") && committed.contains("，"),
        "ni + , 应提交 你 + 「，」，实际 {committed:?}"
    );

    host.destroy_session(sid);
}

/// 配对标点：Shift+9 →（）、Shift+逗号 →《》、Shift+引号 →「""」均 caret_delta == -1。
#[test]
fn paired_punctuation_caret_delta_minus_one() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig {
        pair_punct: true,
        ..ClassifyConfig::default()
    };
    let g = graph(&cfg);
    let sid = host.create_session();

    // Shift+9 → （）
    host.reset(sid);
    let (_, intent9, reply9) = press(
        host,
        &g,
        sid,
        0x19, /* Digit9 */
        SHIFT,
        CapsMode::ShiftUpper,
    );
    assert_eq!(
        intent9,
        Some(KeyIntent::PunctPair {
            open: '（',
            close: '）',
            caret_delta: -1
        }),
        "Shift+9 应判 PunctPair（）caret_delta=-1，实际 {intent9:?}"
    );
    assert_eq!(
        reply9.as_ref().map(|r| r.caret_delta),
        Some(-1),
        "Shift+9 回复 caret_delta 应为 -1"
    );

    // Shift+逗号 → 《》
    host.reset(sid);
    let (_, intentc, _) = press(host, &g, sid, KEY_COMMA, SHIFT, CapsMode::ShiftUpper);
    assert_eq!(
        intentc,
        Some(KeyIntent::PunctPair {
            open: '《',
            close: '》',
            caret_delta: -1
        }),
        "Shift+逗号 应判 PunctPair《》caret_delta=-1，实际 {intentc:?}"
    );

    // Shift+引号 → ""
    host.reset(sid);
    let (_, intentq, _) = press(
        host,
        &g,
        sid,
        0x27, /* Quote */
        SHIFT,
        CapsMode::ShiftUpper,
    );
    assert_eq!(
        intentq,
        Some(KeyIntent::PunctPair {
            open: '“',
            close: '”',
            caret_delta: -1
        }),
        "Shift+引号 应判 PunctPair「“”」caret_delta=-1，实际 {intentq:?}"
    );

    host.destroy_session(sid);
}

/// AX 降级模拟：PunctPair 只插开符 + 补发 SurroundingSync 后引号奇偶翻转。
#[test]
fn ax_degradation_flips_quote_parity() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig {
        pair_punct: true,
        ..ClassifyConfig::default()
    };
    let g = graph(&cfg);
    let sid = host.create_session();
    host.reset(sid);

    // 配对态下按引号键 → PunctPair('“','”',-1)
    // macOS Quote 键 0x27；Shift+Quote 产出 “
    let (_, intent, _reply) = press(host, &g, sid, 0x27, SHIFT, CapsMode::ShiftUpper);
    assert!(
        matches!(intent, Some(KeyIntent::PunctPair { open: '“', .. })),
        "Shift+Quote 应判 PunctPair 开「“」，实际 {intent:?}"
    );

    // 模拟 AX 降级：只插开符「“」+ 补发 SurroundingSync(before=「“」)
    host.step_event(
        sid,
        InputEvent::SurroundingSync {
            before: "“".to_string(),
            after: String::new(),
        },
    );
    assert!(
        host.session_edit_state(sid).punct.double_quote_open,
        "降级补发 SurroundingSync(“）后 double_quote_open 应翻转 true"
    );

    host.destroy_session(sid);
}

/// TD-5 特殊模式：Shift+R 数字大写、Shift+U Unicode、c 计算器。
#[test]
fn td5_special_modes() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);

    // R 进入数字大写模式（V0.5.10 后 Shift+R 已改为直接上屏大写字母，入口用 Char intent 验证），
    // 输入 12.5 → 壹拾贰元伍角
    {
        let sid = host.create_session();
        host.reset(sid);
        host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::Char('R'),
            },
        );
        type_chars(host, &g, sid, &[KEY_1, KEY_2, KEY_PERIOD, KEY_5]);
        let cands: Vec<String> = host
            .session_all_candidates(sid)
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert!(
            cands.iter().any(|c| c.contains("壹拾贰元伍角")),
            "Shift+R 12.5 应产出 壹拾贰元伍角: {cands:?}"
        );
        host.destroy_session(sid);
    }

    // U 进入 Unicode 模式，输入 4e2d → 中
    {
        let sid = host.create_session();
        host.reset(sid);
        host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::Char('U'),
            },
        );
        type_chars(host, &g, sid, &[KEY_4, KEY_E, KEY_2, KEY_D]);
        let cands: Vec<String> = host
            .session_all_candidates(sid)
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert!(
            cands.iter().any(|c| c == "中"),
            "Shift+U 4e2d 应产出 中: {cands:?}"
        );
        host.destroy_session(sid);
    }

    // c 进入计算器，1+2 → 3
    {
        let sid = host.create_session();
        host.reset(sid);
        press(host, &g, sid, KEY_C, Mods::NONE, CapsMode::Lower);
        type_chars(host, &g, sid, &[KEY_1, 0x18 /* Equal */, KEY_2]);
        let cands: Vec<String> = host
            .session_all_candidates(sid)
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert!(cands.iter().any(|c| c == "3"), "c 1+2 应产出 3: {cands:?}");
        host.destroy_session(sid);
    }
}

/// 编排编辑键：Backspace / Ctrl+Backspace / Tab / Escape / Return / Ctrl+Delete / CapsLock+Shift+A。
#[test]
fn orchestration_edit_keys() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();

    // V0.5.10 / B-20：Shift+A / CapsLock+A 直出大写，CapsLock+Shift+A 反相直出小写。
    host.reset(sid);
    let (_, intent_shift, reply_shift) = press(host, &g, sid, KEY_A, SHIFT, CapsMode::ShiftUpper);
    assert_eq!(
        intent_shift,
        Some(KeyIntent::CommitChar('A')),
        "Shift+A 应产出 CommitChar('A')"
    );
    assert_eq!(
        reply_shift.and_then(|r| r.committed_text),
        Some("A".to_string()),
        "Shift+A 应直接上屏 A"
    );
    host.reset(sid);
    let (_, intent_caps, _) = press(host, &g, sid, KEY_A, Mods::NONE, CapsMode::CapsLock);
    assert_eq!(
        intent_caps,
        Some(KeyIntent::CommitChar('A')),
        "CapsLock+A 应产出 CommitChar('A')"
    );
    host.reset(sid);
    let (_, intent, _) = press(host, &g, sid, KEY_A, SHIFT, CapsMode::Lower);
    assert_eq!(
        intent,
        Some(KeyIntent::CommitChar('a')),
        "CapsLock+Shift+A 应产出 CommitChar('a')"
    );

    // 输入 ni 后 Backspace 删一个字符
    host.reset(sid);
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, intent_bs, _) = press(host, &g, sid, KEY_BACKSPACE, Mods::NONE, CapsMode::Lower);
    assert_eq!(
        intent_bs,
        Some(KeyIntent::Backspace),
        "Backspace 应判 Backspace"
    );

    // Ctrl+Backspace → BackspaceSyllable
    let (_, intent_cbs, _) = press(host, &g, sid, KEY_BACKSPACE, CTRL, CapsMode::Lower);
    assert_eq!(
        intent_cbs,
        Some(KeyIntent::BackspaceSyllable),
        "Ctrl+Backspace 应判 BackspaceSyllable"
    );

    // Escape → Cancel
    host.reset(sid);
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, intent_esc, _) = press(host, &g, sid, KEY_ESCAPE, Mods::NONE, CapsMode::Lower);
    assert_eq!(intent_esc, Some(KeyIntent::Cancel), "Escape 应判 Cancel");

    // Return → CommitRaw（组字中原样提交）
    host.reset(sid);
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, intent_ret, _reply_ret) = press(host, &g, sid, KEY_RETURN, Mods::NONE, CapsMode::Lower);
    assert_eq!(
        intent_ret,
        Some(KeyIntent::CommitRaw),
        "Return 应判 CommitRaw"
    );

    // Tab / Shift+Tab → 按音节移动拼音光标（F4c）
    host.reset(sid);
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, intent_tab, _) = press(host, &g, sid, KEY_TAB, Mods::NONE, CapsMode::Lower);
    assert_eq!(
        intent_tab,
        Some(KeyIntent::MoveSyllableRight),
        "Tab 应判 MoveSyllableRight，实际 {intent_tab:?}"
    );
    let (_, intentstab, _) = press(host, &g, sid, KEY_TAB, SHIFT, CapsMode::ShiftUpper);
    assert_eq!(
        intentstab,
        Some(KeyIntent::MoveSyllableLeft),
        "Shift+Tab 应判 MoveSyllableLeft，实际 {intentstab:?}"
    );

    // Ctrl+Delete → DeleteCandidate
    host.reset(sid);
    type_chars(host, &g, sid, &[KEY_N, KEY_I]);
    let (_, intent_del, _) = press(host, &g, sid, KEY_DELETE, CTRL, CapsMode::Lower);
    assert_eq!(
        intent_del,
        Some(KeyIntent::DeleteCandidate),
        "Ctrl+Delete 应判 DeleteCandidate，实际 {intent_del:?}"
    );

    host.destroy_session(sid);
}

/// 语音注入：view.items 含语音候选，字母输入退出语音态重新解码。
#[test]
fn voice_inject_and_exit() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();

    // 注入语音 → view.items 含语音候选
    host.reset(sid);
    let (ok, snapshot) = host.inject_voice_result(sid, "你好世界");
    assert!(ok, "inject_voice_result 应成功");
    assert!(
        !snapshot.page_candidates.is_empty(),
        "语音候选应进入 page_candidates(view.items)"
    );
    assert_eq!(
        snapshot.page_candidates[0].text, "你好世界",
        "语音候选文本应为注入文本"
    );

    // Return 上屏语音文本
    host.reset(sid);
    host.inject_voice_result(sid, "你好世界");
    let (_, _, reply_ret) = press(host, &g, sid, KEY_RETURN, Mods::NONE, CapsMode::Lower);
    let committed_ret = reply_ret.as_ref().and_then(|r| r.committed_text.clone());
    assert_eq!(
        committed_ret.as_deref(),
        Some("你好世界"),
        "Return 应上屏语音文本，实际 {committed_ret:?}"
    );

    // Space（Confirm）上屏语音文本
    host.reset(sid);
    host.inject_voice_result(sid, "你好世界");
    let (_, _, reply_sp) = press(
        host,
        &g,
        sid,
        0x31, /* Space */
        Mods::NONE,
        CapsMode::Lower,
    );
    let committed_sp = reply_sp.as_ref().and_then(|r| r.committed_text.clone());
    assert_eq!(
        committed_sp.as_deref(),
        Some("你好世界"),
        "Space 应上屏语音文本，实际 {committed_sp:?}"
    );

    // Backspace 整条清空语音态
    host.reset(sid);
    host.inject_voice_result(sid, "你好世界");
    let (_, _, _reply_bs) = press(host, &g, sid, KEY_BACKSPACE, Mods::NONE, CapsMode::Lower);
    let state_bs = host.session_edit_state(sid);
    assert!(
        state_bs.buffer.is_empty() || !state_bs.lattice_active,
        "Backspace 应整条清空语音态，buffer={:?} lattice_active={}",
        state_bs.buffer.iter().collect::<String>(),
        state_bs.lattice_active
    );

    // 输入字母 → 退出语音态重新解码（buffer 重置为拼音）
    host.reset(sid);
    host.inject_voice_result(sid, "你好世界");
    type_chars(host, &g, sid, &[KEY_N]);
    let state = host.session_edit_state(sid);
    assert!(
        !state.lattice_active,
        "输入字母应退出语音 lattice 态，重新解码为拼音"
    );

    host.destroy_session(sid);
}

/// Vim 应用态：Escape / Ctrl+C / Ctrl+[ 均判 Pass 不吞键。
#[test]
fn vim_app_escape_keys_pass() {
    let host = shared_host();
    if !dict_ready(host) {
        eprintln!("system_dict.db 不可用，跳过");
        return;
    }
    let cfg = ClassifyConfig::default();
    let g = graph(&cfg);
    let sid = host.create_session();
    host.reset(sid);
    host.apply_session_config(sid, |st, _, _| {
        st.mode.set(ModeBits::VIM_APP, true);
    });

    for (code, mods, name) in [
        (KEY_ESCAPE, Mods::NONE, "Escape"),
        (KEY_C, CTRL, "Ctrl+C"),
        (KEY_LEFT_BRACKET, CTRL, "Ctrl+["),
    ] {
        let state = host.session_edit_state(sid);
        let (verdict, _) = interp::key(&g, &state, code, mods, CapsMode::Lower);
        assert_eq!(
            verdict,
            KeyVerdict::Pass,
            "Vim 态 {name} 应判 Pass 不吞键，实际 {verdict:?}"
        );
    }

    host.apply_session_config(sid, |st, _, _| {
        st.mode.set(ModeBits::VIM_APP, false);
    });
    host.destroy_session(sid);
}
