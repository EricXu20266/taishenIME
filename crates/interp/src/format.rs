//! `classify.bin`（TSCG）二进制容器格式定义与加载期全量校验（ISA v1）。
//!
//! 严格对应 `docs/modules/interp/ISA-v1.md` §二~§五。
//! 所有校验都在 `load()` 中单遍完成，失败一律返回 `None`，绝不 panic、不越界读。

use alloc::boxed::Box;
use alloc::vec::Vec;
use protocol::{Hash128, ISA_VERSION, KeyIntent, Mods};

use crate::sha256::content_hash_128;

/// 容器魔数：ASCII `"TSCG"` (Taishen Classify Graph)。
pub(crate) const MAGIC: [u8; 4] = *b"TSCG";

/// 头部固定字节长（`0x00..0x3C`）。
pub(crate) const HEADER_SIZE: usize = 0x3C;

/// `content_hash` 覆盖起始偏移（`0x1C` 至文件末尾）。
pub(crate) const HASH_COVERAGE_OFFSET: usize = 0x1C;

/// DAG 节点数硬上限（ISA v1 §二）。
pub(crate) const MAX_DAG_NODES: usize = 4096;

/// DAG 终止节点跳转占位值（ISA v1 §四）。
pub(crate) const DAG_TERMINAL_NEXT: u16 = 0xFFFF;

/// Keymap 单条目固定字节长：`code(4) + mods(2) + keypad(1) + pad(1) + intent(4) = 12`。
pub(crate) const KEYMAP_ENTRY_SIZE: usize = 12;

/// DAG 单节点固定字节长（ISA v1 §四）：`opcode(1) + var_id(1) + imm(4) + true_next(2) + false_next(2) + pad(2) = 12`。
pub(crate) const DAG_NODE_SIZE: usize = 12;

/// Mealy 单条目固定字节长（ISA v1 §五）：`key_code(2) + guard_mask(1) + guard_val(1) + str_off(4) + str_len(2) + caret_delta(1) + state_xor(1) + state_clear(1) + pad(3) = 16`。
pub(crate) const MEALY_ENTRY_SIZE: usize = 16;

/// 特性位掩码（ISA v1 §二）。
pub(crate) const FEATURE_KEYMAP: u32 = 1 << 0;
pub(crate) const FEATURE_MODE_DAG: u32 = 1 << 1;
pub(crate) const FEATURE_PUNCT_MEALY: u32 = 1 << 2;
pub(crate) const KNOWN_FEATURE_BITS: u32 = FEATURE_KEYMAP | FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;

/// Keymap 修饰键掩码（不含 `Mods::KEYPAD`，小键盘由独立 `keypad` 字段表达）。
pub(crate) const KEYMAP_MODS_MASK: u16 = Mods::SHIFT | Mods::CTRL | Mods::ALT | Mods::SUPER;

/// 状态变量 ID（ISA v1 §三）。
pub(crate) const VAR_MODE_ASCII: u8 = 0x00;
pub(crate) const VAR_MODE_ASCII_PUNCT: u8 = 0x01;
pub(crate) const VAR_MODE_FULL_WIDTH: u8 = 0x02;
pub(crate) const VAR_MODE_TRADITIONAL: u8 = 0x03;
pub(crate) const VAR_MODE_VIM_APP: u8 = 0x04;
pub(crate) const VAR_MODE_SECURE: u8 = 0x05;
pub(crate) const VAR_SPECIAL: u8 = 0x06;
pub(crate) const VAR_SEMICOLON_ACTIVE: u8 = 0x07;
pub(crate) const VAR_IN_COMPOSE: u8 = 0x08;
pub(crate) const VAR_BUFFER_EMPTY: u8 = 0x09;
pub(crate) const VAR_CURSOR_AT_END: u8 = 0x0A;
pub(crate) const VAR_PAGE_LEN: u8 = 0x0B;
pub(crate) const VAR_PUNCT_DOUBLE_QUOTE_OPEN: u8 = 0x0C;
pub(crate) const VAR_PUNCT_SINGLE_QUOTE_OPEN: u8 = 0x0D;
pub(crate) const VAR_PUNCT_AFTER_DIGIT: u8 = 0x0E;
/// 符号前缀态（`buffer` 首字符为 `v`）——ISA v1 预留扩展位 0x20 首个分配
/// （FIX-PLAN-OMNIPLATFORM F1）。派生自 `buffer`，不进 `EditState` postcard 线格式。
pub(crate) const VAR_SYMBOL_PREFIX: u8 = 0x20;
/// 特殊模式前缀态（TD-5：`buffer` 单字符 `R`/`U`/`c`）——ISA v1 预留扩展位 0x21 第二个分配。
/// 派生自 `buffer`，不进 `EditState` postcard 线格式。
pub(crate) const VAR_SPECIAL_PREFIX: u8 = 0x21;
pub(crate) const VAR_CODE: u8 = 0x10;
pub(crate) const VAR_MODS: u8 = 0x11;
pub(crate) const VAR_KEYPAD: u8 = 0x12;
pub(crate) const VAR_CAPS: u8 = 0x13;
pub(crate) const VAR_MAPPED_INTENT: u8 = 0x14;

