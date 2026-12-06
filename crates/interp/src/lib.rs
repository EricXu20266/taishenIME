#![no_std]

extern crate alloc;

use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods};

/// 校验后的只读分类图句柄（S0.5-2 落地完整 ISA v1 解析与求值）。
pub struct ClassifyGraph {
    pub isa_version: u16,
}

/// [UNIMPLEMENTED: S0.5-2] 校验 ISA 版本、内容哈希与无回跳 DAG 边界。
///
/// 在 S0.5-2 真实实现落地前恒返回 `None`，确保调用方显式走未加载图回退路径，
/// 杜绝空壳返回伪句柄导致生产期静默透传。
pub fn load(_bytes: &[u8]) -> Option<ClassifyGraph> {
    // UNIMPLEMENTED: S0.5-2 — 待实现 TSCG 头解析、内容哈希校验与无回跳 DAG 静态验证
    None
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

/// [UNIMPLEMENTED: S4-2] 投机帧匹配入口。
pub fn spec_match(_frames: &[u8], _state_hash: u64, _epoch: u32, _intent: &KeyIntent) -> i32 {
    // UNIMPLEMENTED: S4-2
    unimplemented!("S4-2: interp::spec_match 投机帧查找尚未实现")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_rejects_until_s05_2_implemented() {
        assert!(load(b"TSCG\x01\x00\x00\x00").is_none());
        assert!(load(&[]).is_none());
    }

    #[test]
    #[should_panic(expected = "S0.5-2")]
    fn key_is_explicitly_unimplemented() {
        let g = ClassifyGraph { isa_version: 1 };
        let st = EditState::default();
        let _ = key(&g, &st, 0, Mods::NONE, CapsMode::Lower);
    }

    #[test]
    #[should_panic(expected = "S4-2")]
    fn spec_match_is_explicitly_unimplemented() {
        let _ = spec_match(&[], 0, 0, &KeyIntent::Confirm);
    }
}
