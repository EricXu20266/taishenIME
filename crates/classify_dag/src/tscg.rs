//! ISA v1 TSCG（`classify.bin`）二进制编码器与自底向上哈希共享 DAG 构造器。
//!
//! 线格式严格与 `docs/modules/interp/ISA-v1.md` 及 `crates/interp/src/format.rs` 逐字节一致。

use protocol::KeyIntent;
use std::collections::{BTreeMap, BTreeSet};

pub const MAGIC: [u8; 4] = *b"TSCG";
pub const HEADER_SIZE: usize = 0x3C;
pub const HASH_COVERAGE_OFFSET: usize = 0x1C;
pub const DAG_NODE_SIZE: usize = 12;
pub const MAX_DAG_NODES: usize = 4096;
pub const DAG_TERMINAL_NEXT: u16 = 0xFFFF;

pub const FEATURE_KEYMAP: u32 = 1 << 0;
pub const FEATURE_MODE_DAG: u32 = 1 << 1;
pub const FEATURE_PUNCT_MEALY: u32 = 1 << 2;

pub const VAR_MODE_ASCII: u8 = 0x00;
pub const VAR_MODE_ASCII_PUNCT: u8 = 0x01;
#[allow(dead_code)]
pub const VAR_MODE_FULL_WIDTH: u8 = 0x02;
#[allow(dead_code)]
pub const VAR_MODE_TRADITIONAL: u8 = 0x03;
pub const VAR_MODE_VIM_APP: u8 = 0x04;
pub const VAR_MODE_SECURE: u8 = 0x05;
pub const VAR_SPECIAL: u8 = 0x06;
pub const VAR_SEMICOLON_ACTIVE: u8 = 0x07;
pub const VAR_IN_COMPOSE: u8 = 0x08;
pub const VAR_BUFFER_EMPTY: u8 = 0x09;
#[allow(dead_code)]
pub const VAR_CURSOR_AT_END: u8 = 0x0A;
pub const VAR_PAGE_LEN: u8 = 0x0B;
#[allow(dead_code)]
pub const VAR_PUNCT_DOUBLE_QUOTE_OPEN: u8 = 0x0C;
#[allow(dead_code)]
pub const VAR_PUNCT_SINGLE_QUOTE_OPEN: u8 = 0x0D;
#[allow(dead_code)]
pub const VAR_PUNCT_AFTER_DIGIT: u8 = 0x0E;
/// 符号前缀态（buffer 首字符 v）——ISA v1 预留扩展位 0x20 首个分配（FIX-PLAN F1）。
pub const VAR_SYMBOL_PREFIX: u8 = 0x20;
/// 特殊模式前缀态（TD-5：buffer 单字符 R/U/c）——ISA v1 预留扩展位 0x21 第二个分配。
pub const VAR_SPECIAL_PREFIX: u8 = 0x21;
pub const VAR_CODE: u8 = 0x10;
pub const VAR_MODS: u8 = 0x11;
pub const VAR_KEYPAD: u8 = 0x12;
pub const VAR_CAPS: u8 = 0x13;
#[allow(dead_code)]
pub const VAR_MAPPED_INTENT: u8 = 0x14;

pub const OP_EQ: u8 = 0x01;
pub const OP_NE: u8 = 0x02;
pub const OP_GT: u8 = 0x03;
pub const OP_BIT_ALL: u8 = 0x04;
pub const OP_BIT_NONE: u8 = 0x05;
pub const OP_IN_RANGE: u8 = 0x06;
pub const OP_RET_PASS: u8 = 0x10;
pub const OP_RET_EAT: u8 = 0x11;
pub const OP_RET_EAT_STEP: u8 = 0x12;
pub const OP_EXEC_MEALY: u8 = 0x13;

pub const MEALY_GUARD_SHIFT: u8 = 1 << 0;
pub const MEALY_GUARD_DOUBLE_QUOTE_OPEN: u8 = 1 << 1;
pub const MEALY_GUARD_SINGLE_QUOTE_OPEN: u8 = 1 << 2;
pub const MEALY_GUARD_AFTER_DIGIT: u8 = 1 << 3;

