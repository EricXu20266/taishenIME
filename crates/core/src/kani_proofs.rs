//! V4 Kani 有界形式验证套件（第 ① 项 & 第 ② 项）。
//!
//! 对应 `docs/ARCHITECTURE-OMNIPLATFORM.md` §6.2 & §10 V4 以及
//! `docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` §五 V4（S1-5 门禁）：
//! - **V4 ① (`prove_alpha_abstraction_soundness`)**：
//!   任意 `ClassifyConfig`、任意 `ClassifyKeyEvent`、任意两个满足 `α(s1) == α(s2)` 的
//!   `EditState`（非 α 字段如 `buffer` 内容、`compose_stack`、`rolling_cjk`、`page_cursor`、
//!   `memory_epoch`、`view_rev`、`last_ts_ms` 完全自由符号化），证明
//!   `classify_ref(&cfg, &s1, ev) == classify_ref(&cfg, &s2, ev)`。
//! - **V4 ② (`prove_step_verdict_independent_of_lexicon`)**：
//!   任意 `ClassifyConfig`、任意 `EditState`、任意 `ClassifyKeyEvent`，对任意两份完全独立的
//!   符号化 `LexiconSnapshot` 桩 `lex1`、`lex2`，证明
//!   `step_key(&cfg, &lex1, &EmptyMemoryView, &st, ev).0 == step_key(&cfg, &lex2, &EmptyMemoryView, &st, ev).0`
//!   且恒等于 `classify_ref(&cfg, &st, ev).0`（即 `step.verdict` 只取决于 `α(state)` 与按键，
//!   与词库完全无关）。
//!
//! 运行命令（Linux CI / WSL，需要 `-Z stubbing` 启用桩替换）：
//!   `cargo kani -Z stubbing -p core_engine --harness prove_alpha_abstraction_soundness`
//!   `cargo kani -Z stubbing -p core_engine --harness prove_step_verdict_independent_of_lexicon`

use alloc::string::String;
use alloc::vec::Vec;
use dict::{LexiconEntry, LexiconSnapshot, PolyphoneEntry, SuffixLexiconEntry};
use protocol::{
    CapsMode, EditState, Hash128, InputEvent, ModeBits, Mods, PresentationModel, Provenance,
    PunctState, SpecialMode, StepOutput,
};

use crate::classify::{AlphaView, ClassifyConfig, ClassifyKeyEvent, LogicalKey};
use crate::step::step_key;
use crate::{EmptyMemoryView, MemoryView, classify_ref};

fn any_config() -> ClassifyConfig {
    let trad_sel: u8 = kani::any::<u8>() % 3;
    let key_toggle_traditional = match trad_sel {
        0 => 0,
        1 => b'F',
        _ => b'T',
    };
    ClassifyConfig {
        key_toggle_ascii_ctrl_space: kani::any(),
        key_toggle_ascii_shift: kani::any(),
        key_toggle_fullwidth: kani::any::<u8>() % 2,
        key_toggle_punct: kani::any::<u8>() % 2,
        key_toggle_traditional,
        page_comma_period: kani::any(),
        page_minus_equal: kani::any(),
        page_brackets: kani::any(),
        page_numpad: kani::any(),
        pair_punct: kani::any(),
        shuangpin: kani::any(),
    }
}

fn any_logical_key() -> LogicalKey {
    match kani::any::<u8>() % 38 {
        0 => LogicalKey::Alpha(b'A' + (kani::any::<u8>() % 26)),
        1 => LogicalKey::Digit(kani::any::<u8>() % 10),
        2 => LogicalKey::NumpadDigit(kani::any::<u8>() % 10),
        3 => LogicalKey::Space,
        4 => LogicalKey::Return,
        5 => LogicalKey::Backspace,
        6 => LogicalKey::Tab,
        7 => LogicalKey::Escape,
        8 => LogicalKey::Delete,
        9 => LogicalKey::Shift,
        10 => LogicalKey::Left,
        11 => LogicalKey::Right,
        12 => LogicalKey::Up,
        13 => LogicalKey::Down,
        14 => LogicalKey::Home,
        15 => LogicalKey::End,
        16 => LogicalKey::PageUp,
        17 => LogicalKey::PageDown,
        18 => LogicalKey::Comma,
        19 => LogicalKey::Period,
        20 => LogicalKey::Slash,
        21 => LogicalKey::Semicolon,
        22 => LogicalKey::Quote,
        23 => LogicalKey::LeftBracket,
        24 => LogicalKey::RightBracket,
        25 => LogicalKey::Backslash,
        26 => LogicalKey::Backquote,
        27 => LogicalKey::Minus,
        28 => LogicalKey::Equal,
        29 => LogicalKey::Oem8,
        30 => LogicalKey::KeypadAdd,
        31 => LogicalKey::KeypadSubtract,
        32 => LogicalKey::KeypadMultiply,
        33 => LogicalKey::KeypadDivide,
        34 => LogicalKey::KeypadDecimal,
        35 => LogicalKey::KeypadSeparator,
        _ => LogicalKey::Other,
    }
}

