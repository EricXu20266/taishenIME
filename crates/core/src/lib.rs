#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod classify;
mod memory;

use dict::LexiconSnapshot;
use protocol::{EditState, InputEvent, KeyIntent, KeyVerdict, StepOutput};

pub use classify::{ClassifyConfig, ClassifyKeyEvent, LogicalKey};
pub use memory::{EmptyMemoryView, MemoryView, genesis_memory_hash};

/// 吞键裁决与标点 Mealy 参考实现（仅用于 `compiler` 翻译验证与 Kani 证明，不进入宿主 DLL，C4）。
///
/// 严格只读 `EditState` 的 α 抽象字段、`ClassifyConfig` 与 `ClassifyKeyEvent`，
/// 返回 `(KeyVerdict, Option<KeyIntent>)`，作为 `interp(classify.bin)` 的权威等价裁判（N7）。
pub fn classify_ref(
    cfg: &ClassifyConfig,
    state: &EditState,
    event: ClassifyKeyEvent,
) -> (KeyVerdict, Option<KeyIntent>) {
    classify::classify_ref_impl(cfg, state, event)
}

/// [UNIMPLEMENTED: S1-5] 唯一状态转移入口（C4）。
pub fn step(
    _dict: &dyn LexiconSnapshot,
    _memory: &dyn MemoryView,
    _state: &EditState,
    _event: InputEvent,
) -> StepOutput {
    // UNIMPLEMENTED: S1-5
    unimplemented!("S1-5: core::step 状态转移尚未落地")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict::EmptyLexicon;
    use protocol::{CapsMode, ModeBits, Mods, SpecialMode};

    fn ev(key: LogicalKey, mods: Mods, caps: CapsMode) -> ClassifyKeyEvent {
        ClassifyKeyEvent { key, mods, caps }
    }

    #[test]
    fn classify_ref_covers_pre_engine_and_security_rules() {
        let cfg = ClassifyConfig::default();
        let mut st = EditState::default();

        // N11 安全密码框：即使 Ctrl+Space 也必须直通
        st.mode.set(ModeBits::SECURE, true);
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Space, Mods(Mods::CTRL), CapsMode::Lower)
            ),
            (KeyVerdict::Pass, None)
        );
        st.mode.set(ModeBits::SECURE, false);

        // Vim 透传：Esc / Ctrl+C / Ctrl+[
        st.mode.set(ModeBits::VIM_APP, true);
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Escape, Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::Pass, None)
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Alpha(b'C'), Mods(Mods::CTRL), CapsMode::Lower)
            ),
            (KeyVerdict::Pass, None)
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::LeftBracket, Mods(Mods::CTRL), CapsMode::Lower)
            ),
            (KeyVerdict::Pass, None)
        );
        st.mode.set(ModeBits::VIM_APP, false);

        // Shift tap
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Shift, Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::Eat, None)
        );

        // 快捷键切换（contains 语义）
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Space, Mods(Mods::CTRL), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleAscii))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Space, Mods(Mods::SHIFT), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleFullWidth))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Period, Mods(Mods::CTRL), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::TogglePunct))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(
                    LogicalKey::Alpha(b'F'),
                    Mods(Mods::CTRL | Mods::SHIFT),
                    CapsMode::Lower
                )
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::ToggleTraditional))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(
                    LogicalKey::Digit(3),
                    Mods(Mods::CTRL | Mods::SHIFT),
                    CapsMode::Lower
                )
            ),
            (KeyVerdict::EatAndStep, None)
        );
    }

    #[test]
    fn classify_ref_covers_special_modes_and_keypad_shift_equivalence() {
        let cfg = ClassifyConfig::default();
        let mut st = EditState::default();

        // 计算器模式吞 Oem8 与小键盘运算符
        st.special = SpecialMode::Calculator;
        assert_eq!(
            classify_ref(&cfg, &st, ev(LogicalKey::Oem8, Mods::NONE, CapsMode::Lower)),
            (KeyVerdict::EatAndStep, None)
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::KeypadAdd, Mods(Mods::KEYPAD), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('+')))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Equal, Mods(Mods::SHIFT), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('+')))
        );

        // NumberUpper 模式下无 Shift 小数点吞键
        st.special = SpecialMode::NumberUpper;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Period, Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')))
        );
        st.special = SpecialMode::None;

        // 中文标点态：小键盘 +/* 补齐 Shift 等价（ISA-v1.md §三）
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::KeypadAdd, Mods(Mods::KEYPAD), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('+')))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(
                    LogicalKey::KeypadMultiply,
                    Mods(Mods::KEYPAD),
                    CapsMode::Lower
                )
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('*')))
        );

        // 英文标点态下小键盘 + 走 page_numpad 分支
        st.mode.set(ModeBits::ASCII_PUNCT, true);
        st.page_len = 5;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::KeypadAdd, Mods(Mods::KEYPAD), CapsMode::Lower)
            ),
            (KeyVerdict::Pass, None)
        );
        let mut cfg_np = cfg;
        cfg_np.page_numpad = true;
        assert_eq!(
            classify_ref(
                &cfg_np,
                &st,
                ev(LogicalKey::KeypadAdd, Mods(Mods::KEYPAD), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext))
        );
    }

    #[test]
    fn classify_ref_covers_punct_mealy_and_digit_select_boundaries() {
        let mut cfg = ClassifyConfig::default();
        let mut st = EditState::default();

        // 数字后小数点保半角 vs 常规句号
        st.punct.after_digit = true;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Period, Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('.')))
        );
        st.punct.after_digit = false;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Period, Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('。')))
        );

        // pair_punct = true -> 配对符返回 (EatAndStep, None)；pair_punct = false -> 引号奇偶翻转
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Quote, Mods(Mods::SHIFT), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, None)
        );
        cfg.pair_punct = false;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Quote, Mods(Mods::SHIFT), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('“')))
        );
        st.punct.double_quote_open = true;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Quote, Mods(Mods::SHIFT), CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::Char('”')))
        );

        // K1 page_len 边界：page_len = 3 时，主键盘 3 吞键选词，4 放行，小键盘 1 放行
        st.page_len = 3;
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Digit(3), Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::EatAndStep, Some(KeyIntent::SelectDigit(3)))
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(LogicalKey::Digit(4), Mods::NONE, CapsMode::Lower)
            ),
            (KeyVerdict::Pass, None)
        );
        assert_eq!(
            classify_ref(
                &cfg,
                &st,
                ev(
                    LogicalKey::NumpadDigit(1),
                    Mods(Mods::KEYPAD),
                    CapsMode::Lower
                )
            ),
            (KeyVerdict::Pass, None)
        );
    }

    #[test]
    fn classify_ref_depends_only_on_alpha_projection() {
        let cfg = ClassifyConfig::default();
        let mut st1 = EditState {
            page_len: 4,
            ..EditState::default()
        };
        st1.buffer.push('a').unwrap();
        st1.cursor = 1;

        let mut st2 = st1.clone();
        // 仅修改非 α 字段：rolling_cjk / memory_epoch / view_rev / last_ts_ms / page_cursor / compose_stack / buffer 具体字符
        st2.buffer[0] = 'z';
        st2.rolling_cjk.push('你').unwrap();
        st2.compose_stack.push(3).unwrap();
        st2.page_cursor = 9;
        st2.memory_epoch = 42;
        st2.view_rev = 999;
        st2.last_ts_ms = 123_456;

        for key in [
            LogicalKey::Alpha(b'N'),
            LogicalKey::Digit(2),
            LogicalKey::Space,
            LogicalKey::Period,
            LogicalKey::Backspace,
            LogicalKey::Escape,
            LogicalKey::KeypadAdd,
        ] {
            let e = ev(key, Mods::NONE, CapsMode::Lower);
            assert_eq!(classify_ref(&cfg, &st1, e), classify_ref(&cfg, &st2, e));
        }
    }

    #[test]
    #[should_panic(expected = "S1-5")]
    fn step_is_explicitly_unimplemented() {
        let st = EditState::default();
        let ev = InputEvent::Key {
            intent: protocol::KeyIntent::Confirm,
        };
        let _ = step(&EmptyLexicon, &EmptyMemoryView, &st, ev);
    }
}