/// `KeyIntent` 线编码（与 `crates/interp/src/format.rs::decode_intent` 严格互逆）。
pub const fn encode_intent(intent: KeyIntent) -> u32 {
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
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct KeymapRecord {
    pub code: u32,
    pub keypad: u8,
    pub mods: u16,
    pub intent: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MealyRecord {
    pub key_code: u16,
    pub guard_mask: u8,
    pub guard_val: u8,
    pub str_off: u32,
    pub str_len: u16,
    pub caret_delta: i8,
    pub state_xor: u8,
    pub state_clear: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RawNode {
    Branch {
        opcode: u8,
        var_id: u8,
        imm: u32,
        true_next: NodeId,
        false_next: NodeId,
    },
    Terminal {
        opcode: u8,
        imm: u32,
    },
}

/// 最终线性化后的 DAG 节点（满足严格前向无回跳 `true_next > i && false_next > i`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalDagNode {
    pub opcode: u8,
    pub var_id: u8,
    pub imm: u32,
    pub true_next: u16,
    pub false_next: u16,
}

/// 自底向上哈希共享（hash-consing）DAG 构造器。
///
/// 构造时子节点总是先于父节点分配 `NodeId`，因此 `child.0 < parent.0` 恒成立；
/// 终结时按可达节点 `NodeId` 降序重排，根节点落入下标 `0`，且每条非终止边天然满足
/// `target_idx > current_idx`，从构造期物理排除回跳与死节点。
#[derive(Default)]
pub struct DagBuilder {
    nodes: Vec<RawNode>,
    dedup: BTreeMap<RawNode, NodeId>,
}

impl DagBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn intern(&mut self, node: RawNode) -> NodeId {
        if let Some(&id) = self.dedup.get(&node) {
            return id;
        }
        let id = NodeId(self.nodes.len());
        self.nodes.push(node);
        self.dedup.insert(node, id);
        id
    }

    pub fn ret_pass(&mut self) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_RET_PASS,
            imm: 0,
        })
    }

    pub fn ret_eat(&mut self, intent: Option<KeyIntent>) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_RET_EAT,
            imm: intent.map_or(0, encode_intent),
        })
    }

    pub fn ret_eat_step(&mut self, intent: Option<KeyIntent>) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_RET_EAT_STEP,
            imm: intent.map_or(0, encode_intent),
        })
    }

    pub fn exec_mealy(&mut self, key_code: u16) -> NodeId {
        self.intern(RawNode::Terminal {
            opcode: OP_EXEC_MEALY,
            imm: u32::from(key_code),
        })
    }

    pub fn branch(
        &mut self,
        opcode: u8,
        var_id: u8,
        imm: u32,
        true_next: NodeId,
        false_next: NodeId,
    ) -> NodeId {
        // 真假分支完全相同时直接折叠为该子节点，自动消除冗余判定
        if true_next == false_next {
            return true_next;
        }
        self.intern(RawNode::Branch {
            opcode,
            var_id,
            imm,
            true_next,
            false_next,
        })
    }

    pub fn eq(&mut self, var_id: u8, imm: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_EQ, var_id, imm, t, f)
    }

    pub fn ne(&mut self, var_id: u8, imm: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_NE, var_id, imm, t, f)
    }

    pub fn gt(&mut self, var_id: u8, imm: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_GT, var_id, imm, t, f)
    }

    pub fn bit_all(&mut self, var_id: u8, mask: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_BIT_ALL, var_id, mask, t, f)
    }

    pub fn bit_none(&mut self, var_id: u8, mask: u32, t: NodeId, f: NodeId) -> NodeId {
        self.branch(OP_BIT_NONE, var_id, mask, t, f)
    }

    pub fn in_range(&mut self, var_id: u8, lo: u16, hi: u16, t: NodeId, f: NodeId) -> NodeId {
        let imm = (u32::from(hi) << 16) | u32::from(lo);
        self.branch(OP_IN_RANGE, var_id, imm, t, f)
    }

    /// 匹配一组物理键码（若为连续区间且落入 u16，优先压缩为单条 `IN_RANGE`；否则生成 `EQ` 链）。
    pub fn match_codes(&mut self, codes: &[u32], hit: NodeId, miss: NodeId) -> NodeId {
        if codes.is_empty() || hit == miss {
            return miss;
        }
        let mut sorted = codes.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if let (Some(&first), Some(&last)) = (sorted.first(), sorted.last())
            && sorted.len() >= 2
            && last - first + 1 == sorted.len() as u32
            && let (Ok(lo), Ok(hi)) = (u16::try_from(first), u16::try_from(last))
        {
            return self.in_range(VAR_CODE, lo, hi, hit, miss);
        }
        let mut cur = miss;
        for &c in sorted.iter().rev() {
            cur = self.eq(VAR_CODE, c, hit, cur);
        }
        cur
    }

    /// 剪除不可达节点并按严格拓扑序输出最终 DAG 数组（入口恒为下标 0）。
    pub fn finalize(&self, root: NodeId) -> Result<Vec<FinalDagNode>, String> {
        let mut reachable = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !reachable.insert(id) {
                continue;
            }
            if let RawNode::Branch {
                true_next,
                false_next,
                ..
            } = self.nodes[id.0]
            {
                stack.push(true_next);
                stack.push(false_next);
            }
        }

        if reachable.len() > MAX_DAG_NODES {
            return Err(format!(
                "编译出的 DAG 节点数 {} 超过 ISA v1 上限 {}",
                reachable.len(),
                MAX_DAG_NODES
            ));
        }

        // 按原始 NodeId 降序排列：root 具有最大 NodeId，必落入下标 0，
        // 且任意边 (parent -> child) 满足 child.0 < parent.0 => new(child) > new(parent)。
        let ordered: Vec<NodeId> = reachable.into_iter().rev().collect();
        debug_assert_eq!(ordered.first().copied(), Some(root));

        let mut remap: BTreeMap<NodeId, u16> = BTreeMap::new();
        for (new_idx, &old_id) in ordered.iter().enumerate() {
            remap.insert(old_id, new_idx as u16);
        }

        let mut out = Vec::with_capacity(ordered.len());
        for (new_idx, &old_id) in ordered.iter().enumerate() {
            let node = match self.nodes[old_id.0] {
                RawNode::Branch {
                    opcode,
                    var_id,
                    imm,
                    true_next,
                    false_next,
                } => {
                    let t = remap[&true_next];
                    let f = remap[&false_next];
                    debug_assert!(usize::from(t) > new_idx);
                    debug_assert!(usize::from(f) > new_idx);
                    FinalDagNode {
                        opcode,
                        var_id,
                        imm,
                        true_next: t,
                        false_next: f,
                    }
                }
                RawNode::Terminal { opcode, imm } => FinalDagNode {
                    opcode,
                    var_id: 0,
                    imm,
                    true_next: DAG_TERMINAL_NEXT,
                    false_next: DAG_TERMINAL_NEXT,
                },
            };
            out.push(node);
        }
        Ok(out)
    }
}