/// DAG 操作码白名单（ISA v1 §四）。
pub(crate) const OP_EQ: u8 = 0x01;
pub(crate) const OP_NE: u8 = 0x02;
pub(crate) const OP_GT: u8 = 0x03;
pub(crate) const OP_BIT_ALL: u8 = 0x04;
pub(crate) const OP_BIT_NONE: u8 = 0x05;
pub(crate) const OP_IN_RANGE: u8 = 0x06;
pub(crate) const OP_RET_PASS: u8 = 0x10;
pub(crate) const OP_RET_EAT: u8 = 0x11;
pub(crate) const OP_RET_EAT_STEP: u8 = 0x12;
pub(crate) const OP_EXEC_MEALY: u8 = 0x13;

/// Mealy 守卫与状态翻转掩码（ISA v1 §五）。
pub(crate) const MEALY_GUARD_SHIFT: u8 = 1 << 0;
pub(crate) const MEALY_GUARD_DOUBLE_QUOTE_OPEN: u8 = 1 << 1;
pub(crate) const MEALY_GUARD_SINGLE_QUOTE_OPEN: u8 = 1 << 2;
pub(crate) const MEALY_GUARD_AFTER_DIGIT: u8 = 1 << 3;
pub(crate) const MEALY_KNOWN_GUARD_MASK: u8 = MEALY_GUARD_SHIFT
    | MEALY_GUARD_DOUBLE_QUOTE_OPEN
    | MEALY_GUARD_SINGLE_QUOTE_OPEN
    | MEALY_GUARD_AFTER_DIGIT;
pub(crate) const MEALY_KNOWN_STATE_MASK: u8 =
    MEALY_GUARD_DOUBLE_QUOTE_OPEN | MEALY_GUARD_SINGLE_QUOTE_OPEN | MEALY_GUARD_AFTER_DIGIT;

/// `KeyIntent` 线编码：`0` 表示无意图（`RET_EAT`/`RET_EAT_STEP` 中沿用 keymap 映射结果）。
pub(crate) const INTENT_NONE: u32 = 0;

/// 将 `KeyIntent` 编码为 ISA v1 `u32` 寄存器/立即数值。
///
/// 布局设计：
/// - `0x0000_0000`：`None`
/// - `0x0000_0001..=0x0000_0018`：24 个无参枚举变体（落入 u16，可直接用于 `IN_RANGE`）
/// - `0x0000_0100..=0x0000_01FF`：`SelectDigit(d)`（落入 u16，可直接用于 `IN_RANGE`）
/// - `0x0100_0000..=0x0110_FFFF`：`Char(c)`（低 24 位为合法 Unicode 标量值）
/// - `0x0200_0000..=0x0210_FFFF`：`CommitChar(c)`（低 24 位为合法 Unicode 标量值）
#[cfg(test)]
pub(crate) const fn encode_intent(intent: KeyIntent) -> u32 {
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
        KeyIntent::BackspaceSyllable => 0x0016,
        KeyIntent::MoveSyllableLeft => 0x0017,
        KeyIntent::MoveSyllableRight => 0x0018,
        KeyIntent::SelectDigit(d) => 0x0100 | (d as u32),
        KeyIntent::Char(c) => 0x0100_0000 | (c as u32),
        KeyIntent::CommitChar(c) => 0x0200_0000 | (c as u32),
        // KeyIntent 为 #[non_exhaustive]，但本分支仅覆盖当前 protocol 变体
        _ => 0,
    }
}

