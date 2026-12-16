//! 离线平台键码表（Windows VK 与 macOS Carbon ANSI-US 键码）。
//!
//! 平台原始键码仅存在于 `crates/compiler`（离线编译进 `classify.bin`），
//! 绝不进入 `crates/protocol` 或 `crates/core`（N2 / H1）。

use core_engine::LogicalKey;

/// 目标平台键位集。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetPlatform {
    Windows,
    MacOs,
}

impl TargetPlatform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::MacOs => "macos",
        }
    }
}

/// 单个物理按键到规范 `LogicalKey` 的绑定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalKey {
    pub code: u32,
    pub keypad: bool,
    pub logical: LogicalKey,
}

/// Windows 虚拟键码全表（含小键盘与左右 Shift 别名，对齐 `tsf_keyevent.cpp` + `keymaps/win.toml`）。
pub fn windows_physical_keys() -> Vec<PhysicalKey> {
    let mut keys = Vec::with_capacity(80);
    for b in b'A'..=b'Z' {
        keys.push(PhysicalKey {
            code: u32::from(b),
            keypad: false,
            logical: LogicalKey::Alpha(b),
        });
    }
    for d in 0u8..=9 {
        keys.push(PhysicalKey {
            code: u32::from(b'0' + d),
            keypad: false,
            logical: LogicalKey::Digit(d),
        });
    }
    for d in 0u8..=9 {
        keys.push(PhysicalKey {
            code: 0x60 + u32::from(d), // VK_NUMPAD0..VK_NUMPAD9
            keypad: true,
            logical: LogicalKey::NumpadDigit(d),
        });
    }
    let fixed: &[(u32, bool, LogicalKey)] = &[
        (0x08, false, LogicalKey::Backspace),      // VK_BACK
        (0x09, false, LogicalKey::Tab),            // VK_TAB
        (0x0D, false, LogicalKey::Return),         // VK_RETURN
        (0x10, false, LogicalKey::Shift),          // VK_SHIFT
        (0xA0, false, LogicalKey::Shift),          // VK_LSHIFT
        (0xA1, false, LogicalKey::Shift),          // VK_RSHIFT
        (0x1B, false, LogicalKey::Escape),         // VK_ESCAPE
        (0x20, false, LogicalKey::Space),          // VK_SPACE
        (0x21, false, LogicalKey::PageUp),         // VK_PRIOR
        (0x22, false, LogicalKey::PageDown),       // VK_NEXT
        (0x23, false, LogicalKey::End),            // VK_END
        (0x24, false, LogicalKey::Home),           // VK_HOME
        (0x25, false, LogicalKey::Left),           // VK_LEFT
        (0x26, false, LogicalKey::Up),             // VK_UP
        (0x27, false, LogicalKey::Right),          // VK_RIGHT
        (0x28, false, LogicalKey::Down),           // VK_DOWN
        (0x2E, false, LogicalKey::Delete),         // VK_DELETE
        (0xBA, false, LogicalKey::Semicolon),      // VK_OEM_1
        (0xBB, false, LogicalKey::Equal),          // VK_OEM_PLUS
        (0xBC, false, LogicalKey::Comma),          // VK_OEM_COMMA
        (0xBD, false, LogicalKey::Minus),          // VK_OEM_MINUS
        (0xBE, false, LogicalKey::Period),         // VK_OEM_PERIOD
        (0xBF, false, LogicalKey::Slash),          // VK_OEM_2
        (0xC0, false, LogicalKey::Backquote),      // VK_OEM_3
        (0xDB, false, LogicalKey::LeftBracket),    // VK_OEM_4
        (0xDC, false, LogicalKey::Backslash),      // VK_OEM_5
        (0xDD, false, LogicalKey::RightBracket),   // VK_OEM_6
        (0xDE, false, LogicalKey::Quote),          // VK_OEM_7
        (0xDF, false, LogicalKey::Oem8),           // VK_OEM_8
        (0x6A, true, LogicalKey::KeypadMultiply),  // VK_MULTIPLY
        (0x6B, true, LogicalKey::KeypadAdd),       // VK_ADD
        (0x6C, true, LogicalKey::KeypadSeparator), // VK_SEPARATOR
        (0x6D, true, LogicalKey::KeypadSubtract),  // VK_SUBTRACT
        (0x6E, true, LogicalKey::KeypadDecimal),   // VK_DECIMAL
        (0x6F, true, LogicalKey::KeypadDivide),    // VK_DIVIDE
        (0xFF00, false, LogicalKey::Other),        // 未映射哨兵键码
    ];
    for &(code, keypad, logical) in fixed {
        keys.push(PhysicalKey {
            code,
            keypad,
            logical,
        });
    }
    keys
}

