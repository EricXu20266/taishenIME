//! 运行时 `classify.bin`（Windows / macOS ISA v1）生成、同步分类回退与 `EditState` 编解码。
//!
//! - 不依赖离线 `crates/compiler`（严格遵守架构 §2.3 依赖边界）；
//! - 消费由 `xtask codegen` 从 `crates/schema/{keymaps/{win,mac}.toml, punct_fst.toml}` 生成的静态真源表
//!   `generated_classify_tables`，产出与 `crates/compiler` 逐字节一致的 TSCG 二进制图，
//!   并在 `crates/compiler` 测试中做全配置逐字节对拍校验。

use core_engine::{ClassifyConfig, ClassifyKeyEvent, LogicalKey, classify_ref};
use protocol::{CapsMode, EditState, ISA_VERSION, KeyIntent, KeyVerdict, Mods};
use std::collections::{BTreeMap, BTreeSet};

use crate::generated_classify_tables::{
    KeymapBindDef, MAC_KEYMAP_BINDS, PUNCT_TRANSITIONS, WIN_KEYMAP_BINDS,
};

const MAGIC: [u8; 4] = *b"TSCG";
const HEADER_SIZE: usize = 0x3C;
const HASH_COVERAGE_OFFSET: usize = 0x1C;
const MAX_DAG_NODES: usize = 4096;
const DAG_TERMINAL_NEXT: u16 = 0xFFFF;

const FEATURE_KEYMAP: u32 = 1 << 0;
const FEATURE_MODE_DAG: u32 = 1 << 1;
const FEATURE_PUNCT_MEALY: u32 = 1 << 2;

const VAR_MODE_ASCII: u8 = 0x00;
const VAR_MODE_ASCII_PUNCT: u8 = 0x01;
const VAR_MODE_VIM_APP: u8 = 0x04;
const VAR_MODE_SECURE: u8 = 0x05;
const VAR_SPECIAL: u8 = 0x06;
const VAR_SEMICOLON_ACTIVE: u8 = 0x07;
const VAR_IN_COMPOSE: u8 = 0x08;
const VAR_BUFFER_EMPTY: u8 = 0x09;
const VAR_PAGE_LEN: u8 = 0x0B;
/// 符号前缀态（buffer 首字符 v）——ISA v1 预留扩展位 0x20（FIX-PLAN F1），与 interp/compiler 同值。
const VAR_SYMBOL_PREFIX: u8 = 0x20;
const VAR_CODE: u8 = 0x10;
const VAR_MODS: u8 = 0x11;
const VAR_KEYPAD: u8 = 0x12;
const VAR_CAPS: u8 = 0x13;

const OP_EQ: u8 = 0x01;
const OP_NE: u8 = 0x02;
const OP_GT: u8 = 0x03;
const OP_BIT_ALL: u8 = 0x04;
const OP_BIT_NONE: u8 = 0x05;
const OP_IN_RANGE: u8 = 0x06;
const OP_RET_PASS: u8 = 0x10;
const OP_RET_EAT: u8 = 0x11;
const OP_RET_EAT_STEP: u8 = 0x12;
const OP_EXEC_MEALY: u8 = 0x13;

const MEALY_GUARD_SHIFT: u8 = 1 << 0;
const MEALY_GUARD_DOUBLE_QUOTE_OPEN: u8 = 1 << 1;
const MEALY_GUARD_SINGLE_QUOTE_OPEN: u8 = 1 << 2;
const MEALY_GUARD_AFTER_DIGIT: u8 = 1 << 3;

const PUNCT_PERIOD: u16 = 1;
const PUNCT_QUOTE: u16 = 2;
const PUNCT_COMMA: u16 = 3;
const PUNCT_LEFT_BRACKET: u16 = 4;
const PUNCT_RIGHT_BRACKET: u16 = 5;
const PUNCT_SLASH: u16 = 6;
const PUNCT_SEMICOLON: u16 = 7;
const PUNCT_BACKSLASH: u16 = 8;
const PUNCT_BACKQUOTE: u16 = 9;
const PUNCT_MINUS: u16 = 10;
const PUNCT_EQUAL: u16 = 11;
const PUNCT_DIGIT_BASE: u16 = 12;
const PUNCT_KEYPAD_ADD: u16 = 22;
const PUNCT_KEYPAD_MULTIPLY: u16 = 23;

#[derive(Clone, Copy)]
struct PlatformPhysicalKey {
    code: u32,
    logical: LogicalKey,
}

fn windows_physical_keys() -> Vec<PlatformPhysicalKey> {
    let mut keys = Vec::with_capacity(82);
    for b in b'A'..=b'Z' {
        keys.push(PlatformPhysicalKey {
            code: u32::from(b),
            logical: LogicalKey::Alpha(b),
        });
    }
    for d in 0u8..=9 {
        keys.push(PlatformPhysicalKey {
            code: u32::from(b'0' + d),
            logical: LogicalKey::Digit(d),
        });
    }
    for d in 0u8..=9 {
        keys.push(PlatformPhysicalKey {
            code: 0x60 + u32::from(d),
            logical: LogicalKey::NumpadDigit(d),
        });
    }
    const FIXED: &[(u32, LogicalKey)] = &[
        (0x08, LogicalKey::Backspace),
        (0x09, LogicalKey::Tab),
        (0x0D, LogicalKey::Return),
        (0x10, LogicalKey::Shift),
        (0xA0, LogicalKey::Shift),
        (0xA1, LogicalKey::Shift),
        (0x1B, LogicalKey::Escape),
        (0x20, LogicalKey::Space),
        (0x21, LogicalKey::PageUp),
        (0x22, LogicalKey::PageDown),
        (0x23, LogicalKey::End),
        (0x24, LogicalKey::Home),
        (0x25, LogicalKey::Left),
        (0x26, LogicalKey::Up),
        (0x27, LogicalKey::Right),
        (0x28, LogicalKey::Down),
        (0x2E, LogicalKey::Delete),
        (0xBA, LogicalKey::Semicolon),
        (0xBB, LogicalKey::Equal),
        (0xBC, LogicalKey::Comma),
        (0xBD, LogicalKey::Minus),
        (0xBE, LogicalKey::Period),
        (0xBF, LogicalKey::Slash),
        (0xC0, LogicalKey::Backquote),
        (0xDB, LogicalKey::LeftBracket),
        (0xDC, LogicalKey::Backslash),
        (0xDD, LogicalKey::RightBracket),
        (0xDE, LogicalKey::Quote),
        (0xDF, LogicalKey::Oem8),
        (0x6A, LogicalKey::KeypadMultiply),
        (0x6B, LogicalKey::KeypadAdd),
        (0x6C, LogicalKey::KeypadSeparator),
        (0x6D, LogicalKey::KeypadSubtract),
        (0x6E, LogicalKey::KeypadDecimal),
        (0x6F, LogicalKey::KeypadDivide),
    ];
    for &(code, logical) in FIXED {
        keys.push(PlatformPhysicalKey { code, logical });
    }
    keys
}

