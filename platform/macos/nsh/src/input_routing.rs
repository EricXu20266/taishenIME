use std::{
    collections::HashMap,
    ffi::{CStr, c_char},
    sync::{Mutex, OnceLock},
};

use crate::{
    engine_bridge::engine_text,
    ffi::*,
    preferences::{Id, taishen_preference_read},
};

pub(crate) fn enabled(id: Id) -> bool {
    taishen_preference_read(id as i32) == 1
}

const SPACE: u16 = 0x31;
const ESCAPE: u16 = 0x35;
const DELETE: u16 = 0x33;
pub(crate) const RETURN: u16 = 0x24;
pub(crate) const KEYPAD_ENTER: u16 = 0x4c;
const LEFT: u16 = 0x7b;
const RIGHT: u16 = 0x7c;
const DOWN: u16 = 0x7d;
const UP: u16 = 0x7e;
const PAGE_UP: u16 = 0x74;
const PAGE_DOWN: u16 = 0x79;
const MINUS: u16 = 0x1b;
const EQUAL: u16 = 0x18;
const KEYPAD_MINUS: u16 = 0x4e;
const KEYPAD_PLUS: u16 = 0x45;
const COMMA: u16 = 0x2b;
const PERIOD: u16 = 0x2f;
const LEFT_BRACKET: u16 = 0x21;
const RIGHT_BRACKET: u16 = 0x1e;
const KEY_C: u16 = 0x08;

const SHIFT: u8 = 1;
const CONTROL: u8 = 2;
const CONTROL_SHIFT: u8 = CONTROL | SHIFT;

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
    scalar: u32,
    vim: bool,
) -> Shortcut {
    match (key, modifiers) {
        (ESCAPE, _) | (KEY_C | LEFT_BRACKET, CONTROL) if vim => Shortcut::VimEscape,
        (SPACE, CONTROL) if enabled(Id::KeyControlSpace) => Shortcut::InputMode,
        (SPACE, SHIFT) if enabled(Id::KeyWidth) => Shortcut::Width,
        (PERIOD, CONTROL) if enabled(Id::KeyPunctuation) => Shortcut::Punctuation,
        (_, CONTROL_SHIFT) => {
            let selected = taishen_preference_read(Id::KeyTraditional as i32);
            if selected > 0
                && char::from_u32(scalar).is_some_and(|letter| {
                    letter.to_ascii_lowercase() as u32 == 96 + selected as u32
                })
            {
                Shortcut::Traditional
            } else {
                Shortcut::None
            }
        }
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
    digit: i32,
    shifted: bool,
    has_candidates: bool,
    has_highlight: bool,
) -> KeyAction {
    use CompositionAction::*;
    let (kind, value) = match key {
        DELETE => (Delete, 0),
        ESCAPE => (Discard, 0),
        RETURN | KEYPAD_ENTER => (CommitPreedit, 0),
        SPACE => (CommitCandidate, 0),
        LEFT => (Move, -1),
        RIGHT => (Move, 1),
        UP => (Move, -2),
        DOWN => (Move, 2),
        PAGE_UP => (Page, -1),
        PAGE_DOWN => (Page, 1),
        MINUS | EQUAL if has_candidates && (!shifted || key == EQUAL) && enabled(Id::PageMain) => {
            (Page, if key == MINUS { -1 } else { 1 })
        }
        KEYPAD_MINUS | KEYPAD_PLUS if has_candidates && enabled(Id::PageKeypad) => {
            (Page, if key == KEYPAD_MINUS { -1 } else { 1 })
        }
        COMMA | PERIOD if !shifted && has_candidates && enabled(Id::PagePunctuation) => {
            (Page, if key == COMMA { -1 } else { 1 })
        }
        LEFT_BRACKET | RIGHT_BRACKET if !shifted && has_highlight && enabled(Id::BracketSelect) => {
            (SelectEdge, if key == LEFT_BRACKET { -1 } else { 1 })
        }
        _ if !shifted && (0..=9).contains(&digit) => (SelectNumber, digit),
        _ => (None, 0),
    };
    KeyAction { kind, value }
}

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
    i32::from(
        engine_process_key(letter as i32) >= 0
            && engine_get_pinyin_str(std::ptr::null_mut(), 0) > 1,
    )
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_input_composition_character(scalar: u32) -> bool {
    let Some(glyph) = char::from_u32(scalar).filter(char::is_ascii) else {
        return false;
    };
    let mode = engine_input_mode();
    let symbols = || engine_is_symbol_prefix() == 1;
    let allowed = match glyph {
        ';' => engine_semicolon_key_active() == 1,
        '\'' => mode == 0 && engine_in_compose() == 0 && !symbols() && !enabled(Id::Shuangpin),
        '0'..='9' => symbols() || (1..=3).contains(&mode),
        '+' | '-' | '*' | '/' | '(' | ')' | '%' | '^' | '.' => {
            mode == 1 || (glyph == '.' && mode == 2) || engine_text(engine_get_pinyin_str) == "c"
        }
        _ => false,
    };
    if !allowed {
        return false;
    }
    let before = engine_text(engine_get_pinyin_str);
    engine_process_key(glyph as i32);
    engine_text(engine_get_pinyin_str) != before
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
    engine_set_ascii_mode(i32::from(ascii));
    engine_clear_context();
    engine_set_foreground_app(app);
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn taishen_input_deactivate(app: *const c_char, mode: i32) {
    let mut modes = modes().lock().unwrap();
    let ascii = engine_get_ascii_mode() != 0;
    if mode == 0 {
        modes.global = ascii;
    } else {
        let id = unsafe { CStr::from_ptr(app) }.to_string_lossy();
        modes.applications.insert(id.into_owned(), ascii);
    }
}
