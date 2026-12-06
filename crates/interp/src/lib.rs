#![no_std]

extern crate alloc;

mod format;
mod sha256;

use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods};

pub use format::ClassifyGraph;

/// 校验 ISA 版本、内容哈希、各段边界/不重叠与无回跳 DAG 合法性，返回只读图句柄。
///
/// 任何畸形输入均返回 `None`，绝不 panic、不越界读。
pub fn load(bytes: &[u8]) -> Option<ClassifyGraph> {
    format::parse_and_validate(bytes)
}

/// [UNIMPLEMENTED: S0.5-2] 吞键判定 + 意图翻译（key 路径零分配）。
pub fn key(
    _graph: &ClassifyGraph,
    _state: &EditState,
    _code: u32,
    _mods: Mods,
    _caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    // UNIMPLEMENTED: S0.5-2
    unimplemented!("S0.5-2: interp::key DAG 求值与 Mealy 标点转移尚未实现")
}

/// 投机帧匹配入口（S4-2 落地；当前阶段未启用投机执行，固定返回 `-1` 表示未命中）。
///
/// 生产路径严禁 panic：始终安全返回 `-1`，调用方自动走正常 `step` 路径。
pub fn spec_match(_frames: &[u8], _state_hash: u64, _epoch: u32, _intent: &KeyIntent) -> i32 {
    // UNIMPLEMENTED: S4-2
    -1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::test_builder::{
        RawGraphBuilder, branch, exec_mealy, rehash, ret_eat, ret_eat_step, ret_pass,
    };
    use crate::format::{
        DAG_NODE_SIZE, DAG_TERMINAL_NEXT, DagNode, FEATURE_KEYMAP, FEATURE_MODE_DAG,
        FEATURE_PUNCT_MEALY, HEADER_SIZE, KeymapEntry, MAX_DAG_NODES, MEALY_GUARD_AFTER_DIGIT,
        MEALY_GUARD_SHIFT, MealyEntry, OP_EQ, OP_RET_PASS, VAR_CODE, VAR_MODE_ASCII, encode_intent,
    };
    use protocol::Mods;

    fn minimal_valid_bytes() -> alloc::vec::Vec<u8> {
        let mut b = RawGraphBuilder::new();
        b.dag.push(ret_pass());
        b.build()
    }

    #[test]
    fn load_accepts_valid_minimal_graph() {
        let bytes = minimal_valid_bytes();
        let g = load(&bytes).expect("minimal valid graph must load");
        assert_eq!(g.isa_version(), protocol::ISA_VERSION);
        assert_eq!(g.feature_bits(), FEATURE_MODE_DAG);
        assert_eq!(&g.content_hash()[..], &bytes[0x0C..0x1C]);
    }

    #[test]
    fn load_rejects_short_header_and_empty() {
        assert!(load(&[]).is_none());
        assert!(load(b"TSCG\x01\x00\x00\x00").is_none());
        let valid = minimal_valid_bytes();
        assert!(load(&valid[..HEADER_SIZE - 1]).is_none());
    }

    #[test]
    fn load_rejects_bad_magic() {
        let mut bytes = minimal_valid_bytes();
        bytes[0..4].copy_from_slice(b"BAD!");
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());
    }

    #[test]
    fn load_rejects_wrong_isa_version() {
        let mut b = RawGraphBuilder::new();
        b.isa_version = 2;
        b.dag.push(ret_pass());
        assert!(load(&b.build()).is_none());

        let mut b0 = RawGraphBuilder::new();
        b0.isa_version = 0;
        b0.dag.push(ret_pass());
        assert!(load(&b0.build()).is_none());
    }

    #[test]
    fn load_rejects_nonzero_flags_and_unknown_features() {
        let mut b = RawGraphBuilder::new();
        b.flags = 1;
        b.dag.push(ret_pass());
        assert!(load(&b.build()).is_none());

        let mut bf = RawGraphBuilder::new();
        bf.feature_bits = 1 << 3; // 未定义特性位
        bf.dag.push(ret_pass());
        assert!(load(&bf.build()).is_none());
    }

    #[test]
    fn load_rejects_corrupted_content_hash() {
        let mut bytes = minimal_valid_bytes();
        bytes[0x0C] ^= 0x01;
        assert!(load(&bytes).is_none());

        let mut bytes2 = minimal_valid_bytes();
        let last = bytes2.len() - 1;
        bytes2[last] ^= 0xFF; // 改动负载但不更新哈希
        assert!(load(&bytes2).is_none());
    }

    #[test]
    fn load_rejects_section_out_of_bounds_and_overlap() {
        // 1. keymap 越界
        let mut bytes = minimal_valid_bytes();
        bytes[0x1C..0x20].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        bytes[0x20..0x24].copy_from_slice(&100u32.to_le_bytes());
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());

        // 2. dag 偏移落入头部内
        let mut bytes = minimal_valid_bytes();
        bytes[0x24..0x28].copy_from_slice(&0x10u32.to_le_bytes());
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());

        // 3. mealy 越界（乘法溢出）
        let mut bytes = minimal_valid_bytes();
        bytes[0x2C..0x30].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        bytes[0x30..0x34].copy_from_slice(&u32::MAX.to_le_bytes());
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());

        // 4. strpool 越界
        let mut bytes = minimal_valid_bytes();
        bytes[0x34..0x38].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        bytes[0x38..0x3C].copy_from_slice(&9999u32.to_le_bytes());
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());

        // 5. keymap 与 dag 段重叠
        let mut b = RawGraphBuilder::new();
        b.feature_bits = FEATURE_KEYMAP | FEATURE_MODE_DAG;
        b.keymap.push(KeymapEntry {
            code: 0x20,
            mods: 0,
            keypad: 0,
            intent: encode_intent(KeyIntent::Confirm),
        });
        b.dag.push(ret_pass());
        let mut bytes = b.build();
        // 让 dag_off 指向 keymap_off，制造重叠
        let km_off = u32::from_le_bytes(bytes[0x1C..0x20].try_into().unwrap());
        bytes[0x24..0x28].copy_from_slice(&km_off.to_le_bytes());
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());

        // 6. 空段但偏移越界
        let mut bytes = minimal_valid_bytes();
        bytes[0x34..0x38].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        rehash(&mut bytes);
        assert!(load(&bytes).is_none());
    }

    #[test]
    fn load_rejects_dag_back_edge_self_loop_and_oob() {
        // 自环：true_next == current_idx
        let mut b = RawGraphBuilder::new();
        b.dag.push(branch(OP_EQ, VAR_MODE_ASCII, 1, 0, 1));
        b.dag.push(ret_pass());
        assert!(load(&b.build()).is_none());

        // 回跳：false_next < current_idx
        let mut b2 = RawGraphBuilder::new();
        b2.dag.push(branch(OP_EQ, VAR_MODE_ASCII, 1, 1, 2));
        b2.dag.push(branch(OP_EQ, VAR_CODE, 0x41, 2, 0));
        b2.dag.push(ret_pass());
        assert!(load(&b2.build()).is_none());

        // 跳转目标 >= dag_len
        let mut b3 = RawGraphBuilder::new();
        b3.dag.push(branch(OP_EQ, VAR_MODE_ASCII, 1, 1, 2));
        b3.dag.push(ret_pass());
        assert!(load(&b3.build()).is_none());

        // 空 DAG（dag_len == 0）
        let b_empty = RawGraphBuilder::new();
        assert!(load(&b_empty.build()).is_none());
    }

    #[test]
    fn load_accepts_exact_4096_dag_and_rejects_4097() {
        // 4096 节点上限（合法链：0 -> 1 -> ... -> 4095 RET_PASS）
        let mut b = RawGraphBuilder::new();
        for i in 0..(MAX_DAG_NODES - 1) {
            let next = (i + 1) as u16;
            b.dag.push(branch(OP_EQ, VAR_MODE_ASCII, 1, next, next));
        }
        b.dag.push(ret_pass());
        assert_eq!(b.dag.len(), MAX_DAG_NODES);
        let bytes = b.build();
        assert_eq!(bytes.len(), HEADER_SIZE + MAX_DAG_NODES * DAG_NODE_SIZE);
        assert!(load(&bytes).is_some());

        // 4097 节点超限，必须拒绝
        let mut b_over = RawGraphBuilder::new();
        for i in 0..MAX_DAG_NODES {
            let next = (i + 1) as u16;
            b_over
                .dag
                .push(branch(OP_EQ, VAR_MODE_ASCII, 1, next, next));
        }
        b_over.dag.push(ret_pass());
        assert_eq!(b_over.dag.len(), MAX_DAG_NODES + 1);
        assert!(load(&b_over.build()).is_none());
    }

    #[test]
    fn load_rejects_illegal_opcode_var_id_and_intent() {
        // 非法 opcode 0x00 / 0x20 / 0xFF
        for bad_op in [0x00u8, 0x07, 0x14, 0x20, 0xFF] {
            let mut b = RawGraphBuilder::new();
            b.dag.push(DagNode {
                opcode: bad_op,
                var_id: 0,
                imm: 0,
                true_next: DAG_TERMINAL_NEXT,
                false_next: DAG_TERMINAL_NEXT,
            });
            assert!(load(&b.build()).is_none(), "opcode {bad_op:#x} must fail");
        }

        // 非法 var_id 0x0F / 0x15 / 0x20
        for bad_var in [0x0Fu8, 0x15, 0x20, 0xFF] {
            let mut b = RawGraphBuilder::new();
            b.dag.push(branch(OP_EQ, bad_var, 0, 1, 1));
            b.dag.push(ret_pass());
            assert!(load(&b.build()).is_none(), "var_id {bad_var:#x} must fail");
        }

        // 终止节点非法 intent 编码（如代理区 Unicode 0xD800）
        let mut b_eat = RawGraphBuilder::new();
        b_eat.dag.push(ret_eat(0x0100_D800));
        assert!(load(&b_eat.build()).is_none());

        let mut b_step = RawGraphBuilder::new();
        b_step.dag.push(ret_eat_step(0xDEAD_BEEF));
        assert!(load(&b_step.build()).is_none());

        // EXEC_MEALY imm 超出 u16
        let mut b_mealy = RawGraphBuilder::new();
        b_mealy.dag.push(DagNode {
            opcode: 0x13,
            var_id: 0,
            imm: 0x1_0000,
            true_next: DAG_TERMINAL_NEXT,
            false_next: DAG_TERMINAL_NEXT,
        });
        assert!(load(&b_mealy.build()).is_none());

        // 终止节点未置 0xFFFF
        let mut b_term = RawGraphBuilder::new();
        b_term.dag.push(DagNode {
            opcode: OP_RET_PASS,
            var_id: 0,
            imm: 0,
            true_next: 0,
            false_next: 0,
        });
        assert!(load(&b_term.build()).is_none());
    }

    #[test]
    fn load_rejects_invalid_keymap_entries() {
        // 重复/逆序 keymap
        let mut b = RawGraphBuilder::new();
        b.feature_bits = FEATURE_KEYMAP | FEATURE_MODE_DAG;
        b.keymap.push(KeymapEntry {
            code: 0x20,
            mods: 0,
            keypad: 0,
            intent: encode_intent(KeyIntent::Confirm),
        });
        b.keymap.push(KeymapEntry {
            code: 0x20,
            mods: 0,
            keypad: 0,
            intent: encode_intent(KeyIntent::Confirm),
        });
        b.dag.push(ret_pass());
        assert!(load(&b.build()).is_none());

        // 非法 keypad 值 (> 1)
        let mut b2 = RawGraphBuilder::new();
        b2.feature_bits = FEATURE_KEYMAP | FEATURE_MODE_DAG;
        b2.keymap.push(KeymapEntry {
            code: 0x20,
            mods: 0,
            keypad: 2,
            intent: encode_intent(KeyIntent::Confirm),
        });
        b2.dag.push(ret_pass());
        assert!(load(&b2.build()).is_none());

        // keymap mods 混入 KEYPAD 位
        let mut b3 = RawGraphBuilder::new();
        b3.feature_bits = FEATURE_KEYMAP | FEATURE_MODE_DAG;
        b3.keymap.push(KeymapEntry {
            code: 0x20,
            mods: Mods::KEYPAD,
            keypad: 1,
            intent: encode_intent(KeyIntent::Confirm),
        });
        b3.dag.push(ret_pass());
        assert!(load(&b3.build()).is_none());
    }

    #[test]
    fn load_rejects_mealy_strpool_oob_and_bad_utf8() {
        // 合法 Mealy 基准
        let mut b = RawGraphBuilder::new();
        b.feature_bits = FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;
        let (off, len) = b.push_str("。");
        b.mealy.push(MealyEntry {
            key_code: 1,
            guard_mask: MEALY_GUARD_SHIFT | MEALY_GUARD_AFTER_DIGIT,
            guard_val: 0,
            str_off: off,
            str_len: len,
            caret_delta: 0,
            state_xor: 0,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });
        b.dag.push(exec_mealy(1));
        assert!(load(&b.build()).is_some());

        // str_off + str_len 越界
        let mut b_oob = RawGraphBuilder::new();
        b_oob.feature_bits = FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;
        b_oob.push_str("。");
        b_oob.mealy.push(MealyEntry {
            key_code: 1,
            guard_mask: 0,
            guard_val: 0,
            str_off: 1,
            str_len: 3, // 1 + 3 = 4 > 3
            caret_delta: 0,
            state_xor: 0,
            state_clear: 0,
        });
        b_oob.dag.push(exec_mealy(1));
        assert!(load(&b_oob.build()).is_none());

        // 落在 UTF-8 多字节字符中间（"。" 占 3 字节，取 1..3 非字符边界）
        let mut b_mid = RawGraphBuilder::new();
        b_mid.feature_bits = FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;
        b_mid.push_str("。");
        b_mid.mealy.push(MealyEntry {
            key_code: 1,
            guard_mask: 0,
            guard_val: 0,
            str_off: 1,
            str_len: 2,
            caret_delta: 0,
            state_xor: 0,
            state_clear: 0,
        });
        b_mid.dag.push(exec_mealy(1));
        assert!(load(&b_mid.build()).is_none());

        // strpool 含非法 UTF-8 字节
        let mut b_utf8 = RawGraphBuilder::new();
        b_utf8.feature_bits = FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;
        b_utf8.strpool.extend_from_slice(&[0xFF, 0xFE]);
        b_utf8.dag.push(ret_pass());
        assert!(load(&b_utf8.build()).is_none());

        // guard_val 含 guard_mask 之外的位
        let mut b_guard = RawGraphBuilder::new();
        b_guard.feature_bits = FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;
        let (off, len) = b_guard.push_str(".");
        b_guard.mealy.push(MealyEntry {
            key_code: 1,
            guard_mask: MEALY_GUARD_SHIFT,
            guard_val: MEALY_GUARD_AFTER_DIGIT,
            str_off: off,
            str_len: len,
            caret_delta: 0,
            state_xor: 0,
            state_clear: 0,
        });
        b_guard.dag.push(exec_mealy(1));
        assert!(load(&b_guard.build()).is_none());
    }

    #[test]
    fn spec_match_returns_minus_one_without_panicking() {
        assert_eq!(spec_match(&[], 0, 0, &KeyIntent::Confirm), -1);
        assert_eq!(
            spec_match(b"arbitrary", 0x1234, 7, &KeyIntent::Char('a')),
            -1
        );
    }
}
