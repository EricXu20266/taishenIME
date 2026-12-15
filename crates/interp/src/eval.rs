//! 无回跳 DAG 求值、有序 Keymap 查找与 Mealy 标点转移（严格零堆分配）。
//!
//! 本模块严禁引入任何 `alloc` 类型，所有求值状态均驻留在栈寄存器上，
//! 标点字符串直接零拷贝引用 `ClassifyGraph.strpool` 只读切片。

use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, ModeBits, Mods, SpecialMode};

use crate::format::{
    ClassifyGraph, INTENT_NONE, KEYMAP_MODS_MASK, MEALY_GUARD_AFTER_DIGIT,
    MEALY_GUARD_DOUBLE_QUOTE_OPEN, MEALY_GUARD_SHIFT, MEALY_GUARD_SINGLE_QUOTE_OPEN, OP_BIT_ALL,
    OP_BIT_NONE, OP_EQ, OP_EXEC_MEALY, OP_GT, OP_IN_RANGE, OP_NE, OP_RET_EAT, OP_RET_EAT_STEP,
    OP_RET_PASS, VAR_BUFFER_EMPTY, VAR_CAPS, VAR_CODE, VAR_CURSOR_AT_END, VAR_IN_COMPOSE,
    VAR_KEYPAD, VAR_MAPPED_INTENT, VAR_MODE_ASCII, VAR_MODE_ASCII_PUNCT, VAR_MODE_FULL_WIDTH,
    VAR_MODE_SECURE, VAR_MODE_TRADITIONAL, VAR_MODE_VIM_APP, VAR_MODS, VAR_PAGE_LEN,
    VAR_PUNCT_AFTER_DIGIT, VAR_PUNCT_DOUBLE_QUOTE_OPEN, VAR_PUNCT_SINGLE_QUOTE_OPEN,
    VAR_SEMICOLON_ACTIVE, VAR_SPECIAL, VAR_SPECIAL_PREFIX, VAR_SYMBOL_PREFIX, decode_intent,
};

/// Mealy 标点转移命中结果（零拷贝指向 `strpool` 只读 UTF-8 切片）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MealyMatch<'a> {
    pub(crate) text: &'a str,
    pub(crate) caret_delta: i8,
    #[allow(dead_code)]
    pub(crate) state_xor: u8,
    #[allow(dead_code)]
    pub(crate) state_clear: u8,
}

/// 在已排序的 Keymap 表中按 `(code, keypad, mods)` 三元组二分查找映射意图。
fn lookup_keymap(graph: &ClassifyGraph, code: u32, mods: Mods) -> u32 {
    let key = (
        code,
        u8::from(mods.contains(Mods::KEYPAD)),
        mods.0 & KEYMAP_MODS_MASK,
    );
    match graph.keymap.binary_search_by_key(&key, |e| e.sort_key()) {
        Ok(idx) => graph.keymap.get(idx).map_or(INTENT_NONE, |e| e.intent),
        Err(_) => INTENT_NONE,
    }
}