fn any_key_event() -> ClassifyKeyEvent {
    let caps = match kani::any::<u8>() % 3 {
        0 => CapsMode::Lower,
        1 => CapsMode::ShiftUpper,
        _ => CapsMode::CapsLock,
    };
    ClassifyKeyEvent {
        key: any_logical_key(),
        mods: Mods(kani::any()),
        caps,
    }
}

fn any_edit_state_bounded() -> EditState {
    let mut st = EditState {
        mode: ModeBits(kani::any()),
        special: match kani::any::<u8>() % 4 {
            0 => SpecialMode::None,
            1 => SpecialMode::Calculator,
            2 => SpecialMode::NumberUpper,
            _ => SpecialMode::Unicode,
        },
        semicolon_active: kani::any(),
        in_compose: kani::any(),
        page_len: kani::any::<u8>() % 11,
        punct: PunctState {
            double_quote_open: kani::any(),
            single_quote_open: kani::any(),
            after_digit: kani::any(),
        },
        page_cursor: kani::any(),
        memory_epoch: kani::any(),
        view_rev: kani::any(),
        last_ts_ms: kani::any(),
        ..EditState::default()
    };

    let buf_len: usize = kani::any::<usize>() % 5; // 0..=4（V4 有界模型规格）
    for _ in 0..buf_len {
        let ch = (b'a' + (kani::any::<u8>() % 26)) as char;
        let _ = st.buffer.push(ch);
    }
    st.cursor = (kani::any::<usize>() % (buf_len + 1)) as u8;

    let compose_len: usize = kani::any::<usize>() % 3;
    for _ in 0..compose_len {
        let _ = st.compose_stack.push(kani::any::<u8>() % 5);
    }

    let cjk_len: usize = kani::any::<usize>() % 3;
    for _ in 0..cjk_len {
        let ch = if kani::any() { '你' } else { '好' };
        let _ = st.rolling_cjk.push(ch);
    }
    st
}

/// 符号化只读词库桩：可表示空词库或任意含 1 条短词条的词库，用于证明 verdict 与词库无关。
struct SymbolicLexicon {
    has_entry: bool,
    word_is_alt: bool,
    freq: u32,
    hash_seed: u8,
}

impl SymbolicLexicon {
    fn any() -> Self {
        Self {
            has_entry: kani::any(),
            word_is_alt: kani::any(),
            freq: kani::any(),
            hash_seed: kani::any(),
        }
    }

    fn push_entry(&self, out: &mut Vec<LexiconEntry>) {
        if self.has_entry {
            out.push(LexiconEntry {
                word: String::from(if self.word_is_alt { "中" } else { "的" }),
                freq: self.freq,
                pinyin_len: 2,
            });
        }
    }
}

impl LexiconSnapshot for SymbolicLexicon {
    fn entry_count(&self) -> usize {
        usize::from(self.has_entry)
    }

    fn content_hash128(&self) -> Hash128 {
        [self.hash_seed; 16]
    }

    fn lookup_prefix(&self, _prefix: &str, out: &mut Vec<LexiconEntry>) {
        self.push_entry(out);
    }

    fn lookup_full(&self, _pinyin: &str, out: &mut Vec<LexiconEntry>) {
        self.push_entry(out);
    }

    fn lookup_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_suffix(&self, _suffix: &str, _out: &mut Vec<SuffixLexiconEntry>) {}
    fn lookup_trad(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}

    fn exact_word_freq(&self, _pinyin: &str, _word: &str) -> Option<u32> {
        self.has_entry.then_some(self.freq)
    }

    fn is_common_word(&self, _word: &str) -> bool {
        self.has_entry
    }