/// macOS Carbon ANSI-US 键码全表（对齐 `crates/compiler/src/platform.rs` 与 `keymaps/mac.toml`）。
fn macos_physical_keys() -> Vec<PlatformPhysicalKey> {
    const FIXED: &[(u32, LogicalKey)] = &[
        (0x00, LogicalKey::Alpha(b'A')),
        (0x0B, LogicalKey::Alpha(b'B')),
        (0x08, LogicalKey::Alpha(b'C')),
        (0x02, LogicalKey::Alpha(b'D')),
        (0x0E, LogicalKey::Alpha(b'E')),
        (0x03, LogicalKey::Alpha(b'F')),
        (0x05, LogicalKey::Alpha(b'G')),
        (0x04, LogicalKey::Alpha(b'H')),
        (0x22, LogicalKey::Alpha(b'I')),
        (0x26, LogicalKey::Alpha(b'J')),
        (0x28, LogicalKey::Alpha(b'K')),
        (0x25, LogicalKey::Alpha(b'L')),
        (0x2E, LogicalKey::Alpha(b'M')),
        (0x2D, LogicalKey::Alpha(b'N')),
        (0x1F, LogicalKey::Alpha(b'O')),
        (0x23, LogicalKey::Alpha(b'P')),
        (0x0C, LogicalKey::Alpha(b'Q')),
        (0x0F, LogicalKey::Alpha(b'R')),
        (0x01, LogicalKey::Alpha(b'S')),
        (0x11, LogicalKey::Alpha(b'T')),
        (0x20, LogicalKey::Alpha(b'U')),
        (0x09, LogicalKey::Alpha(b'V')),
        (0x0D, LogicalKey::Alpha(b'W')),
        (0x07, LogicalKey::Alpha(b'X')),
        (0x10, LogicalKey::Alpha(b'Y')),
        (0x06, LogicalKey::Alpha(b'Z')),
        (0x1D, LogicalKey::Digit(0)),
        (0x12, LogicalKey::Digit(1)),
        (0x13, LogicalKey::Digit(2)),
        (0x14, LogicalKey::Digit(3)),
        (0x15, LogicalKey::Digit(4)),
        (0x17, LogicalKey::Digit(5)),
        (0x16, LogicalKey::Digit(6)),
        (0x1A, LogicalKey::Digit(7)),
        (0x1C, LogicalKey::Digit(8)),
        (0x19, LogicalKey::Digit(9)),
        (0x52, LogicalKey::NumpadDigit(0)),
        (0x53, LogicalKey::NumpadDigit(1)),
        (0x54, LogicalKey::NumpadDigit(2)),
        (0x55, LogicalKey::NumpadDigit(3)),
        (0x56, LogicalKey::NumpadDigit(4)),
        (0x57, LogicalKey::NumpadDigit(5)),
        (0x58, LogicalKey::NumpadDigit(6)),
        (0x59, LogicalKey::NumpadDigit(7)),
        (0x5B, LogicalKey::NumpadDigit(8)),
        (0x5C, LogicalKey::NumpadDigit(9)),
        (0x33, LogicalKey::Backspace),
        (0x30, LogicalKey::Tab),
        (0x24, LogicalKey::Return),
        (0x4C, LogicalKey::Return),
        (0x38, LogicalKey::Shift),
        (0x3C, LogicalKey::Shift),
        (0x35, LogicalKey::Escape),
        (0x31, LogicalKey::Space),
        (0x74, LogicalKey::PageUp),
        (0x79, LogicalKey::PageDown),
        (0x77, LogicalKey::End),
        (0x73, LogicalKey::Home),
        (0x7B, LogicalKey::Left),
        (0x7E, LogicalKey::Up),
        (0x7C, LogicalKey::Right),
        (0x7D, LogicalKey::Down),
        (0x75, LogicalKey::Delete),
        (0x29, LogicalKey::Semicolon),
        (0x18, LogicalKey::Equal),
        (0x2B, LogicalKey::Comma),
        (0x1B, LogicalKey::Minus),
        (0x2F, LogicalKey::Period),
        (0x2C, LogicalKey::Slash),
        (0x32, LogicalKey::Backquote),
        (0x21, LogicalKey::LeftBracket),
        (0x2A, LogicalKey::Backslash),
        (0x1E, LogicalKey::RightBracket),
        (0x27, LogicalKey::Quote),
        (0x0A, LogicalKey::Oem8),
        (0x43, LogicalKey::KeypadMultiply),
        (0x45, LogicalKey::KeypadAdd),
        (0x5F, LogicalKey::KeypadSeparator),
        (0x4E, LogicalKey::KeypadSubtract),
        (0x41, LogicalKey::KeypadDecimal),
        (0x4B, LogicalKey::KeypadDivide),
    ];
    FIXED
        .iter()
        .map(|&(code, logical)| PlatformPhysicalKey { code, logical })
        .collect()
}

fn codes_for(keys: &[PlatformPhysicalKey], logical: LogicalKey) -> Vec<u32> {
    keys.iter()
        .filter(|k| k.logical == logical)
        .map(|k| k.code)
        .collect()
}

/// 将 macOS Carbon ANSI-US 键码映射到规范 `LogicalKey`。
pub fn macos_keycode_to_logical_key(code: u32) -> LogicalKey {
    match code {
        0x00 => LogicalKey::Alpha(b'A'),
        0x0B => LogicalKey::Alpha(b'B'),
        0x08 => LogicalKey::Alpha(b'C'),
        0x02 => LogicalKey::Alpha(b'D'),
        0x0E => LogicalKey::Alpha(b'E'),
        0x03 => LogicalKey::Alpha(b'F'),
        0x05 => LogicalKey::Alpha(b'G'),
        0x04 => LogicalKey::Alpha(b'H'),
        0x22 => LogicalKey::Alpha(b'I'),
        0x26 => LogicalKey::Alpha(b'J'),
        0x28 => LogicalKey::Alpha(b'K'),
        0x25 => LogicalKey::Alpha(b'L'),
        0x2E => LogicalKey::Alpha(b'M'),
        0x2D => LogicalKey::Alpha(b'N'),
        0x1F => LogicalKey::Alpha(b'O'),
        0x23 => LogicalKey::Alpha(b'P'),
        0x0C => LogicalKey::Alpha(b'Q'),
        0x0F => LogicalKey::Alpha(b'R'),
        0x01 => LogicalKey::Alpha(b'S'),
        0x11 => LogicalKey::Alpha(b'T'),
        0x20 => LogicalKey::Alpha(b'U'),
        0x09 => LogicalKey::Alpha(b'V'),
        0x0D => LogicalKey::Alpha(b'W'),
        0x07 => LogicalKey::Alpha(b'X'),
        0x10 => LogicalKey::Alpha(b'Y'),
        0x06 => LogicalKey::Alpha(b'Z'),
        0x1D => LogicalKey::Digit(0),
        0x12 => LogicalKey::Digit(1),
        0x13 => LogicalKey::Digit(2),
        0x14 => LogicalKey::Digit(3),
        0x15 => LogicalKey::Digit(4),
        0x17 => LogicalKey::Digit(5),
        0x16 => LogicalKey::Digit(6),
        0x1A => LogicalKey::Digit(7),
        0x1C => LogicalKey::Digit(8),
        0x19 => LogicalKey::Digit(9),
        0x52 => LogicalKey::NumpadDigit(0),
        0x53 => LogicalKey::NumpadDigit(1),
        0x54 => LogicalKey::NumpadDigit(2),
        0x55 => LogicalKey::NumpadDigit(3),
        0x56 => LogicalKey::NumpadDigit(4),
        0x57 => LogicalKey::NumpadDigit(5),
        0x58 => LogicalKey::NumpadDigit(6),
        0x59 => LogicalKey::NumpadDigit(7),
        0x5B => LogicalKey::NumpadDigit(8),
        0x5C => LogicalKey::NumpadDigit(9),
        0x33 => LogicalKey::Backspace,
        0x30 => LogicalKey::Tab,
        0x24 | 0x4C => LogicalKey::Return,
        0x38 | 0x3C => LogicalKey::Shift,
        0x35 => LogicalKey::Escape,
        0x31 => LogicalKey::Space,
        0x74 => LogicalKey::PageUp,
        0x79 => LogicalKey::PageDown,
        0x77 => LogicalKey::End,
        0x73 => LogicalKey::Home,
        0x7B => LogicalKey::Left,
        0x7E => LogicalKey::Up,
        0x7C => LogicalKey::Right,
        0x7D => LogicalKey::Down,
        0x75 => LogicalKey::Delete,
        0x29 => LogicalKey::Semicolon,
        0x18 => LogicalKey::Equal,
        0x2B => LogicalKey::Comma,
        0x1B => LogicalKey::Minus,
        0x2F => LogicalKey::Period,
        0x2C => LogicalKey::Slash,
        0x32 => LogicalKey::Backquote,
        0x21 => LogicalKey::LeftBracket,
        0x2A => LogicalKey::Backslash,
        0x1E => LogicalKey::RightBracket,
        0x27 => LogicalKey::Quote,
        0x0A => LogicalKey::Oem8,
        0x43 => LogicalKey::KeypadMultiply,
        0x45 => LogicalKey::KeypadAdd,
        0x5F => LogicalKey::KeypadSeparator,
        0x4E => LogicalKey::KeypadSubtract,
        0x41 => LogicalKey::KeypadDecimal,
        0x4B => LogicalKey::KeypadDivide,
        _ => LogicalKey::Other,
    }
}

