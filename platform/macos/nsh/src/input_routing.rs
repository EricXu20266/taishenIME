use std::{
    collections::HashMap,
    ffi::{CStr, c_char},
    sync::{Mutex, OnceLock},
};

use runtime::{
    ClassifyConfig,
    interp::{self, ClassifyGraph},
    protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, ModeBits, Mods},
};

use crate::{
    engine_bridge::{self, host},
    preferences::{Id, taishen_preference_read},
};

pub(crate) fn enabled(id: Id) -> bool {
    taishen_preference_read(id as i32) == 1
}

/// Carbon 物理键码：小键盘键位判定（用于构造 `protocol::Mods::KEYPAD` 位，对齐 `keymaps/mac.toml`）。
pub(crate) const fn is_keypad_keycode(key: u16) -> bool {
    matches!(
        key,
        0x41 | 0x43 | 0x45 | 0x4B | 0x4C | 0x4E | 0x52..=0x5C | 0x5F
    )
}

/// `RETURN` / `KEYPAD_ENTER`（用于语音候选确认路由，与 `keymaps/mac.toml` 一致）。
pub(crate) const RETURN: u16 = 0x24;
pub(crate) const KEYPAD_ENTER: u16 = 0x4C;
const ESCAPE: u16 = 0x35;
const KEY_C: u16 = 0x08;
const LEFT_BRACKET: u16 = 0x21;

const SHIFT: u8 = 1;
const CONTROL: u8 = 2;
const OPTION: u8 = 4;
const COMMAND: u8 = 8;

/// 将 macOS 修饰键位图与小键盘标志编码为规范 `protocol::Mods`。
pub(crate) const fn build_mods(modifiers: u8, keypad: bool) -> Mods {
    let mut bits = 0u16;
    if (modifiers & SHIFT) != 0 {
        bits |= Mods::SHIFT;
    }
    if (modifiers & CONTROL) != 0 {
        bits |= Mods::CTRL;
    }
    if (modifiers & OPTION) != 0 {
        bits |= Mods::ALT;
    }
    if (modifiers & COMMAND) != 0 {
        bits |= Mods::SUPER;
    }
    if keypad {
        bits |= Mods::KEYPAD;
    }
    Mods(bits)
}

/// 从 macOS 用户偏好构造 `ClassifyConfig`，供 `compile_macos_classify_bin`（消费 `keymaps/mac.toml` + `punct_fst.toml`）编译。
fn current_classify_config() -> ClassifyConfig {
    let selected = taishen_preference_read(Id::KeyTraditional as i32);
    let key_toggle_traditional = if (1..=26).contains(&selected) {
        b'A' + (selected - 1) as u8
    } else {
        0
    };
    ClassifyConfig {
        key_toggle_ascii_ctrl_space: enabled(Id::KeyControlSpace),
        key_toggle_ascii_shift: enabled(Id::KeyShift),
        key_toggle_fullwidth: u8::from(enabled(Id::KeyWidth)),
        key_toggle_punct: u8::from(enabled(Id::KeyPunctuation)),
        key_toggle_traditional,
        page_comma_period: enabled(Id::PagePunctuation),
        page_minus_equal: enabled(Id::PageMain),
        page_brackets: enabled(Id::BracketSelect),
        page_numpad: enabled(Id::PageKeypad),
        pair_punct: enabled(Id::PairPunctuation),
    }
}

struct CachedMacGraph {
    cfg: ClassifyConfig,
    graph: ClassifyGraph,
}

fn graph_cache() -> &'static Mutex<Option<CachedMacGraph>> {
    static CACHE: OnceLock<Mutex<Option<CachedMacGraph>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 在进程内 `interp` 上执行 macOS `classify.bin`（单一真源：`keymaps/mac.toml` + `classify.toml` + `punct_fst.toml`）。