/// 读取 ISA v1 §三 状态变量表与事件输入寄存器。
fn read_var(
    var_id: u8,
    state: &EditState,
    code: u32,
    mods: Mods,
    caps: CapsMode,
    mapped_intent_raw: u32,
) -> u32 {
    match var_id {
        VAR_MODE_ASCII => u32::from(state.mode.contains(ModeBits::ASCII)),
        VAR_MODE_ASCII_PUNCT => u32::from(state.mode.contains(ModeBits::ASCII_PUNCT)),
        VAR_MODE_FULL_WIDTH => u32::from(state.mode.contains(ModeBits::FULL_WIDTH)),
        VAR_MODE_TRADITIONAL => u32::from(state.mode.contains(ModeBits::TRADITIONAL)),
        VAR_MODE_VIM_APP => u32::from(state.mode.contains(ModeBits::VIM_APP)),
        VAR_MODE_SECURE => u32::from(state.mode.contains(ModeBits::SECURE)),
        VAR_SPECIAL => match state.special {
            SpecialMode::None => 0,
            SpecialMode::Calculator => 1,
            SpecialMode::NumberUpper => 2,
            SpecialMode::Unicode => 3,
        },
        VAR_SEMICOLON_ACTIVE => u32::from(state.semicolon_active),
        VAR_IN_COMPOSE => u32::from(state.in_compose),
        VAR_BUFFER_EMPTY => u32::from(state.buffer.is_empty()),
        VAR_CURSOR_AT_END => u32::from(usize::from(state.cursor) == state.buffer.len()),
        VAR_PAGE_LEN => u32::from(state.page_len),
        VAR_PUNCT_DOUBLE_QUOTE_OPEN => u32::from(state.punct.double_quote_open),
        VAR_PUNCT_SINGLE_QUOTE_OPEN => u32::from(state.punct.single_quote_open),
        VAR_PUNCT_AFTER_DIGIT => u32::from(state.punct.after_digit),
        // 符号前缀态：派生自 buffer 首字符（与 AlphaView/classify_ref 同口径，大小写不敏感）。
        // 不读 EditState.symbol_prefix 存储字段——该字段 serde(skip) 不进线格式，
        // ClassifySync 解码态的存储值为默认 false，唯有从 buffer 派生才权威。
        VAR_SYMBOL_PREFIX => u32::from(
            state
                .buffer
                .first()
                .is_some_and(|ch| ch.eq_ignore_ascii_case(&'v')),
        ),
        // 特殊模式前缀态（TD-5）：派生自 buffer 单字符 R/U/c（大小写敏感）。与
        // AlphaView/classify_ref 同口径。不读 EditState.special_prefix 存储字段——
        // 该字段 serde(skip) 不进线格式，ClassifySync 解码态唯有从 buffer 派生才权威。
        VAR_SPECIAL_PREFIX => u32::from(
            state.buffer.len() == 1
                && state
                    .buffer
                    .first()
                    .is_some_and(|ch| matches!(ch, 'R' | 'U' | 'c')),
        ),
        VAR_CODE => code,
        VAR_MODS => u32::from(mods.0),
        VAR_KEYPAD => u32::from(mods.contains(Mods::KEYPAD)),
        VAR_CAPS => match caps {
            CapsMode::Lower => 0,
            CapsMode::ShiftUpper => 1,
            CapsMode::CapsLock => 2,
        },
        VAR_MAPPED_INTENT => mapped_intent_raw,
        _ => 0,
    }
}

/// 根据终止节点 `imm` 与 keymap 映射解析最终 `Option<KeyIntent>`。
///
/// 当 `imm != 0` 时优先使用指令立即数；否则回落到 keymap 查表所得意图。
fn resolve_intent(imm: u32, mapped_intent_raw: u32) -> Option<KeyIntent> {
    if imm != INTENT_NONE {
        decode_intent(imm)
    } else if mapped_intent_raw != INTENT_NONE {
        decode_intent(mapped_intent_raw)
    } else {
        None
    }
}

/// 在 Mealy 转移表中查找首条命中 `(key_code, guard_mask, guard_val)` 的条目。
pub(crate) fn lookup_mealy<'a>(
    graph: &'a ClassifyGraph,
    state: &EditState,
    mods: Mods,
    key_code: u16,
) -> Option<MealyMatch<'a>> {
    let mut guard_bits = 0u8;
    if mods.contains(Mods::SHIFT) {
        guard_bits |= MEALY_GUARD_SHIFT;
    }
    if state.punct.double_quote_open {
        guard_bits |= MEALY_GUARD_DOUBLE_QUOTE_OPEN;
    }
    if state.punct.single_quote_open {
        guard_bits |= MEALY_GUARD_SINGLE_QUOTE_OPEN;
    }
    if state.punct.after_digit {
        guard_bits |= MEALY_GUARD_AFTER_DIGIT;
    }

    for entry in graph.mealy.iter() {
        if entry.key_code == key_code && (guard_bits & entry.guard_mask) == entry.guard_val {
            let start = usize::try_from(entry.str_off).ok()?;
            let end = start.checked_add(usize::from(entry.str_len))?;
            let text = graph.strpool.get(start..end)?;
            return Some(MealyMatch {
                text,
                caret_delta: entry.caret_delta,
                state_xor: entry.state_xor,
                state_clear: entry.state_clear,
            });
        }
    }
    None
}