/// macOS 同步 classify 入口：直接调用 `core_engine::classify_ref`，与 macOS `classify.bin` 100% 同源。
pub fn classify_macos_key_sync(
    cfg: &ClassifyConfig,
    state: &EditState,
    code: u32,
    mods: Mods,
    caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    let event = ClassifyKeyEvent {
        key: macos_keycode_to_logical_key(code),
        mods,
        caps,
    };
    classify_ref(cfg, state, event)
}

/// 将 Windows 原始虚拟键码映射到规范 `LogicalKey`（供 S0.5-6 同步 IPC classify 回退使用）。
pub fn windows_vk_to_logical_key(code: u32) -> LogicalKey {
    match code {
        0x41..=0x5A => LogicalKey::Alpha(code as u8),
        0x30..=0x39 => LogicalKey::Digit((code - 0x30) as u8),
        0x60..=0x69 => LogicalKey::NumpadDigit((code - 0x60) as u8),
        0x08 => LogicalKey::Backspace,
        0x09 => LogicalKey::Tab,
        0x0D => LogicalKey::Return,
        0x10 | 0xA0 | 0xA1 => LogicalKey::Shift,
        0x1B => LogicalKey::Escape,
        0x20 => LogicalKey::Space,
        0x21 => LogicalKey::PageUp,
        0x22 => LogicalKey::PageDown,
        0x23 => LogicalKey::End,
        0x24 => LogicalKey::Home,
        0x25 => LogicalKey::Left,
        0x26 => LogicalKey::Up,
        0x27 => LogicalKey::Right,
        0x28 => LogicalKey::Down,
        0x2E => LogicalKey::Delete,
        0xBA => LogicalKey::Semicolon,
        0xBB => LogicalKey::Equal,
        0xBC => LogicalKey::Comma,
        0xBD => LogicalKey::Minus,
        0xBE => LogicalKey::Period,
        0xBF => LogicalKey::Slash,
        0xC0 => LogicalKey::Backquote,
        0xDB => LogicalKey::LeftBracket,
        0xDC => LogicalKey::Backslash,
        0xDD => LogicalKey::RightBracket,
        0xDE => LogicalKey::Quote,
        0xDF => LogicalKey::Oem8,
        0x6A => LogicalKey::KeypadMultiply,
        0x6B => LogicalKey::KeypadAdd,
        0x6C => LogicalKey::KeypadSeparator,
        0x6D => LogicalKey::KeypadSubtract,
        0x6E => LogicalKey::KeypadDecimal,
        0x6F => LogicalKey::KeypadDivide,
        _ => LogicalKey::Other,
    }
}

/// S0.5-6 同步 IPC classify 回退入口：直接调用 `core_engine::classify_ref`，
/// 保证在宿主 ISA 超出本地解释器版本时，服务端同步判定与 `classify.bin` 100% 同源。
pub fn classify_windows_key_sync(
    cfg: &ClassifyConfig,
    state: &EditState,
    code: u32,
    mods: Mods,
    caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    let event = ClassifyKeyEvent {
        key: windows_vk_to_logical_key(code),
        mods,
        caps,
    };
    classify_ref(cfg, state, event)
}

/// 将 `EditState` 编码为权威 postcard 字节流（N4：严格 ≤ 2048 字节）。
pub fn encode_edit_state(state: &EditState) -> Result<Vec<u8>, String> {
    let bytes =
        postcard::to_allocvec(state).map_err(|e| format!("postcard 编码 EditState 失败: {e}"))?;
    if bytes.len() > protocol::EDIT_STATE_MAX_BYTES {
        return Err(format!(
            "EditState 编码长度 {} 超过 N4 上限 {}",
            bytes.len(),
            protocol::EDIT_STATE_MAX_BYTES
        ));
    }
    Ok(bytes)
}

/// 从 postcard 字节流解码 `EditState`。
pub fn decode_edit_state(bytes: &[u8]) -> Result<EditState, String> {
    postcard::from_bytes(bytes).map_err(|e| format!("postcard 解码 EditState 失败: {e}"))
}

/// 将 `KeyIntent` 编码为 postcard 字节流。
pub fn encode_key_intent(intent: &KeyIntent) -> Result<Vec<u8>, String> {
    postcard::to_allocvec(intent).map_err(|e| format!("postcard 编码 KeyIntent 失败: {e}"))
}

const fn encode_intent(intent: KeyIntent) -> u32 {
    match intent {
        KeyIntent::Backspace => 0x0001,
        KeyIntent::Delete => 0x0002,
        KeyIntent::DeleteCandidate => 0x0003,
        KeyIntent::MoveLeft => 0x0004,
        KeyIntent::MoveRight => 0x0005,
        KeyIntent::MoveHome => 0x0006,
        KeyIntent::MoveEnd => 0x0007,
        KeyIntent::PagePrev => 0x0008,
        KeyIntent::PageNext => 0x0009,
        KeyIntent::CandidatePrev => 0x000A,
        KeyIntent::CandidateNext => 0x000B,
        KeyIntent::SelectEdgeLeft => 0x000C,
        KeyIntent::SelectEdgeRight => 0x000D,
        KeyIntent::Confirm => 0x000E,
        KeyIntent::ToggleAscii => 0x000F,
        KeyIntent::ToggleTraditional => 0x0010,
        KeyIntent::ToggleFullWidth => 0x0011,
        KeyIntent::TogglePunct => 0x0012,
        KeyIntent::CommitRaw => 0x0013,
        KeyIntent::Cancel => 0x0014,
        KeyIntent::VimEscape => 0x0015,
        KeyIntent::SelectDigit(d) => 0x0100 | (d as u32),
        KeyIntent::Char(c) => 0x0100_0000 | (c as u32),
        _ => 0,
    }
}

fn parse_keymap_mods(mods: &[&str]) -> Result<u16, String> {
    let mut mask = 0u16;
    for &m in mods {
        match m {
            "shift" => mask |= Mods::SHIFT,
            "ctrl" => mask |= Mods::CTRL,
            "alt" => mask |= Mods::ALT,
            "super" | "meta" | "cmd" => mask |= Mods::SUPER,
            other => return Err(format!("未知 keymap 修饰键: `{other}`")),
        }
    }
    Ok(mask)
}

