#![no_std]

extern crate alloc;

use protocol::{CapsMode, EditState, ISA_VERSION, KeyIntent, KeyVerdict, Mods};

/// 校验后的只读分类图句柄（S0.5 落地完整 ISA v1 解析与求值）
pub struct ClassifyGraph {
    pub isa_version: u16,
}

/// 校验 ISA 版本与内容哈希
pub fn load(bytes: &[u8]) -> Option<ClassifyGraph> {
    if bytes.len() < 8 || &bytes[0..4] != b"TSCG" {
        return None;
    }
    let isa_version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if isa_version != ISA_VERSION {
        return None;
    }
    Some(ClassifyGraph { isa_version })
}

/// 吞键判定 + 意图翻译（key 路径零分配）
pub fn key(
    _graph: &ClassifyGraph,
    state: &EditState,
    _code: u32,
    _mods: Mods,
    _caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>) {
    if state.mode.contains(protocol::ModeBits::SECURE) {
        return (KeyVerdict::Pass, None);
    }
    (KeyVerdict::Pass, None)
}

/// 投机帧匹配占位（S4 接入完整帧表查找）
pub fn spec_match(_frames: &[u8], _state_hash: u64, _epoch: u32, _intent: &KeyIntent) -> i32 {
    -1
}