/// 去重只读 UTF-8 字符串池构造器。
#[derive(Default)]
pub struct StrPoolBuilder {
    bytes: Vec<u8>,
    intern: BTreeMap<String, (u32, u16)>,
}

impl StrPoolBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, text: &str) -> Result<(u32, u16), String> {
        if let Some(&loc) = self.intern.get(text) {
            return Ok(loc);
        }
        let off = u32::try_from(self.bytes.len()).map_err(|_| "strpool 偏移溢出 u32")?;
        let len = u16::try_from(text.len()).map_err(|_| "strpool 单串长度溢出 u16")?;
        self.bytes.extend_from_slice(text.as_bytes());
        self.intern.insert(text.to_string(), (off, len));
        Ok((off, len))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// 将已构造的 Keymap / DAG / Mealy / StrPool 打包为完整 TSCG 容器字节流（含 SHA-256 截断 128 位哈希）。
pub fn emit_tscg(
    keymap: &[KeymapRecord],
    dag: &[FinalDagNode],
    mealy: &[MealyRecord],
    strpool: &[u8],
    isa_version: u16,
) -> Result<Vec<u8>, String> {
    if dag.is_empty() || dag.len() > MAX_DAG_NODES {
        return Err(format!("DAG 节点数非法: {}", dag.len()));
    }

    let mut feature_bits = FEATURE_MODE_DAG;
    if !keymap.is_empty() {
        feature_bits |= FEATURE_KEYMAP;
    }
    if !mealy.is_empty() {
        feature_bits |= FEATURE_PUNCT_MEALY;
    }

    let mut sorted_km = keymap.to_vec();
    sorted_km.sort_unstable_by_key(|e| (e.code, e.keypad, e.mods));
    for w in sorted_km.windows(2) {
        if (w[0].code, w[0].keypad, w[0].mods) == (w[1].code, w[1].keypad, w[1].mods) {
            return Err(format!(
                "Keymap 含重复条目: code={:#x}, keypad={}, mods={:#x}",
                w[0].code, w[0].keypad, w[0].mods
            ));
        }
    }

    let km_bytes = sorted_km.len() * 12;
    let dag_bytes = dag.len() * 12;
    let mealy_bytes = mealy.len() * 16;
    let total = HEADER_SIZE + km_bytes + dag_bytes + mealy_bytes + strpool.len();
    let mut out = Vec::with_capacity(total);

    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&isa_version.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // flags = 0
    out.extend_from_slice(&feature_bits.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // content_hash 占位（0x0C..0x1C）

    let mut cursor = HEADER_SIZE as u32;
    let km_off = if sorted_km.is_empty() { 0 } else { cursor };
    cursor += km_bytes as u32;
    let dag_off = cursor;
    cursor += dag_bytes as u32;
    let mealy_off = if mealy.is_empty() { 0 } else { cursor };
    cursor += mealy_bytes as u32;
    let str_off = if strpool.is_empty() { 0 } else { cursor };

    out.extend_from_slice(&km_off.to_le_bytes());
    out.extend_from_slice(&(sorted_km.len() as u32).to_le_bytes());
    out.extend_from_slice(&dag_off.to_le_bytes());
    out.extend_from_slice(&(dag.len() as u32).to_le_bytes());
    out.extend_from_slice(&mealy_off.to_le_bytes());
    out.extend_from_slice(&(mealy.len() as u32).to_le_bytes());
    out.extend_from_slice(&str_off.to_le_bytes());
    out.extend_from_slice(&(strpool.len() as u32).to_le_bytes());
    debug_assert_eq!(out.len(), HEADER_SIZE);

    for e in &sorted_km {
        out.extend_from_slice(&e.code.to_le_bytes());
        out.extend_from_slice(&e.mods.to_le_bytes());
        out.push(e.keypad);
        out.push(0); // pad
        out.extend_from_slice(&e.intent.to_le_bytes());
    }
    for n in dag {
        out.push(n.opcode);
        out.push(n.var_id);
        out.extend_from_slice(&n.imm.to_le_bytes());
        out.extend_from_slice(&n.true_next.to_le_bytes());
        out.extend_from_slice(&n.false_next.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // pad
    }
    for m in mealy {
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
    out.extend_from_slice(strpool);

    let hash = sha256_128(&out[HASH_COVERAGE_OFFSET..]);
    out[0x0C..0x1C].copy_from_slice(&hash);
    Ok(out)
}

/// 纯 Rust FIPS 180-4 SHA-256 前 128 位内容哈希（覆盖 `0x1C..EOF`）。
pub fn sha256_128(data: &[u8]) -> [u8; 16] {
    const H0: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let compress = |st: &mut [u32; 8], blk: &[u8; 64]| {
        let mut w = [0u32; 64];
        for (word, c) in w.iter_mut().take(16).zip(blk.chunks_exact(4)) {
            *word = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *st;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in st.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *dst = dst.wrapping_add(add);
        }
    };

    let mut state = H0;
    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        let mut blk = [0u8; 64];
        blk.copy_from_slice(chunk);
        compress(&mut state, &blk);
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    if rem.len() >= 56 {
        compress(&mut state, &tail);
        tail = [0u8; 64];
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut state, &tail);

    let mut out = [0u8; 16];
    for (i, word) in state.iter().take(4).enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