/// 执行 `EXEC_MEALY` 终止节点。
fn eval_mealy(
    graph: &ClassifyGraph,
    state: &EditState,
    mods: Mods,
    imm: u32,
) -> (KeyVerdict, Option<KeyIntent>) {
    let Ok(key_code) = u16::try_from(imm) else {
        return (KeyVerdict::Pass, None);
    };
    let Some(matched) = lookup_mealy(graph, state, mods, key_code) else {
        return (KeyVerdict::Pass, None);
    };

    let mut chars = matched.text.chars();
    let intent = match (chars.next(), chars.next(), chars.next()) {
        (Some(ch), None, None) if matched.caret_delta == 0 => Some(KeyIntent::Char(ch)),
        // 双字符配对标点（如 "（）"/"《》"/"“”"，caret_delta = -1）与双字符标点（"——"/"……"，caret_delta = 0）：
        // 直接以 Copy、零堆分配的 KeyIntent::PunctPair 返回，无需宿主侧再查任何硬编码标点表。
        (Some(open), Some(close), None) => Some(KeyIntent::PunctPair {
            open,
            close,
            caret_delta: matched.caret_delta,
        }),
        _ => None,
    };
    (KeyVerdict::EatAndStep, intent)
}

/// 在校验后的分类图上求值单次按键（零堆分配、有界必终止）。
pub(crate) fn eval_key(
    graph: &ClassifyGraph,
    state: &EditState,
    code: u32,
    mods: Mods,
    caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    let mapped_raw = lookup_keymap(graph, code, mods);
    let dag_len = graph.dag.len();
    let mut idx = 0usize;

    for _ in 0..dag_len {
        let Some(node) = graph.dag.get(idx) else {
            return (KeyVerdict::Pass, None);
        };
        match node.opcode {
            OP_EQ | OP_NE | OP_GT | OP_BIT_ALL | OP_BIT_NONE | OP_IN_RANGE => {
                let val = read_var(node.var_id, state, code, mods, caps, mapped_raw);
                let cond = match node.opcode {
                    OP_EQ => val == node.imm,
                    OP_NE => val != node.imm,
                    OP_GT => val > node.imm,
                    OP_BIT_ALL => (val & node.imm) == node.imm,
                    OP_BIT_NONE => (val & node.imm) == 0,
                    OP_IN_RANGE => {
                        let lo = node.imm & 0xFFFF;
                        let hi = node.imm >> 16;
                        val >= lo && val <= hi
                    }
                    _ => false,
                };
                let next = usize::from(if cond {
                    node.true_next
                } else {
                    node.false_next
                });
                if next <= idx || next >= dag_len {
                    return (KeyVerdict::Pass, None);
                }
                idx = next;
            }
            OP_RET_PASS => return (KeyVerdict::Pass, None),
            OP_RET_EAT => return (KeyVerdict::Eat, resolve_intent(node.imm, mapped_raw)),
            OP_RET_EAT_STEP => {
                return (KeyVerdict::EatAndStep, resolve_intent(node.imm, mapped_raw));
            }
            OP_EXEC_MEALY => return eval_mealy(graph, state, mods, node.imm),
            _ => return (KeyVerdict::Pass, None),
        }
    }

    (KeyVerdict::Pass, None)
}