/// macOS Carbon ANSI-US 键码全表（对齐 `keymaps/mac.toml` 与 HIToolbox `Events.h`）。
pub fn macos_physical_keys() -> Vec<PhysicalKey> {
    let fixed: &[(u32, bool, LogicalKey)] = &[
        // 字母键 A..Z（Carbon ANSI-US 物理键码）
        (0x00, false, LogicalKey::Alpha(b'A')),
        (0x0B, false, LogicalKey::Alpha(b'B')),
        (0x08, false, LogicalKey::Alpha(b'C')),
        (0x02, false, LogicalKey::Alpha(b'D')),
        (0x0E, false, LogicalKey::Alpha(b'E')),
        (0x03, false, LogicalKey::Alpha(b'F')),
        (0x05, false, LogicalKey::Alpha(b'G')),
        (0x04, false, LogicalKey::Alpha(b'H')),
        (0x22, false, LogicalKey::Alpha(b'I')),
        (0x26, false, LogicalKey::Alpha(b'J')),
        (0x28, false, LogicalKey::Alpha(b'K')),
        (0x25, false, LogicalKey::Alpha(b'L')),
        (0x2E, false, LogicalKey::Alpha(b'M')),
        (0x2D, false, LogicalKey::Alpha(b'N')),
        (0x1F, false, LogicalKey::Alpha(b'O')),
        (0x23, false, LogicalKey::Alpha(b'P')),
        (0x0C, false, LogicalKey::Alpha(b'Q')),
        (0x0F, false, LogicalKey::Alpha(b'R')),
        (0x01, false, LogicalKey::Alpha(b'S')),
        (0x11, false, LogicalKey::Alpha(b'T')),
        (0x20, false, LogicalKey::Alpha(b'U')),
        (0x09, false, LogicalKey::Alpha(b'V')),
        (0x0D, false, LogicalKey::Alpha(b'W')),
        (0x07, false, LogicalKey::Alpha(b'X')),
        (0x10, false, LogicalKey::Alpha(b'Y')),
        (0x06, false, LogicalKey::Alpha(b'Z')),
        // 主键盘数字 0..9
        (0x1D, false, LogicalKey::Digit(0)),
        (0x12, false, LogicalKey::Digit(1)),
        (0x13, false, LogicalKey::Digit(2)),
        (0x14, false, LogicalKey::Digit(3)),
        (0x15, false, LogicalKey::Digit(4)),
        (0x17, false, LogicalKey::Digit(5)),
        (0x16, false, LogicalKey::Digit(6)),
        (0x1A, false, LogicalKey::Digit(7)),
        (0x1C, false, LogicalKey::Digit(8)),
        (0x19, false, LogicalKey::Digit(9)),
        // 小键盘数字 0..9
        (0x52, true, LogicalKey::NumpadDigit(0)),
        (0x53, true, LogicalKey::NumpadDigit(1)),
        (0x54, true, LogicalKey::NumpadDigit(2)),
        (0x55, true, LogicalKey::NumpadDigit(3)),
        (0x56, true, LogicalKey::NumpadDigit(4)),
        (0x57, true, LogicalKey::NumpadDigit(5)),
        (0x58, true, LogicalKey::NumpadDigit(6)),
        (0x59, true, LogicalKey::NumpadDigit(7)),
        (0x5B, true, LogicalKey::NumpadDigit(8)),
        (0x5C, true, LogicalKey::NumpadDigit(9)),
        // 功能/导航/标点/小键盘键
        (0x33, false, LogicalKey::Backspace),
        (0x30, false, LogicalKey::Tab),
        (0x24, false, LogicalKey::Return),
        (0x4C, true, LogicalKey::Return), // KEYPAD_ENTER (keymaps/mac.toml:18)
        (0x38, false, LogicalKey::Shift),
        (0x3C, false, LogicalKey::Shift), // RightShift
        (0x35, false, LogicalKey::Escape),
        (0x31, false, LogicalKey::Space),
        (0x74, false, LogicalKey::PageUp),
        (0x79, false, LogicalKey::PageDown),
        (0x77, false, LogicalKey::End),
        (0x73, false, LogicalKey::Home),
        (0x7B, false, LogicalKey::Left),
        (0x7E, false, LogicalKey::Up),
        (0x7C, false, LogicalKey::Right),
        (0x7D, false, LogicalKey::Down),
        (0x75, false, LogicalKey::Delete),
        (0x29, false, LogicalKey::Semicolon),
        (0x18, false, LogicalKey::Equal),
        (0x2B, false, LogicalKey::Comma),
        (0x1B, false, LogicalKey::Minus),
        (0x2F, false, LogicalKey::Period),
        (0x2C, false, LogicalKey::Slash),
        (0x32, false, LogicalKey::Backquote),
        (0x21, false, LogicalKey::LeftBracket),
        (0x2A, false, LogicalKey::Backslash),
        (0x1E, false, LogicalKey::RightBracket),
        (0x27, false, LogicalKey::Quote),
        (0x0A, false, LogicalKey::Oem8),
        (0x43, true, LogicalKey::KeypadMultiply),
        (0x45, true, LogicalKey::KeypadAdd),
        (0x5F, true, LogicalKey::KeypadSeparator),
        (0x4E, true, LogicalKey::KeypadSubtract),
        (0x41, true, LogicalKey::KeypadDecimal),
        (0x4B, true, LogicalKey::KeypadDivide),
        (0xFF00, false, LogicalKey::Other),
    ];
    fixed
        .iter()
        .map(|&(code, keypad, logical)| PhysicalKey {
            code,
            keypad,
            logical,
        })
        .collect()
}

pub fn physical_keys(platform: TargetPlatform) -> Vec<PhysicalKey> {
    match platform {
        TargetPlatform::Windows => windows_physical_keys(),
        TargetPlatform::MacOs => macos_physical_keys(),
    }
}

/// 查找某规范逻辑键在指定平台上的全部物理键码（例如 Shift 在 Windows 上有 3 个 VK）。
pub fn codes_for(keys: &[PhysicalKey], logical: LogicalKey) -> Vec<u32> {
    keys.iter()
        .filter(|k| k.logical == logical)
        .map(|k| k.code)
        .collect()
}