pub(crate) fn classify_key(
    state: &EditState,
    key: u16,
    mods: Mods,
    caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    let cfg = current_classify_config();
    let mut slot = graph_cache().lock().unwrap();
    let needs_rebuild = slot.as_ref().is_none_or(|cached| cached.cfg != cfg);
    if needs_rebuild {
        let Ok(bytes) = runtime::compile_macos_classify_bin(&cfg) else {
            return (KeyVerdict::Pass, None);
        };
        let Some(graph) = interp::load(&bytes) else {
            return (KeyVerdict::Pass, None);
        };
        *slot = Some(CachedMacGraph { cfg, graph });
    }
    let Some(cached) = slot.as_ref() else {
        return (KeyVerdict::Pass, None);
    };
    interp::key(&cached.graph, state, u32::from(key), mods, caps)
}

#[repr(C)]
pub(crate) enum Shortcut {
    None,
    InputMode,
    Width,
    Punctuation,
    Traditional,
    VimEscape,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_input_shortcut(
    key: u16,
    modifiers: u8,
    _scalar: u32,
    vim: bool,
) -> Shortcut {
    let mods = build_mods(modifiers, is_keypad_keycode(key));
    let mut state = EditState::default();
    state.mode.set(ModeBits::VIM_APP, vim);
    let (verdict, intent) = classify_key(&state, key, mods, CapsMode::Lower);
    if vim
        && verdict == KeyVerdict::Pass
        && (key == ESCAPE || ((modifiers & CONTROL) != 0 && matches!(key, KEY_C | LEFT_BRACKET)))
    {
        return Shortcut::VimEscape;
    }
    match intent {
        Some(KeyIntent::ToggleAscii) => Shortcut::InputMode,
        Some(KeyIntent::ToggleFullWidth) => Shortcut::Width,
        Some(KeyIntent::TogglePunct) => Shortcut::Punctuation,
        Some(KeyIntent::ToggleTraditional) => Shortcut::Traditional,
        _ => Shortcut::None,
    }
}

#[repr(C)]
pub(crate) enum CompositionAction {
    None,
    Delete,
    Discard,
    CommitPreedit,
    CommitCandidate,
    Move,
    Page,
    SelectEdge,
    SelectNumber,
}

#[repr(C)]
pub(crate) struct KeyAction {
    pub kind: CompositionAction,
    pub value: i32,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_composition_key(
    key: u16,
    _digit: i32,
    shifted: bool,
    has_candidates: bool,
    has_highlight: bool,
) -> KeyAction {
    use CompositionAction::*;
    if key == ESCAPE {
        return KeyAction {
            kind: Discard,
            value: 0,
        };
    }

    let keypad = is_keypad_keycode(key);
    let mods = build_mods(u8::from(shifted), keypad);
    let mut state = EditState::default();
    // 置 buffer 非空且临时跳过中文标点 Mealy，使 `classify.bin` 按 `keymaps/mac.toml` 与
    // `classify.toml`（Rule 11/17/19/21/22/24/25）裁决编辑/翻页/以词定字/选词意图。
    let _ = state.buffer.push('a');
    state.cursor = 1;
    state.mode.set(ModeBits::ASCII_PUNCT, true);
    state.page_len = if has_candidates { 9 } else { 0 };

    let (_, intent) = classify_key(&state, key, mods, CapsMode::Lower);
    let (kind, value) = match intent {
        Some(KeyIntent::Backspace) => (Delete, 0),
        Some(KeyIntent::CommitRaw) => (CommitPreedit, 0),
        Some(KeyIntent::Confirm) => (CommitCandidate, 0),
        Some(KeyIntent::MoveLeft) => (Move, -1),
        Some(KeyIntent::MoveRight) => (Move, 1),
        Some(KeyIntent::CandidatePrev) => (Move, -2),
        Some(KeyIntent::CandidateNext) => (Move, 2),
        Some(KeyIntent::PagePrev) => (Page, -1),
        Some(KeyIntent::PageNext) => (Page, 1),
        Some(KeyIntent::SelectEdgeLeft) if !shifted && has_highlight => (SelectEdge, -1),
        Some(KeyIntent::SelectEdgeRight) if !shifted && has_highlight => (SelectEdge, 1),
        Some(KeyIntent::SelectDigit(d)) if !shifted => (SelectNumber, i32::from(d)),
        // F1：删除旧 `Char('0'..='9') → SelectNumber` 补偿。修正后数字键在 page_len>0 时
        // 由 classify 统一返回 SelectDigit（上行处理）；`0` 键映射槽 9 恒越界 → core 吞键无操作，
        // 不再出现 macOS「Char('0') 选第 0 候选」与 Windows「0 不选」相反的问题（审计 P0-2）。
        _ => (None, 0),
    };
    KeyAction { kind, value }
}

/// Shift+Space 全角模式下的 ASCII 可见字符转全角辅助（非中文标点映射表，与 Windows `ToFullWidth` 对齐）。
#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_input_fullwidth(scalar: u32, ascii_mode: bool) -> u32 {
    if !(0x20..=0x7e).contains(&scalar) || (!ascii_mode && (scalar as u8).is_ascii_alphabetic()) {
        return 0;
    }
    if scalar == 0x20 {
        0x3000
    } else {
        scalar + 0xfee0
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_input_letter(scalar: u32, shifted: bool, caps_lock: bool) -> i32 {
    let Some(letter) = char::from_u32(scalar).filter(char::is_ascii_alphabetic) else {
        return -1;
    };
    let letter = if shifted != caps_lock {
        letter.to_ascii_uppercase()
    } else {
        letter.to_ascii_lowercase()
    };
    let reply = host().process_key(0, letter);
    i32::from(reply.consumed && !reply.snapshot.pinyin.is_empty())
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_input_composition_character(scalar: u32) -> bool {
    let Some(glyph) = char::from_u32(scalar).filter(char::is_ascii) else {
        return false;
    };
    let snap = host().session_snapshot(0);
    let mode = snap.input_mode;
    let symbols = snap.is_symbol_prefix;
    let allowed = match glyph {
        ';' => snap.semicolon_active,
        '\'' => mode == 0 && !snap.in_compose && !symbols && !enabled(Id::Shuangpin),
        '0'..='9' => symbols || (1..=3).contains(&mode),
        '+' | '-' | '*' | '/' | '(' | ')' | '%' | '^' | '.' => {
            mode == 1 || (glyph == '.' && mode == 2) || snap.pinyin == "c"
        }
        _ => false,
    };
    if !allowed {
        return false;
    }
    let reply = host().process_key(0, glyph);
    reply.snapshot.pinyin != snap.pinyin
}

#[derive(Default)]
struct ApplicationModes {
    global: bool,
    applications: HashMap<String, bool>,
}

fn modes() -> &'static Mutex<ApplicationModes> {
    static MODES: OnceLock<Mutex<ApplicationModes>> = OnceLock::new();
    MODES.get_or_init(Mutex::default)
}

pub(crate) fn retain_application_modes(unchanged: impl Fn(&str) -> bool) {
    modes()
        .lock()
        .unwrap()
        .applications
        .retain(|app, _| unchanged(app));
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn taishen_input_activate(app: *const c_char, mode: i32) {
    let id = unsafe { CStr::from_ptr(app) }.to_string_lossy();
    let modes = modes().lock().unwrap();
    let ascii = if mode == 0 {
        modes.global
    } else {
        modes
            .applications
            .get(id.as_ref())
            .copied()
            .unwrap_or(mode == 1)
    };
    engine_bridge::set_ascii_mode(ascii);
    host().clear_context(0);
    host().store().set_foreground_app(&id);
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn taishen_input_deactivate(app: *const c_char, mode: i32) {
    let mut modes = modes().lock().unwrap();
    let ascii = engine_bridge::ascii_mode();
    if mode == 0 {
        modes.global = ascii;
    } else {
        let id = unsafe { CStr::from_ptr(app) }.to_string_lossy();
        modes.applications.insert(id.into_owned(), ascii);
    }
}