/// 将 ISA v1 `u32` 线编码还原为 `KeyIntent`；非法编码返回 `None`。
pub(crate) const fn decode_intent(raw: u32) -> Option<KeyIntent> {
    match raw {
        0x0001 => Some(KeyIntent::Backspace),
        0x0002 => Some(KeyIntent::Delete),
        0x0003 => Some(KeyIntent::DeleteCandidate),
        0x0004 => Some(KeyIntent::MoveLeft),
        0x0005 => Some(KeyIntent::MoveRight),
        0x0006 => Some(KeyIntent::MoveHome),
        0x0007 => Some(KeyIntent::MoveEnd),
        0x0008 => Some(KeyIntent::PagePrev),
        0x0009 => Some(KeyIntent::PageNext),
        0x000A => Some(KeyIntent::CandidatePrev),
        0x000B => Some(KeyIntent::CandidateNext),
        0x000C => Some(KeyIntent::SelectEdgeLeft),
        0x000D => Some(KeyIntent::SelectEdgeRight),
        0x000E => Some(KeyIntent::Confirm),
        0x000F => Some(KeyIntent::ToggleAscii),
        0x0010 => Some(KeyIntent::ToggleTraditional),
        0x0011 => Some(KeyIntent::ToggleFullWidth),
        0x0012 => Some(KeyIntent::TogglePunct),
        0x0013 => Some(KeyIntent::CommitRaw),
        0x0014 => Some(KeyIntent::Cancel),
        0x0015 => Some(KeyIntent::VimEscape),
        0x0016 => Some(KeyIntent::BackspaceSyllable),
        0x0017 => Some(KeyIntent::MoveSyllableLeft),
        0x0018 => Some(KeyIntent::MoveSyllableRight),
        0x0100..=0x01FF => Some(KeyIntent::SelectDigit((raw & 0xFF) as u8)),
        0x0100_0000..=0x0110_FFFF => match char::from_u32(raw & 0x00FF_FFFF) {
            Some(c) => Some(KeyIntent::Char(c)),
            None => None,
        },
        0x0200_0000..=0x0210_FFFF => match char::from_u32(raw & 0x00FF_FFFF) {
            Some(c) => Some(KeyIntent::CommitChar(c)),
            None => None,
        },
        _ => None,
    }
}

/// 校验 `var_id` 是否在 ISA v1 §三白名单内。
pub(crate) const fn is_valid_var_id(var_id: u8) -> bool {
    matches!(
        var_id,
        VAR_MODE_ASCII
            | VAR_MODE_ASCII_PUNCT
            | VAR_MODE_FULL_WIDTH
            | VAR_MODE_TRADITIONAL
            | VAR_MODE_VIM_APP
            | VAR_MODE_SECURE
            | VAR_SPECIAL
            | VAR_SEMICOLON_ACTIVE
            | VAR_IN_COMPOSE
            | VAR_BUFFER_EMPTY
            | VAR_CURSOR_AT_END
            | VAR_PAGE_LEN
            | VAR_PUNCT_DOUBLE_QUOTE_OPEN
            | VAR_PUNCT_SINGLE_QUOTE_OPEN
            | VAR_PUNCT_AFTER_DIGIT
            | VAR_SYMBOL_PREFIX
            | VAR_SPECIAL_PREFIX
            | VAR_CODE
            | VAR_MODS
            | VAR_KEYPAD
            | VAR_CAPS
            | VAR_MAPPED_INTENT
    )
}

/// 排序后的 Keymap 条目：`(code, keypad, mods) -> intent`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeymapEntry {
    pub(crate) code: u32,
    pub(crate) mods: u16,
    pub(crate) keypad: u8,
    pub(crate) intent: u32,
}

impl KeymapEntry {
    pub(crate) const fn sort_key(self) -> (u32, u8, u16) {
        (self.code, self.keypad, self.mods)
    }
}

/// 校验后的无回跳判定 DAG 节点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DagNode {
    pub(crate) opcode: u8,
    pub(crate) var_id: u8,
    pub(crate) imm: u32,
    pub(crate) true_next: u16,
    pub(crate) false_next: u16,
}

/// 校验后的 Mealy 标点转移条目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MealyEntry {
    pub(crate) key_code: u16,
    pub(crate) guard_mask: u8,
    pub(crate) guard_val: u8,
    pub(crate) str_off: u32,
    pub(crate) str_len: u16,
    pub(crate) caret_delta: i8,
    pub(crate) state_xor: u8,
    pub(crate) state_clear: u8,
}

