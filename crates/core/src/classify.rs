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
    /// `shuangpin`：双拼模式（默认 `false`）——双拼下 `'` 不作全拼隔音符
    pub shuangpin: bool,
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
            shuangpin: false,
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

/// `EditState` 的 α 抽象投影（严格对应 `ISA-v1.md` §三 状态变量表：15 项基础 + 扩展位 `symbol_prefix`）。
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
    /// F1：符号前缀态（buffer 首字符 v），ISA 扩展 VAR 0x20。从 buffer 派生（大小写不敏感），
    /// 不读 `EditState.symbol_prefix` 存储字段（该字段 serde(skip)，ClassifySync 解码态不可信）。
    symbol_prefix: bool,
    /// TD-5：特殊模式前缀态（buffer 单字符 R/U/c），ISA 扩展 VAR 0x21。从 buffer 派生（大小写敏感），
    /// 不读 `EditState.special_prefix` 存储字段（该字段 serde(skip)，ClassifySync 解码态不可信）。
    special_prefix: bool,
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
            symbol_prefix: state
                .buffer
                .first()
                .is_some_and(|ch| ch.eq_ignore_ascii_case(&'v')),
            special_prefix: state.buffer.len() == 1
                && state
                    .buffer
                    .first()
                    .is_some_and(|ch| matches!(ch, 'R' | 'U' | 'c')),
        }
    }
}