fn parse_keymap_intent(name: &str) -> Result<KeyIntent, String> {
    match name {
        "Backspace" => Ok(KeyIntent::Backspace),
        "Delete" => Ok(KeyIntent::Delete),
        "DeleteCandidate" => Ok(KeyIntent::DeleteCandidate),
        "MoveLeft" => Ok(KeyIntent::MoveLeft),
        "MoveRight" => Ok(KeyIntent::MoveRight),
        "MoveHome" => Ok(KeyIntent::MoveHome),
        "MoveEnd" => Ok(KeyIntent::MoveEnd),
        "PagePrev" => Ok(KeyIntent::PagePrev),
        "PageNext" => Ok(KeyIntent::PageNext),
        "CandidatePrev" => Ok(KeyIntent::CandidatePrev),
        "CandidateNext" => Ok(KeyIntent::CandidateNext),
        "SelectEdgeLeft" => Ok(KeyIntent::SelectEdgeLeft),
        "SelectEdgeRight" => Ok(KeyIntent::SelectEdgeRight),
        "Confirm" => Ok(KeyIntent::Confirm),
        "ToggleAscii" => Ok(KeyIntent::ToggleAscii),
        "ToggleTraditional" => Ok(KeyIntent::ToggleTraditional),
        "ToggleFullWidth" => Ok(KeyIntent::ToggleFullWidth),
        "TogglePunct" => Ok(KeyIntent::TogglePunct),
        "CommitRaw" => Ok(KeyIntent::CommitRaw),
        "Cancel" => Ok(KeyIntent::Cancel),
        "VimEscape" => Ok(KeyIntent::VimEscape),
        other => Err(format!("未知 keymap intent: `{other}`")),
    }
}

#[derive(Default)]
struct ParsedPunctGuard {
    pair_punct: Option<bool>,
    double_quote_open: Option<bool>,
    single_quote_open: Option<bool>,
    after_digit: Option<bool>,
}

fn parse_punct_guard(guard: Option<&str>) -> Result<ParsedPunctGuard, String> {
    let mut parsed = ParsedPunctGuard::default();
    let Some(raw) = guard else {
        return Ok(parsed);
    };
    for part in raw.split("&&") {
        let term = part.trim();
        let (lhs, rhs) = term
            .split_once("==")
            .ok_or_else(|| format!("非法 guard 子句: `{term}`"))?;
        let val = match rhs.trim() {
            "true" => true,
            "false" => false,
            other => return Err(format!("非法 guard 布尔值: `{other}`")),
        };
        match lhs.trim() {
            "pair_punct" => parsed.pair_punct = Some(val),
            "double_quote_open" => parsed.double_quote_open = Some(val),
            "single_quote_open" => parsed.single_quote_open = Some(val),
            "after_digit" => parsed.after_digit = Some(val),
            other => return Err(format!("未知 guard 字段: `{other}`")),
        }
    }
    Ok(parsed)
}

fn punct_key_id_from_name(name: &str) -> Result<u16, String> {
    match name {
        "Period" => Ok(PUNCT_PERIOD),
        "Quote" => Ok(PUNCT_QUOTE),
        "Comma" => Ok(PUNCT_COMMA),
        "LeftBracket" => Ok(PUNCT_LEFT_BRACKET),
        "RightBracket" => Ok(PUNCT_RIGHT_BRACKET),
        "Slash" => Ok(PUNCT_SLASH),
        "Semicolon" => Ok(PUNCT_SEMICOLON),
        "Backslash" => Ok(PUNCT_BACKSLASH),
        "Backquote" => Ok(PUNCT_BACKQUOTE),
        "Minus" => Ok(PUNCT_MINUS),
        "Equal" => Ok(PUNCT_EQUAL),
        "Digit0" => Ok(PUNCT_DIGIT_BASE),
        "Digit1" => Ok(PUNCT_DIGIT_BASE + 1),
        "Digit2" => Ok(PUNCT_DIGIT_BASE + 2),
        "Digit3" => Ok(PUNCT_DIGIT_BASE + 3),
        "Digit4" => Ok(PUNCT_DIGIT_BASE + 4),
        "Digit5" => Ok(PUNCT_DIGIT_BASE + 5),
        "Digit6" => Ok(PUNCT_DIGIT_BASE + 6),
        "Digit7" => Ok(PUNCT_DIGIT_BASE + 7),
        "Digit8" => Ok(PUNCT_DIGIT_BASE + 8),
        "Digit9" => Ok(PUNCT_DIGIT_BASE + 9),
        other => Err(format!("未知 punct_fst 键名: `{other}`")),
    }
}

#[derive(Clone, Copy)]
struct KeymapRecord {
    code: u32,
    keypad: u8,
    mods: u16,
    intent: u32,
}

#[derive(Clone, Copy)]
struct MealyRecord {
    key_code: u16,
    guard_mask: u8,
    guard_val: u8,
    str_off: u32,
    str_len: u16,
    caret_delta: i8,
    state_xor: u8,
    state_clear: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct NodeId(usize);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RawNode {
    Branch {
        opcode: u8,
        var_id: u8,
        imm: u32,
        true_next: NodeId,
        false_next: NodeId,
    },
    Terminal {
        opcode: u8,
        imm: u32,
    },
}

struct FinalDagNode {
    opcode: u8,
    var_id: u8,
    imm: u32,
    true_next: u16,
    false_next: u16,
}

#[derive(Default)]
struct DagBuilder {
    nodes: Vec<RawNode>,
    dedup: BTreeMap<RawNode, NodeId>,
}

impl DagBuilder {
    fn intern(&mut self, node: RawNode) -> NodeId {
        if let Some(&id) = self.dedup.get(&node) {
            return id;
        }
        let id = NodeId(self.nodes.len());
        self.nodes.push(node);
        self.dedup.insert(node, id);
        id
    }

    fn ret_pass(&mut self) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_RET_PASS,
            imm: 0,
        })
    }

    fn ret_eat(&mut self, intent: Option<KeyIntent>) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_RET_EAT,
            imm: intent.map_or(0, encode_intent),
        })
    }

    fn ret_eat_step(&mut self, intent: Option<KeyIntent>) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_RET_EAT_STEP,
            imm: intent.map_or(0, encode_intent),
        })
    }

    fn exec_mealy(&mut self, key_code: u16) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_EXEC_MEALY,
            imm: u32::from(key_code),
        })
    }

    fn branch(
        &mut self,
        opcode: u8,
        var_id: u8,
        imm: u32,
        true_next: NodeId,
        false_next: NodeId,
    ) -> NodeId {
        if true_next == false_next {
            return true_next;
        }
        self.intern(RawNode::Branch {
            opcode,
            var_id,
            imm,
            true_next,
            false_next,
        })
    }

    fn eq(&mut self, var_id: u8, imm: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_EQ, var_id, imm, t, f)
    }

    fn ne(&mut self, var_id: u8, imm: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_NE, var_id, imm, t, f)
    }

    fn gt(&mut self, var_id: u8, imm: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_GT, var_id, imm, t, f)
    }

    fn bit_all(&mut self, var_id: u8, mask: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_BIT_ALL, var_id, mask, t, f)
    }

    fn bit_none(&mut self, var_id: u8, mask: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_BIT_NONE, var_id, mask, t, f)
    }

    fn in_range(&mut self, var_id: u8, lo: u16, hi: u16, t: NodeId, f: NodeId) -> NodeId {
        let imm = (u32::from(hi) << 16) | u32::from(lo);
        self.branch(OP_IN_RANGE, var_id, imm, t, f)
    }

    fn match_codes(&mut self, codes: &[u32], hit: NodeId, miss: NodeId) -> NodeId {
        if codes.is_empty() || hit == miss {
            return miss;
        }
        let mut sorted = codes.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if let (Some(&first), Some(&last)) = (sorted.first(), sorted.last())
            && sorted.len() >= 2
            && last - first + 1 == sorted.len() as u32
            && let (Ok(lo), Ok(hi)) = (u16::try_from(first), u16::try_from(last))
        {
            return self.in_range(VAR_CODE, lo, hi, hit, miss);
        }
        let mut cur = miss;
        for &c in sorted.iter().rev() {
            cur = self.eq(VAR_CODE, c, hit, cur);
        }
        cur
    }

    fn finalize(&self, root: NodeId) -> Result<Vec<FinalDagNode>, String> {
        let mut reachable = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !reachable.insert(id) {
                continue;
            }
            if let RawNode::Branch {
                true_next,
                false_next,
                ..
            } = self.nodes[id.0]
            {
                stack.push(true_next);
                stack.push(false_next);
            }
        }
        if reachable.len() > MAX_DAG_NODES {
            return Err(format!(
                "DAG 节点数 {} 超过上限 {}",
                reachable.len(),
                MAX_DAG_NODES
            ));
        }
        let ordered: Vec<NodeId> = reachable.into_iter().rev().collect();
        let mut remap = BTreeMap::new();
        for (new_idx, &old_id) in ordered.iter().enumerate() {
            remap.insert(old_id, new_idx as u16);
        }
        let mut out = Vec::with_capacity(ordered.len());
        for &old_id in &ordered {
            let node = match self.nodes[old_id.0] {
                RawNode::Branch {
                    opcode,
                    var_id,
                    imm,
                    true_next,
                    false_next,
                } => FinalDagNode {
                    opcode,
                    var_id,
                    imm,
                    true_next: remap[&true_next],
                    false_next: remap[&false_next],
                },
                RawNode::Terminal { opcode, imm } => FinalDagNode {
                    opcode,
                    var_id: 0,
                    imm,
                    true_next: DAG_TERMINAL_NEXT,
                    false_next: DAG_TERMINAL_NEXT,
                },
            };
            out.push(node);
        }
        Ok(out)
    }
}

