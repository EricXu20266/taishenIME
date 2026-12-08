#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod classify;
#[cfg(not(feature = "engine-compat"))]
mod context;
#[cfg(feature = "engine-compat")]
pub mod context;
#[cfg(not(feature = "engine-compat"))]
mod correction;
#[cfg(feature = "engine-compat")]
pub mod correction;
#[cfg(not(feature = "engine-compat"))]
mod datetime;
#[cfg(feature = "engine-compat")]
pub mod datetime;
#[cfg(not(feature = "engine-compat"))]
mod emoji;
#[cfg(feature = "engine-compat")]
pub mod emoji;
#[cfg(not(feature = "engine-compat"))]
mod fuzzy;
#[cfg(feature = "engine-compat")]
pub mod fuzzy;
#[cfg(kani)]
mod kani_proofs;
mod memory;
#[cfg(not(feature = "engine-compat"))]
mod mistake;
#[cfg(feature = "engine-compat")]
pub mod mistake;
#[cfg(not(feature = "engine-compat"))]
mod pinyin;
#[cfg(feature = "engine-compat")]
pub mod pinyin;
#[cfg(not(feature = "engine-compat"))]
mod pipeline;
#[cfg(feature = "engine-compat")]
pub mod pipeline;
#[cfg(not(feature = "engine-compat"))]
mod ranking;
#[cfg(feature = "engine-compat")]
pub mod ranking;
#[cfg(not(feature = "engine-compat"))]
mod recall;
#[cfg(feature = "engine-compat")]
pub mod recall;
#[cfg(not(feature = "engine-compat"))]
mod sentence;
#[cfg(feature = "engine-compat")]
pub mod sentence;
mod step;
#[cfg(not(feature = "engine-compat"))]
mod symbol;
#[cfg(feature = "engine-compat")]
pub mod symbol;
#[cfg(not(feature = "engine-compat"))]
mod trad;
#[cfg(feature = "engine-compat")]
pub mod trad;

#[cfg(test)]
pub(crate) mod test_support;

use dict::LexiconSnapshot;
use protocol::{EditState, InputEvent, KeyIntent, KeyVerdict, StepOutput};

pub use classify::{ClassifyConfig, ClassifyKeyEvent, LogicalKey};
pub use memory::{
    EmptyMemoryView, MemoryFullEntry, MemoryView, MemoryWordEntry, genesis_memory_hash,
};
pub use step::{edit_state_hash, step_key};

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

