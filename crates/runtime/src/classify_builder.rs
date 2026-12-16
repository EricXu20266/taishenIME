//! 运行时 `classify.bin`（Windows / macOS ISA v1）生成、同步分类回退与 `EditState` 编解码。
//!
//! - 不依赖离线 `crates/compiler`（严格遵守架构 §2.3 依赖边界）；
//! - C3：DAG / Mealy / TSCG 二进制编码统一收敛至 `crates/classify_dag`（与 compiler 共享单源，
//!   消除双实现漂移源），本模块保留消费 `generated_classify_tables` 的运行期薄入口；
//! - 消费由 `xtask codegen` 从 `crates/schema/{keymaps/{win,mac}.toml, punct_fst.toml}` 生成的静态真源表，
//!   产出与 `crates/compiler` 逐字节一致的 TSCG 二进制图，并在 `crates/compiler` 测试中做全配置逐字节对拍校验。

use core_engine::{ClassifyConfig, ClassifyKeyEvent, LogicalKey, classify_ref};
use protocol::{CapsMode, EditState, ISA_VERSION, KeyIntent, KeyVerdict, Mods};

use crate::generated_classify_tables::{
    KeymapBindDef, MAC_KEYMAP_BINDS, PUNCT_TRANSITIONS, WIN_KEYMAP_BINDS,
};
use classify_dag::mealy::{
    KeymapBindInput, PunctTransitionInput, build_keymap_records, build_mealy_records,
};
use classify_dag::tscg::{StrPoolBuilder, emit_tscg};
use classify_dag::{PhysicalKey, build_rule_dag};

fn windows_physical_keys() -> Vec<PhysicalKey> {
    let mut keys = Vec::with_capacity(82);
    for b in b'A'..=b'Z' {
        keys.push(PhysicalKey {
            code: u32::from(b),
            logical: LogicalKey::Alpha(b),
        });
    }
    for d in 0u8..=9 {
        keys.push(PhysicalKey {
            code: u32::from(b'0' + d),
            logical: LogicalKey::Digit(d),
        });
    }
    for d in 0u8..=9 {
        keys.push(PhysicalKey {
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
        keys.push(PhysicalKey { code, logical });
    }
    keys
}

/// macOS Carbon ANSI-US 键码全表（对齐 `crates/compiler/src/platform.rs` 与 `keymaps/mac.toml`）。
fn macos_physical_keys() -> Vec<PhysicalKey> {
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
        .map(|&(code, logical)| PhysicalKey { code, logical })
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

/// 根据给定 `ClassifyConfig` 编译 Windows 当前 ISA（`ISA_VERSION`）`classify.bin`（TSCG）并经 `interp::load` 校验。
pub fn compile_windows_classify_bin(cfg: &ClassifyConfig) -> Result<Vec<u8>, String> {
    compile_windows_classify_bin_isa(cfg, ISA_VERSION)
}

/// 按指定 ISA 版本编译 Windows `classify.bin`。
///
/// C3：N-1 双图降级分支已退役——规则 20 唯一为 `special != None || symbol_prefix`，
/// 不再按 `isa_version` 退化；`isa_version` 仅写入 TSCG 头部供宿主协商。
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
    keys: &[PhysicalKey],
    keymap_binds: &[KeymapBindDef],
    cfg: &ClassifyConfig,
    isa_version: u16,
) -> Result<Vec<u8>, String> {
    // 1. Keymap（消费 xtask codegen 生成的平台 keymaps/*.toml 真源表）
    let bind_inputs: Vec<KeymapBindInput> = keymap_binds
        .iter()
        .map(|b| KeymapBindInput {
            code: b.code,
            keypad: b.keypad,
            mods: b.mods,
            intent: b.intent,
            when_setting: b.when_setting,
        })
        .collect();
    let keymap = build_keymap_records(&bind_inputs, cfg)?;

    // 2. Mealy（消费 xtask codegen 生成的 punct_fst.toml 真源表 + 半角保底符号）
    let mut strpool = StrPoolBuilder::default();
    let transition_inputs: Vec<PunctTransitionInput> = PUNCT_TRANSITIONS
        .iter()
        .map(|t| PunctTransitionInput {
            on: t.on,
            shift: t.shift,
            guard: t.guard,
            out: t.out,
            caret_delta: t.caret_delta,
            toggle_double_quote: t.toggle_double_quote,
            toggle_single_quote: t.toggle_single_quote,
            set_after_digit: t.set_after_digit,
        })
        .collect();
    let mealy = build_mealy_records(&transition_inputs, cfg, &mut strpool)?;

    // 3. 无回跳判定 DAG（与 compiler 共享单源 classify_dag::build_rule_dag）
    let dag = build_rule_dag(keys, cfg)?;

    // 4. 序列化为 TSCG ISA v1 容器并经 interp::load 立即校验
    let out = emit_tscg(&keymap, &dag, &mealy, strpool.as_bytes(), isa_version)?;
    if interp::load(&out).is_none() {
        return Err(format!(
            "runtime 生成的 {platform_label} classify.bin 未通过 interp::load 校验"
        ));
    }
    Ok(out)
}
