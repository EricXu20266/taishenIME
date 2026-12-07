//! 吞键裁决与标点 Mealy 参考实现（`classify_ref`，S0.5-3）。
//!
//! 严格只读 `EditState` 的 15 项 α 抽象字段、`ClassifyConfig` 与规范逻辑键事件
//! `ClassifyKeyEvent`，不依赖任何词库、时钟、IO 或平台全局状态（N1 / N3 / N7）。
//!
//! 规则优先级与 `crates/schema/classify.toml` 逐条一致，并与
//! `platform/windows/src/tsf_keyevent.cpp:241-402` 及 `crates/schema/punct_fst.toml` 对齐。

use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, ModeBits, Mods, SpecialMode};

/// 影响吞键与标点分类的编译期配置视图（对应 `crates/schema/settings.toml` 中
/// `affects_classify = true` 的键位/翻页/标点配置）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassifyConfig {
    /// `key_toggle_ascii_ctrl_space`（默认 `true`）
    pub key_toggle_ascii_ctrl_space: bool,
    /// `key_toggle_ascii_shift`（默认 `true`）
    pub key_toggle_ascii_shift: bool,
    /// `key_toggle_fullwidth`：`0`=禁用，`1`=Shift+Space（默认 `1`）
    pub key_toggle_fullwidth: u8,
    /// `key_toggle_punct`：`0`=禁用，`1`=Ctrl+Period（默认 `1`）
    pub key_toggle_punct: u8,
    /// `key_toggle_traditional`：`0`=禁用，`b'A'..=b'Z'`=Ctrl+Shift+<字母>（默认 `70 = b'F'`）
    pub key_toggle_traditional: u8,
    /// `page_comma_period`（默认 `false`）
    pub page_comma_period: bool,
    /// `page_minus_equal`（默认 `true`）
    pub page_minus_equal: bool,
    /// `page_brackets`（默认 `false`）
    pub page_brackets: bool,
    /// `page_numpad`（默认 `false`）
    pub page_numpad: bool,
    /// `pair_punct`：编译期特化 10 组全角配对符号（默认 `true`）
    pub pair_punct: bool,
}

impl Default for ClassifyConfig {
    fn default() -> Self {
        Self {
            key_toggle_ascii_ctrl_space: true,
            key_toggle_ascii_shift: true,
            key_toggle_fullwidth: 1,
            key_toggle_punct: 1,
            key_toggle_traditional: b'F',
            page_comma_period: false,
            page_minus_equal: true,
            page_brackets: false,
            page_numpad: false,
            pair_punct: true,
        }
    }
}

/// 平台无关的规范逻辑键（零平台键码词汇，仅表达语义键位）。
///
/// 平台原始键码（Windows `VK_*`、macOS Carbon keycode 等）仅在离线 `compiler` 中
/// 通过 `crates/schema/keymaps/*.toml` 映射，绝不进入 `core` 或 `protocol`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogicalKey {
    /// 主键盘字母键 `b'A'..=b'Z'`
    Alpha(u8),
    /// 主键盘数字键 `0..=9`
    Digit(u8),
    /// 小键盘数字键 `0..=9`
    NumpadDigit(u8),
    Space,
    Return,
    Backspace,
    Tab,
    Escape,
    Delete,
    /// Shift 修饰键自身按下（`pre_shift_tap`）
    Shift,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Comma,
    Period,
    Slash,
    Semicolon,
    Quote,
    LeftBracket,
    RightBracket,
    Backslash,
    Backquote,
    Minus,
    Equal,
    /// 扩展标点键（对应 `tsf_keyevent.cpp:302` 计算器运算符集合）
    Oem8,
    /// 小键盘 `+`（隐含 Shift 等价语义，对应 `ISA-v1.md` §三）
    KeypadAdd,
    /// 小键盘 `-`
    KeypadSubtract,
    /// 小键盘 `*`（隐含 Shift 等价语义，对应 `ISA-v1.md` §三）
    KeypadMultiply,
    /// 小键盘 `/`
    KeypadDivide,
    /// 小键盘 `.`
    KeypadDecimal,
    /// 小键盘 `,`（分隔符键）
    KeypadSeparator,
    /// 未出现在分类规则中的其他按键（恒透传）
    Other,
}