#[derive(Default)]
struct StrPoolBuilder {
    bytes: Vec<u8>,
    intern: BTreeMap<String, (u32, u16)>,
}

impl StrPoolBuilder {
    fn push(&mut self, text: &str) -> Result<(u32, u16), String> {
        if let Some(&loc) = self.intern.get(text) {
            return Ok(loc);
        }
        let off = u32::try_from(self.bytes.len()).map_err(|_| "strpool 偏移溢出")?;
        let len = u16::try_from(text.len()).map_err(|_| "strpool 单串超长")?;
        self.bytes.extend_from_slice(text.as_bytes());
        self.intern.insert(text.to_string(), (off, len));
        Ok((off, len))
    }
}

fn dispatch_logical_keys(
    dag: &mut DagBuilder,
    keys: &[PlatformPhysicalKey],
    arms: &[(LogicalKey, NodeId)],
    fallthrough: NodeId,
) -> NodeId {
    let mut cur = fallthrough;
    for &(logical, target) in arms.iter().rev() {
        let codes = codes_for(keys, logical);
        cur = dag.match_codes(&codes, target, cur);
    }
    cur
}

fn build_all_digits_char(
    dag: &mut DagBuilder,
    keys: &[PlatformPhysicalKey],
    fallthrough: NodeId,
) -> NodeId {
    let mut cur = fallthrough;
    for d in (0u8..=9).rev() {
        let leaf = dag.ret_eat_step(Some(KeyIntent::Char((b'0' + d) as char)));
        let mut codes = codes_for(keys, LogicalKey::Digit(d));
        codes.extend(codes_for(keys, LogicalKey::NumpadDigit(d)));
        cur = dag.match_codes(&codes, leaf, cur);
    }
    cur
}