/// 唯一确定性状态转移入口（C4 / S1-5）。
///
/// 纯 `#![no_std] + alloc` 确定性转移，不访问墙钟、线程、IO 或随机哈希器（A1 / N3 / N5 / N9）；
/// 内置 K4 128 字符缓冲区确定性溢出语义、N10 置顶/降权优先与 N11 安全框零学习守卫。
pub fn step(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    state: &EditState,
    event: InputEvent,
) -> StepOutput {
    step::step(dict, memory, state, event)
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
        // 计算器模式吞 Oem8 与小键盘运算符
        let mut st = EditState {
            special: SpecialMode::Calculator,
            ..Default::default()
        };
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

    mod step_tests {
        use super::*;
        use alloc::collections::BTreeMap;
        use alloc::string::{String, ToString};
        use alloc::vec;
        use alloc::vec::Vec;
        use dict::{LexiconEntry, PolyphoneEntry, SuffixLexiconEntry, sha256_trunc128};
        use protocol::{
            BUFFER_CAPACITY, CandidateOpKind, ContextSignal, EDIT_STATE_MAX_BYTES, Hash128,
            MemoryDelta, ProcessId,
        };

        struct MiniLexicon {
            full: BTreeMap<String, Vec<(String, u32)>>,
            short: BTreeMap<String, Vec<(String, u32)>>,
            hash: Hash128,
        }

        impl MiniLexicon {
            fn sample() -> Self {
                let mut full: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
                full.insert(
                    "nihao".to_string(),
                    vec![("你好".to_string(), 9000), ("拟好".to_string(), 500)],
                );
                full.insert(
                    "zhongguo".to_string(),
                    vec![("中国".to_string(), 10000), ("忠国".to_string(), 200)],
                );
                full.insert("ni".to_string(), vec![("你".to_string(), 8000)]);
                full.insert("hao".to_string(), vec![("好".to_string(), 8000)]);
                full.insert(
                    "shijie".to_string(),
                    vec![("世界".to_string(), 8500), ("视界".to_string(), 300)],
                );
                let mut short: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
                short.insert("nh".to_string(), vec![("你好".to_string(), 9000)]);
                short.insert("zg".to_string(), vec![("中国".to_string(), 10000)]);
                Self {
                    full,
                    short,
                    hash: sha256_trunc128(b"mini-lexicon-v1"),
                }
            }
        }

        impl LexiconSnapshot for MiniLexicon {
            fn entry_count(&self) -> usize {
                self.full.values().map(Vec::len).sum()
            }
            fn content_hash128(&self) -> Hash128 {
                self.hash
            }
            fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
                for (k, vs) in &self.full {
                    if k.starts_with(prefix) {
                        for (w, f) in vs {
                            out.push(LexiconEntry {
                                word: w.clone(),
                                freq: *f,
                                pinyin_len: k.len(),
                            });
                        }
                    }
                }
            }
            fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
                if let Some(vs) = self.full.get(pinyin) {
                    for (w, f) in vs {
                        out.push(LexiconEntry {
                            word: w.clone(),
                            freq: *f,
                            pinyin_len: pinyin.len(),
                        });
                    }
                }
            }
            fn lookup_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
                if let Some(vs) = self.short.get(initials) {
                    for (w, f) in vs {
                        out.push(LexiconEntry {
                            word: w.clone(),
                            freq: *f,
                            pinyin_len: initials.len(),
                        });
                    }
                }
            }
            fn lookup_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
                self.lookup_short(initials, out);
            }
            fn lookup_suffix(&self, _suffix: &str, _out: &mut Vec<SuffixLexiconEntry>) {}
            fn lookup_trad(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
            fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
                self.full
                    .get(pinyin)?
                    .iter()
                    .find(|(w, _)| w == word)
                    .map(|(_, f)| *f)
            }
            fn is_common_word(&self, word: &str) -> bool {
                matches!(word, "你好" | "中国" | "世界")
            }
            fn common_rank(&self, word: &str) -> Option<u32> {
                match word {
                    "中国" => Some(1),
                    "你好" => Some(2),
                    "世界" => Some(3),
                    _ => None,
                }
            }
            fn common_rank_for_pinyin(
                &self,
                _pinyin: &str,
                _is_complete: bool,
                word: &str,
            ) -> Option<u32> {
                self.common_rank(word)
            }
            fn lookup_common_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
            fn lookup_common_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
            fn lookup_common_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
            fn lookup_common_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
                if let Some(vs) = self.full.get(pinyin) {
                    for (w, f) in vs {
                        if self.is_common_word(w) {
                            out.push(LexiconEntry {
                                word: w.clone(),
                                freq: *f,
                                pinyin_len: pinyin.len(),
                            });
                        }
                    }
                }
            }
            fn word_domain(&self, _word: &str) -> Option<usize> {
                None
            }
            fn domain_name(&self, _id: usize) -> Option<&str> {
                None
            }
            fn domain_count(&self) -> usize {
                0
            }
            fn lookup_domain_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
            fn lookup_domain_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
            fn lookup_domain_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
            fn lookup_domain_exact_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
            fn bigram_available(&self) -> bool {
                false
            }
            fn bigram_score(&self, _prev: &str, _next: &str) -> u32 {
                0
            }
            fn has_polyphone_misread(&self) -> bool {
                false
            }
            fn lookup_polyphone_misread(&self, _key: &str, _limit: usize) -> Vec<PolyphoneEntry> {
                Vec::new()
            }
            fn is_primary_reading(&self, _k: &str, _c: bool, _w: &str, _f: u32) -> bool {
                true
            }
            fn word_hints(&self, _k: &str, _c: bool, w: &str, _f: u32) -> (bool, Option<u32>) {
                (true, self.common_rank(w))
            }
            fn canonical_pinyin_for_word(&self, _word: &str) -> Option<String> {
                None
            }
            fn for_each_full_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
            fn for_each_bigram_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
        }

        struct PinMemoryView {
            epoch: u64,
            pinned: String,
            demoted: String,
        }

        impl MemoryView for PinMemoryView {
            fn epoch(&self) -> u64 {
                self.epoch
            }
            fn content_hash128(&self) -> Hash128 {
                let mut h = genesis_memory_hash();
                h[0] ^= (self.epoch & 0xFF) as u8;
                h
            }
            fn lookup_phrase(&self, code: &str) -> Option<&str> {
                (code == "ts").then_some("泰深输入法")
            }
            fn is_user_phrase(&self, code: &str) -> bool {
                code == "ts"
            }
            fn context_prior(&self, _prev: &str) -> &[(String, u32)] {
                &[]
            }
            fn is_pinned(&self, word: &str) -> bool {
                word == self.pinned
            }
            fn is_demoted(&self, word: &str) -> bool {
                word == self.demoted
            }
        }

        fn assert_n4_roundtrip(state: &EditState) {
            assert!(core::mem::size_of::<EditState>() <= EDIT_STATE_MAX_BYTES);
            let encoded = postcard::to_allocvec(state).expect("postcard encode EditState");
            assert!(
                encoded.len() <= EDIT_STATE_MAX_BYTES,
                "encoded EditState {} > {}",
                encoded.len(),
                EDIT_STATE_MAX_BYTES
            );
            let decoded: EditState =
                postcard::from_bytes(&encoded).expect("postcard decode EditState");
            assert_eq!(&decoded, state);
        }

        #[test]
        fn step_basic_pinyin_commit_epoch_pinning_and_provenance() {
            let lex = MiniLexicon::sample();
            let mem1 = PinMemoryView {
                epoch: 7,
                pinned: String::new(),
                demoted: String::new(),
            };
            let mem2 = PinMemoryView {
                epoch: 99,
                pinned: String::new(),
                demoted: String::new(),
            };

            let mut st = EditState::default();
            for ch in "nihao".chars() {
                // 第一键钉住 epoch = 7；后续键即便传入 epoch = 99，组合内 memory_epoch 仍锁定 7（N9）
                let mem: &dyn MemoryView = if st.buffer.is_empty() { &mem1 } else { &mem2 };
                let out = step(
                    &lex,
                    mem,
                    &st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                );
                assert_n4_roundtrip(&out.next_state);
                assert_eq!(out.next_state.memory_epoch, 7);
                assert_eq!(out.provenance.lexicon, lex.content_hash128());
                assert_eq!(out.state_hash, edit_state_hash(&out.next_state));
                st = out.next_state;
            }

            let view_out = step(&lex, &mem1, &st, InputEvent::Tick { at_ms: 42_000 });
            assert_eq!(view_out.next_state.last_ts_ms, 42_000);
            assert_eq!(view_out.view.items[0].text, "你好");
            assert_eq!(view_out.view.items[1].text, "拟好");
            assert_eq!(
                usize::from(view_out.next_state.page_len),
                view_out.view.items.len()
            );
            assert_eq!(view_out.view.grid.digit_slots, 0..view_out.view.items.len());

            // 上屏：组合边界推进 memory_epoch 至 mem2.epoch() = 99
            let commit_out = step(
                &lex,
                &mem2,
                &view_out.next_state,
                InputEvent::Key {
                    intent: KeyIntent::Confirm,
                },
            );
            assert_eq!(
                commit_out
                    .host_tx
                    .as_ref()
                    .and_then(|tx| tx.commit_text.as_deref()),
                Some("你好")
            );
            assert!(commit_out.next_state.buffer.is_empty());
            assert_eq!(commit_out.next_state.memory_epoch, 99);
            assert!(commit_out.memory.iter().any(|d| matches!(
                d,
                MemoryDelta::LearnWord { word, .. } if word == "你好"
            )));
            assert_eq!(
                commit_out.next_state.rolling_cjk.iter().collect::<String>(),
                "你好"
            );
        }

        #[test]
        fn step_n10_pin_demote_and_stale_rev_discard() {
            let lex = MiniLexicon::sample();
            let mem = PinMemoryView {
                epoch: 3,
                pinned: "拟好".to_string(),
                demoted: "你好".to_string(),
            };
            let mut st = EditState::default();
            let mut last_out = None;
            for ch in "nihao".chars() {
                let out = step(
                    &lex,
                    &mem,
                    &st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                );
                st = out.next_state.clone();
                last_out = Some(out);
            }
            let out = last_out.unwrap();
            // N10：置顶词「拟好」居首位，降权词「你好」排在所有非降权候选之后
            assert_eq!(out.view.items[0].text, "拟好");
            assert_eq!(out.view.items.last().map(|c| c.text.as_str()), Some("你好"));

            // 过期 rev 的 CandidateOp 必须被静默丢弃且不递增 view_rev
            let stale = step(
                &lex,
                &mem,
                &st,
                InputEvent::CandidateOp {
                    rev: st.view_rev - 1,
                    index: 0,
                    op: CandidateOpKind::Click,
                },
            );
            assert!(stale.host_tx.is_none());
            assert!(stale.memory.is_empty());
            assert_eq!(stale.next_state, st);

            // 过期 rev 的 PreeditTap 同样静默丢弃
            let stale_tap = step(
                &lex,
                &mem,
                &st,
                InputEvent::PreeditTap {
                    rev: st.view_rev + 5,
                    grapheme_index: 1,
                },
            );
            assert_eq!(stale_tap.next_state, st);

            // 匹配 rev 的 PreeditTap 正常移动光标
            let valid_tap = step(
                &lex,
                &mem,
                &st,
                InputEvent::PreeditTap {
                    rev: st.view_rev,
                    grapheme_index: 2,
                },
            );
            assert_eq!(valid_tap.next_state.cursor, 2);
            assert_eq!(valid_tap.next_state.view_rev, st.view_rev + 1);
        }

        #[test]
        fn step_k4_buffer_overflow_arbitrary_length_and_manual_prefix_equivalence() {
            let lex = MiniLexicon::sample();
            let mem = EmptyMemoryView;

            // 场景 1：填满 128 字符（"nihao" 重复 + "zhongguo"...）后继续输入到 260 字符
            let long_input = "nihaozhongguoshijie".repeat(14); // 266 chars > 2 * BUFFER_CAPACITY
            let mut st = EditState::default();
            let mut auto_commits: Vec<String> = Vec::new();
            let mut overflow_events = 0usize;

            for (idx, ch) in long_input.chars().enumerate() {
                let before_len = st.buffer.len();
                let before_state = st.clone();
                let out = step(
                    &lex,
                    &mem,
                    &st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                );
                assert_n4_roundtrip(&out.next_state);
                assert!(
                    out.next_state.buffer.len() <= BUFFER_CAPACITY,
                    "step {idx}: buffer exceeded capacity"
                );
                if before_len == BUFFER_CAPACITY {
                    overflow_events += 1;
                    let committed = out
                        .host_tx
                        .as_ref()
                        .and_then(|tx| tx.commit_text.clone())
                        .expect("K4 overflow must atomically commit leading segment");
                    assert!(!committed.is_empty());
                    // 计算被自动消费的前缀长度：before_len - (after_len - 1)
                    let consumed = before_len + 1 - out.next_state.buffer.len();
                    assert!(consumed >= 1);
                    // 验证新字符未丢失且位于缓冲末尾
                    assert_eq!(out.next_state.buffer.last().copied(), Some(ch));

                    // K4 逐字等价验证：手动构造仅含前 consumed 字符的同上下文状态并按 Confirm
                    let mut manual_st = EditState {
                        mode: before_state.mode,
                        rolling_cjk: before_state.rolling_cjk.clone(),
                        memory_epoch: before_state.memory_epoch,
                        ..EditState::default()
                    };
                    for &p_ch in &before_state.buffer[..consumed] {
                        let _ = manual_st.buffer.push(p_ch);
                    }
                    manual_st.cursor = manual_st.buffer.len() as u8;
                    let manual_out = step(
                        &lex,
                        &mem,
                        &manual_st,
                        InputEvent::Key {
                            intent: KeyIntent::Confirm,
                        },
                    );
                    let manual_commit = manual_out
                        .host_tx
                        .as_ref()
                        .and_then(|tx| tx.commit_text.clone())
                        .unwrap_or_else(|| before_state.buffer[..consumed].iter().collect());
                    assert_eq!(
                        committed, manual_commit,
                        "K4 overflow commit must match manual prefix selection char-for-char"
                    );
                    auto_commits.push(committed);
                }
                st = out.next_state;
            }
            assert!(overflow_events > 0);
            assert!(!auto_commits.is_empty());

            // 场景 2：带组词栈（compose_stack）溢出优先上屏已冻结最前段
            let mut compose_st = EditState {
                in_compose: true,
                ..EditState::default()
            };
            let _ = compose_st.compose_stack.push(5); // "nihao"
            let _ = compose_st.compose_stack.push(8); // "zhongguo"
            for ch in "nihaozhongguo".chars() {
                let _ = compose_st.buffer.push(ch);
            }
            while compose_st.buffer.len() < BUFFER_CAPACITY {
                let _ = compose_st.buffer.push('a');
            }
            compose_st.cursor = compose_st.buffer.len() as u8;
            let comp_out = step(
                &lex,
                &mem,
                &compose_st,
                InputEvent::Key {
                    intent: KeyIntent::Char('b'),
                },
            );
            assert_eq!(
                comp_out
                    .host_tx
                    .as_ref()
                    .and_then(|tx| tx.commit_text.as_deref()),
                Some("你好")
            );
            assert_eq!(comp_out.next_state.buffer.len(), BUFFER_CAPACITY - 5 + 1);
            assert_eq!(comp_out.next_state.buffer.last().copied(), Some('b'));
            assert_eq!(comp_out.next_state.compose_stack.as_slice(), &[8]);
            assert!(comp_out.next_state.in_compose);

            // 场景 3：空词库下 160 字符连续输入不丢键、不 panic
            let mut empty_st = EditState::default();
            let mut drained = String::new();
            for i in 0..160u8 {
                let ch = (b'a' + (i % 26)) as char;
                let out = step(
                    &EmptyLexicon,
                    &EmptyMemoryView,
                    &empty_st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                );
                if let Some(c) = out.host_tx.as_ref().and_then(|tx| tx.commit_text.as_ref()) {
                    drained.push_str(c);
                }
                empty_st = out.next_state;
            }
            let remaining: String = empty_st.buffer.iter().collect();
            let reconstructed = alloc::format!("{drained}{remaining}");
            let expected: String = (0..160u8).map(|i| (b'a' + (i % 26)) as char).collect();
            assert_eq!(
                reconstructed, expected,
                "EmptyLexicon K4 overflow must drop zero keys"
            );
        }

        #[test]
        fn step_key_matches_classify_ref_and_is_lexicon_independent() {
            let cfg = ClassifyConfig::default();
            let lex_a = MiniLexicon::sample();
            let lex_b = EmptyLexicon;
            let mut st = EditState {
                page_len: 3,
                ..EditState::default()
            };
            let _ = st.buffer.push('n');
            let _ = st.buffer.push('i');
            st.cursor = 2;

            for key in [
                LogicalKey::Alpha(b'H'),
                LogicalKey::Digit(1),
                LogicalKey::Digit(5),
                LogicalKey::Space,
                LogicalKey::Backspace,
                LogicalKey::Return,
                LogicalKey::Escape,
                LogicalKey::Period,
                LogicalKey::PageDown,
                LogicalKey::Shift,
            ] {
                for mods in [Mods::NONE, Mods(Mods::SHIFT), Mods(Mods::CTRL)] {
                    let kev = ev(key, mods, CapsMode::Lower);
                    let (v_ref, _) = classify_ref(&cfg, &st, kev);
                    let (v_a, _) = step_key(&cfg, &lex_a, &EmptyMemoryView, &st, kev);
                    let (v_b, _) = step_key(&cfg, &lex_b, &EmptyMemoryView, &st, kev);
                    assert_eq!(v_a, v_ref);
                    assert_eq!(v_b, v_ref);
                    assert_eq!(v_a, v_b);
                }
            }
        }

        #[test]
        fn step_n11_secure_mode_and_special_modes() {
            let lex = MiniLexicon::sample();
            let mem = EmptyMemoryView;

            // 计算器 / 数字大写 / Unicode 特殊模式
            let mut st = EditState::default();
            for ch in "c12+34".chars() {
                st = step(
                    &lex,
                    &mem,
                    &st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                )
                .next_state;
            }
            assert_eq!(st.special, SpecialMode::Calculator);
            let calc_confirm = step(
                &lex,
                &mem,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Confirm,
                },
            );
            assert_eq!(
                calc_confirm
                    .host_tx
                    .as_ref()
                    .and_then(|tx| tx.commit_text.as_deref()),
                Some("46")
            );
            assert!(calc_confirm.memory.is_empty());

            let mut u_st = EditState::default();
            for ch in "U4e00".chars() {
                u_st = step(
                    &lex,
                    &mem,
                    &u_st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                )
                .next_state;
            }
            assert_eq!(u_st.special, SpecialMode::Unicode);
            let u_out = step(
                &lex,
                &mem,
                &u_st,
                InputEvent::Key {
                    intent: KeyIntent::Confirm,
                },
            );
            assert_eq!(
                u_out
                    .host_tx
                    .as_ref()
                    .and_then(|tx| tx.commit_text.as_deref()),
                Some("一")
            );

            // N11 安全输入框：切入 secure=true 必须清空 buffer 与 rolling_cjk，并阻断后续学习与 SurroundingSync
            let mut sec_st = EditState::default();
            for ch in "nihao".chars() {
                sec_st = step(
                    &lex,
                    &mem,
                    &sec_st,
                    InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    },
                )
                .next_state;
            }
            let _ = sec_st.rolling_cjk.push('你');
            let entered = step(
                &lex,
                &mem,
                &sec_st,
                InputEvent::ContextUpdate(ContextSignal {
                    secure: true,
                    ..ContextSignal::default()
                }),
            );
            assert!(entered.next_state.mode.contains(ModeBits::SECURE));
            assert!(entered.next_state.buffer.is_empty());
            assert!(entered.next_state.rolling_cjk.is_empty());
            assert!(entered.memory.is_empty());

            let sur = step(
                &lex,
                &mem,
                &entered.next_state,
                InputEvent::SurroundingSync {
                    before: "机密密码9".to_string(),
                    after: String::new(),
                },
            );
            assert!(sur.next_state.rolling_cjk.is_empty());
            assert!(!sur.next_state.punct.after_digit);

            // Focus 边界清理缓冲与滚动上文
            let mut foc_st = EditState::default();
            foc_st = step(
                &lex,
                &mem,
                &foc_st,
                InputEvent::Key {
                    intent: KeyIntent::Char('n'),
                },
            )
            .next_state;
            let focused = step(
                &lex,
                &mem,
                &foc_st,
                InputEvent::Focus {
                    gained: false,
                    process: ProcessId(7),
                },
            );
            assert!(focused.next_state.buffer.is_empty());
            assert!(focused.next_state.rolling_cjk.is_empty());
        }
    }
}