/// 传给 [`classify_ref`] 的纯语义按键事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassifyKeyEvent {
    pub key: LogicalKey,
    pub mods: Mods,
    pub caps: CapsMode,
}

/// `EditState` 的 α 抽象投影（严格对应 `ISA-v1.md` §三 15 项状态变量）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AlphaView {
    ascii: bool,
    ascii_punct: bool,
    full_width: bool,
    traditional: bool,
    vim_app: bool,
    secure: bool,
    special: SpecialMode,
    semicolon_active: bool,
    in_compose: bool,
    buffer_empty: bool,
    cursor_at_end: bool,
    page_len: u8,
    double_quote_open: bool,
    single_quote_open: bool,
    after_digit: bool,
}

impl AlphaView {
    pub(crate) fn from_state(state: &EditState) -> Self {
        Self {
            ascii: state.mode.contains(ModeBits::ASCII),
            ascii_punct: state.mode.contains(ModeBits::ASCII_PUNCT),
            full_width: state.mode.contains(ModeBits::FULL_WIDTH),
            traditional: state.mode.contains(ModeBits::TRADITIONAL),
            vim_app: state.mode.contains(ModeBits::VIM_APP),
            secure: state.mode.contains(ModeBits::SECURE),
            special: state.special,
            semicolon_active: state.semicolon_active,
            in_compose: state.in_compose,
            buffer_empty: state.buffer.is_empty(),
            cursor_at_end: usize::from(state.cursor) == state.buffer.len(),
            page_len: state.page_len,
            double_quote_open: state.punct.double_quote_open,
            single_quote_open: state.punct.single_quote_open,
            after_digit: state.punct.after_digit,
        }
    }
}

/// 按 `punct_fst.toml` 与 `tsf_keyevent.cpp:196-220` 语义求值中文标点 Mealy 转移。
///
/// 返回 `Some((KeyVerdict::EatAndStep, intent))` 表示命中标点集并吞键；
/// 返回 `None` 表示该 `(key, shift)` 不属于中文标点集，继续后续规则。
///
/// 注：当前 `protocol::KeyIntent` 仅有单字符 `Char(char)`，对于双字符配对符
/// （`caret_delta = -1`，如 `（）`/`《》`/`“”`）或多字符标点（`——`/`……`），
/// 按 S0.5-2 审计约定返回 `(KeyVerdict::EatAndStep, None)`，避免静默截断。
fn eval_chinese_punct(
    cfg: &ClassifyConfig,
    alpha: &AlphaView,
    key: LogicalKey,
    shift: bool,
) -> Option<(KeyVerdict, Option<KeyIntent>)> {
    let intent = match key {
        LogicalKey::Period | LogicalKey::KeypadDecimal => {
            if shift {
                Some(KeyIntent::Char('》'))
            } else if alpha.after_digit {
                Some(KeyIntent::Char('.'))
            } else {
                Some(KeyIntent::Char('。'))
            }
        }
        LogicalKey::Quote => {
            if cfg.pair_punct {
                // 配对态："“”" 或 "‘’"（caret_delta = -1），无法由单字符 Char 表达
                None
            } else if shift {
                Some(KeyIntent::Char(if alpha.double_quote_open {
                    '”'
                } else {
                    '“'
                }))
            } else {
                Some(KeyIntent::Char(if alpha.single_quote_open {
                    '’'
                } else {
                    '‘'
                }))
            }
        }
        LogicalKey::Comma | LogicalKey::KeypadSeparator => {
            if !shift {
                Some(KeyIntent::Char('，'))
            } else if cfg.pair_punct {
                None // "《》", caret_delta = -1
            } else {
                Some(KeyIntent::Char('《'))
            }
        }
        LogicalKey::LeftBracket => {
            if cfg.pair_punct {
                None // "【】" 或 "｛｝", caret_delta = -1
            } else if shift {
                Some(KeyIntent::Char('｛'))
            } else {
                Some(KeyIntent::Char('【'))
            }
        }
        LogicalKey::RightBracket => Some(KeyIntent::Char(if shift { '｝' } else { '】' })),
        LogicalKey::Slash | LogicalKey::KeypadDivide => {
            Some(KeyIntent::Char(if shift { '？' } else { '/' }))
        }
        LogicalKey::Semicolon => Some(KeyIntent::Char(if shift { '：' } else { '；' })),
        LogicalKey::Backslash => Some(KeyIntent::Char(if shift { '|' } else { '、' })),
        LogicalKey::Backquote => Some(KeyIntent::Char(if shift { '~' } else { '·' })),
        LogicalKey::Minus | LogicalKey::KeypadSubtract => {
            if shift {
                None // "——", 双字符
            } else {
                Some(KeyIntent::Char('-'))
            }
        }
        LogicalKey::Equal => Some(KeyIntent::Char(if shift { '+' } else { '=' })),
        // ISA-v1.md §三：小键盘 +/* 在中文标点态补齐 Shift 等价，直接产出 '+'/'*'
        LogicalKey::KeypadAdd => Some(KeyIntent::Char('+')),
        LogicalKey::KeypadMultiply => Some(KeyIntent::Char('*')),
        LogicalKey::Digit(d @ 0..=9) | LogicalKey::NumpadDigit(d @ 0..=9) if shift => match d {
            1 => Some(KeyIntent::Char('！')),
            2 => Some(KeyIntent::Char('@')),
            3 => Some(KeyIntent::Char('#')),
            4 => Some(KeyIntent::Char('¥')),
            5 => Some(KeyIntent::Char('%')),
            6 => None, // "……", 双字符
            7 => Some(KeyIntent::Char('&')),
            8 => Some(KeyIntent::Char('*')),
            9 => {
                if cfg.pair_punct {
                    None // "（）", caret_delta = -1
                } else {
                    Some(KeyIntent::Char('（'))
                }
            }
            0 => Some(KeyIntent::Char('）')),
            _ => return None,
        },
        _ => return None,
    };

    Some((KeyVerdict::EatAndStep, intent))
}

