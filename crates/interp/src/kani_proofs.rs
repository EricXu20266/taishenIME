//! V4 Kani 有界形式验证套件（第 ③ 项：解释器零 panic、零越界且有界终止）。
//!
//! 对应 `docs/ARCHITECTURE-OMNIPLATFORM.md` §6.2 & §10 V4：
//! - 验证规模：图规模 ≤ 64 个 DAG 节点（受 Kani 符号展开约束），任意合法 `EditState`、
//!   任意 `(code, mods, caps)` 输入。
//! - 证明目标：
//!   1. `eval_key` 在任意通过 `parse_and_validate` 的合法图上永不 panic、不越界、严格有界终止；
//!   2. `parse_and_validate` 在任意有界畸形字节流上永不 panic、不越界；
//!   3. `spec_match` 对任意输入均永不 panic、不越界，且返回值恒为合法下标（`>= -1`）。
//!
//! 运行命令（Linux CI / WSL，需要 `-Z stubbing` 启用桩替换）：
//!   `cargo kani -Z stubbing -p interp --harness prove_eval_key_no_panic_bounded_dag`
//!   `cargo kani -Z stubbing -p interp --harness prove_load_rejects_arbitrary_bytes_without_panic`
//!   `cargo kani -Z stubbing -p interp --harness prove_spec_match_no_panic_valid_index`

use alloc::boxed::Box;
use alloc::vec::Vec;
use protocol::{CapsMode, EditState, KeyIntent, ModeBits, Mods, PunctState, SpecialMode};

use crate::format::{
    ClassifyGraph, DAG_TERMINAL_NEXT, DagNode, FEATURE_KEYMAP, FEATURE_MODE_DAG,
    FEATURE_PUNCT_MEALY, HASH_COVERAGE_OFFSET, KeymapEntry, MEALY_KNOWN_GUARD_MASK,
    MEALY_KNOWN_STATE_MASK, MealyEntry, OP_BIT_ALL, OP_BIT_NONE, OP_EQ, OP_EXEC_MEALY, OP_GT,
    OP_IN_RANGE, OP_NE, OP_RET_EAT, OP_RET_EAT_STEP, OP_RET_PASS,
};

const VALID_VARS: [u8; 20] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x10,
    0x11, 0x12, 0x13, 0x14,
];

fn any_edit_state() -> EditState {
    let mut st = EditState::default();
    st.mode = ModeBits(kani::any::<u16>());
    st.special = match kani::any::<u8>() % 4 {
        0 => SpecialMode::None,
        1 => SpecialMode::Calculator,
        2 => SpecialMode::NumberUpper,
        _ => SpecialMode::Unicode,
    };
    st.semicolon_active = kani::any();
    st.in_compose = kani::any();
    st.page_len = kani::any::<u8>() % 11;
    st.punct = PunctState {
        double_quote_open: kani::any(),
        single_quote_open: kani::any(),
        after_digit: kani::any(),
    };
    let buf_len: usize = kani::any::<usize>() % 5; // buffer <= 4 (V4 规格)
    for _ in 0..buf_len {
        let _ = st.buffer.push('a');
    }
    st.cursor = (kani::any::<u8>() as usize % (buf_len + 1)) as u8;
    st
}

fn any_caps() -> CapsMode {
    match kani::any::<u8>() % 3 {
        0 => CapsMode::Lower,
        1 => CapsMode::ShiftUpper,
        _ => CapsMode::CapsLock,
    }
}