/// 校验通过的只读分类图句柄。
///
/// 仅能由 [`crate::load`] 构造，构造完成后全部结构不变量均已在加载期验证成立：
/// - `isa_version ∈ {protocol::ISA_VERSION, protocol::ISA_VERSION - 1}`（N-1 协商，架构 §7）
/// - `content_hash` 与 `bytes[0x1C..]` 的 SHA-256 前 128 位一致
/// - `keymap` 按 `(code, keypad, mods)` 严格升序且 `intent` 合法
/// - `dag` 满足 `1 <= dag.len() <= 4096`，所有非终止节点跳转严格前向且不越界，操作码与 `var_id` 合法
/// - `mealy` 全部字符串区间落在 `strpool` 合法 UTF-8 字符边界内
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifyGraph {
    pub(crate) isa_version: u16,
    pub(crate) feature_bits: u32,
    pub(crate) content_hash: Hash128,
    pub(crate) keymap: Box<[KeymapEntry]>,
    pub(crate) dag: Box<[DagNode]>,
    pub(crate) mealy: Box<[MealyEntry]>,
    pub(crate) strpool: Box<str>,
}

impl ClassifyGraph {
    /// 返回图的 ISA 版本号。
    pub const fn isa_version(&self) -> u16 {
        self.isa_version
    }

    /// 返回图启用的特性位掩码。
    pub const fn feature_bits(&self) -> u32 {
        self.feature_bits
    }