/// `classify_ref` 核心实现：按 `crates/schema/classify.toml` 规则表自顶向下求值。
pub(crate) fn classify_ref_impl(
    cfg: &ClassifyConfig,
    state: &EditState,
    event: ClassifyKeyEvent,
) -> (KeyVerdict, Option<KeyIntent>) {
    let a = AlphaView::from_state(state);
    // 显式读入全部 α 字段，提醒未来维护者保持与 ISA-v1.md §三 15 项表一致
    let _ = (a.full_width, a.traditional, a.cursor_at_end);

    let key = event.key;
    let shift = event.mods.contains(Mods::SHIFT);
    let ctrl = event.mods.contains(Mods::CTRL);
    let alt = event.mods.contains(Mods::ALT);
    let keypad = event.mods.contains(Mods::KEYPAD);

    // 1. secure_passthrough (N11, tsf_contracts.h:25)
    if a.secure {
        return (KeyVerdict::Pass, None);
    }

    // 2. vim_escape_passthrough (tsf_keyevent.cpp:229-237, 243)
    if a.vim_app
        && (key == LogicalKey::Escape
            || (ctrl && matches!(key, LogicalKey::Alpha(b'C') | LogicalKey::LeftBracket)))
    {
        return (KeyVerdict::Pass, None);
    }

    // 3. pre_shift_tap (tsf_keyevent.cpp:246)
    if key == LogicalKey::Shift {
        return (KeyVerdict::Eat, None);
    }

    // 4. pre_toggle_ascii_ctrl_space (tsf_keyevent.cpp:249)
    if cfg.key_toggle_ascii_ctrl_space && key == LogicalKey::Space && ctrl {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleAscii));
    }

    // 5. pre_toggle_fullwidth (tsf_keyevent.cpp:253)
    if cfg.key_toggle_fullwidth == 1 && key == LogicalKey::Space && shift {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleFullWidth));
    }

    // 6. pre_toggle_punct (tsf_keyevent.cpp:257)
    if cfg.key_toggle_punct == 1 && key == LogicalKey::Period && ctrl {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::TogglePunct));
    }

    // 7. pre_toggle_traditional (tsf_keyevent.cpp:261, contains 语义)
    if cfg.key_toggle_traditional.is_ascii_uppercase()
        && ctrl
        && shift
        && key == LogicalKey::Alpha(cfg.key_toggle_traditional)
    {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleTraditional));
    }

    // 8. pre_delete_user_candidate_hotkey (tsf_keyevent.cpp:267, contains 语义)
    if ctrl && shift && matches!(key, LogicalKey::Digit(1..=9)) {
        // 缺带序号的删词意图变体（S0.5-2 审计 §五登记缺口），按约定返回 None
        return (KeyVerdict::EatAndStep, None);
    }

    // 9. special_mode_digits (tsf_keyevent.cpp:292-298)
    if a.special != SpecialMode::None {
        if let LogicalKey::Digit(d @ 0..=9) | LogicalKey::NumpadDigit(d @ 0..=9) = key {
            return (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::Char((b'0' + d) as char)),
            );
        }
        if a.special == SpecialMode::NumberUpper
            && !shift
            && matches!(key, LogicalKey::Period | LogicalKey::KeypadDecimal)
        {
            return (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')));
        }
    }

    // 10. special_calculator_ops (tsf_keyevent.cpp:299-311, 含 Oem8 与小键盘运算符)
    if a.special == SpecialMode::Calculator {
        let calc_intent = match key {
            LogicalKey::Equal => Some(Some(KeyIntent::Char(if shift { '+' } else { '=' }))),
            LogicalKey::Minus => Some(Some(KeyIntent::Char('-'))),
            LogicalKey::Slash => Some(Some(KeyIntent::Char('/'))),
            LogicalKey::Period => Some(Some(KeyIntent::Char('.'))),
            LogicalKey::Quote => Some(Some(KeyIntent::Char('\''))),
            LogicalKey::Backslash => Some(Some(KeyIntent::Char('\\'))),
            LogicalKey::Oem8 => Some(None),
            LogicalKey::KeypadAdd => Some(Some(KeyIntent::Char('+'))),
            LogicalKey::KeypadSubtract => Some(Some(KeyIntent::Char('-'))),
            LogicalKey::KeypadMultiply => Some(Some(KeyIntent::Char('*'))),
            LogicalKey::KeypadDivide => Some(Some(KeyIntent::Char('/'))),
            LogicalKey::KeypadDecimal => Some(Some(KeyIntent::Char('.'))),
            _ => None,
        };
        if let Some(intent) = calc_intent {
            return (KeyVerdict::EatAndStep, intent);
        }
    }

    // 11. page_comma_period (tsf_keyevent.cpp:315)
    if cfg.page_comma_period && a.page_len > 0 && !keypad && !shift {
        match key {
            LogicalKey::Comma => return (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev)),
            LogicalKey::Period => return (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext)),
            _ => {}
        }
    }

    // 12. shuangpin_semicolon (tsf_keyevent.cpp:321)
    if key == LogicalKey::Semicolon && !shift && a.semicolon_active {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::Char(';')));
    }

    // 13. pinyin_apostrophe_separator (tsf_keyevent.cpp:326)
    if key == LogicalKey::Quote
        && !shift
        && !ctrl
        && !alt
        && !a.ascii
        && !a.in_compose
        && a.special == SpecialMode::None
        && !a.buffer_empty
    {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::Char('\'')));
    }

    // 14. chinese_fullwidth_punct (tsf_keyevent.cpp:336 + punct_fst.toml Mealy 机)
    if !a.ascii
        && !a.ascii_punct
        && let Some(res) = eval_chinese_punct(cfg, &a, key, shift)
    {
        return res;
    }

    // 15. ascii_mode_letter_pass (tsf_keyevent.cpp:344)
    if a.ascii && matches!(key, LogicalKey::Alpha(b'A'..=b'Z')) {
        return (KeyVerdict::Pass, None);
    }

    // 16. chinese_letter_eat (tsf_keyevent.cpp:351)
    if let LogicalKey::Alpha(ch @ b'A'..=b'Z') = key {
        if !ctrl && !alt {
            let out_ch = match event.caps {
                CapsMode::Lower => ch.to_ascii_lowercase() as char,
                CapsMode::ShiftUpper | CapsMode::CapsLock => ch as char,
            };
            return (KeyVerdict::EatAndStep, Some(KeyIntent::Char(out_ch)));
        }
        return (KeyVerdict::Pass, None);
    }

    // 17. edit_keys_with_buffer (tsf_keyevent.cpp:360-373)
    if !a.buffer_empty {
        match key {
            LogicalKey::Backspace => return (KeyVerdict::EatAndStep, Some(KeyIntent::Backspace)),
            LogicalKey::Return => return (KeyVerdict::EatAndStep, Some(KeyIntent::CommitRaw)),
            // Tab 缺专用变体（S0.5-2 审计 §五登记缺口），按约定返回 None
            LogicalKey::Tab => return (KeyVerdict::EatAndStep, None),
            LogicalKey::Left if !alt => return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveLeft)),
            LogicalKey::Right if !alt => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveRight));
            }
            LogicalKey::Home if !alt => return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveHome)),
            LogicalKey::End if !alt => return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveEnd)),
            _ => {}
        }
    }

    // 18. ctrl_delete_candidate (tsf_keyevent.cpp:374)
    if key == LogicalKey::Delete && ctrl && a.page_len > 0 {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::DeleteCandidate));
    }

    // 19. space_commit_first (tsf_keyevent.cpp:377)
    if key == LogicalKey::Space && a.page_len > 0 {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::Confirm));
    }

    // 20. digit_in_buffer_or_compose (tsf_keyevent.cpp:380)
    if let LogicalKey::Digit(d @ 0..=9) | LogicalKey::NumpadDigit(d @ 0..=9) = key
        && (a.in_compose || !a.buffer_empty)
    {
        return (
            KeyVerdict::EatAndStep,
            Some(KeyIntent::Char((b'0' + d) as char)),
        );
    }

    // 21. digit_select_candidate (tsf_keyevent.cpp:383, K1 page_len)
    if !keypad
        && let LogicalKey::Digit(d @ 1..=9) = key
        && a.page_len > (d - 1)
    {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(d)));
    }

    // 22. page_nav_keys (tsf_keyevent.cpp:386-391)
    if a.page_len > 0 {
        match key {
            LogicalKey::PageUp => return (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev)),
            LogicalKey::PageDown => return (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext)),
            LogicalKey::Up => return (KeyVerdict::EatAndStep, Some(KeyIntent::CandidatePrev)),
            LogicalKey::Down => return (KeyVerdict::EatAndStep, Some(KeyIntent::CandidateNext)),
            _ => {}
        }
    }

    // 23. escape_pass_when_idle (tsf_keyevent.cpp:392)
    if key == LogicalKey::Escape {
        return (KeyVerdict::Pass, None);
    }

    // 24. page_minus_equal_or_numpad (tsf_keyevent.cpp:395)
    if a.page_len > 0 {
        if cfg.page_minus_equal && !keypad {
            match key {
                LogicalKey::Minus => return (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev)),
                LogicalKey::Equal => return (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext)),
                _ => {}
            }
        }
        if cfg.page_numpad && keypad {
            match key {
                LogicalKey::KeypadSubtract => {
                    return (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev));
                }
                LogicalKey::KeypadAdd => {
                    return (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext));
                }
                _ => {}
            }
        }
    }

    // 25. page_brackets (tsf_keyevent.cpp:399)
    if cfg.page_brackets && a.page_len > 0 {
        match key {
            LogicalKey::LeftBracket => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::SelectEdgeLeft));
            }
            LogicalKey::RightBracket => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::SelectEdgeRight));
            }
            _ => {}
        }
    }

    // 26. default_pass (tsf_keyevent.cpp:402)
    (KeyVerdict::Pass, None)
}