/// 按 `punct_fst.toml` 语义求值中文标点 Mealy 转移。
///
/// 返回 `Some((KeyVerdict::EatAndStep, intent))` 表示命中标点集并吞键；
/// 返回 `None` 表示该 `(key, shift)` 不属于中文标点集，继续后续规则。
///
/// 单字符无光标偏移返回 `Some(KeyIntent::Char(ch))`；
/// 双字符配对符（`caret_delta = -1`，如 `（）`/`《》`/`【】`/`｛｝`/`“”`/`‘’`）与
/// 双字符标点（`——`/`……`，`caret_delta = 0`）统一返回 `Some(KeyIntent::PunctPair { .. })`。
fn eval_chinese_punct(
    cfg: &ClassifyConfig,
    alpha: &AlphaView,
    key: LogicalKey,
    shift: bool,
) -> Option<(KeyVerdict, Option<KeyIntent>)> {
    let pair = |open: char, close: char, caret_delta: i8| {
        Some(KeyIntent::PunctPair {
            open,
            close,
            caret_delta,
        })
    };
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
                if shift {
                    pair('“', '”', -1)
                } else {
                    pair('‘', '’', -1)
                }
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
                pair('《', '》', -1)
            } else {
                Some(KeyIntent::Char('《'))
            }
        }
        LogicalKey::LeftBracket => {
            if cfg.pair_punct {
                if shift {
                    pair('｛', '｝', -1)
                } else {
                    pair('【', '】', -1)
                }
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
                pair('—', '—', 0)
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
            6 => pair('…', '…', 0),
            7 => Some(KeyIntent::Char('&')),
            8 => Some(KeyIntent::Char('*')),
            9 => {
                if cfg.pair_punct {
                    pair('（', '）', -1)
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
    // 显式读入未被规则消费的 α 字段，提醒未来维护者保持与 ISA-v1.md §三 状态变量表一致
    // （symbol_prefix 自 F1 起被规则 22 消费，不在此列）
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
    // F4c 第二刀：主键盘数字看 shift——8/9/0/6 → */(/)^；其余无效 Shift 数字（1..5/7）
    // 透传不插数字字符（对齐 C++ badShift；短路 Pass，避免落入规则 22 误插字符）。
    if a.special != SpecialMode::None {
        if let LogicalKey::Digit(d @ 0..=9) = key {
            if shift {
                return match d {
                    8 => (KeyVerdict::EatAndStep, Some(KeyIntent::Char('*'))),
                    9 => (KeyVerdict::EatAndStep, Some(KeyIntent::Char('('))),
                    0 => (KeyVerdict::EatAndStep, Some(KeyIntent::Char(')'))),
                    6 => (KeyVerdict::EatAndStep, Some(KeyIntent::Char('^'))),
                    _ => (KeyVerdict::Pass, None),
                };
            }
            return (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::Char((b'0' + d) as char)),
            );
        }
        if let LogicalKey::NumpadDigit(d @ 0..=9) = key {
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
    // F4c 第二刀：小键盘运算符（+ - * / . ,）Calculator 与 NumberUpper 共享
    // （对齐 C++ keypad && (mode==1||mode==2)）；主键盘运算符仍仅 Calculator。
    if a.special == SpecialMode::Calculator || a.special == SpecialMode::NumberUpper {
        let keypad_intent = match key {
            LogicalKey::KeypadAdd => Some(KeyIntent::Char('+')),
            LogicalKey::KeypadSubtract => Some(KeyIntent::Char('-')),
            LogicalKey::KeypadMultiply => Some(KeyIntent::Char('*')),
            LogicalKey::KeypadDivide => Some(KeyIntent::Char('/')),
            LogicalKey::KeypadDecimal => Some(KeyIntent::Char('.')),
            LogicalKey::KeypadSeparator => Some(KeyIntent::Char(',')),
            _ => None,
        };
        if let Some(intent) = keypad_intent {
            return (KeyVerdict::EatAndStep, Some(intent));
        }
        if a.special == SpecialMode::Calculator {
            let calc_intent = match key {
                // F4c 第二刀：'=' 键恒输出 '+'（对齐 C++ VK_OEM_PLUS !shift → '+'）。
                LogicalKey::Equal => Some(Some(KeyIntent::Char('+'))),
                LogicalKey::Minus => Some(Some(KeyIntent::Char('-'))),
                LogicalKey::Slash => Some(Some(KeyIntent::Char('/'))),
                LogicalKey::Period => Some(Some(KeyIntent::Char('.'))),
                LogicalKey::Quote => Some(Some(KeyIntent::Char('\''))),
                // F4c 第二刀：VK_OEM_5（\）!shift → '%'（取模运算符）；shift 让位标点规则（|）。
                LogicalKey::Backslash => {
                    if shift {
                        None
                    } else {
                        Some(Some(KeyIntent::Char('%')))
                    }
                }
                LogicalKey::Oem8 => Some(None),
                _ => None,
            };
            if let Some(intent) = calc_intent {
                return (KeyVerdict::EatAndStep, intent);
            }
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
    // 双拼模式无隔音符概念（对齐旧 HandleKeyDown 的 `engine_get_shuangpin() == 0` 守卫）：
    // 双拼下 `'` 落规则 16 中文标点 Mealy（‘’ / “”）。
    if key == LogicalKey::Quote
        && !cfg.shuangpin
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

    // 14. page_minus_equal_or_numpad (tsf_keyevent.cpp:395)
    // A2: 前移至标点规则之前（与规则 11 page_comma_period 同层）——有候选时 -/= 按配置翻页。
    // !shift 守卫保证 Shift+- → ——、Shift+= → + 不被翻页抢走（对齐 tsf_keyevent.cpp:363 以词定字）。
    if a.page_len > 0 && !shift {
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

    // 15. page_brackets (tsf_keyevent.cpp:399)
    // A2: 前移至标点规则之前；!shift 与 C++ 以词定字分支（tsf_keyevent.cpp:363）一致。
    if cfg.page_brackets && a.page_len > 0 && !shift {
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

    // 16. chinese_fullwidth_punct (tsf_keyevent.cpp:336 + punct_fst.toml Mealy 机)
    // A2: 撤销 d698029 的全局 page_len == 0 守卫——有候选时 ,/./?/!/( 等仍须全角化，
    // 守卫曾令这些键在出候选时被判 Pass 直接穿透（线上回归）。翻页/以词定字的让位
    // 由前移的规则 14/15 承担（先于本规则求值），不再需要全局守卫。
    if !a.ascii
        && !a.ascii_punct
        && let Some(res) = eval_chinese_punct(cfg, &a, key, shift)
    {
        return res;
    }

    // 17. ascii_mode_letter_pass (tsf_keyevent.cpp:344)
    if a.ascii && matches!(key, LogicalKey::Alpha(b'A'..=b'Z')) {
        return (KeyVerdict::Pass, None);
    }

    // 18. chinese_letter_eat (tsf_keyevent.cpp:351)
    // V0.5.10 / B-20 口径：中文模式下 Shift / CapsLock 字母直接上屏（有候选先上屏默认候选），
    // CapsLock+Shift 反相输出小写；其余无修饰字母进拼音缓冲。
    if let LogicalKey::Alpha(ch @ b'A'..=b'Z') = key {
        if !ctrl && !alt {
            let direct = event.caps != CapsMode::Lower || shift;
            if direct {
                let out_ch = if event.caps == CapsMode::Lower {
                    ch.to_ascii_lowercase() as char
                } else {
                    ch as char
                };
                return (KeyVerdict::EatAndStep, Some(KeyIntent::CommitChar(out_ch)));
            }
            return (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::Char(ch.to_ascii_lowercase() as char)),
            );
        }
        return (KeyVerdict::Pass, None);
    }

    // 19. edit_keys_with_buffer (tsf_keyevent.cpp:360-373)
    if !a.buffer_empty {
        match key {
            // F4c 第二刀：Ctrl+Backspace → 删音节；裸 Backspace → 删字符。
            LogicalKey::Backspace if ctrl => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::BackspaceSyllable));
            }
            LogicalKey::Backspace => return (KeyVerdict::EatAndStep, Some(KeyIntent::Backspace)),
            LogicalKey::Return => return (KeyVerdict::EatAndStep, Some(KeyIntent::CommitRaw)),
            // F4c 第二刀：Tab → 音节右移，Shift+Tab → 音节左移。
            LogicalKey::Tab => {
                let intent = if shift {
                    KeyIntent::MoveSyllableLeft
                } else {
                    KeyIntent::MoveSyllableRight
                };
                return (KeyVerdict::EatAndStep, Some(intent));
            }
            // Ctrl+←/→ → 按音节移光标；裸 ←/→ → 按字符；alt → 透传。
            LogicalKey::Left if ctrl && !alt => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveSyllableLeft));
            }
            LogicalKey::Left if !alt => return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveLeft)),
            LogicalKey::Right if ctrl && !alt => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveSyllableRight));
            }
            LogicalKey::Right if !alt => {
                return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveRight));
            }
            LogicalKey::Home if !alt => return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveHome)),
            LogicalKey::End if !alt => return (KeyVerdict::EatAndStep, Some(KeyIntent::MoveEnd)),
            _ => {}
        }
    }

    // 20. ctrl_delete_candidate (tsf_keyevent.cpp:374)
    if key == LogicalKey::Delete && ctrl && a.page_len > 0 {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::DeleteCandidate));
    }

    // 21. space_commit_first (tsf_keyevent.cpp:377)
    if key == LogicalKey::Space && a.page_len > 0 {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::Confirm));
    }

    // 22. digit_in_buffer_or_compose → F1 收窄 + TD-5：特殊模式、符号前缀态或特殊模式前缀态的数字键按字符吞键。
    //     旧条件 `in_compose || !buffer_empty` 会把正常拼音输入中的数字选词误判为字符输入（审计 P0-2）。
    //     TD-5：special_prefix 分支须 !shift——ascii_punct 态规则 16 不命中，Shift+数字落入本规则，
    //     无守卫会误插 '1'；让位后落入规则 23（选词）或 default_pass。
    if let LogicalKey::Digit(d @ 0..=9) | LogicalKey::NumpadDigit(d @ 0..=9) = key
        && (a.special != SpecialMode::None || a.symbol_prefix || (a.special_prefix && !shift))
    {
        return (
            KeyVerdict::EatAndStep,
            Some(KeyIntent::Char((b'0' + d) as char)),
        );
    }

    // 23. digit_select_candidate → F1：page_len > 0 时非小键盘 0..9 一律 SelectDigit。
    //     `0` 键映射槽 9 恒越界 → core select_page_candidate 直接 return（吞键无操作）。
    if !keypad
        && let LogicalKey::Digit(d @ 0..=9) = key
        && a.page_len > 0
    {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(d)));
    }

    // 23b. 输入进行中的小键盘数字兜底吞键（对齐旧 tsf_keyevent.cpp:380-382, 931-935）：
    //      小键盘数字不参与选词但必须吞键（否则透传进宿主正文）；
    //      意图用 SelectDigit(0) 映射槽 9 恒越界 → 吞键无操作。
    if matches!(key, LogicalKey::NumpadDigit(0..=9)) && (!a.buffer_empty || a.in_compose) {
        return (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(0)));
    }

    // 24. page_nav_keys (tsf_keyevent.cpp:386-391)
    if a.page_len > 0 {
        match key {
            LogicalKey::PageUp => return (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev)),
            LogicalKey::PageDown => return (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext)),
            LogicalKey::Up => return (KeyVerdict::EatAndStep, Some(KeyIntent::CandidatePrev)),
            LogicalKey::Down => return (KeyVerdict::EatAndStep, Some(KeyIntent::CandidateNext)),
            _ => {}
        }
    }

    // 25. escape_cancel_when_active (E1) + 26. escape_pass_when_idle (tsf_keyevent.cpp:392)
    //     非 Vim 组字期（buffer 非空或组词中）Esc 吞键返回 Cancel，core::step 清空组字；
    //     空闲态透传。规则 2 vim_escape_passthrough 先求值，Vim 应用下 Esc 仍透传。
    if key == LogicalKey::Escape {
        if !a.buffer_empty || a.in_compose {
            return (KeyVerdict::EatAndStep, Some(KeyIntent::Cancel));
        }
        return (KeyVerdict::Pass, None);
    }

    // 26. default_pass (tsf_keyevent.cpp:402)
    (KeyVerdict::Pass, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockLexicon, MockMemory};
    use crate::{classify_ref, step};
    use alloc::string::String;
    use protocol::{InputEvent, PunctState};

    fn ev(key: LogicalKey, shift: bool) -> ClassifyKeyEvent {
        ClassifyKeyEvent {
            key,
            mods: if shift { Mods(Mods::SHIFT) } else { Mods::NONE },
            caps: CapsMode::Lower,
        }
    }

    /// A2（d698029 回归修复）：有候选（page_len > 0）时，翻页/以词定字键按配置让位，
    /// 其余标点仍须全角化——不得被判 Pass 穿透。
    ///
    /// 正确结构：规则 14/15（-/=/[/] 翻页/以词定字）前移至规则 16（中文标点）之前，
    /// 且带 !shift 守卫；chinese_fullwidth_punct 不再有全局 page_len == 0 守卫。
    /// d698029 的全局守卫曾令 ,/./?/!/( 在出候选时被判 Pass 直接穿透（线上回归）。
    #[test]
    fn page_len_positive_yields_page_keys_not_chinese_punct() {
        let cfg = ClassifyConfig::default();
        let mut st = EditState::default();
        st.buffer.push('n').unwrap();
        st.buffer.push('i').unwrap();
        st.cursor = 2;
        st.page_len = 5;

        // 默认配置 page_minus_equal=true：-/= 翻页。
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Minus, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev)),
            "有候选时 '-' 必须翻页"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Equal, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext)),
            "有候选时 '=' 必须翻页"
        );

        // 默认配置 page_comma_period=false / page_brackets=false：
        // ,/./?/!/( 等仍须 EatAndStep + 中文标点意图（回归核心断言）。
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Comma, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('，'))),
            "有候选时 ',' 必须全角化（不让位、不穿透）"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Period, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。'))),
            "有候选时 '.' 必须全角化"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Slash, true)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('？'))),
            "有候选时 '?' 必须全角化"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Digit(1), true)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('！'))),
            "有候选时 '!' 必须全角化"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Digit(9), true)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '（',
                    close: '）',
                    caret_delta: -1
                })
            ),
            "有候选时 '(' 必须全角配对"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Semicolon, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('；'))),
            "有候选时 ';' 必须全角化"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::LeftBracket, false)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '【',
                    close: '】',
                    caret_delta: -1
                })
            ),
            "page_brackets 关闭时有候选时 '[' 必须全角化（不让位以词定字）"
        );

        // !shift 守卫：Shift+- → ——、Shift+= → + 不被翻页抢走。
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Minus, true)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '—',
                    close: '—',
                    caret_delta: 0
                })
            ),
            "Shift+- 必须输出 ——（不被翻页抢走）"
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Equal, true)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('+'))),
            "Shift+= 必须输出 +（不被翻页抢走）"
        );

        // 仅当对应配置开启时 ,/./[/] 才让位给翻页/以词定字。
        let cfg_comma = ClassifyConfig {
            page_comma_period: true,
            ..ClassifyConfig::default()
        };
        assert_eq!(
            classify_ref(&cfg_comma, &st, ev(LogicalKey::Comma, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev)),
            "page_comma_period 开启时 ',' 让位翻页"
        );
        assert_eq!(
            classify_ref(&cfg_comma, &st, ev(LogicalKey::Period, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext)),
            "page_comma_period 开启时 '.' 让位翻页"
        );
        let cfg_brackets = ClassifyConfig {
            page_brackets: true,
            ..ClassifyConfig::default()
        };
        assert_eq!(
            classify_ref(&cfg_brackets, &st, ev(LogicalKey::LeftBracket, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectEdgeLeft)),
            "page_brackets 开启时 '[' 让位以词定字"
        );
        assert_eq!(
            classify_ref(&cfg_brackets, &st, ev(LogicalKey::RightBracket, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectEdgeRight)),
            "page_brackets 开启时 ']' 让位以词定字"
        );
        // 以词定字开启时 Shift+[ 仍不被抢走。
        assert_eq!(
            classify_ref(&cfg_brackets, &st, ev(LogicalKey::LeftBracket, true)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '｛',
                    close: '｝',
                    caret_delta: -1
                })
            ),
            "page_brackets 开启时 Shift+[ 仍须输出 ｛｝"
        );

        // 无候选：标点规则必须原样生效（回归保护）。
        st.page_len = 0;
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Comma, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('，'))),
            "无候选时 ',' 仍应全角化"
        );
    }

    /// F4c 第二刀删除门槛：列出主输入键在典型状态下的 `(verdict, intent)`。
    ///
    /// 判据：`EatAndStep` 且 `intent == None` 的键**不能删路由**——intent 路径无从执行，
    /// 删了就是丢键。第二刀已为 Tab（→ MoveSyllableRight/Left）与 Ctrl+Backspace
    /// （→ BackspaceSyllable）补齐变体，主输入路径缺口归零；唯一豁免规则 8
    /// （Ctrl+Shift+1..9 删词快捷键，属 UI 快捷键），不在本矩阵单修饰键覆盖范围内。
    #[test]
    fn f4c_intent_coverage_matrix() {
        let cfg = ClassifyConfig::default();

        let empty = EditState::default();
        let mut buf = EditState::default();
        buf.buffer.push('n').unwrap();
        buf.buffer.push('i').unwrap();
        buf.cursor = 2;
        buf.page_len = 7;
        let mut compose = EditState::default();
        for ch in ['z', 'h', 'o', 'n', 'g'] {
            compose.buffer.push(ch).unwrap();
        }
        compose.cursor = 5;
        compose.page_len = 7;
        compose.in_compose = true;
        let ascii = EditState {
            mode: ModeBits(ModeBits::ASCII),
            ..EditState::default()
        };

        let states: [(&str, &EditState); 4] = [
            ("empty", &empty),
            ("buf", &buf),
            ("compose", &compose),
            ("ascii", &ascii),
        ];
        let keys: [(&str, LogicalKey); 14] = [
            ("A", LogicalKey::Alpha(b'A')),
            ("1", LogicalKey::Digit(1)),
            ("9", LogicalKey::Digit(9)),
            ("Back", LogicalKey::Backspace),
            ("Left", LogicalKey::Left),
            ("Right", LogicalKey::Right),
            ("Home", LogicalKey::Home),
            ("End", LogicalKey::End),
            ("PgUp", LogicalKey::PageUp),
            ("PgDn", LogicalKey::PageDown),
            ("Space", LogicalKey::Space),
            ("Return", LogicalKey::Return),
            ("Esc", LogicalKey::Escape),
            ("Tab", LogicalKey::Tab),
        ];

        let mut missing: alloc::string::String = alloc::string::String::new();
        for (sname, st) in states {
            for (kname, key) in keys {
                for (mods, mname) in [
                    (Mods::NONE, "none"),
                    (Mods(Mods::SHIFT), "shift"),
                    (Mods(Mods::CTRL), "ctrl"),
                ] {
                    let ev = ClassifyKeyEvent {
                        key,
                        mods,
                        caps: CapsMode::Lower,
                    };
                    let (verdict, intent) = classify_ref(&cfg, st, ev);
                    if verdict == KeyVerdict::EatAndStep && intent.is_none() {
                        missing.push_str(&alloc::format!("{sname}/{kname}/{mname}; "));
                    }
                }
            }
        }
        // F4c 第二刀后：Tab → MoveSyllableRight/MoveSyllableLeft、Ctrl+Backspace → BackspaceSyllable，
        // 主输入路径 EatAndStep+None 缺口归零。唯一豁免是规则 8（Ctrl+Shift+1..9 删词快捷键，
        // 属 UI 快捷键、缺带序号删词变体），但本矩阵只测单修饰键组合，不覆盖 Ctrl+Shift 同按。
        assert!(
            missing.trim().is_empty(),
            "出现未归零的 EatAndStep+None 组合：{missing}（该键不可删路由）"
        );
    }

    /// E1：非 Vim 组字期（buffer 非空或组词中）Esc 吞键返回 Cancel，core::step 清空组字；
    /// 空闲态透传；规则 1 secure / 规则 2 vim_escape_passthrough 优先于本规则。
    #[test]
    fn e1_escape_cancel_when_active_idle_pass() {
        let cfg = ClassifyConfig::default();

        // 1. buffer 非空 + Esc → EatAndStep + Cancel
        let mut st = EditState::default();
        for ch in "ni".chars() {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 2;
        st.page_len = 5;
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Escape, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Cancel)),
            "组字期 Esc 必须吞键返回 Cancel"
        );

        // 2. in_compose + Esc → EatAndStep + Cancel
        let compose = EditState {
            in_compose: true,
            ..EditState::default()
        };
        assert_eq!(
            classify_ref(&cfg, &compose, ev(LogicalKey::Escape, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Cancel)),
            "组词中 Esc 必须吞键返回 Cancel"
        );

        // 3. 空闲态（buffer 空 + !in_compose）+ Esc → Pass
        let idle = EditState::default();
        assert_eq!(
            classify_ref(&cfg, &idle, ev(LogicalKey::Escape, false)),
            (KeyVerdict::Pass, None),
            "空闲态 Esc 必须透传"
        );

        // 4. vim_app + buffer 非空 + Esc → Pass（规则 2 优先）
        let mut vim = EditState {
            mode: ModeBits(ModeBits::VIM_APP),
            ..EditState::default()
        };
        let _ = vim.buffer.push('n');
        vim.cursor = 1;
        assert_eq!(
            classify_ref(&cfg, &vim, ev(LogicalKey::Escape, false)),
            (KeyVerdict::Pass, None),
            "Vim 应用下 Esc 仍须透传（规则 2 优先）"
        );

        // 5. secure + buffer 非空 + Esc → Pass（规则 1 优先）
        let mut secure = EditState {
            mode: ModeBits(ModeBits::SECURE),
            ..EditState::default()
        };
        let _ = secure.buffer.push('n');
        secure.cursor = 1;
        assert_eq!(
            classify_ref(&cfg, &secure, ev(LogicalKey::Escape, false)),
            (KeyVerdict::Pass, None),
            "安全模式 Esc 必须透传（规则 1 优先）"
        );

        // 6. 端到端：Cancel 意图经 core::step 清空组字
        let lex = MockLexicon::new().with_full_dict_ready();
        let mem = MockMemory::default();
        let out = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Cancel,
            },
        );
        assert!(out.next_state.buffer.is_empty(), "Cancel 必须清空 buffer");
        assert!(!out.next_state.in_compose);
        assert_eq!(out.next_state.page_len, 0);
    }

    #[test]
    fn s2_punct_all_10_pairs_open_close_and_step_transactions() {
        let lex = MockLexicon::new().with_full_dict_ready();
        let mem = MockMemory::default();
        let cfg_pair = ClassifyConfig {
            pair_punct: true,
            ..ClassifyConfig::default()
        };
        let cfg_single = ClassifyConfig {
            pair_punct: false,
            ..ClassifyConfig::default()
        };
        let base_st = EditState::default();

        // 1. 6 组键盘直达配对符（pair_punct = true/false 双态 + 闭符号单独输出）
        let kb_pairs = [
            (
                LogicalKey::Digit(9),
                true,
                LogicalKey::Digit(0),
                true,
                '（',
                '）',
            ),
            (
                LogicalKey::Comma,
                true,
                LogicalKey::Period,
                true,
                '《',
                '》',
            ),
            (
                LogicalKey::LeftBracket,
                false,
                LogicalKey::RightBracket,
                false,
                '【',
                '】',
            ),
            (
                LogicalKey::LeftBracket,
                true,
                LogicalKey::RightBracket,
                true,
                '｛',
                '｝',
            ),
        ];
        for (open_k, open_s, close_k, close_s, open_ch, close_ch) in kb_pairs {
            // pair_punct = true -> PunctPair { open, close, caret_delta: -1 }
            assert_eq!(
                classify_ref(&cfg_pair, &base_st, ev(open_k, open_s)),
                (
                    KeyVerdict::EatAndStep,
                    Some(KeyIntent::PunctPair {
                        open: open_ch,
                        close: close_ch,
                        caret_delta: -1,
                    })
                )
            );
            // pair_punct = false -> 单开符号 Char(open)
            assert_eq!(
                classify_ref(&cfg_single, &base_st, ev(open_k, open_s)),
                (KeyVerdict::EatAndStep, Some(KeyIntent::Char(open_ch)))
            );
            // 闭符号在两态下均输出单字符 Char(close)
            for cfg in [&cfg_pair, &cfg_single] {
                assert_eq!(
                    classify_ref(cfg, &base_st, ev(close_k, close_s)),
                    (KeyVerdict::EatAndStep, Some(KeyIntent::Char(close_ch)))
                );
            }
        }

        // 引号配对态（双引号 + 单引号）
        assert_eq!(
            classify_ref(&cfg_pair, &base_st, ev(LogicalKey::Quote, true)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '“',
                    close: '”',
                    caret_delta: -1,
                })
            )
        );
        assert_eq!(
            classify_ref(&cfg_pair, &base_st, ev(LogicalKey::Quote, false)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '‘',
                    close: '’',
                    caret_delta: -1,
                })
            )
        );

        // 2. 全部 10 组全角配对（含并集扩展 「」『』〖〗〈〉）通过 core::step 产出精确 HostTransaction
        let all_10_pairs = [
            ('（', '）'),
            ('《', '》'),
            ('【', '】'),
            ('｛', '｝'),
            ('「', '」'),
            ('『', '』'),
            ('〖', '〗'),
            ('〈', '〉'),
            ('“', '”'),
            ('‘', '’'),
        ];
        for (open, close) in all_10_pairs {
            let mut st = EditState::default();
            st.punct.after_digit = true;
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::PunctPair {
                        open,
                        close,
                        caret_delta: -1,
                    },
                },
            );
            let tx = out.host_tx.expect("PunctPair must emit HostTransaction");
            let mut expected = String::new();
            expected.push(open);
            expected.push(close);
            assert_eq!(tx.commit_text.as_deref(), Some(expected.as_str()));
            assert_eq!(tx.caret_delta, -1);
            assert!(!out.next_state.punct.after_digit);
            assert!(!out.next_state.punct.double_quote_open);
            assert!(!out.next_state.punct.single_quote_open);
        }

        // 3. 非配对双字符标点：—— 与 ……（caret_delta = 0）
        assert_eq!(
            classify_ref(&cfg_pair, &base_st, ev(LogicalKey::Minus, true)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '—',
                    close: '—',
                    caret_delta: 0,
                })
            )
        );
        assert_eq!(
            classify_ref(&cfg_pair, &base_st, ev(LogicalKey::Digit(6), true)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '…',
                    close: '…',
                    caret_delta: 0,
                })
            )
        );
    }

    /// F1 数字选词意图修正（FIX-PLAN-OMNIPLATFORM F1 / 审计 P0-2）：
    /// page_len>0 时非小键盘数字统一 SelectDigit；符号前缀态（v）回落 Char；无候选透传。
    #[test]
    fn f1_digit_select_intent_normal_symbol_idle() {
        let cfg = ClassifyConfig::default();

        // 1. 正常拼音（buffer="ni"）+ page_len=5 + Digit3 → SelectDigit(3)（数字选词，非字符）
        let mut st = EditState::default();
        for ch in "ni".chars() {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 2;
        st.page_len = 5;
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Digit(3), false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(3)))
        );

        // 2. 符号前缀态（buffer="v"）+ page_len=5 + Digit3 → Char('3')（v 前缀符号分类，非选词）
        //    注：直接置 buffer 而不走 step，验证 classify_ref 从 buffer 派生 symbol_prefix（非读存储字段）
        let mut st_v = EditState::default();
        let _ = st_v.buffer.push('v');
        st_v.cursor = 1;
        st_v.page_len = 5;
        assert_eq!(
            classify_ref(&cfg, &st_v, ev(LogicalKey::Digit(3), false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('3')))
        );

        // 3. 正常拼音（buffer="ni"）+ page_len=0 + Digit3 → Pass（无候选不吞键）
        let mut st_idle = EditState::default();
        for ch in "ni".chars() {
            let _ = st_idle.buffer.push(ch);
        }
        st_idle.cursor = 2;
        st_idle.page_len = 0;
        assert_eq!(
            classify_ref(&cfg, &st_idle, ev(LogicalKey::Digit(3), false)),
            (KeyVerdict::Pass, None)
        );
    }

    /// TD-5 特殊模式前缀态死锁修复：buffer 单字符 R/U/c 时数字键按字符吞键
    /// （打通 NumberUpper/Unicode/Calculator 入口）；输入第 2 字母后回落正常选词。
    /// 注：直接置 buffer 而不走 step，验证 classify_ref 从 buffer 派生 special_prefix。
    #[test]
    fn td5_special_prefix_digit_unlocks_special_mode() {
        let cfg = ClassifyConfig::default();

        // 1. buffer="R" + page_len=0 + Digit1 → Char('1')（R12.5 数字大写入口：无候选也吞键）
        let mut st_r = EditState::default();
        let _ = st_r.buffer.push('R');
        st_r.cursor = 1;
        st_r.page_len = 0;
        assert_eq!(
            classify_ref(&cfg, &st_r, ev(LogicalKey::Digit(1), false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('1')))
        );

        // 2. buffer="U" + page_len=0 + Digit4 → Char('4')（U4e2d Unicode 入口）
        let mut st_u = EditState::default();
        let _ = st_u.buffer.push('U');
        st_u.cursor = 1;
        st_u.page_len = 0;
        assert_eq!(
            classify_ref(&cfg, &st_u, ev(LogicalKey::Digit(4), false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('4')))
        );

        // 3. buffer="c" + page_len=5 + Digit1 → Char('1')（c1+2 计算器入口：吞字符优先于选词）
        let mut st_c = EditState::default();
        let _ = st_c.buffer.push('c');
        st_c.cursor = 1;
        st_c.page_len = 5;
        assert_eq!(
            classify_ref(&cfg, &st_c, ev(LogicalKey::Digit(1), false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('1')))
        );

        // 4. buffer="ca"（已输入第 2 字母）+ page_len=5 + Digit1 → SelectDigit(1)（正常拼音选词不受影响）
        let mut st_ca = EditState::default();
        for ch in "ca".chars() {
            let _ = st_ca.buffer.push(ch);
        }
        st_ca.cursor = 2;
        st_ca.page_len = 5;
        assert_eq!(
            classify_ref(&cfg, &st_ca, ev(LogicalKey::Digit(1), false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(1)))
        );
    }

    #[test]
    fn s2_punct_decimal_after_digit_and_state_transitions() {
        let lex = MockLexicon::new().with_full_dict_ready();
        let mem = MockMemory::default();
        let cfg = ClassifyConfig::default();

        // 1. 初始 after_digit=false -> Period / KeypadDecimal 输出 "。"
        let mut st = EditState::default();
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Period, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。')))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ClassifyKeyEvent {
                    key: LogicalKey::KeypadDecimal,
                    mods: Mods(Mods::KEYPAD),
                    caps: CapsMode::Lower,
                }
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。')))
        );

        // 2. 输入数字 '3' 后 after_digit 变为 true
        let out_digit = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: KeyIntent::Char('3'),
            },
        );
        st = out_digit.next_state;
        assert!(st.punct.after_digit);

        // 3. after_digit=true 时：Period / KeypadDecimal 保半角 "."；其他标点仍走中文全角
        let (v_dot, i_dot) = classify_ref(&cfg, &st, ev(LogicalKey::Period, false));
        assert_eq!(
            (v_dot, i_dot),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ClassifyKeyEvent {
                    key: LogicalKey::KeypadDecimal,
                    mods: Mods(Mods::KEYPAD),
                    caps: CapsMode::Lower,
                }
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')))
        );
        // 逗号、冒号、分号、叹号在数字后不保半角，仍为中文标点
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Comma, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('，')))
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Semicolon, true)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('：')))
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Semicolon, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('；')))
        );
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Digit(1), true)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('！')))
        );
        // Shift+. 始终是右书名号 "》"，不因 after_digit 变半角
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Period, true)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('》')))
        );

        // 4. 提交 '.' 后 after_digit 清零，再次按 '.' 恢复输出 "。"
        let out_dot = step(
            &lex,
            &mem,
            &st,
            InputEvent::Key {
                intent: i_dot.unwrap(),
            },
        );
        assert_eq!(
            out_dot
                .host_tx
                .as_ref()
                .and_then(|t| t.commit_text.as_deref()),
            Some(".")
        );
        st = out_dot.next_state;
        assert!(!st.punct.after_digit);
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Period, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。')))
        );

        // 5. SurroundingSync 同步光标前数字也能触发 after_digit=true
        let out_sync = step(
            &lex,
            &mem,
            &st,
            InputEvent::SurroundingSync {
                before: String::from("版本2"),
                after: String::new(),
            },
        );
        assert!(out_sync.next_state.punct.after_digit);
        assert_eq!(
            classify_ref(&cfg, &out_sync.next_state, ev(LogicalKey::Period, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')))
        );
    }

    #[test]
    fn s2_punct_quote_toggling_and_pre_toggle_punct_handoff() {
        let lex = MockLexicon::new().with_full_dict_ready();
        let mem = MockMemory::default();
        let cfg_single = ClassifyConfig {
            pair_punct: false,
            ..ClassifyConfig::default()
        };

        // 1. pair_punct = false 时双引号开/闭严格交替，且单引号互不干扰
        let mut st = EditState::default();
        let dq_seq = [('“', true), ('”', false), ('“', true), ('”', false)];
        for (expected_ch, expected_open) in dq_seq {
            let (v, intent) = classify_ref(&cfg_single, &st, ev(LogicalKey::Quote, true));
            assert_eq!(v, KeyVerdict::EatAndStep);
            assert_eq!(intent, Some(KeyIntent::Char(expected_ch)));
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: intent.unwrap(),
                },
            );
            st = out.next_state;
            assert_eq!(st.punct.double_quote_open, expected_open);
            assert!(!st.punct.single_quote_open);
        }
        let sq_seq = [('‘', true), ('’', false), ('‘', true), ('’', false)];
        for (expected_ch, expected_open) in sq_seq {
            let (v, intent) = classify_ref(&cfg_single, &st, ev(LogicalKey::Quote, false));
            assert_eq!(v, KeyVerdict::EatAndStep);
            assert_eq!(intent, Some(KeyIntent::Char(expected_ch)));
            let out = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: intent.unwrap(),
                },
            );
            st = out.next_state;
            assert_eq!(st.punct.single_quote_open, expected_open);
            assert!(!st.punct.double_quote_open);
        }

        // 2. pair_punct = true 时成对引号不翻转 quote_open 状态（即使初始已开也保持不变）
        let cfg_pair = ClassifyConfig {
            pair_punct: true,
            ..ClassifyConfig::default()
        };
        let st_open = EditState {
            punct: PunctState {
                double_quote_open: true,
                single_quote_open: true,
                after_digit: true,
            },
            ..EditState::default()
        };
        let (_, pair_dq) = classify_ref(&cfg_pair, &st_open, ev(LogicalKey::Quote, true));
        assert_eq!(
            pair_dq,
            Some(KeyIntent::PunctPair {
                open: '“',
                close: '”',
                caret_delta: -1,
            })
        );
        let out_pair = step(
            &lex,
            &mem,
            &st_open,
            InputEvent::Key {
                intent: pair_dq.unwrap(),
            },
        );
        assert!(out_pair.next_state.punct.double_quote_open);
        assert!(out_pair.next_state.punct.single_quote_open);
        assert!(!out_pair.next_state.punct.after_digit);

        // 3. classify.toml Rule 6 (pre_toggle_punct: Ctrl+.) 与 Rule 16 衔接
        let st_cn = EditState::default();
        let (v_toggle, i_toggle) = classify_ref(
            &cfg_pair,
            &st_cn,
            ClassifyKeyEvent {
                key: LogicalKey::Period,
                mods: Mods(Mods::CTRL),
                caps: CapsMode::Lower,
            },
        );
        assert_eq!(
            (v_toggle, i_toggle),
            (KeyVerdict::EatAndStep, Some(KeyIntent::TogglePunct))
        );
        let st_ascii_punct = step(
            &lex,
            &mem,
            &st_cn,
            InputEvent::Key {
                intent: KeyIntent::TogglePunct,
            },
        )
        .next_state;
        assert!(st_ascii_punct.mode.contains(ModeBits::ASCII_PUNCT));
        // 切到英文标点后，Rule 16 不命中，标点放行给宿主
        assert_eq!(
            classify_ref(&cfg_pair, &st_ascii_punct, ev(LogicalKey::Period, false)),
            (KeyVerdict::Pass, None)
        );
        assert_eq!(
            classify_ref(&cfg_pair, &st_ascii_punct, ev(LogicalKey::Quote, true)),
            (KeyVerdict::Pass, None)
        );
        // 再按 Ctrl+. 切回中文标点
        let st_cn_again = step(
            &lex,
            &mem,
            &st_ascii_punct,
            InputEvent::Key {
                intent: KeyIntent::TogglePunct,
            },
        )
        .next_state;
        assert!(!st_cn_again.mode.contains(ModeBits::ASCII_PUNCT));
        assert_eq!(
            classify_ref(&cfg_pair, &st_cn_again, ev(LogicalKey::Period, false)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。')))
        );
    }

    /// V0.5.10 / B-20 回归：中文模式 Shift / CapsLock 字母直出（CommitChar），
    /// CapsLock+Shift 反相小写；无修饰字母仍走 Char 进拼音缓冲；英文模式始终透传。
    #[test]
    fn caps_lock_and_shift_letters_commit_directly() {
        let cfg = ClassifyConfig::default();
        let idle = EditState::default();
        let evc = |mods: u16, caps: CapsMode| ClassifyKeyEvent {
            key: LogicalKey::Alpha(b'A'),
            mods: Mods(mods),
            caps,
        };

        // 中文无修饰：进缓冲的小写 Char
        assert_eq!(
            classify_ref(&cfg, &idle, evc(0, CapsMode::Lower)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('a')))
        );
        // Shift 单独：大写直出
        assert_eq!(
            classify_ref(&cfg, &idle, evc(Mods::SHIFT, CapsMode::ShiftUpper)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::CommitChar('A')))
        );
        // CapsLock：大写直出
        assert_eq!(
            classify_ref(&cfg, &idle, evc(0, CapsMode::CapsLock)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::CommitChar('A')))
        );
        // CapsLock + Shift（反相）：小写直出
        assert_eq!(
            classify_ref(&cfg, &idle, evc(Mods::SHIFT, CapsMode::Lower)),
            (KeyVerdict::EatAndStep, Some(KeyIntent::CommitChar('a')))
        );
        // 英文模式：Shift / CapsLock 均透传宿主
        let mut ascii = EditState::default();
        ascii.mode.set(ModeBits::ASCII, true);
        assert_eq!(
            classify_ref(&cfg, &ascii, evc(Mods::SHIFT, CapsMode::ShiftUpper)),
            (KeyVerdict::Pass, None)
        );
        assert_eq!(
            classify_ref(&cfg, &ascii, evc(0, CapsMode::CapsLock)),
            (KeyVerdict::Pass, None)
        );
        // Ctrl 组合仍透传
        assert_eq!(
            classify_ref(&cfg, &idle, evc(Mods::CTRL, CapsMode::Lower)),
            (KeyVerdict::Pass, None)
        );
    }

    /// 双拼模式无隔音符：Quote 落规则 16 中文标点 Mealy（‘’），全拼仍走隔音符 Char('\'')。
    #[test]
    fn shuangpin_quote_falls_to_chinese_punct() {
        let mut st = EditState::default();
        st.buffer.push('n').unwrap();
        st.cursor = 1;
        let cfg_sp = ClassifyConfig {
            shuangpin: true,
            ..ClassifyConfig::default()
        };
        assert_eq!(
            classify_ref(&cfg_sp, &st, ev(LogicalKey::Quote, false)),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '‘',
                    close: '’',
                    caret_delta: -1,
                })
            )
        );
        assert_eq!(
            classify_ref(
                &ClassifyConfig::default(),
                &st,
                ev(LogicalKey::Quote, false)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('\'')))
        );
    }

    /// 输入进行中的小键盘数字兜底吞键：不选词但吞键（SelectDigit(0) → 槽 9 越界 = no-op）。
    #[test]
    fn keypad_digit_noop_swallow() {
        let cfg = ClassifyConfig::default();
        let mut st = EditState::default();
        st.buffer.push('n').unwrap();
        st.cursor = 1;
        st.page_len = 5;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ClassifyKeyEvent {
                    key: LogicalKey::NumpadDigit(3),
                    mods: Mods(Mods::KEYPAD),
                    caps: CapsMode::Lower,
                }
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(0)))
        );
        // 空闲态小键盘数字仍透传宿主（直接输出数字）
        assert_eq!(
            classify_ref(
                &cfg,
                &EditState::default(),
                ClassifyKeyEvent {
                    key: LogicalKey::NumpadDigit(3),
                    mods: Mods(Mods::KEYPAD),
                    caps: CapsMode::Lower,
                }
            ),
            (KeyVerdict::Pass, None)
        );
    }
}