    /// 返回图的 128 位内容哈希（对应 `Provenance.classify_graph`）。
    pub const fn content_hash(&self) -> Hash128 {
        self.content_hash
    }
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// 校验单个段 `(off, byte_len)` 是否合法（不越界、不侵入头部）。
fn validate_section(off: u32, byte_len: usize, total_len: usize) -> Option<(usize, usize)> {
    let start = usize::try_from(off).ok()?;
    if byte_len == 0 {
        if start == 0 || (HEADER_SIZE..=total_len).contains(&start) {
            return Some((start, start));
        }
        return None;
    }
    if start < HEADER_SIZE {
        return None;
    }
    let end = start.checked_add(byte_len)?;
    if end > total_len {
        return None;
    }
    Some((start, end))
}

/// 校验多个段两两不重叠（空段不占字节区间）。
fn sections_disjoint(ranges: &[(usize, usize)]) -> bool {
    for i in 0..ranges.len() {
        let (s1, e1) = ranges[i];
        if s1 == e1 {
            continue;
        }
        for &(s2, e2) in &ranges[i + 1..] {
            if s2 == e2 {
                continue;
            }
            if e1 > s2 && e2 > s1 {
                return false;
            }
        }
    }
    true
}

/// 解析并全量静态校验 `classify.bin`（TSCG）字节流。
pub(crate) fn parse_and_validate(bytes: &[u8]) -> Option<ClassifyGraph> {
    if bytes.len() < HEADER_SIZE {
        return None;
    }
    if bytes.get(0..4)? != MAGIC {
        return None;
    }

    let isa_version = read_u16_le(bytes, 0x04)?;
    // Why: N-1 协商（架构 §7）——server 为当前 ISA 与前一 ISA 各生成一份 classify.bin，
    // 当前解释器须能校验 N-1 图，否则双图生成时 compile 期 interp::load 拒载旧版图。
    let isa_ok = isa_version == ISA_VERSION || (ISA_VERSION >= 2 && isa_version == ISA_VERSION - 1);
    if !isa_ok {
        return None;
    }

    let flags = read_u16_le(bytes, 0x06)?;
    if flags != 0 {
        return None;
    }

    let feature_bits = read_u32_le(bytes, 0x08)?;
    if (feature_bits & !KNOWN_FEATURE_BITS) != 0 {
        return None;
    }

    let hash_slice = bytes.get(0x0C..0x1C)?;
    let mut expected_hash = [0u8; 16];
    expected_hash.copy_from_slice(hash_slice);

    let covered = bytes.get(HASH_COVERAGE_OFFSET..)?;
    if u128::from_le_bytes(content_hash_128(covered)) != u128::from_le_bytes(expected_hash) {
        return None;
    }

    let keymap_off = read_u32_le(bytes, 0x1C)?;
    let keymap_len = read_u32_le(bytes, 0x20)?;
    let dag_off = read_u32_le(bytes, 0x24)?;
    let dag_len = read_u32_le(bytes, 0x28)?;
    let mealy_off = read_u32_le(bytes, 0x2C)?;
    let mealy_len = read_u32_le(bytes, 0x30)?;
    let strpool_off = read_u32_le(bytes, 0x34)?;
    let strpool_len = read_u32_le(bytes, 0x38)?;

    let keymap_count = usize::try_from(keymap_len).ok()?;
    let dag_count = usize::try_from(dag_len).ok()?;
    let mealy_count = usize::try_from(mealy_len).ok()?;
    let strpool_bytes = usize::try_from(strpool_len).ok()?;

    // DAG 节点数：必须至少 1 个入口节点，且不超过 4096 上限
    if dag_count == 0 || dag_count > MAX_DAG_NODES {
        return None;
    }

    let keymap_bytes = keymap_count.checked_mul(KEYMAP_ENTRY_SIZE)?;
    let dag_bytes = dag_count.checked_mul(DAG_NODE_SIZE)?;
    let mealy_bytes = mealy_count.checked_mul(MEALY_ENTRY_SIZE)?;

    let total_len = bytes.len();
    let keymap_range = validate_section(keymap_off, keymap_bytes, total_len)?;
    let dag_range = validate_section(dag_off, dag_bytes, total_len)?;
    let mealy_range = validate_section(mealy_off, mealy_bytes, total_len)?;
    let strpool_range = validate_section(strpool_off, strpool_bytes, total_len)?;

    if !sections_disjoint(&[keymap_range, dag_range, mealy_range, strpool_range]) {
        return None;
    }

    // 1. 校验并拷贝 UTF-8 字符串池
    let strpool_raw = bytes.get(strpool_range.0..strpool_range.1)?;
    let strpool_str = core::str::from_utf8(strpool_raw).ok()?;
    let strpool: Box<str> = Box::from(strpool_str);

    // 2. 校验并解析排序 Keymap 表
    let keymap_raw = bytes.get(keymap_range.0..keymap_range.1)?;
    let mut keymap = Vec::with_capacity(keymap_count);
    let mut prev_sort_key: Option<(u32, u8, u16)> = None;
    for chunk in keymap_raw.chunks_exact(KEYMAP_ENTRY_SIZE) {
        let code = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let mods = u16::from_le_bytes([chunk[4], chunk[5]]);
        let keypad = chunk[6];
        let intent = u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);

        if keypad > 1 {
            return None;
        }
        if (mods & !KEYMAP_MODS_MASK) != 0 {
            return None;
        }
        if intent == INTENT_NONE || decode_intent(intent).is_none() {
            return None;
        }

        let entry = KeymapEntry {
            code,
            mods,
            keypad,
            intent,
        };
        let cur_key = entry.sort_key();
        if let Some(prev) = prev_sort_key
            && prev >= cur_key
        {
            return None;
        }
        prev_sort_key = Some(cur_key);
        keymap.push(entry);
    }

    // 3. 单遍校验并解析无回跳 DAG 节点表
    let dag_raw = bytes.get(dag_range.0..dag_range.1)?;
    let mut dag = Vec::with_capacity(dag_count);
    for (idx, chunk) in dag_raw.chunks_exact(DAG_NODE_SIZE).enumerate() {
        let opcode = chunk[0];
        let var_id = chunk[1];
        let imm = u32::from_le_bytes([chunk[2], chunk[3], chunk[4], chunk[5]]);
        let true_next = u16::from_le_bytes([chunk[6], chunk[7]]);
        let false_next = u16::from_le_bytes([chunk[8], chunk[9]]);

        match opcode {
            OP_EQ | OP_NE | OP_GT | OP_BIT_ALL | OP_BIT_NONE | OP_IN_RANGE => {
                if !is_valid_var_id(var_id) {
                    return None;
                }
                let t_idx = usize::from(true_next);
                let f_idx = usize::from(false_next);
                if t_idx <= idx || t_idx >= dag_count {
                    return None;
                }
                if f_idx <= idx || f_idx >= dag_count {
                    return None;
                }
            }
            OP_RET_PASS => {
                if true_next != DAG_TERMINAL_NEXT
                    || false_next != DAG_TERMINAL_NEXT
                    || var_id != 0
                    || imm != 0
                {
                    return None;
                }
            }
            OP_RET_EAT | OP_RET_EAT_STEP => {
                if true_next != DAG_TERMINAL_NEXT || false_next != DAG_TERMINAL_NEXT || var_id != 0
                {
                    return None;
                }
                if imm != INTENT_NONE && decode_intent(imm).is_none() {
                    return None;
                }
            }
            OP_EXEC_MEALY => {
                if true_next != DAG_TERMINAL_NEXT
                    || false_next != DAG_TERMINAL_NEXT
                    || var_id != 0
                    || imm > u32::from(u16::MAX)
                {
                    return None;
                }
            }
            _ => return None,
        }

        dag.push(DagNode {
            opcode,
            var_id,
            imm,
            true_next,
            false_next,
        });
    }

