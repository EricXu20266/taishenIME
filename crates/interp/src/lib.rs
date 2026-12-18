#![no_std]

extern crate alloc;

mod eval;
mod ffi;
mod format;
#[cfg(kani)]
mod kani_proofs;
mod sha256;

/// 静态库运行时桥接：
/// - 启用 `standalone-nostd`（需配合 `-C panic=abort`）：零 `std` 链接，仅通过 ANSI C89
///   `malloc`/`free`/`abort` 提供 `#[global_allocator]` 与 `#[panic_handler]`（无平台分支）。
/// - 默认模式：因 `[lib]` 同时声明 `rlib` 与 `staticlib`，且 workspace 内 `compiler`/`runtime`
///   与 `engine`（`catch_unwind`）运行在 `panic = "unwind"` + `std` 下，此处仅做匿名链接桥接
///   `extern crate std as _`，`std` 标识符不在本 crate 任何模块作用域内，纯 `no_std` 契约由
///   `--features standalone-nostd` 构建在编译期严格校验。
mod staticlib_rt {
    #[cfg(not(feature = "standalone-nostd"))]
    extern crate std as _;

    #[cfg(all(not(test), feature = "standalone-nostd"))]
    mod nostd {
        use core::alloc::{GlobalAlloc, Layout};
        use core::mem::size_of;
        use core::panic::PanicInfo;
        use core::ptr;

        unsafe extern "C" {
            fn malloc(size: usize) -> *mut u8;
            fn free(ptr: *mut u8);
            fn abort() -> !;
        }

        struct CrtAlignedAlloc;

        unsafe impl GlobalAlloc for CrtAlignedAlloc {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                let ptr_size = size_of::<*mut u8>();
                let align = layout.align().max(ptr_size);
                let Some(extra) = align.checked_sub(1).and_then(|v| v.checked_add(ptr_size)) else {
                    return ptr::null_mut();
                };
                let Some(total) = layout.size().checked_add(extra) else {
                    return ptr::null_mut();
                };
                // SAFETY: ANSI C malloc 返回未初始化堆块或 null。
                let raw = unsafe { malloc(total) };
                if raw.is_null() {
                    return ptr::null_mut();
                }
                let base = raw as usize;
                let Some(shifted) = base
                    .checked_add(ptr_size)
                    .and_then(|v| v.checked_add(align - 1))
                else {
                    // SAFETY: raw 来自上方 malloc。
                    unsafe { free(raw) };
                    return ptr::null_mut();
                };
                let aligned = shifted & !(align - 1);
                let offset = aligned - base;
                // SAFETY: offset >= ptr_size 且 offset + layout.size() <= total。
                let aligned_ptr = unsafe { raw.add(offset) };
                let slot = unsafe { aligned_ptr.sub(ptr_size).cast::<*mut u8>() };
                // SAFETY: slot 位于 [raw, aligned_ptr) 内且按指针大小对齐。
                unsafe {
                    ptr::write(slot, raw);
                }
                aligned_ptr
            }

            unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
                if ptr.is_null() {
                    return;
                }
                let ptr_size = size_of::<*mut u8>();
                // SAFETY: ptr 来自本分配器的 alloc，紧邻前一个指针槽保存原始 malloc 指针。
                let slot = unsafe { ptr.sub(ptr_size).cast::<*mut u8>() };
                let raw = unsafe { ptr::read(slot) };
                unsafe {
                    free(raw);
                }
            }
        }

        #[global_allocator]
        static ALLOC: CrtAlignedAlloc = CrtAlignedAlloc;

        #[panic_handler]
        fn panic(_info: &PanicInfo) -> ! {
            // SAFETY: 纯 no_std 静态库在 abort 模式下遇不可恢复错误直接终止进程。
            unsafe { abort() }
        }
    }
}

use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods};

pub use ffi::{taishen_interp_key, taishen_interp_load, taishen_interp_spec_match};
pub use format::ClassifyGraph;

/// 校验 ISA 版本、内容哈希、各段边界/不重叠与无回跳 DAG 合法性，返回只读图句柄。
///
/// 任何畸形输入均返回 `None`，绝不 panic、不越界读。
pub fn load(bytes: &[u8]) -> Option<ClassifyGraph> {
    format::parse_and_validate(bytes)
}

/// 吞键判定 + 意图翻译（按无回跳 DAG 求值并按需查 Mealy 标点表，`key` 路径严格零堆分配）。
pub fn key(
    graph: &ClassifyGraph,
    state: &EditState,
    code: u32,
    mods: Mods,
    caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    eval::eval_key(graph, state, code, mods, caps)
}

/// 投机帧匹配入口（S4-2a · WP-Q5）。
///
/// `frames` 为标准 postcard 编码的 `Vec<protocol::SpecFrame>`，线格式 =
/// `varint(帧数)` + 逐帧字段（字段顺序严格对齐 `protocol::SpecFrame` 声明顺序）。
///
/// 本函数位于宿主按键热路径，契约是 **100% 零堆分配、永不 panic、永不越界读**：
/// - 逐帧用 `postcard::take_from_bytes` 流式步进，`&str` 字段直接借用输入切片；
/// - 任意截断 / 畸形 varint / 非法判别值 / 尾随字节一律安全返回 `-1`；
/// - 任一帧 `epoch` 与入参不一致则整批作废返回 `-1`（§3.8 第 5 条）；
/// - 整批合法时返回**首个** `base_hash == state_hash && intent` 命中的帧下标，无命中返回 `-1`。
pub fn spec_match(frames: &[u8], state_hash: u64, epoch: u32, intent: &KeyIntent) -> i32 {
    // 线格式首段是 Vec 的 varint 帧数前缀。count == 0 为空批，直接未命中。
    let (count, mut rest) = match postcard::take_from_bytes::<usize>(frames) {
        Ok(v) => v,
        Err(_) => return -1,
    };
    // 防恶意超大 count：帧数不可能超过输入字节数（每帧至少占若干字节），
    // 且后续逐帧解码会在字节耗尽时自然报错，循环不会失控。
    if count == 0 || count > frames.len() {
        return -1;
    }

    let mut matched: i32 = -1;
    for i in 0..count {
        let frame = match decode_spec_frame(rest) {
            Some((f, next)) => {
                rest = next;
                f
            }
            None => return -1,
        };
        // §3.8 第 5 条：任一帧 epoch 不一致，整批投机帧作废（即使已有命中帧）。
        if frame.epoch != epoch {
            return -1;
        }
        // 仅记录首个命中下标；整批校验（含尾随字节）通过后才真正返回。
        if matched < 0 && frame.base_hash == state_hash && frame.intent == *intent {
            matched = match i32::try_from(i) {
                Ok(v) => v,
                Err(_) => return -1,
            };
        }
    }

    // 整批扫描完毕：必须无尾随字节，否则视为畸形批，安全未命中。
    if !rest.is_empty() {
        return -1;
    }
    matched
}

