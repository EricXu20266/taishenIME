use std::{
    collections::HashMap,
    ffi::{CStr, c_char},
    sync::{Mutex, OnceLock},
};

use runtime::{
    ClassifyConfig,
    interp::{self, ClassifyGraph},
    protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods},
};

use crate::{
    engine_bridge::{self, host},
    preferences::{Id, taishen_preference_read},
};

unsafe extern "C" {
    fn taishen_system_ax_trusted() -> bool;
}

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

/// E1 双平台统一大小写口径：CapsLock && Shift 产出小写（Shift 反转 CapsLock），
/// 仅 CapsLock 产出大写锁定，仅 Shift 产出临时大写。
pub(crate) fn build_caps_mode(caps_lock: bool, shifted: bool) -> CapsMode {
    if caps_lock {
        if shifted {
            CapsMode::Lower
        } else {
            CapsMode::CapsLock
        }
    } else if shifted {
        CapsMode::ShiftUpper
    } else {
        CapsMode::Lower
    }
}

/// Vim 逃生键：对齐 classify 规则 2（ESCAPE，或 Ctrl+C / Ctrl+[）。
pub(crate) fn is_vim_escape_key(key: u16, modifiers: u8) -> bool {
    key == ESCAPE || ((modifiers & CONTROL) != 0 && matches!(key, KEY_C | LEFT_BRACKET))
}

/// 仅放行 classify 明确定义的 Ctrl 意图集合，防止 Ctrl+, / Ctrl+1 等未定义
/// Ctrl 组合误命中规则 16（标点）或规则 23（选词）。
pub(crate) fn is_ctrl_classified_intent(intent: Option<KeyIntent>) -> bool {
    matches!(
        intent,
        Some(
            KeyIntent::ToggleAscii
                | KeyIntent::TogglePunct
                | KeyIntent::ToggleTraditional
                | KeyIntent::BackspaceSyllable
                | KeyIntent::MoveSyllableLeft
                | KeyIntent::MoveSyllableRight
                | KeyIntent::DeleteCandidate
        )
    )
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
        // Why: 未授 AX 权限时 insert_pair 无法回移光标，回落 punct_fst.toml 奇偶闭合引号。
        pair_punct: enabled(Id::PairPunctuation) && unsafe { taishen_system_ax_trusted() },
        shuangpin: enabled(Id::Shuangpin),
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