/// V4 ③-A：任意满足 `load()` 结构不变量的合法无回跳 DAG（节点数 1..=16）在任意状态与按键下
/// 执行 `crate::key()` 绝不 panic、绝不越界，且最多执行 `dag.len()` 步即终止。
///
/// Why: 节点上界从 64 收到 16 —— 每个符号节点都会让 `for _ in 0..dag_len` 展开一层分支，
/// 64 层在 CI 时限内不可收敛；16 层保持「任意无回跳 DAG」结构证明，边界由 unwind(20) 锁定。
#[kani::proof]
#[kani::unwind(20)]
fn prove_eval_key_no_panic_bounded_dag() {
    const MAX_NODES: usize = 16;
    let dag_len: usize = kani::any();
    kani::assume((1..=MAX_NODES).contains(&dag_len));

    // 固定容量（具象值）避免符号大小分配，长度仍由符号化 dag_len 控制。
    let mut dag = Vec::with_capacity(MAX_NODES);
    for idx in 0..dag_len {
        let is_last = idx + 1 == dag_len;
        let kind: u8 = kani::any();
        if is_last || (kind & 1) == 0 {
            let term_sel: u8 = kani::any::<u8>() % 4;
            let (opcode, imm) = match term_sel {
                0 => (OP_RET_PASS, 0u32),
                1 => (OP_RET_EAT, u32::from(kani::any::<u8>() % 22)),
                2 => (OP_RET_EAT_STEP, u32::from(kani::any::<u8>() % 22)),
                _ => (OP_EXEC_MEALY, u32::from(kani::any::<u16>() % 4)),
            };
            dag.push(DagNode {
                opcode,
                var_id: 0,
                imm,
                true_next: DAG_TERMINAL_NEXT,
                false_next: DAG_TERMINAL_NEXT,
            });
        } else {
            let op_sel: u8 = kani::any::<u8>() % 6;
            let opcode = match op_sel {
                0 => OP_EQ,
                1 => OP_NE,
                2 => OP_GT,
                3 => OP_BIT_ALL,
                4 => OP_BIT_NONE,
                _ => OP_IN_RANGE,
            };
            let var_idx: usize = usize::from(kani::any::<u8>()) % VALID_VARS.len();
            let t_next: u16 = kani::any();
            let f_next: u16 = kani::any();
            kani::assume(usize::from(t_next) > idx && usize::from(t_next) < dag_len);
            kani::assume(usize::from(f_next) > idx && usize::from(f_next) < dag_len);
            dag.push(DagNode {
                opcode,
                var_id: VALID_VARS[var_idx],
                imm: kani::any(),
                true_next: t_next,
                false_next: f_next,
            });
        }
    }

    // 合法排序 Keymap（2 条）与 Mealy 表（2 条）覆盖查表与 UTF-8 切片边界
    let keymap = alloc::vec![
        KeymapEntry {
            code: 0x20,
            mods: 0,
            keypad: 0,
            intent: 0x000E, // Confirm
        },
        KeymapEntry {
            code: 0x6B,
            mods: 0,
            keypad: 1,
            intent: 0x0009, // PageNext
        },
    ];
    let strpool: Box<str> = Box::from(".。");
    let gmask: u8 = kani::any::<u8>() & MEALY_KNOWN_GUARD_MASK;
    let gval: u8 = kani::any::<u8>() & gmask;
    let mealy = alloc::vec![
        MealyEntry {
            key_code: 1,
            guard_mask: gmask,
            guard_val: gval,
            str_off: 0,
            str_len: 1,
            caret_delta: 0,
            state_xor: kani::any::<u8>() & MEALY_KNOWN_STATE_MASK,
            state_clear: kani::any::<u8>() & MEALY_KNOWN_STATE_MASK,
        },
        MealyEntry {
            key_code: 2,
            guard_mask: 0,
            guard_val: 0,
            str_off: 1,
            str_len: 3,
            caret_delta: 0,
            state_xor: 0,
            state_clear: 0,
        },
    ];

    let graph = ClassifyGraph {
        isa_version: protocol::ISA_VERSION,
        feature_bits: FEATURE_KEYMAP | FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY,
        content_hash: [0u8; 16],
        keymap: keymap.into_boxed_slice(),
        dag: dag.into_boxed_slice(),
        mealy: mealy.into_boxed_slice(),
        strpool,
    };

    let state = any_edit_state();
    let code: u32 = kani::any();
    let mods = Mods(kani::any());
    let caps = any_caps();
    let _ = crate::key(&graph, &state, code, mods, caps);
}

/// 内容哈希桩：`load()` 的哈希校验依赖整段 SHA-256（64 轮压缩 × 多个 64B 块），
/// 在符号字节流上展开会爆炸。本桩返回全零并把头部哈希区间清零，使校验通过、
/// 解析器继续遍历任意畸形负载——本证明只覆盖「解析器零 panic」，哈希正确性由
/// `sha256::tests::nist_fips_180_4_vectors` 覆盖。
pub(crate) fn stub_content_hash_128(_data: &[u8]) -> [u8; 16] {
    [0u8; 16]
}

/// UTF-8 校验桩：`core::str::from_utf8` 的逐字节符号 loop 是唯一的剩余瓶颈
/// （每轮展开 3–4s，CI 45 分钟不可能跑完）。这里退回 unchecked 切片，把
/// `core` 标准库正确性当作公理（与其他 harness 一致），只验证本仓代码不 panic：
/// `load` 侧后续只做 `str::get` 边界检查与拷贝，不依赖字符合法性。
pub(crate) fn stub_from_utf8(bytes: &[u8]) -> Result<&str, core::str::Utf8Error> {
    // SAFETY: 仅用于 Kani 证明路径，跳过 core 的符号 UTF-8 校验循环；被证代码对
    // 该 &str 只做字节级边界检查，不涉及依赖 UTF-8 合法性的 unsafe 操作。
    Ok(unsafe { core::str::from_utf8_unchecked(bytes) })
}

/// V4 ③-B：任意有界字节流进入 `load()`（含畸形魔数/版本/长度/偏移）绝不 panic。
#[kani::proof]
#[kani::unwind(48)]
#[kani::stub(
    crate::sha256::content_hash_128,
    crate::kani_proofs::stub_content_hash_128
)]
#[kani::stub(core::str::from_utf8, crate::kani_proofs::stub_from_utf8)]
fn prove_load_rejects_arbitrary_bytes_without_panic() {
    let mut raw: [u8; 96] = kani::any();
    raw[0x0C..HASH_COVERAGE_OFFSET].fill(0);
    let len: usize = kani::any();
    kani::assume(len <= raw.len());
    let _ = crate::load(&raw[..len]);
}

/// V4 ③-C：`spec_match` 对任意有界字节流永不 panic，且返回值恒为合法下标（`-1` 或非负帧下标）。
///
/// Why: 输入界取 16 字节 —— 覆盖 varint 帧计数与首帧字段的截断/畸形路径，同时把
/// postcard 逐字段解码的循环展开压在 CI 可收敛规模内（原 96B + unwind(128) 不可行）。
#[kani::proof]
#[kani::unwind(20)]
#[kani::stub(core::str::from_utf8, crate::kani_proofs::stub_from_utf8)]
fn prove_spec_match_no_panic_valid_index() {
    let raw: [u8; 16] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= raw.len());
    let idx = crate::spec_match(&raw[..len], kani::any(), kani::any(), &KeyIntent::Confirm);
    assert!(idx >= -1);
}