/// 单帧解码所需的最小字段集（其余字段仅为推进字节流与校验合法性而消费）。
struct DecodedFrame {
    base_hash: u64,
    epoch: u32,
    intent: KeyIntent,
}

/// 零分配解码单个 `SpecFrame` 的全部字段。
///
/// 字段顺序严格对齐 `protocol::SpecFrame`：`base_hash` → `epoch` → `intent` →
/// `verdict` → `host_tx` → `next_state` → `next_hash`。`host_tx` 内部按
/// `HostTransaction` 声明顺序展开（`delete_before_caret: u16` /
/// `commit_text: Option<&str>` / `preedit: Option<(&str, u16)>` / `caret_delta: i16`），
/// 字符串借用输入切片、`EditState` 全 inline `heapless::Vec` 栈上解码，全程不触堆。
///
/// 返回 `None` 表示截断或畸形（调用方安全降级为未命中）。
fn decode_spec_frame(input: &[u8]) -> Option<(DecodedFrame, &[u8])> {
    let (base_hash, rest) = postcard::take_from_bytes::<u64>(input).ok()?;
    let (epoch, rest) = postcard::take_from_bytes::<u32>(rest).ok()?;
    let (intent, rest) = postcard::take_from_bytes::<KeyIntent>(rest).ok()?;
    let (_verdict, rest) = postcard::take_from_bytes::<KeyVerdict>(rest).ok()?;

    // host_tx: Option<HostTransaction>。postcard 以单字节判别 Some/None。
    // 用 if-else 表达式把 Some 分支负载消费完的最终 rest 传出，避免块内影子遮蔽丢失推进量。
    let (has_tx, rest) = postcard::take_from_bytes::<bool>(rest).ok()?;
    let rest = if has_tx {
        let (_delete_before_caret, rest) = postcard::take_from_bytes::<u16>(rest).ok()?;
        let (_commit_text, rest) = postcard::take_from_bytes::<Option<&str>>(rest).ok()?;
        let (_preedit, rest) = postcard::take_from_bytes::<Option<(&str, u16)>>(rest).ok()?;
        let (_caret_delta, rest) = postcard::take_from_bytes::<i16>(rest).ok()?;
        rest
    } else {
        rest
    };

    // next_state: EditState（全 inline heapless::Vec，栈上解码，零分配）。
    let (_next_state, rest) = postcard::take_from_bytes::<EditState>(rest).ok()?;
    let (_next_hash, rest) = postcard::take_from_bytes::<u64>(rest).ok()?;

    Some((
        DecodedFrame {
            base_hash,
            epoch,
            intent,
        },
        rest,
    ))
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

    /// F4c 第二刀：KeyIntent ISA 线编码往返（重点覆盖 3 个新音节变体 0x0016..=0x0018）。
    #[test]
    fn key_intent_wire_encoding_roundtrip() {
        use crate::format::decode_intent;
        use protocol::KeyIntent;
        let cases = [
            KeyIntent::BackspaceSyllable,
            KeyIntent::MoveSyllableLeft,
            KeyIntent::MoveSyllableRight,
            KeyIntent::Backspace,
            KeyIntent::DeleteCandidate,
            KeyIntent::Confirm,
            KeyIntent::SelectDigit(3),
            KeyIntent::Char('中'),
            KeyIntent::CommitChar('A'),
            KeyIntent::CommitChar('a'),
        ];
        for intent in cases {
            let raw = encode_intent(intent);
            assert_ne!(raw, 0, "intent must not encode to INTENT_NONE");
            let decoded = decode_intent(raw);
            assert_eq!(decoded, Some(intent), "round-trip failed for {intent:?}");
        }
        // 3 个新变体线值严格互逆：BackspaceSyllable=0x16 / MoveSyllableLeft=0x17 / MoveSyllableRight=0x18。
        assert_eq!(encode_intent(KeyIntent::BackspaceSyllable), 0x0016);
        assert_eq!(encode_intent(KeyIntent::MoveSyllableLeft), 0x0017);
        assert_eq!(encode_intent(KeyIntent::MoveSyllableRight), 0x0018);
        assert_eq!(encode_intent(KeyIntent::CommitChar('A')), 0x0200_0041);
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
        b.isa_version = protocol::ISA_VERSION + 1;
        b.dag.push(ret_pass());
        assert!(load(&b.build()).is_none());

        let mut b0 = RawGraphBuilder::new();
        b0.isa_version = 0;
        b0.dag.push(ret_pass());
        assert!(load(&b0.build()).is_none());
    }

    #[test]
    fn load_accepts_n_minus_1_isa_version() {
        if protocol::ISA_VERSION < 2 {
            return;
        }
        let mut b = RawGraphBuilder::new();
        b.isa_version = protocol::ISA_VERSION - 1;
        b.dag.push(ret_pass());
        let mut bytes = b.build();
        rehash(&mut bytes);
        assert!(load(&bytes).is_some());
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

        // 非法 var_id 0x0F / 0x15 / 0x22 / 0xFF（0x20 自 F1 起为 VAR_SYMBOL_PREFIX 合法，0x21 自 TD-5 起为 VAR_SPECIAL_PREFIX 合法）
        for bad_var in [0x0Fu8, 0x15, 0x22, 0xFF] {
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

    // ── WP-Q5 往返与匹配（对照 postcard::from_bytes::<Vec<SpecFrame>> 参考语义）──

    use protocol::{HostTransaction, ModeBits, Preedit, SpecFrame, SpecialMode};

    fn ref_spec_match(frames: &[u8], state_hash: u64, epoch: u32, intent: &KeyIntent) -> i32 {
        // 参考语义 = 任务契约：Vec<SpecFrame> 全量解包 + 无尾随字节 + epoch 一致 + 首个命中。
        // 注意：本 postcard 版本的 from_bytes 不拒绝尾随字节，故用 take_from_bytes 显式校验 rest。
        let (decoded, rest): (alloc::vec::Vec<SpecFrame>, &[u8]) =
            match postcard::take_from_bytes(frames) {
                Ok(v) => v,
                Err(_) => return -1,
            };
        if !rest.is_empty() {
            return -1;
        }
        if decoded.is_empty() {
            return -1;
        }
        for f in &decoded {
            if f.epoch != epoch {
                return -1;
            }
        }
        for (i, f) in decoded.iter().enumerate() {
            if f.base_hash == state_hash && f.intent == *intent {
                return i as i32;
            }
        }
        -1
    }

    fn mk_frame(
        base_hash: u64,
        epoch: u32,
        intent: KeyIntent,
        host_tx: Option<HostTransaction>,
    ) -> SpecFrame {
        SpecFrame {
            base_hash,
            epoch,
            intent,
            verdict: KeyVerdict::EatAndStep,
            host_tx,
            next_state: EditState::default(),
            next_hash: base_hash.wrapping_mul(31).wrapping_add(7),
        }
    }

    #[test]
    fn spec_match_roundtrip_hits_first_middle_last_and_rejects_mismatch() {
        let epoch = 5u32;
        let frames = alloc::vec![
            mk_frame(0xAAAA, epoch, KeyIntent::Confirm, None),
            mk_frame(
                0xBBBB,
                epoch,
                KeyIntent::Char('a'),
                Some(HostTransaction {
                    delete_before_caret: 2,
                    commit_text: Some(alloc::string::String::from("你好")),
                    preedit: Some(Preedit {
                        text: alloc::string::String::from("ni'hao"),
                        caret_grapheme: 3,
                    }),
                    caret_delta: -1,
                }),
            ),
            mk_frame(
                0xCCCC,
                epoch,
                KeyIntent::SelectDigit(3),
                Some(HostTransaction {
                    delete_before_caret: 0,
                    commit_text: None,
                    preedit: None,
                    caret_delta: 0,
                }),
            ),
        ];
        let bytes = postcard::to_allocvec(&frames).expect("encode frames");

        // 首帧 / 中间帧 / 末帧精准命中
        assert_eq!(spec_match(&bytes, 0xAAAA, epoch, &KeyIntent::Confirm), 0);
        assert_eq!(spec_match(&bytes, 0xBBBB, epoch, &KeyIntent::Char('a')), 1);
        assert_eq!(
            spec_match(&bytes, 0xCCCC, epoch, &KeyIntent::SelectDigit(3)),
            2
        );
        // 与参考语义逐一对齐
        for (h, it) in [
            (0xAAAAu64, KeyIntent::Confirm),
            (0xBBBB, KeyIntent::Char('a')),
            (0xCCCC, KeyIntent::SelectDigit(3)),
            (0xDDDD, KeyIntent::Confirm),
        ] {
            assert_eq!(
                spec_match(&bytes, h, epoch, &it),
                ref_spec_match(&bytes, h, epoch, &it),
                "hash {h:#x}"
            );
        }

        // base_hash 不匹配 / intent 不匹配 → -1
        assert_eq!(spec_match(&bytes, 0xDEAD, epoch, &KeyIntent::Confirm), -1);
        assert_eq!(spec_match(&bytes, 0xBBBB, epoch, &KeyIntent::Confirm), -1);

        // epoch 冲突整批作废：即使第 0 帧完全命中，第 1 帧 epoch 不一致仍返回 -1
        let mixed_epoch = alloc::vec![
            mk_frame(0xAAAA, epoch, KeyIntent::Confirm, None),
            mk_frame(0xBBBB, epoch + 1, KeyIntent::Char('a'), None),
        ];
        let mixed_bytes = postcard::to_allocvec(&mixed_epoch).expect("encode mixed");
        assert_eq!(
            spec_match(&mixed_bytes, 0xAAAA, epoch, &KeyIntent::Confirm),
            -1
        );
        assert_eq!(
            spec_match(&mixed_bytes, 0xAAAA, epoch, &KeyIntent::Confirm),
            ref_spec_match(&mixed_bytes, 0xAAAA, epoch, &KeyIntent::Confirm)
        );
    }

    #[test]
    fn spec_match_rejects_truncated_trailing_and_malformed_without_panic() {
        let epoch = 1u32;
        let frames = alloc::vec![mk_frame(
            0x1234,
            epoch,
            KeyIntent::Char('x'),
            Some(HostTransaction {
                delete_before_caret: 1,
                commit_text: Some(alloc::string::String::from("中")),
                preedit: None,
                caret_delta: 0,
            }),
        )];
        let bytes = postcard::to_allocvec(&frames).expect("encode");

        // 截断（含逐字节前缀）一律安全 -1，且与参考语义一致
        for cut in 0..bytes.len() {
            let tr = &bytes[..cut];
            assert_eq!(
                spec_match(tr, 0x1234, epoch, &KeyIntent::Char('x')),
                ref_spec_match(tr, 0x1234, epoch, &KeyIntent::Char('x')),
                "cut {cut}"
            );
        }
        // 多出 1 字节尾垃圾 → -1
        let mut trailing = bytes.clone();
        trailing.push(0xFF);
        assert_eq!(
            spec_match(&trailing, 0x1234, epoch, &KeyIntent::Char('x')),
            -1
        );
        assert_eq!(
            spec_match(&trailing, 0x1234, epoch, &KeyIntent::Char('x')),
            ref_spec_match(&trailing, 0x1234, epoch, &KeyIntent::Char('x'))
        );
        // 单字节位翻转：永不 panic，且与参考语义一致
        for i in 0..bytes.len() {
            for bit in [0x01u8, 0x80] {
                let mut flipped = bytes.clone();
                flipped[i] ^= bit;
                assert_eq!(
                    spec_match(&flipped, 0x1234, epoch, &KeyIntent::Char('x')),
                    ref_spec_match(&flipped, 0x1234, epoch, &KeyIntent::Char('x')),
                    "flip byte {i} bit {bit:#x}"
                );
            }
        }
    }

    #[test]
    fn spec_match_rejects_illegal_discriminant_and_overlong_varint() {
        let epoch = 3u32;
        let frames = alloc::vec![mk_frame(0x7777, epoch, KeyIntent::Confirm, None)];
        let good = postcard::to_allocvec(&frames).expect("encode");

        // 非法 KeyIntent 判别值（varint 100 越界，KeyIntent 仅 0..=23）：FFI 解码 intent 失败 → -1
        let bad_intent = [0x64u8];
        let r = unsafe {
            taishen_interp_spec_match(
                good.as_ptr(),
                good.len(),
                0x7777,
                epoch,
                bad_intent.as_ptr(),
                bad_intent.len(),
            )
        };
        assert_eq!(r, -1);

        // 超长 varint count：把首字节 count=1 替换为 overlong 编码 0x81 0x00。
        // 无论 postcard 接受（count=1 继续）还是拒绝（-1），都必须与参考语义一致且不 panic。
        let mut overlong = alloc::vec::Vec::new();
        overlong.push(0x81);
        overlong.push(0x00);
        overlong.extend_from_slice(&good[1..]);
        assert_eq!(
            spec_match(&overlong, 0x7777, epoch, &KeyIntent::Confirm),
            ref_spec_match(&overlong, 0x7777, epoch, &KeyIntent::Confirm)
        );

        // 截断的多字节 varint（不完整编码）：安全 -1 且与参考一致
        let mut short_varint = good.clone();
        short_varint.truncate(1);
        assert_eq!(
            spec_match(&short_varint, 0x7777, epoch, &KeyIntent::Confirm),
            ref_spec_match(&short_varint, 0x7777, epoch, &KeyIntent::Confirm)
        );
    }

    #[test]
    fn ffi_spec_match_end_to_end_hit_miss_null_and_malformed() {
        let epoch = 9u32;
        let frames = alloc::vec![
            mk_frame(0x1111, epoch, KeyIntent::Confirm, None),
            mk_frame(
                0x2222,
                epoch,
                KeyIntent::Char('z'),
                Some(HostTransaction {
                    delete_before_caret: 0,
                    commit_text: Some(alloc::string::String::from("ok")),
                    preedit: None,
                    caret_delta: 0,
                }),
            ),
        ];
        let frames_bytes = postcard::to_allocvec(&frames).expect("encode frames");
        let intent_confirm = postcard::to_allocvec(&KeyIntent::Confirm).expect("encode intent");
        let intent_char_z = postcard::to_allocvec(&KeyIntent::Char('z')).expect("encode intent");

        // 命中：返回下标 1
        let hit = unsafe {
            taishen_interp_spec_match(
                frames_bytes.as_ptr(),
                frames_bytes.len(),
                0x2222,
                epoch,
                intent_char_z.as_ptr(),
                intent_char_z.len(),
            )
        };
        assert_eq!(hit, 1);

        // 未命中：base_hash 不匹配 → -1
        let miss = unsafe {
            taishen_interp_spec_match(
                frames_bytes.as_ptr(),
                frames_bytes.len(),
                0x9999,
                epoch,
                intent_confirm.as_ptr(),
                intent_confirm.len(),
            )
        };
        assert_eq!(miss, -1);

        // 空指针（frames / intent）与零长度 → -1
        assert_eq!(
            unsafe {
                taishen_interp_spec_match(
                    core::ptr::null(),
                    frames_bytes.len(),
                    0x2222,
                    epoch,
                    intent_confirm.as_ptr(),
                    intent_confirm.len(),
                )
            },
            -1
        );
        assert_eq!(
            unsafe {
                taishen_interp_spec_match(
                    frames_bytes.as_ptr(),
                    frames_bytes.len(),
                    0x2222,
                    epoch,
                    core::ptr::null(),
                    intent_confirm.len(),
                )
            },
            -1
        );
        assert_eq!(
            unsafe {
                taishen_interp_spec_match(
                    frames_bytes.as_ptr(),
                    0,
                    0x2222,
                    epoch,
                    intent_confirm.as_ptr(),
                    intent_confirm.len(),
                )
            },
            -1
        );

        // 畸形 intent（不完整 varint）→ -1，不 panic
        let bad_intent = [0x80u8];
        assert_eq!(
            unsafe {
                taishen_interp_spec_match(
                    frames_bytes.as_ptr(),
                    frames_bytes.len(),
                    0x2222,
                    epoch,
                    bad_intent.as_ptr(),
                    bad_intent.len(),
                )
            },
            -1
        );
    }

    // ── WP-Q5 属性/边界测试：确定性 PRNG 随机多帧批，对照参考语义 100% 一致 ──

    /// xorshift64* 确定性 PRNG（固定种子，可复现）。
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            if n == 0 {
                0
            } else {
                (self.next_u64() % n as u64) as usize
            }
        }
        fn u64_range(&mut self, lo: u64, hi: u64) -> u64 {
            if hi <= lo {
                lo
            } else {
                lo + self.next_u64() % (hi - lo + 1)
            }
        }
    }

    fn random_char(rng: &mut Rng) -> char {
        // 全部落在非代理区，保证 char::from_u32 必成功
        match rng.below(3) {
            0 => char::from_u32(rng.u64_range(0x20, 0x7E) as u32).unwrap_or('x'),
            1 => char::from_u32(rng.u64_range(0x4E00, 0x4E20) as u32).unwrap_or('中'),
            _ => char::from_u32(rng.u64_range(0xFF01, 0xFF10) as u32).unwrap_or('！'),
        }
    }

    fn random_intent(rng: &mut Rng) -> KeyIntent {
        match rng.below(6) {
            0 => KeyIntent::Char(random_char(rng)),
            1 => KeyIntent::SelectDigit(rng.below(10) as u8),
            2 => KeyIntent::PunctPair {
                open: random_char(rng),
                close: random_char(rng),
                caret_delta: (rng.below(3) as i8) - 1,
            },
            3 => KeyIntent::Confirm,
            4 => KeyIntent::Char('a'),
            _ => KeyIntent::Backspace,
        }
    }

    fn random_string(rng: &mut Rng, max_len: usize) -> alloc::string::String {
        let mut s = alloc::string::String::new();
        for _ in 0..rng.below(max_len + 1) {
            s.push(random_char(rng));
        }
        s
    }

    fn random_host_tx(rng: &mut Rng) -> Option<HostTransaction> {
        if rng.below(4) == 0 {
            return None;
        }
        let commit_text = if rng.below(2) == 0 {
            None
        } else {
            Some(random_string(rng, 5))
        };
        let preedit = if rng.below(2) == 0 {
            None
        } else {
            Some(Preedit {
                text: random_string(rng, 4),
                caret_grapheme: rng.below(6) as u16,
            })
        };
        Some(HostTransaction {
            delete_before_caret: rng.below(1 << 16) as u16,
            commit_text,
            preedit,
            caret_delta: (rng.below(256) as i16) - 128,
        })
    }

    fn random_edit_state(rng: &mut Rng) -> EditState {
        let mut st = EditState::default();
        let n = rng.below(9);
        for _ in 0..n {
            let _ = st.buffer.push(random_char(rng));
        }
        st.cursor = rng.below(n + 1) as u8;
        st.page_len = rng.below(11) as u8;
        st.mode = ModeBits(rng.below(64) as u16);
        st.special = match rng.below(4) {
            0 => SpecialMode::None,
            1 => SpecialMode::Calculator,
            2 => SpecialMode::NumberUpper,
            _ => SpecialMode::Unicode,
        };
        st
    }

    /// 随机帧：约 1/3 概率 epoch 偏离基准（制造「乱序 epoch」冲突批）。
    fn random_frame(rng: &mut Rng, base_epoch: u32) -> SpecFrame {
        let epoch = if rng.below(3) == 0 {
            base_epoch.wrapping_add(1 + rng.below(3) as u32)
        } else {
            base_epoch
        };
        SpecFrame {
            base_hash: rng.next_u64(),
            epoch,
            intent: random_intent(rng),
            verdict: match rng.below(3) {
                0 => KeyVerdict::Pass,
                1 => KeyVerdict::Eat,
                _ => KeyVerdict::EatAndStep,
            },
            host_tx: random_host_tx(rng),
            next_state: random_edit_state(rng),
            next_hash: rng.next_u64(),
        }
    }

    #[test]
    fn spec_match_property_matches_reference_on_random_batches() {
        let mut rng = Rng(0x1234_5678_9ABD_CDEF);
        let mut comparisons = 0usize;

        for round in 0..250 {
            // 1..=5 帧随机批（含乱序 epoch）
            let n_frames = 1 + rng.below(5);
            let base_epoch = rng.below(1000) as u32;
            let frames: alloc::vec::Vec<SpecFrame> = (0..n_frames)
                .map(|_| random_frame(&mut rng, base_epoch))
                .collect();
            let bytes = postcard::to_allocvec(&frames).expect("encode random frames");

            // 随机查询参数（query_epoch 也可能与批内 epoch 冲突）
            let state_hash = rng.next_u64();
            let query_epoch = if rng.below(4) == 0 {
                base_epoch.wrapping_add(1)
            } else {
                base_epoch
            };
            let query_intent = random_intent(&mut rng);

            // 1) 原始批
            assert_eq!(
                spec_match(&bytes, state_hash, query_epoch, &query_intent),
                ref_spec_match(&bytes, state_hash, query_epoch, &query_intent),
                "round {round}: original"
            );
            comparisons += 1;

            // 2) 随机截断
            if bytes.len() > 1 {
                let cut = rng.below(bytes.len());
                let tr = &bytes[..cut];
                assert_eq!(
                    spec_match(tr, state_hash, query_epoch, &query_intent),
                    ref_spec_match(tr, state_hash, query_epoch, &query_intent),
                    "round {round}: truncate {cut}"
                );
                comparisons += 1;
            }

            // 3) 单字节位翻转
            let flip_i = rng.below(bytes.len());
            let flip_bit = 1u8 << rng.below(8);
            let mut flipped = bytes.clone();
            flipped[flip_i] ^= flip_bit;
            assert_eq!(
                spec_match(&flipped, state_hash, query_epoch, &query_intent),
                ref_spec_match(&flipped, state_hash, query_epoch, &query_intent),
                "round {round}: flip byte {flip_i} bit {flip_bit:#x}"
            );
            comparisons += 1;

            // 4) 尾随字节
            let mut trailing = bytes.clone();
            trailing.push(rng.next_u64() as u8);
            assert_eq!(
                spec_match(&trailing, state_hash, query_epoch, &query_intent),
                ref_spec_match(&trailing, state_hash, query_epoch, &query_intent),
                "round {round}: trailing byte"
            );
            comparisons += 1;
        }

        assert!(
            comparisons >= 200,
            "属性测试至少 200 组对照，实际 {comparisons}"
        );
    }

    #[test]
    fn eval_minimal_graph_and_terminal_intents() {
        let g_pass = load(&minimal_valid_bytes()).unwrap();
        assert_eq!(
            key(
                &g_pass,
                &EditState::default(),
                0x41,
                Mods::NONE,
                CapsMode::Lower
            ),
            (KeyVerdict::Pass, None)
        );

        let mut b_eat = RawGraphBuilder::new();
        b_eat.dag.push(ret_eat(encode_intent(KeyIntent::VimEscape)));
        let g_eat = load(&b_eat.build()).unwrap();
        assert_eq!(
            key(
                &g_eat,
                &EditState::default(),
                0x1B,
                Mods::NONE,
                CapsMode::Lower
            ),
            (KeyVerdict::Eat, Some(KeyIntent::VimEscape))
        );

        let mut b_step = RawGraphBuilder::new();
        b_step
            .dag
            .push(ret_eat_step(encode_intent(KeyIntent::SelectDigit(3))));
        let g_step = load(&b_step.build()).unwrap();
        assert_eq!(
            key(
                &g_step,
                &EditState::default(),
                b'3' as u32,
                Mods::NONE,
                CapsMode::Lower
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(3)))
        );
    }

    #[test]
    fn eval_all_opcodes_and_state_vars() {
        use crate::format::{
            OP_BIT_ALL, OP_BIT_NONE, OP_GT, OP_IN_RANGE, OP_NE, VAR_BUFFER_EMPTY, VAR_CAPS,
            VAR_CURSOR_AT_END, VAR_IN_COMPOSE, VAR_KEYPAD, VAR_MAPPED_INTENT, VAR_MODE_ASCII_PUNCT,
            VAR_MODE_FULL_WIDTH, VAR_MODE_SECURE, VAR_MODE_TRADITIONAL, VAR_MODE_VIM_APP, VAR_MODS,
            VAR_PAGE_LEN, VAR_PUNCT_AFTER_DIGIT, VAR_PUNCT_DOUBLE_QUOTE_OPEN,
            VAR_PUNCT_SINGLE_QUOTE_OPEN, VAR_SEMICOLON_ACTIVE, VAR_SPECIAL,
        };
        use protocol::{ModeBits, PunctState, SpecialMode};

        // 逐个验证 20 个状态变量 + 全部 6 个分支指令（EQ / NE / GT / BIT_ALL / BIT_NONE / IN_RANGE）
        let mut st = EditState {
            cursor: 2,
            mode: ModeBits(
                ModeBits::ASCII
                    | ModeBits::ASCII_PUNCT
                    | ModeBits::FULL_WIDTH
                    | ModeBits::TRADITIONAL
                    | ModeBits::VIM_APP
                    | ModeBits::SECURE,
            ),
            special: SpecialMode::Unicode,
            semicolon_active: true,
            in_compose: true,
            page_len: 5,
            punct: PunctState {
                double_quote_open: true,
                single_quote_open: true,
                after_digit: true,
            },
            ..EditState::default()
        };
        st.buffer.push('n').unwrap();
        st.buffer.push('i').unwrap();

        let checks: &[(u8, u8, u32)] = &[
            (OP_EQ, VAR_MODE_ASCII, 1),
            (OP_EQ, VAR_MODE_ASCII_PUNCT, 1),
            (OP_EQ, VAR_MODE_FULL_WIDTH, 1),
            (OP_EQ, VAR_MODE_TRADITIONAL, 1),
            (OP_EQ, VAR_MODE_VIM_APP, 1),
            (OP_EQ, VAR_MODE_SECURE, 1),
            (OP_EQ, VAR_SPECIAL, 3), // Unicode == 3
            (OP_EQ, VAR_SEMICOLON_ACTIVE, 1),
            (OP_EQ, VAR_IN_COMPOSE, 1),
            (OP_EQ, VAR_BUFFER_EMPTY, 0),
            (OP_EQ, VAR_CURSOR_AT_END, 1), // cursor(2) == buffer.len()(2)
            (OP_GT, VAR_PAGE_LEN, 4),      // 5 > 4
            (OP_NE, VAR_PAGE_LEN, 0),      // 5 != 0
            (OP_EQ, VAR_PUNCT_DOUBLE_QUOTE_OPEN, 1),
            (OP_EQ, VAR_PUNCT_SINGLE_QUOTE_OPEN, 1),
            (OP_EQ, VAR_PUNCT_AFTER_DIGIT, 1),
            (OP_IN_RANGE, VAR_CODE, (0x5A << 16) | 0x41), // 'A'..='Z'
            (OP_BIT_ALL, VAR_MODS, u32::from(Mods::CTRL | Mods::SHIFT)),
            (OP_BIT_NONE, VAR_MODS, u32::from(Mods::ALT | Mods::SUPER)),
            (OP_EQ, VAR_KEYPAD, 1),
            (OP_EQ, VAR_CAPS, 2), // CapsLock == 2
            (
                OP_EQ,
                VAR_MAPPED_INTENT,
                encode_intent(KeyIntent::ToggleTraditional),
            ),
        ];

        let mut b = RawGraphBuilder::new();
        b.feature_bits = FEATURE_KEYMAP | FEATURE_MODE_DAG;
        b.keymap.push(KeymapEntry {
            code: 0x46, // 'F'
            mods: Mods::CTRL | Mods::SHIFT,
            keypad: 1,
            intent: encode_intent(KeyIntent::ToggleTraditional),
        });
        let n = checks.len();
        let pass_idx = n as u16;
        let ok_idx = (n + 1) as u16;
        for (i, &(op, var_id, imm)) in checks.iter().enumerate() {
            let true_next = if i + 1 < n { (i + 1) as u16 } else { ok_idx };
            b.dag.push(branch(op, var_id, imm, true_next, pass_idx));
        }
        b.dag.push(ret_pass());
        b.dag.push(ret_eat_step(0)); // imm=0 => 沿用 keymap 映射意图

        let g = load(&b.build()).unwrap();
        let mods = Mods(Mods::CTRL | Mods::SHIFT | Mods::KEYPAD);
        assert_eq!(
            key(&g, &st, 0x46, mods, CapsMode::CapsLock),
            (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleTraditional))
        );

        // 任一条件不满足（如 CapsMode 改为 Lower）则落入 Pass
        assert_eq!(
            key(&g, &st, 0x46, mods, CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );
        // cursor 不在末尾则落入 Pass
        st.cursor = 1;
        assert_eq!(
            key(&g, &st, 0x46, mods, CapsMode::CapsLock),
            (KeyVerdict::Pass, None)
        );
    }

    #[test]
    fn eval_keymap_keypad_triple_and_classify_rules() {
        use crate::format::{
            OP_BIT_NONE, OP_GT, OP_IN_RANGE, VAR_KEYPAD, VAR_MAPPED_INTENT, VAR_MODE_SECURE,
            VAR_MODS, VAR_PAGE_LEN,
        };
        use protocol::ModeBits;

        // 模拟 classify.toml + keymaps/win.toml 核心规则链：
        // 0: mode.secure == 1 ? -> Pass(8) : 1
        // 1: mapped_intent == ToggleAscii ? -> EatAndStep(0)(9) : 2
        // 2: mapped_intent == Confirm ? -> (3: page_len > 0 ? EatAndStep(0)(9) : Pass(8)) : 4
        // 4: mapped_intent == PageNext ? -> (5: page_len > 0 ? EatAndStep(0)(9) : Pass(8)) : 6
        // 6: code in 'A'..='Z' ? -> (7: !mode.ascii && !(ctrl|alt) ... 简化测 !ctrl&!alt) : Pass(8)
        let mut b = RawGraphBuilder::new();
        b.feature_bits = FEATURE_KEYMAP | FEATURE_MODE_DAG;
        // 严格按 (code, keypad, mods) 升序排列
        b.keymap.push(KeymapEntry {
            code: 0x20, // VK_SPACE
            mods: 0,
            keypad: 0,
            intent: encode_intent(KeyIntent::Confirm),
        });
        b.keymap.push(KeymapEntry {
            code: 0x20, // VK_SPACE + Ctrl
            mods: Mods::CTRL,
            keypad: 0,
            intent: encode_intent(KeyIntent::ToggleAscii),
        });
        b.keymap.push(KeymapEntry {
            code: 0x6B, // VK_ADD (keypad=1) -> PageNext（小键盘独立三元组）
            mods: 0,
            keypad: 1,
            intent: encode_intent(KeyIntent::PageNext),
        });
        b.keymap.push(KeymapEntry {
            code: 0xBB, // VK_OEM_PLUS (keypad=0) -> PageNext
            mods: 0,
            keypad: 0,
            intent: encode_intent(KeyIntent::PageNext),
        });

        b.dag.push(branch(OP_EQ, VAR_MODE_SECURE, 1, 9, 1)); // 0
        b.dag.push(branch(
            OP_EQ,
            VAR_MAPPED_INTENT,
            encode_intent(KeyIntent::ToggleAscii),
            10,
            2,
        )); // 1
        b.dag.push(branch(
            OP_EQ,
            VAR_MAPPED_INTENT,
            encode_intent(KeyIntent::Confirm),
            3,
            4,
        )); // 2
        b.dag.push(branch(OP_GT, VAR_PAGE_LEN, 0, 10, 9)); // 3
        b.dag.push(branch(
            OP_EQ,
            VAR_MAPPED_INTENT,
            encode_intent(KeyIntent::PageNext),
            5,
            6,
        )); // 4
        b.dag.push(branch(OP_GT, VAR_PAGE_LEN, 0, 10, 9)); // 5
        b.dag
            .push(branch(OP_IN_RANGE, VAR_CODE, (0x5A << 16) | 0x41, 7, 9)); // 6
        b.dag.push(branch(OP_EQ, VAR_MODE_ASCII, 1, 9, 8)); // 7
        b.dag.push(branch(
            OP_BIT_NONE,
            VAR_MODS,
            u32::from(Mods::CTRL | Mods::ALT),
            11,
            9,
        )); // 8
        b.dag.push(ret_pass()); // 9
        b.dag.push(ret_eat_step(0)); // 10: 继承 mapped_intent
        b.dag
            .push(ret_eat_step(encode_intent(KeyIntent::Char('a')))); // 11: 显式覆盖 intent

        let g = load(&b.build()).unwrap();
        let mut st = EditState::default();

        // N11 安全密码框：任何键直通
        st.mode.set(ModeBits::SECURE, true);
        assert_eq!(
            key(&g, &st, 0x20, Mods(Mods::CTRL), CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );
        st.mode.set(ModeBits::SECURE, false);

        // Ctrl+Space 始终触发 ToggleAscii
        assert_eq!(
            key(&g, &st, 0x20, Mods(Mods::CTRL), CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleAscii))
        );

        // 无候选时 Space 放行；有候选（page_len=3）时 Space 吞键确认
        assert_eq!(
            key(&g, &st, 0x20, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );
        st.page_len = 3;
        assert_eq!(
            key(&g, &st, 0x20, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Confirm))
        );

        // 小键盘 VK_ADD 必须带 Mods::KEYPAD 才能命中 PageNext，不带则未映射放行
        assert_eq!(
            key(&g, &st, 0x6B, Mods(Mods::KEYPAD), CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext))
        );
        assert_eq!(
            key(&g, &st, 0x6B, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );

        // 中文模式字母吞键；带 Ctrl 放行；英文模式字母放行
        assert_eq!(
            key(&g, &st, b'A' as u32, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('a')))
        );
        assert_eq!(
            key(&g, &st, b'A' as u32, Mods(Mods::CTRL), CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );
        st.mode.set(ModeBits::ASCII, true);
        assert_eq!(
            key(&g, &st, b'A' as u32, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );

        // 确认 VAR_KEYPAD 单独判定也能工作
        let mut b_kp = RawGraphBuilder::new();
        b_kp.dag.push(branch(OP_EQ, VAR_KEYPAD, 1, 1, 2));
        b_kp.dag
            .push(ret_eat_step(encode_intent(KeyIntent::PageNext)));
        b_kp.dag.push(ret_pass());
        let g_kp = load(&b_kp.build()).unwrap();
        assert_eq!(
            key(
                &g_kp,
                &EditState::default(),
                0x6B,
                Mods(Mods::KEYPAD),
                CapsMode::Lower
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext))
        );
        assert_eq!(
            key(
                &g_kp,
                &EditState::default(),
                0x6B,
                Mods::NONE,
                CapsMode::Lower
            ),
            (KeyVerdict::Pass, None)
        );
    }

    #[test]
    fn eval_mealy_punctuation_fsm_rules() {
        use crate::eval::lookup_mealy;
        use crate::format::{MEALY_GUARD_DOUBLE_QUOTE_OPEN, VAR_MODE_ASCII_PUNCT};
        use protocol::ModeBits;

        const KEY_PERIOD: u16 = 1;
        const KEY_QUOTE: u16 = 2;
        const KEY_DIGIT9: u16 = 3;
        const KEY_MINUS: u16 = 4;

        let mut b = RawGraphBuilder::new();
        b.feature_bits = FEATURE_MODE_DAG | FEATURE_PUNCT_MEALY;

        let (off_dot, len_dot) = b.push_str(".");
        let (off_cn_dot, len_cn_dot) = b.push_str("。");
        let (off_dq_open, len_dq_open) = b.push_str("“");
        let (off_dq_close, len_dq_close) = b.push_str("”");
        let (off_paren_pair, len_paren_pair) = b.push_str("（）");
        let (off_dash, len_dash) = b.push_str("——");

        // Period 无 Shift：after_digit=1 -> '.'，after_digit=0 -> '。'
        b.mealy.push(MealyEntry {
            key_code: KEY_PERIOD,
            guard_mask: MEALY_GUARD_SHIFT | MEALY_GUARD_AFTER_DIGIT,
            guard_val: MEALY_GUARD_AFTER_DIGIT,
            str_off: off_dot,
            str_len: len_dot,
            caret_delta: 0,
            state_xor: 0,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });
        b.mealy.push(MealyEntry {
            key_code: KEY_PERIOD,
            guard_mask: MEALY_GUARD_SHIFT | MEALY_GUARD_AFTER_DIGIT,
            guard_val: 0,
            str_off: off_cn_dot,
            str_len: len_cn_dot,
            caret_delta: 0,
            state_xor: 0,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });

        // Quote + Shift（pair_punct=false）：双引号开闭奇偶翻转
        b.mealy.push(MealyEntry {
            key_code: KEY_QUOTE,
            guard_mask: MEALY_GUARD_SHIFT | MEALY_GUARD_DOUBLE_QUOTE_OPEN,
            guard_val: MEALY_GUARD_SHIFT,
            str_off: off_dq_open,
            str_len: len_dq_open,
            caret_delta: 0,
            state_xor: MEALY_GUARD_DOUBLE_QUOTE_OPEN,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });
        b.mealy.push(MealyEntry {
            key_code: KEY_QUOTE,
            guard_mask: MEALY_GUARD_SHIFT | MEALY_GUARD_DOUBLE_QUOTE_OPEN,
            guard_val: MEALY_GUARD_SHIFT | MEALY_GUARD_DOUBLE_QUOTE_OPEN,
            str_off: off_dq_close,
            str_len: len_dq_close,
            caret_delta: 0,
            state_xor: MEALY_GUARD_DOUBLE_QUOTE_OPEN,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });

        // Digit9 + Shift（pair_punct=true）：全角配对括号 "（）"，caret_delta = -1
        b.mealy.push(MealyEntry {
            key_code: KEY_DIGIT9,
            guard_mask: MEALY_GUARD_SHIFT,
            guard_val: MEALY_GUARD_SHIFT,
            str_off: off_paren_pair,
            str_len: len_paren_pair,
            caret_delta: -1,
            state_xor: 0,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });

        // Minus + Shift：双字符全角破折号 "——"，caret_delta = 0
        b.mealy.push(MealyEntry {
            key_code: KEY_MINUS,
            guard_mask: MEALY_GUARD_SHIFT,
            guard_val: MEALY_GUARD_SHIFT,
            str_off: off_dash,
            str_len: len_dash,
            caret_delta: 0,
            state_xor: 0,
            state_clear: MEALY_GUARD_AFTER_DIGIT,
        });

        // DAG:
        // 0: mode.ascii == 1 ? Pass(6) : 1
        // 1: mode.ascii_punct == 1 ? Pass(6) : 2
        // 2: code == 0xBE (Period) ? EXEC_MEALY(1)(7) : 3
        // 3: code == 0xDE (Quote)  ? EXEC_MEALY(2)(8) : 4
        // 4: code == '9'           ? EXEC_MEALY(3)(9) : 5
        // 5: code == 0xBD (Minus)  ? EXEC_MEALY(4)(10) : Pass(6)
        b.dag.push(branch(OP_EQ, VAR_MODE_ASCII, 1, 6, 1)); // 0
        b.dag.push(branch(OP_EQ, VAR_MODE_ASCII_PUNCT, 1, 6, 2)); // 1
        b.dag.push(branch(OP_EQ, VAR_CODE, 0xBE, 7, 3)); // 2
        b.dag.push(branch(OP_EQ, VAR_CODE, 0xDE, 8, 4)); // 3
        b.dag.push(branch(OP_EQ, VAR_CODE, b'9' as u32, 9, 5)); // 4
        b.dag.push(branch(OP_EQ, VAR_CODE, 0xBD, 10, 6)); // 5
        b.dag.push(ret_pass()); // 6
        b.dag.push(exec_mealy(KEY_PERIOD)); // 7
        b.dag.push(exec_mealy(KEY_QUOTE)); // 8
        b.dag.push(exec_mealy(KEY_DIGIT9)); // 9
        b.dag.push(exec_mealy(KEY_MINUS)); // 10

        let g = load(&b.build()).unwrap();
        let mut st = EditState::default();

        // 1. 数字后小数点保半角 vs 常规句号
        st.punct.after_digit = true;
        assert_eq!(
            key(&g, &st, 0xBE, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')))
        );
        st.punct.after_digit = false;
        assert_eq!(
            key(&g, &st, 0xBE, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。')))
        );

        // 2. 引号奇偶翻转
        st.punct.double_quote_open = false;
        assert_eq!(
            key(&g, &st, 0xDE, Mods(Mods::SHIFT), CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('“')))
        );
        let m_open = lookup_mealy(&g, &st, Mods(Mods::SHIFT), KEY_QUOTE).unwrap();
        assert_eq!(m_open.text, "“");
        assert_eq!(m_open.state_xor, MEALY_GUARD_DOUBLE_QUOTE_OPEN);

        st.punct.double_quote_open = true;
        assert_eq!(
            key(&g, &st, 0xDE, Mods(Mods::SHIFT), CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('”')))
        );

        // 3. 配对括号 "（）"（caret_delta=-1）与多字符 "——"（caret_delta=0）：
        // lookup_mealy 零拷贝返回完整切片与 caret_delta；
        // key() 返回 EatAndStep 且携带完整 KeyIntent::PunctPair（零堆分配、不静默截断）。
        let m_pair = lookup_mealy(&g, &st, Mods(Mods::SHIFT), KEY_DIGIT9).unwrap();
        assert_eq!(m_pair.text, "（）");
        assert_eq!(m_pair.caret_delta, -1);
        assert_eq!(
            key(&g, &st, b'9' as u32, Mods(Mods::SHIFT), CapsMode::Lower),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '（',
                    close: '）',
                    caret_delta: -1,
                })
            )
        );
        // 无 Shift 按 '9' 不命中 Mealy 守卫，安全降级为 Pass
        assert_eq!(
            key(&g, &st, b'9' as u32, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );

        let m_dash = lookup_mealy(&g, &st, Mods(Mods::SHIFT), KEY_MINUS).unwrap();
        assert_eq!(m_dash.text, "——");
        assert_eq!(m_dash.caret_delta, 0);
        assert_eq!(
            key(&g, &st, 0xBD, Mods(Mods::SHIFT), CapsMode::Lower),
            (
                KeyVerdict::EatAndStep,
                Some(KeyIntent::PunctPair {
                    open: '—',
                    close: '—',
                    caret_delta: 0,
                })
            )
        );

        // 4. 英文标点态直接 Pass
        st.mode.set(ModeBits::ASCII_PUNCT, true);
        assert_eq!(
            key(&g, &st, 0xBE, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::Pass, None)
        );
    }

    #[test]
    fn eval_max_4096_node_dag_chain_without_oob() {
        let mut b = RawGraphBuilder::new();
        for i in 0..(MAX_DAG_NODES - 1) {
            let next = (i + 1) as u16;
            b.dag.push(branch(OP_EQ, VAR_CODE, i as u32, next, next));
        }
        b.dag.push(ret_eat_step(encode_intent(KeyIntent::Confirm)));
        assert_eq!(b.dag.len(), MAX_DAG_NODES);

        let g = load(&b.build()).expect("4096-node DAG must load");
        assert_eq!(
            key(&g, &EditState::default(), 0x20, Mods::NONE, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Confirm))
        );
    }
}
