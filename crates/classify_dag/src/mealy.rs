//! Mealy 标点表与 Keymap 记录构造（compiler 与 runtime 单源，C3 消除双实现漂移源）。
//!
//! 输入为平台无关的中立定义（`PunctTransitionInput` / `KeymapBindInput`）：
//! - `compiler` 从 `crates/schema/*.toml` 解析后转换；
//! - `runtime` 从 `xtask codegen` 生成的静态真源表转换。
//!
//! 两侧共用同一份构造逻辑，保证产出的 Mealy / Keymap 记录逐字节一致。

use core_engine::ClassifyConfig;
use protocol::KeyIntent;

use crate::tscg::{
    MEALY_GUARD_AFTER_DIGIT, MEALY_GUARD_DOUBLE_QUOTE_OPEN, MEALY_GUARD_SHIFT,
    MEALY_GUARD_SINGLE_QUOTE_OPEN, MealyRecord, StrPoolBuilder,
};

/// 归一化标点键 ID（供 `EXEC_MEALY.imm` 与 `MealyRecord.key_code` 共享）。
pub const PUNCT_PERIOD: u16 = 1;
pub const PUNCT_QUOTE: u16 = 2;
pub const PUNCT_COMMA: u16 = 3;
pub const PUNCT_LEFT_BRACKET: u16 = 4;
pub const PUNCT_RIGHT_BRACKET: u16 = 5;
pub const PUNCT_SLASH: u16 = 6;
pub const PUNCT_SEMICOLON: u16 = 7;
pub const PUNCT_BACKSLASH: u16 = 8;
pub const PUNCT_BACKQUOTE: u16 = 9;
pub const PUNCT_MINUS: u16 = 10;
pub const PUNCT_EQUAL: u16 = 11;
pub const PUNCT_DIGIT_BASE: u16 = 12; // 12..=21 对应 Digit0..Digit9
pub const PUNCT_KEYPAD_ADD: u16 = 22;
pub const PUNCT_KEYPAD_MULTIPLY: u16 = 23;

pub fn punct_key_id_from_name(name: &str) -> Result<u16, String> {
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
        other => Err(format!("punct_fst.toml 含未知标点键名: `{other}`")),
    }
}

/// 解析后的 `punct_fst.toml` 守卫条件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParsedPunctGuard {
    pub pair_punct: Option<bool>,
    pub double_quote_open: Option<bool>,
    pub single_quote_open: Option<bool>,
    pub after_digit: Option<bool>,
}

/// 解析 `punct_fst.toml` 中的 `guard` 表达式（支持 `&&` 连接的布尔等式）。
pub fn parse_punct_guard(raw: Option<&str>) -> Result<ParsedPunctGuard, String> {
    let mut g = ParsedPunctGuard::default();
    let Some(expr) = raw else {
        return Ok(g);
    };
    for part in expr.split("&&") {
        let term = part.trim();
        let (lhs, rhs) = term
            .split_once("==")
            .ok_or_else(|| format!("punct_fst guard 语法不支持: `{term}`"))?;
        let val = match rhs.trim() {
            "true" => true,
            "false" => false,
            other => return Err(format!("punct_fst guard 非法布尔值: `{other}`")),
        };
        match lhs.trim() {
            "pair_punct" => g.pair_punct = Some(val),
            "double_quote_open" => g.double_quote_open = Some(val),
            "single_quote_open" => g.single_quote_open = Some(val),
            "after_digit" => g.after_digit = Some(val),
            other => return Err(format!("punct_fst guard 未知变量: `{other}`")),
        }
    }
    Ok(g)
}

/// 平台无关的单条 punct_fst 转移定义（compiler 从 TOML、runtime 从生成表转换而来）。
#[derive(Clone, Copy, Debug)]
pub struct PunctTransitionInput<'a> {
    pub on: &'a str,
    pub shift: bool,
    pub guard: Option<&'a str>,
    pub out: &'a str,
    pub caret_delta: i8,
    pub toggle_double_quote: bool,
    pub toggle_single_quote: bool,
    pub set_after_digit: Option<bool>,
}

/// 将 punct_fst 转移表（按 `cfg.pair_punct` 编译期特化）与半角直出/小键盘符号表编译为 Mealy 表。
pub fn build_mealy_records(
    transitions: &[PunctTransitionInput],
    cfg: &ClassifyConfig,
    strpool: &mut StrPoolBuilder,
) -> Result<Vec<MealyRecord>, String> {
    let mut entries = Vec::with_capacity(transitions.len() + 16);

    // 1. 消费 punct_fst 转移表全部条目
    for t in transitions {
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
        entries.push(MealyRecord {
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

    // 2. 补齐 tsf_keyevent.cpp:196-220 的半角保底符号（half_shape：`@#%&*+-=/|~`）
    //    以及 ISA-v1.md §三要求的小键盘 +/*（VK_ADD / VK_MULTIPLY）Shift 等价直映
    let extra_half: &[(u16, u8, u8, &str)] = &[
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
        // 小键盘 +/* 无论是否按 Shift 均直接输出 '+'/'*'（KeypadShiftEquivalent）
        (PUNCT_KEYPAD_ADD, 0, 0, "+"),
        (PUNCT_KEYPAD_MULTIPLY, 0, 0, "*"),
    ];
    for &(key_code, guard_mask, guard_val, text) in extra_half {
        let (str_off, str_len) = strpool.push(text)?;
        entries.push(MealyRecord {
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

    Ok(entries)
}

/// 平台无关的单条 keymap 绑定定义（compiler 从 TOML、runtime 从生成表转换而来）。
#[derive(Clone, Copy, Debug)]
pub struct KeymapBindInput<'a> {
    pub code: u32,
    pub keypad: bool,
    pub mods: &'a [&'a str],
    pub intent: &'a str,
    pub when_setting: Option<&'a str>,
}

/// 将 `mods` 字符串数组解析为 `Mods` 位图（不含 KEYPAD）。
pub fn parse_keymap_mods(mods: &[&str]) -> Result<u16, String> {
    let mut mask = 0u16;
    for &m in mods {
        match m {
            "shift" => mask |= protocol::Mods::SHIFT,
            "ctrl" => mask |= protocol::Mods::CTRL,
            "alt" => mask |= protocol::Mods::ALT,
            "super" | "meta" | "cmd" => mask |= protocol::Mods::SUPER,
            other => return Err(format!("keymap 含未知修饰键: `{other}`")),
        }
    }
    Ok(mask)
}

/// 将 keymap `intent` 名称解析为 `KeyIntent`。
pub fn parse_keymap_intent(name: &str) -> Result<KeyIntent, String> {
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
        other => Err(format!("keymap 含未知 intent: `{other}`")),
    }
}

/// 将 keymap 绑定表编译为排序后的 `KeymapRecord` 列表（按 `when_setting` 特化）。
pub fn build_keymap_records(
    binds: &[KeymapBindInput],
    cfg: &ClassifyConfig,
) -> Result<Vec<crate::tscg::KeymapRecord>, String> {
    let mut records = Vec::with_capacity(binds.len());
    for b in binds {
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
        let mods = parse_keymap_mods(b.mods)?;
        let intent = parse_keymap_intent(b.intent)?;
        records.push(crate::tscg::KeymapRecord {
            code: b.code,
            keypad: u8::from(b.keypad),
            mods,
            intent: crate::tscg::encode_intent(intent),
        });
    }
    records.sort_unstable_by_key(|e| (e.code, e.keypad, e.mods));
    Ok(records)
}