    // 4. 校验并解析 Mealy 标点转移表
    let mealy_raw = bytes.get(mealy_range.0..mealy_range.1)?;
    let mut mealy = Vec::with_capacity(mealy_count);
    for chunk in mealy_raw.chunks_exact(MEALY_ENTRY_SIZE) {
        let key_code = u16::from_le_bytes([chunk[0], chunk[1]]);
        let guard_mask = chunk[2];
        let guard_val = chunk[3];
        let str_off = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let str_len = u16::from_le_bytes([chunk[8], chunk[9]]);
        let caret_delta = chunk[10] as i8;
        let state_xor = chunk[11];
        let state_clear = chunk[12];

        if (guard_mask & !MEALY_KNOWN_GUARD_MASK) != 0 {
            return None;
        }
        if (guard_val & !guard_mask) != 0 {
            return None;
        }
        if (state_xor & !MEALY_KNOWN_STATE_MASK) != 0 {
            return None;
        }
        if (state_clear & !MEALY_KNOWN_STATE_MASK) != 0 {
            return None;
        }

        let s_off = usize::try_from(str_off).ok()?;
        let s_end = s_off.checked_add(usize::from(str_len))?;
        // 既校验边界不越出 strpool，又校验起止偏移均在合法 UTF-8 字符边界上
        strpool.get(s_off..s_end)?;

        mealy.push(MealyEntry {
            key_code,
            guard_mask,
            guard_val,
            str_off,
            str_len,
            caret_delta,
            state_xor,
            state_clear,
        });
    }

    Some(ClassifyGraph {
        isa_version,
        feature_bits,
        content_hash: expected_hash,
        keymap: keymap.into_boxed_slice(),
        dag: dag.into_boxed_slice(),
        mealy: mealy.into_boxed_slice(),
        strpool,
    })
}

/// 测试用 TSCG 二进制构造器（仅在 `#[cfg(test)]` 下编译）。
#[cfg(test)]
pub(crate) mod test_builder {
    use super::*;

    pub(crate) struct RawGraphBuilder {
        pub(crate) magic: [u8; 4],
        pub(crate) isa_version: u16,
        pub(crate) flags: u16,
        pub(crate) feature_bits: u32,
        pub(crate) keymap: Vec<KeymapEntry>,
        pub(crate) dag: Vec<DagNode>,
        pub(crate) mealy: Vec<MealyEntry>,
        pub(crate) strpool: Vec<u8>,
    }

    impl RawGraphBuilder {
        pub(crate) fn new() -> Self {
            Self {
                magic: MAGIC,
                isa_version: ISA_VERSION,
                flags: 0,
                feature_bits: FEATURE_MODE_DAG,
                keymap: Vec::new(),
                dag: Vec::new(),
                mealy: Vec::new(),
                strpool: Vec::new(),
            }
        }

        pub(crate) fn push_str(&mut self, s: &str) -> (u32, u16) {
            let off = self.strpool.len() as u32;
            let len = s.len() as u16;
            self.strpool.extend_from_slice(s.as_bytes());
            (off, len)
        }

        pub(crate) fn build(&self) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&self.magic);
            out.extend_from_slice(&self.isa_version.to_le_bytes());
            out.extend_from_slice(&self.flags.to_le_bytes());
            out.extend_from_slice(&self.feature_bits.to_le_bytes());
            // content_hash 占位（0x0C..0x1C）
            out.extend_from_slice(&[0u8; 16]);

            let mut cursor = HEADER_SIZE as u32;
            let keymap_off = if self.keymap.is_empty() { 0 } else { cursor };
            let keymap_len = self.keymap.len() as u32;
            cursor += (self.keymap.len() * KEYMAP_ENTRY_SIZE) as u32;