fn sha256_128(data: &[u8]) -> [u8; 16] {
    const H0: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let compress = |st: &mut [u32; 8], blk: &[u8; 64]| {
        let mut w = [0u32; 64];
        for (word, c) in w.iter_mut().take(16).zip(blk.chunks_exact(4)) {
            *word = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *st;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in st.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *dst = dst.wrapping_add(add);
        }
    };
    let mut state = H0;
    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        let mut blk = [0u8; 64];
        blk.copy_from_slice(chunk);
        compress(&mut state, &blk);
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    if rem.len() >= 56 {
        compress(&mut state, &tail);
        tail = [0u8; 64];
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut state, &tail);
    let mut out = [0u8; 16];
    for (i, word) in state.iter().take(4).enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// 根据给定 `ClassifyConfig` 编译 Windows 当前 ISA（`ISA_VERSION`）`classify.bin`（TSCG）并经 `interp::load` 校验。
pub fn compile_windows_classify_bin(cfg: &ClassifyConfig) -> Result<Vec<u8>, String> {
    compile_windows_classify_bin_isa(cfg, ISA_VERSION)
}

/// 按指定 ISA 版本编译 Windows `classify.bin`。`isa_version = ISA_VERSION - 1`（N-1）时规则 20
/// 退化为 `special != None`（不读 `VAR_SYMBOL_PREFIX`），供旧 DLL 快路径；当前 ISA 用完整规则。
pub fn compile_windows_classify_bin_isa(
    cfg: &ClassifyConfig,
    isa_version: u16,
) -> Result<Vec<u8>, String> {
    compile_platform_classify_bin(
        "Windows",
        &windows_physical_keys(),
        WIN_KEYMAP_BINDS,
        cfg,
        isa_version,
    )
}

/// 根据给定 `ClassifyConfig` 编译 macOS 当前 ISA `classify.bin`（TSCG，消费 `keymaps/mac.toml` + `punct_fst.toml`）
/// 并经 `interp::load` 校验。
pub fn compile_macos_classify_bin(cfg: &ClassifyConfig) -> Result<Vec<u8>, String> {
    compile_macos_classify_bin_isa(cfg, ISA_VERSION)
}

/// 按指定 ISA 版本编译 macOS `classify.bin`（语义同 [`compile_windows_classify_bin_isa`]）。
pub fn compile_macos_classify_bin_isa(
    cfg: &ClassifyConfig,
    isa_version: u16,
) -> Result<Vec<u8>, String> {
    compile_platform_classify_bin(
        "macOS",
        &macos_physical_keys(),
        MAC_KEYMAP_BINDS,
        cfg,
        isa_version,
    )
}

fn compile_platform_classify_bin(
    platform_label: &str,
    keys: &[PlatformPhysicalKey],
    keymap_binds: &[KeymapBindDef],
    cfg: &ClassifyConfig,
    isa_version: u16,
) -> Result<Vec<u8>, String> {
    // 1. Keymap（消费 xtask codegen 生成的平台 keymaps/*.toml 真源表）
    let mut keymap = Vec::with_capacity(keymap_binds.len());
    for b in keymap_binds {
        if let Some(setting_name) = b.when_setting {
            let enabled = match setting_name {
                "page_numpad" => cfg.page_numpad,
                "page_comma_period" => cfg.page_comma_period,
                "page_minus_equal" => cfg.page_minus_equal,
                "page_brackets" => cfg.page_brackets,
                "key_toggle_ascii_ctrl_space" => cfg.key_toggle_ascii_ctrl_space,
                other => return Err(format!("keymap 未知 when_setting: `{other}`")),
            };
            if !enabled {
                continue;
            }
        }
        keymap.push(KeymapRecord {
            code: b.code,
            keypad: u8::from(b.keypad),
            mods: parse_keymap_mods(b.mods)?,
            intent: encode_intent(parse_keymap_intent(b.intent)?),
        });
    }
    keymap.sort_unstable_by_key(|e| (e.code, e.keypad, e.mods));

    // 2. Mealy（消费 xtask codegen 生成的 punct_fst.toml 真源表 + 半角保底符号）
    let mut strpool = StrPoolBuilder::default();
    let mut mealy = Vec::with_capacity(PUNCT_TRANSITIONS.len() + 16);
    for t in PUNCT_TRANSITIONS {
        let guard = parse_punct_guard(t.guard)?;
        if let Some(req_pair) = guard.pair_punct
            && req_pair != cfg.pair_punct
        {
            continue;
        }
        let key_code = punct_key_id_from_name(t.on)?;
        let mut guard_mask = MEALY_GUARD_SHIFT;
        let mut guard_val = if t.shift { MEALY_GUARD_SHIFT } else { 0 };
        if let Some(dq) = guard.double_quote_open {
            guard_mask |= MEALY_GUARD_DOUBLE_QUOTE_OPEN;
            if dq {
                guard_val |= MEALY_GUARD_DOUBLE_QUOTE_OPEN;
            }
        }
        if let Some(sq) = guard.single_quote_open {
            guard_mask |= MEALY_GUARD_SINGLE_QUOTE_OPEN;
            if sq {
                guard_val |= MEALY_GUARD_SINGLE_QUOTE_OPEN;
            }
        }
        if let Some(ad) = guard.after_digit {
            guard_mask |= MEALY_GUARD_AFTER_DIGIT;
            if ad {
                guard_val |= MEALY_GUARD_AFTER_DIGIT;
            }
        }
        let mut state_xor = 0u8;
        if t.toggle_double_quote {
            state_xor |= MEALY_GUARD_DOUBLE_QUOTE_OPEN;
        }
        if t.toggle_single_quote {
            state_xor |= MEALY_GUARD_SINGLE_QUOTE_OPEN;
        }
        let state_clear = if t.set_after_digit == Some(false) {
            MEALY_GUARD_AFTER_DIGIT
        } else {
            0
        };
        let (str_off, str_len) = strpool.push(t.out)?;
        mealy.push(MealyRecord {
            key_code,
            guard_mask,
            guard_val,
            str_off,
            str_len,
            caret_delta: t.caret_delta,
            state_xor,
            state_clear,
        });
    }

    const EXTRA_HALF: &[(u16, u8, u8, &str)] = &[
        (PUNCT_BACKSLASH, MEALY_GUARD_SHIFT, MEALY_GUARD_SHIFT, "|"),
        (PUNCT_BACKQUOTE, MEALY_GUARD_SHIFT, MEALY_GUARD_SHIFT, "~"),
        (PUNCT_MINUS, MEALY_GUARD_SHIFT, 0, "-"),
        (PUNCT_EQUAL, MEALY_GUARD_SHIFT, 0, "="),
        (PUNCT_EQUAL, MEALY_GUARD_SHIFT, MEALY_GUARD_SHIFT, "+"),
        (
            PUNCT_DIGIT_BASE + 2,
            MEALY_GUARD_SHIFT,
            MEALY_GUARD_SHIFT,
            "@",
        ),
        (
            PUNCT_DIGIT_BASE + 3,
            MEALY_GUARD_SHIFT,
            MEALY_GUARD_SHIFT,
            "#",
        ),
        (
            PUNCT_DIGIT_BASE + 5,
            MEALY_GUARD_SHIFT,
            MEALY_GUARD_SHIFT,
            "%",
        ),
        (
            PUNCT_DIGIT_BASE + 7,
            MEALY_GUARD_SHIFT,
            MEALY_GUARD_SHIFT,
            "&",
        ),
        (
            PUNCT_DIGIT_BASE + 8,
            MEALY_GUARD_SHIFT,
            MEALY_GUARD_SHIFT,
            "*",
        ),
        (PUNCT_KEYPAD_ADD, 0, 0, "+"),
        (PUNCT_KEYPAD_MULTIPLY, 0, 0, "*"),
    ];
    for &(key_code, guard_mask, guard_val, text) in EXTRA_HALF {
        let (str_off, str_len) = strpool.push(text)?;
        mealy.push(MealyRecord {
            key_code,
            guard_mask,
            guard_val,
            str_off,
            str_len,
            caret_delta: 0,
            state_xor: 0,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });
    }

    // 3. 无回跳判定 DAG（按 classify.toml 26 条规则自底向上构造）
    let mut dag = DagBuilder::default();
    let pass = dag.ret_pass();
    let mut cur = pass;

    let esc_codes = codes_for(keys, LogicalKey::Escape);
    cur = dag.match_codes(&esc_codes, pass, cur);

    {
        let page_prev = dag.ret_eat_step(Some(KeyIntent::PagePrev));
        let page_next = dag.ret_eat_step(Some(KeyIntent::PageNext));
        let cand_prev = dag.ret_eat_step(Some(KeyIntent::CandidatePrev));
        let cand_next = dag.ret_eat_step(Some(KeyIntent::CandidateNext));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::PageUp, page_prev),
                (LogicalKey::PageDown, page_next),
                (LogicalKey::Up, cand_prev),
                (LogicalKey::Down, cand_next),
            ],
            cur,
        );
        cur = dag.gt(VAR_PAGE_LEN, 0, body, cur);
    }

    // Rule 21: digit_select_candidate → F1：page_len > 0 时非小键盘 0..9 一律 SelectDigit
    {
        let mut digit_chain = cur;
        for d in (0u8..=9).rev() {
            let sel = dag.ret_eat_step(Some(KeyIntent::SelectDigit(d)));
            let codes = codes_for(keys, LogicalKey::Digit(d));
            digit_chain = dag.match_codes(&codes, sel, digit_chain);
        }
        let gate_len = dag.gt(VAR_PAGE_LEN, 0, digit_chain, cur);
        cur = dag.eq(VAR_KEYPAD, 0, gate_len, cur);
    }

    // Rule 20: digit_in_buffer_or_compose → F1 收窄：特殊模式或符号前缀态数字按字符吞键
    // N-1 图（isa_version < 2）不读 VAR_SYMBOL_PREFIX，退化为仅 special 态吞数字（决策 A2）。
    {
        let digits_body = build_all_digits_char(&mut dag, keys, cur);
        if isa_version >= 2 {
            let if_symbol = dag.eq(VAR_SYMBOL_PREFIX, 1, digits_body, cur);
            cur = dag.eq(VAR_SPECIAL, 0, if_symbol, digits_body);
        } else {
            cur = dag.eq(VAR_SPECIAL, 0, cur, digits_body);
        }
    }

    {
        let confirm = dag.ret_eat_step(Some(KeyIntent::Confirm));
        let check_len = dag.gt(VAR_PAGE_LEN, 0, confirm, cur);
        let space_codes = codes_for(keys, LogicalKey::Space);
        cur = dag.match_codes(&space_codes, check_len, cur);
    }

    {
        let del_cand = dag.ret_eat_step(Some(KeyIntent::DeleteCandidate));
        let check_len = dag.gt(VAR_PAGE_LEN, 0, del_cand, cur);
        let check_ctrl = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), check_len, cur);
        let del_codes = codes_for(keys, LogicalKey::Delete);
        cur = dag.match_codes(&del_codes, check_ctrl, cur);
    }

    {
        let bs = dag.ret_eat_step(Some(KeyIntent::Backspace));
        let ret = dag.ret_eat_step(Some(KeyIntent::CommitRaw));
        let tab = dag.ret_eat_step(None);
        let mv_left = dag.ret_eat_step(Some(KeyIntent::MoveLeft));
        let mv_right = dag.ret_eat_step(Some(KeyIntent::MoveRight));
        let mv_home = dag.ret_eat_step(Some(KeyIntent::MoveHome));
        let mv_end = dag.ret_eat_step(Some(KeyIntent::MoveEnd));
        let left = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_left, cur);
        let right = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_right, cur);
        // Ctrl+Backspace 是「删音节」，KeyIntent 缺该变体（S0.5-2 §五）：
        // ctrl 时返回 EatAndStep+None，由 server 16 路由执行 BackspaceSyllable（与 Tab/删词同约定）。
        let bs_ctrl_none = dag.ret_eat_step(None);
        let ctrl_bs = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), bs_ctrl_none, bs);
        let home = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_home, cur);
        let end = dag.bit_none(VAR_MODS, u32::from(Mods::ALT), mv_end, cur);
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Backspace, ctrl_bs),
                (LogicalKey::Return, ret),
                (LogicalKey::Tab, tab),
                (LogicalKey::Left, left),
                (LogicalKey::Right, right),
                (LogicalKey::Home, home),
                (LogicalKey::End, end),
            ],
            cur,
        );
        cur = dag.eq(VAR_BUFFER_EMPTY, 0, body, cur);
    }

    {
        let mut lower_dispatch = pass;
        let mut upper_dispatch = pass;
        let mut all_alpha_codes = Vec::with_capacity(26);
        for b in (b'A'..=b'Z').rev() {
            let codes = codes_for(keys, LogicalKey::Alpha(b));
            let lo_leaf = dag.ret_eat_step(Some(KeyIntent::Char(b.to_ascii_lowercase() as char)));
            let hi_leaf = dag.ret_eat_step(Some(KeyIntent::Char(b as char)));
            lower_dispatch = dag.match_codes(&codes, lo_leaf, lower_dispatch);
            upper_dispatch = dag.match_codes(&codes, hi_leaf, upper_dispatch);
            all_alpha_codes.extend(codes);
        }
        let by_caps = dag.eq(VAR_CAPS, 0, lower_dispatch, upper_dispatch);
        let no_ctrl_alt = dag.bit_none(VAR_MODS, u32::from(Mods::CTRL | Mods::ALT), by_caps, pass);
        let alpha_body = dag.eq(VAR_MODE_ASCII, 1, pass, no_ctrl_alt);
        cur = dag.match_codes(&all_alpha_codes, alpha_body, cur);
    }

    {
        let mut shift_digits = cur;
        for d in (0u8..=9).rev() {
            let mealy_node = dag.exec_mealy(PUNCT_DIGIT_BASE + u16::from(d));
            let mut codes = codes_for(keys, LogicalKey::Digit(d));
            codes.extend(codes_for(keys, LogicalKey::NumpadDigit(d)));
            shift_digits = dag.match_codes(&codes, mealy_node, shift_digits);
        }
        let after_always_punct = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), shift_digits, cur);

        let always_punct_arms = [
            (LogicalKey::Period, dag.exec_mealy(PUNCT_PERIOD)),
            (LogicalKey::KeypadDecimal, dag.exec_mealy(PUNCT_PERIOD)),
            (LogicalKey::Quote, dag.exec_mealy(PUNCT_QUOTE)),
            (LogicalKey::Comma, dag.exec_mealy(PUNCT_COMMA)),
            (LogicalKey::KeypadSeparator, dag.exec_mealy(PUNCT_COMMA)),
            (LogicalKey::LeftBracket, dag.exec_mealy(PUNCT_LEFT_BRACKET)),
            (
                LogicalKey::RightBracket,
                dag.exec_mealy(PUNCT_RIGHT_BRACKET),
            ),
            (LogicalKey::Slash, dag.exec_mealy(PUNCT_SLASH)),
            (LogicalKey::KeypadDivide, dag.exec_mealy(PUNCT_SLASH)),
            (LogicalKey::Semicolon, dag.exec_mealy(PUNCT_SEMICOLON)),
            (LogicalKey::Backslash, dag.exec_mealy(PUNCT_BACKSLASH)),
            (LogicalKey::Backquote, dag.exec_mealy(PUNCT_BACKQUOTE)),
            (LogicalKey::Minus, dag.exec_mealy(PUNCT_MINUS)),
            (LogicalKey::KeypadSubtract, dag.exec_mealy(PUNCT_MINUS)),
            (LogicalKey::Equal, dag.exec_mealy(PUNCT_EQUAL)),
            (LogicalKey::KeypadAdd, dag.exec_mealy(PUNCT_KEYPAD_ADD)),
            (
                LogicalKey::KeypadMultiply,
                dag.exec_mealy(PUNCT_KEYPAD_MULTIPLY),
            ),
        ];
        let punct_dispatch =
            dispatch_logical_keys(&mut dag, keys, &always_punct_arms, after_always_punct);
        let check_ascii_punct = dag.eq(VAR_MODE_ASCII_PUNCT, 0, punct_dispatch, cur);
        cur = dag.eq(VAR_MODE_ASCII, 0, check_ascii_punct, cur);
    }

    // A2：-/=/[/] 翻页/以词定字前移至标点规则之后编译（求值序先于标点）；!shift 守卫。
    if cfg.page_brackets {
        let edge_l = dag.ret_eat_step(Some(KeyIntent::SelectEdgeLeft));
        let edge_r = dag.ret_eat_step(Some(KeyIntent::SelectEdgeRight));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::LeftBracket, edge_l),
                (LogicalKey::RightBracket, edge_r),
            ],
            cur,
        );
        let no_shift = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
        cur = dag.gt(VAR_PAGE_LEN, 0, no_shift, cur);
    }

    if cfg.page_minus_equal || cfg.page_numpad {
        let page_prev = dag.ret_eat_step(Some(KeyIntent::PagePrev));
        let page_next = dag.ret_eat_step(Some(KeyIntent::PageNext));
        let mut body = cur;
        if cfg.page_numpad {
            let np = dispatch_logical_keys(
                &mut dag,
                keys,
                &[
                    (LogicalKey::KeypadSubtract, page_prev),
                    (LogicalKey::KeypadAdd, page_next),
                ],
                body,
            );
            body = dag.eq(VAR_KEYPAD, 1, np, body);
        }
        if cfg.page_minus_equal {
            let main_pm = dispatch_logical_keys(
                &mut dag,
                keys,
                &[
                    (LogicalKey::Minus, page_prev),
                    (LogicalKey::Equal, page_next),
                ],
                body,
            );
            body = dag.eq(VAR_KEYPAD, 0, main_pm, body);
        }
        let no_shift = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
        cur = dag.gt(VAR_PAGE_LEN, 0, no_shift, cur);
    }

    {
        let apo = dag.ret_eat_step(Some(KeyIntent::Char('\'')));
        let n = dag.eq(VAR_BUFFER_EMPTY, 0, apo, cur);
        let n = dag.eq(VAR_SPECIAL, 0, n, cur);
        let n = dag.eq(VAR_IN_COMPOSE, 0, n, cur);
        let n = dag.eq(VAR_MODE_ASCII, 0, n, cur);
        let n = dag.bit_none(
            VAR_MODS,
            u32::from(Mods::SHIFT | Mods::CTRL | Mods::ALT),
            n,
            cur,
        );
        let quote_codes = codes_for(keys, LogicalKey::Quote);
        cur = dag.match_codes(&quote_codes, n, cur);
    }

    {
        let semi = dag.ret_eat_step(Some(KeyIntent::Char(';')));
        let n = dag.eq(VAR_SEMICOLON_ACTIVE, 1, semi, cur);
        let n = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), n, cur);
        let semi_codes = codes_for(keys, LogicalKey::Semicolon);
        cur = dag.match_codes(&semi_codes, n, cur);
    }

    if cfg.page_comma_period {
        let page_prev = dag.ret_eat_step(Some(KeyIntent::PagePrev));
        let page_next = dag.ret_eat_step(Some(KeyIntent::PageNext));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Comma, page_prev),
                (LogicalKey::Period, page_next),
            ],
            cur,
        );
        let n = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
        let n = dag.eq(VAR_KEYPAD, 0, n, cur);
        cur = dag.gt(VAR_PAGE_LEN, 0, n, cur);
    }

    {
        let c_plus = dag.ret_eat_step(Some(KeyIntent::Char('+')));
        let c_eq = dag.ret_eat_step(Some(KeyIntent::Char('=')));
        let eq_plus = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), c_plus, c_eq);
        let c_minus = dag.ret_eat_step(Some(KeyIntent::Char('-')));
        let c_slash = dag.ret_eat_step(Some(KeyIntent::Char('/')));
        let c_dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let c_quote = dag.ret_eat_step(Some(KeyIntent::Char('\'')));
        let c_bslash = dag.ret_eat_step(Some(KeyIntent::Char('\\')));
        let c_oem8 = dag.ret_eat_step(None);
        let c_mul = dag.ret_eat_step(Some(KeyIntent::Char('*')));
        let body = dispatch_logical_keys(
            &mut dag,
            keys,
            &[
                (LogicalKey::Equal, eq_plus),
                (LogicalKey::Minus, c_minus),
                (LogicalKey::Slash, c_slash),
                (LogicalKey::Period, c_dot),
                (LogicalKey::Quote, c_quote),
                (LogicalKey::Backslash, c_bslash),
                (LogicalKey::Oem8, c_oem8),
                (LogicalKey::KeypadAdd, c_plus),
                (LogicalKey::KeypadSubtract, c_minus),
                (LogicalKey::KeypadMultiply, c_mul),
                (LogicalKey::KeypadDivide, c_slash),
                (LogicalKey::KeypadDecimal, c_dot),
            ],
            cur,
        );
        cur = dag.eq(VAR_SPECIAL, 1, body, cur);
    }

    {
        let dot = dag.ret_eat_step(Some(KeyIntent::Char('.')));
        let mut period_codes = codes_for(keys, LogicalKey::Period);
        period_codes.extend(codes_for(keys, LogicalKey::KeypadDecimal));
        let num_upper_dot = dag.match_codes(&period_codes, dot, cur);
        let num_upper_dot = dag.bit_none(VAR_MODS, u32::from(Mods::SHIFT), num_upper_dot, cur);
        let num_upper_dot = dag.eq(VAR_SPECIAL, 2, num_upper_dot, cur);
        let digits_or_dot = build_all_digits_char(&mut dag, keys, num_upper_dot);
        cur = dag.ne(VAR_SPECIAL, 0, digits_or_dot, cur);
    }

    {
        let del_indexed = dag.ret_eat_step(None);
        let mut d1_9_codes = Vec::with_capacity(9);
        for d in 1u8..=9 {
            d1_9_codes.extend(codes_for(keys, LogicalKey::Digit(d)));
        }
        let body = dag.match_codes(&d1_9_codes, del_indexed, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL | Mods::SHIFT), body, cur);
    }

    if cfg.key_toggle_traditional.is_ascii_uppercase() {
        let toggle_trad = dag.ret_eat_step(Some(KeyIntent::ToggleTraditional));
        let target_codes = codes_for(keys, LogicalKey::Alpha(cfg.key_toggle_traditional));
        let body = dag.match_codes(&target_codes, toggle_trad, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL | Mods::SHIFT), body, cur);
    }

    if cfg.key_toggle_punct == 1 {
        let toggle_punct = dag.ret_eat_step(Some(KeyIntent::TogglePunct));
        let period_codes = codes_for(keys, LogicalKey::Period);
        let body = dag.match_codes(&period_codes, toggle_punct, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), body, cur);
    }

    if cfg.key_toggle_fullwidth == 1 {
        let toggle_fw = dag.ret_eat_step(Some(KeyIntent::ToggleFullWidth));
        let space_codes = codes_for(keys, LogicalKey::Space);
        let body = dag.match_codes(&space_codes, toggle_fw, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::SHIFT), body, cur);
    }

    if cfg.key_toggle_ascii_ctrl_space {
        let toggle_ascii = dag.ret_eat_step(Some(KeyIntent::ToggleAscii));
        let space_codes = codes_for(keys, LogicalKey::Space);
        let body = dag.match_codes(&space_codes, toggle_ascii, cur);
        cur = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), body, cur);
    }

    {
        let eat_shift = dag.ret_eat(None);
        let shift_codes = codes_for(keys, LogicalKey::Shift);
        cur = dag.match_codes(&shift_codes, eat_shift, cur);
    }

    {
        let mut ctrl_vim_codes = codes_for(keys, LogicalKey::Alpha(b'C'));
        ctrl_vim_codes.extend(codes_for(keys, LogicalKey::LeftBracket));
        let ctrl_vim = dag.match_codes(&ctrl_vim_codes, pass, cur);
        let check_ctrl = dag.bit_all(VAR_MODS, u32::from(Mods::CTRL), ctrl_vim, cur);
        let esc_codes = codes_for(keys, LogicalKey::Escape);
        let vim_body = dag.match_codes(&esc_codes, pass, check_ctrl);
        cur = dag.eq(VAR_MODE_VIM_APP, 1, vim_body, cur);
    }

    let root = dag.eq(VAR_MODE_SECURE, 1, pass, cur);
    let final_dag = dag.finalize(root)?;

    // 4. 序列化为 TSCG ISA v1 容器并经 interp::load 立即校验
    let mut feature_bits = FEATURE_MODE_DAG;
    if !keymap.is_empty() {
        feature_bits |= FEATURE_KEYMAP;
    }
    if !mealy.is_empty() {
        feature_bits |= FEATURE_PUNCT_MEALY;
    }

    let km_bytes = keymap.len() * 12;
    let dag_bytes = final_dag.len() * 12;
    let mealy_bytes = mealy.len() * 16;
    let sp_bytes = strpool.bytes.as_slice();
    let mut out =
        Vec::with_capacity(HEADER_SIZE + km_bytes + dag_bytes + mealy_bytes + sp_bytes.len());

    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&isa_version.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&feature_bits.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);

    let mut cursor = HEADER_SIZE as u32;
    let km_off = if keymap.is_empty() { 0 } else { cursor };
    cursor += km_bytes as u32;
    let dag_off = cursor;
    cursor += dag_bytes as u32;
    let mealy_off = if mealy.is_empty() { 0 } else { cursor };
    cursor += mealy_bytes as u32;
    let str_off = if sp_bytes.is_empty() { 0 } else { cursor };

    out.extend_from_slice(&km_off.to_le_bytes());
    out.extend_from_slice(&(keymap.len() as u32).to_le_bytes());
    out.extend_from_slice(&dag_off.to_le_bytes());
    out.extend_from_slice(&(final_dag.len() as u32).to_le_bytes());
    out.extend_from_slice(&mealy_off.to_le_bytes());
    out.extend_from_slice(&(mealy.len() as u32).to_le_bytes());
    out.extend_from_slice(&str_off.to_le_bytes());
    out.extend_from_slice(&(sp_bytes.len() as u32).to_le_bytes());

    for e in &keymap {
        out.extend_from_slice(&e.code.to_le_bytes());
        out.extend_from_slice(&e.mods.to_le_bytes());
        out.push(e.keypad);
        out.push(0);
        out.extend_from_slice(&e.intent.to_le_bytes());
    }
    for n in &final_dag {
        out.push(n.opcode);
        out.push(n.var_id);
        out.extend_from_slice(&n.imm.to_le_bytes());
        out.extend_from_slice(&n.true_next.to_le_bytes());
        out.extend_from_slice(&n.false_next.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    for m in &mealy {
        out.extend_from_slice(&m.key_code.to_le_bytes());
        out.push(m.guard_mask);
        out.push(m.guard_val);
        out.extend_from_slice(&m.str_off.to_le_bytes());
        out.extend_from_slice(&m.str_len.to_le_bytes());
        out.push(m.caret_delta as u8);
        out.push(m.state_xor);
        out.push(m.state_clear);
        out.extend_from_slice(&[0u8; 3]);
    }
    out.extend_from_slice(sp_bytes);

    let hash = sha256_128(&out[HASH_COVERAGE_OFFSET..]);
    out[0x0C..0x1C].copy_from_slice(&hash);

    if interp::load(&out).is_none() {
        return Err(format!(
            "runtime 生成的 {platform_label} classify.bin 未通过 interp::load 校验"
        ));
    }
    Ok(out)
}
