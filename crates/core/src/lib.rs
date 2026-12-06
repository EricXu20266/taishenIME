#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use dict::LexiconSnapshot;
use protocol::{EditState, InputEvent, KeyVerdict, StepOutput};

/// [UNIMPLEMENTED: S0.5-3] 吞键参考实现（仅用于 compiler 翻译验证与 Kani 证明，不进入宿主 DLL，C4）。
pub fn classify_ref(_state: &EditState, _event: &InputEvent) -> KeyVerdict {
    // UNIMPLEMENTED: S0.5-3
    unimplemented!("S0.5-3: core::classify_ref 参考实现尚未落地")
}

/// [UNIMPLEMENTED: S1-5] 唯一状态转移入口（C4）。
pub fn step(_dict: &dyn LexiconSnapshot, _state: &EditState, _event: InputEvent) -> StepOutput {
    // UNIMPLEMENTED: S1-5
    unimplemented!("S1-5: core::step 状态转移尚未落地")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyDict;
    impl LexiconSnapshot for DummyDict {
        fn entry_count(&self) -> usize {
            0
        }
    }

    #[test]
    #[should_panic(expected = "S0.5-3")]
    fn classify_ref_is_explicitly_unimplemented() {
        let st = EditState::default();
        let ev = InputEvent::Key {
            intent: protocol::KeyIntent::Confirm,
        };
        let _ = classify_ref(&st, &ev);
    }

    #[test]
    #[should_panic(expected = "S1-5")]
    fn step_is_explicitly_unimplemented() {
        let st = EditState::default();
        let ev = InputEvent::Key {
            intent: protocol::KeyIntent::Confirm,
        };
        let _ = step(&DummyDict, &st, ev);
    }
}
