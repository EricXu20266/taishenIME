#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use dict::LexiconSnapshot;
use protocol::{EditState, InputEvent, KeyVerdict, PresentationModel, Provenance, StepOutput};

/// 吞键参考实现（仅用于 compiler 翻译验证与 Kani 证明，不进入宿主 DLL，C4）
pub fn classify_ref(state: &EditState, event: &InputEvent) -> KeyVerdict {
    if state.mode.contains(protocol::ModeBits::SECURE) {
        return KeyVerdict::Pass;
    }
    match event {
        InputEvent::Key { .. } => KeyVerdict::Pass,
        _ => KeyVerdict::Pass,
    }
}

/// 唯一状态转移入口（C4）
pub fn step(_dict: &dyn LexiconSnapshot, state: &EditState, _event: InputEvent) -> StepOutput {
    StepOutput {
        host_tx: None,
        view: PresentationModel::default(),
        memory: Vec::new(),
        next_state: state.clone(),
        state_hash: 0,
        epoch: 0,
        provenance: Provenance::default(),
        speculative: Vec::new(),
    }
}