    fn common_rank(&self, _word: &str) -> Option<u32> {
        self.has_entry.then_some(1)
    }

    fn common_rank_for_pinyin(
        &self,
        _pinyin: &str,
        _is_complete: bool,
        _word: &str,
    ) -> Option<u32> {
        self.has_entry.then_some(1)
    }

    fn lookup_common_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_full(&self, _pinyin: &str, out: &mut Vec<LexiconEntry>) {
        self.push_entry(out);
    }

    fn word_domain(&self, _word: &str) -> Option<usize> {
        None
    }

    fn domain_name(&self, _id: usize) -> Option<&str> {
        None
    }

    fn domain_count(&self) -> usize {
        0
    }

    fn lookup_domain_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_exact_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}

    fn bigram_available(&self) -> bool {
        false
    }

    fn bigram_score(&self, _prev: &str, _next: &str) -> u32 {
        0
    }

    fn has_polyphone_misread(&self) -> bool {
        false
    }

    fn lookup_polyphone_misread(&self, _key: &str, _limit: usize) -> Vec<PolyphoneEntry> {
        Vec::new()
    }

    fn is_primary_reading(&self, _key: &str, _is_complete: bool, _word: &str, _freq: u32) -> bool {
        true
    }

    fn word_hints(
        &self,
        _key: &str,
        _is_complete: bool,
        _word: &str,
        _freq: u32,
    ) -> (bool, Option<u32>) {
        (true, self.common_rank(_word))
    }

    fn canonical_pinyin_for_word(&self, _word: &str) -> Option<String> {
        None
    }

    fn for_each_full_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
    fn for_each_bigram_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
}

/// V4 ①：α 抽象可靠性证明。
/// 任意两个具有相同 `AlphaView` 的 `EditState`，无论非 α 字段如何变化，
/// `classify_ref` 返回完全相同的 `(KeyVerdict, Option<KeyIntent>)`。
#[kani::proof]
#[kani::unwind(8)]
fn prove_alpha_abstraction_soundness() {
    let cfg = any_config();
    let ev = any_key_event();
    let s1 = any_edit_state_bounded();
    let s2 = any_edit_state_bounded();
    kani::assume(AlphaView::from_state(&s1) == AlphaView::from_state(&s2));
    assert_eq!(classify_ref(&cfg, &s1, ev), classify_ref(&cfg, &s2, ev));
}

/// `step` 的证明桩：本证明只断言 `step_key` 的 verdict 分量（在调用 `step` 之前已由
/// `classify_ref_impl` 决定），桩掉 `step` 避免符号执行整条候选/特殊模式状态转移管线
/// （原 unwind(72) 卡在 Unicode/Calculator 解析循环上，45 分钟超时）。
/// 说明：桩不弱化被证性质——`step_key` 先裁决再落到 `step`，verdict 与 `step` 的输出无关。
pub(crate) fn stub_step(
    _dict: &dyn LexiconSnapshot,
    _memory: &dyn MemoryView,
    _state: &EditState,
    _event: InputEvent,
) -> StepOutput {
    StepOutput {
        host_tx: None,
        view: PresentationModel::default(),
        memory: Vec::new(),
        next_state: EditState::default(),
        state_hash: 0,
        epoch: 0,
        provenance: Provenance::default(),
        speculative: Vec::new(),
    }
}

/// V4 ②：`step.verdict` 与词库无关且同源于 `classify_ref`（N7 / K1）。
/// 给定任意状态与按键，两份不同符号化词库经 `step_key` 产出的 `KeyVerdict` 必相等，
/// 且与 `classify_ref` 的裁决完全一致。
#[kani::proof]
#[kani::unwind(16)]
#[kani::stub(crate::step::step, crate::kani_proofs::stub_step)]
fn prove_step_verdict_independent_of_lexicon() {
    let cfg = any_config();
    let ev = any_key_event();
    let st = any_edit_state_bounded();
    let lex1 = SymbolicLexicon::any();
    let lex2 = SymbolicLexicon::any();

    let (v_ref, _) = classify_ref(&cfg, &st, ev);
    let (v1, _) = step_key(&cfg, &lex1, &EmptyMemoryView, &st, ev);
    let (v2, _) = step_key(&cfg, &lex2, &EmptyMemoryView, &st, ev);

    assert_eq!(v1, v_ref);
    assert_eq!(v2, v_ref);
    assert_eq!(v1, v2);
}