            let dag_off = if self.dag.is_empty() { 0 } else { cursor };
            let dag_len = self.dag.len() as u32;
            cursor += (self.dag.len() * DAG_NODE_SIZE) as u32;

            let mealy_off = if self.mealy.is_empty() { 0 } else { cursor };
            let mealy_len = self.mealy.len() as u32;
            cursor += (self.mealy.len() * MEALY_ENTRY_SIZE) as u32;

            let strpool_off = if self.strpool.is_empty() { 0 } else { cursor };
            let strpool_len = self.strpool.len() as u32;

            out.extend_from_slice(&keymap_off.to_le_bytes());
            out.extend_from_slice(&keymap_len.to_le_bytes());
            out.extend_from_slice(&dag_off.to_le_bytes());
            out.extend_from_slice(&dag_len.to_le_bytes());
            out.extend_from_slice(&mealy_off.to_le_bytes());
            out.extend_from_slice(&mealy_len.to_le_bytes());
            out.extend_from_slice(&strpool_off.to_le_bytes());
            out.extend_from_slice(&strpool_len.to_le_bytes());
            debug_assert_eq!(out.len(), HEADER_SIZE);

            for e in &self.keymap {
                out.extend_from_slice(&e.code.to_le_bytes());
                out.extend_from_slice(&e.mods.to_le_bytes());
                out.push(e.keypad);
                out.push(0); // pad
                out.extend_from_slice(&e.intent.to_le_bytes());
            }
            for n in &self.dag {
                out.push(n.opcode);
                out.push(n.var_id);
                out.extend_from_slice(&n.imm.to_le_bytes());
                out.extend_from_slice(&n.true_next.to_le_bytes());
                out.extend_from_slice(&n.false_next.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes()); // pad
            }
            for m in &self.mealy {
                out.extend_from_slice(&m.key_code.to_le_bytes());
                out.push(m.guard_mask);
                out.push(m.guard_val);
                out.extend_from_slice(&m.str_off.to_le_bytes());
                out.extend_from_slice(&m.str_len.to_le_bytes());
                out.push(m.caret_delta as u8);
                out.push(m.state_xor);
                out.push(m.state_clear);
                out.extend_from_slice(&[0u8; 3]); // pad
            }
            out.extend_from_slice(&self.strpool);

            rehash(&mut out);
            out
        }
    }

    /// 重新计算并写回 `0x0C..0x1C` 内容哈希，便于构造单项畸形用例。
    pub(crate) fn rehash(buf: &mut [u8]) {
        if buf.len() >= HEADER_SIZE {
            let h = content_hash_128(&buf[HASH_COVERAGE_OFFSET..]);
            buf[0x0C..0x1C].copy_from_slice(&h);
        }
    }

    pub(crate) const fn ret_pass() -> DagNode {
        DagNode {
            opcode: OP_RET_PASS,
            var_id: 0,
            imm: 0,
            true_next: DAG_TERMINAL_NEXT,
            false_next: DAG_TERMINAL_NEXT,
        }
    }

    pub(crate) const fn ret_eat(imm: u32) -> DagNode {
        DagNode {
            opcode: OP_RET_EAT,
            var_id: 0,
            imm,
            true_next: DAG_TERMINAL_NEXT,
            false_next: DAG_TERMINAL_NEXT,
        }
    }

    pub(crate) const fn ret_eat_step(imm: u32) -> DagNode {
        DagNode {
            opcode: OP_RET_EAT_STEP,
            var_id: 0,
            imm,
            true_next: DAG_TERMINAL_NEXT,
            false_next: DAG_TERMINAL_NEXT,
        }
    }

    pub(crate) const fn exec_mealy(key_code: u16) -> DagNode {
        DagNode {
            opcode: OP_EXEC_MEALY,
            var_id: 0,
            imm: key_code as u32,
            true_next: DAG_TERMINAL_NEXT,
            false_next: DAG_TERMINAL_NEXT,
        }
    }

    pub(crate) const fn branch(
        opcode: u8,
        var_id: u8,
        imm: u32,
        true_next: u16,
        false_next: u16,
    ) -> DagNode {
        DagNode {
            opcode,
            var_id,
            imm,
            true_next,
            false_next,
        }
    }
}
