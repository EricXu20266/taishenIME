//! 泰深输入法离线图编译器（S0.5-3：schema + config → `classify.bin` + 翻译验证器）。
//!
//! 本 crate 仅供离线构建与测试工具使用，严禁被任何运行时 crate 依赖（架构 §2.3）。

pub mod codegen;
pub mod platform;
pub mod schema;
pub mod tscg;
pub mod verify;

pub use codegen::{CompileStats, CompiledClassify, RuleTrace, compile_classify};
pub use platform::{PhysicalKey, TargetPlatform, physical_keys};
pub use schema::{CLASSIFY_RULE_SPEC, SchemaBundle};
pub use verify::{
    VerificationMismatch, VerificationReport, compile_and_verify, standard_config_profiles,
};

/// 离线图编译器已落地（S0.5-3 完成），返回 `true`。
pub const fn compiler_ready() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::ClassifyConfig;

    #[test]
    fn compiler_is_ready_and_loads_all_schemas() {
        assert!(compiler_ready());
        let bundle = SchemaBundle::load_default().expect("schema bundle must load and validate");
        assert_eq!(bundle.classify.rule.len(), 26);
        assert_eq!(bundle.punct_fst.pair.len(), 10);
        assert_eq!(bundle.punct_fst.transition.len(), 31);
    }

    #[test]
    fn compiles_valid_compact_classify_bin_for_win_and_mac() {
        let bundle = SchemaBundle::load_default().unwrap();
        let configs = [
            ClassifyConfig::default(),
            ClassifyConfig {
                key_toggle_ascii_ctrl_space: true,
                key_toggle_ascii_shift: true,
                key_toggle_fullwidth: 1,
                key_toggle_punct: 1,
                key_toggle_traditional: b'T',
                page_comma_period: true,
                page_minus_equal: true,
                page_brackets: true,
                page_numpad: true,
                pair_punct: false,
            },
            ClassifyConfig {
                key_toggle_ascii_ctrl_space: false,
                key_toggle_ascii_shift: false,
                key_toggle_fullwidth: 0,
                key_toggle_punct: 0,
                key_toggle_traditional: 0,
                page_comma_period: false,
                page_minus_equal: false,
                page_brackets: false,
                page_numpad: false,
                pair_punct: true,
            },
        ];

        for platform in [TargetPlatform::Windows, TargetPlatform::MacOs] {
            for cfg in &configs {
                let compiled = compile_classify(&bundle, platform, cfg)
                    .expect("compile_classify must produce valid TSCG graph");
                assert!(
                    compiled.stats.dag_nodes <= tscg::MAX_DAG_NODES,
                    "DAG nodes {} exceeded 4096",
                    compiled.stats.dag_nodes
                );
                assert!(
                    compiled.stats.total_bytes < 8192,
                    "{} classify.bin 体积 {}B 超出 ISA-v1 8KB 预算（{} 个 DAG 节点）",
                    platform.as_str(),
                    compiled.stats.total_bytes,
                    compiled.stats.dag_nodes
                );
                let g = interp::load(&compiled.bytes).expect("interp::load must accept output");
                assert_eq!(g.content_hash(), compiled.stats.content_hash);
            }
        }
    }

    #[test]
    fn exhaustive_verify_windows_default() {
        let bundle = SchemaBundle::load_default().unwrap();
        let report = compile_and_verify(
            &bundle,
            TargetPlatform::Windows,
            "default",
            &ClassifyConfig::default(),
        )
        .expect("Windows default exhaustive verification must be 100% equivalent");
        assert!(report.total_checks > 10_000_000);
    }

    #[test]
    fn exhaustive_verify_windows_all_on_single_punct() {
        let bundle = SchemaBundle::load_default().unwrap();
        let (_, cfg) = standard_config_profiles()[1];
        let report = compile_and_verify(
            &bundle,
            TargetPlatform::Windows,
            "all_on_single_punct",
            &cfg,
        )
        .expect("Windows all_on_single_punct exhaustive verification must be 100% equivalent");
        assert!(report.total_checks > 10_000_000);
    }

    #[test]
    fn exhaustive_verify_macos_default() {
        let bundle = SchemaBundle::load_default().unwrap();
        let report = compile_and_verify(
            &bundle,
            TargetPlatform::MacOs,
            "default",
            &ClassifyConfig::default(),
        )
        .expect("macOS default exhaustive verification must be 100% equivalent");
        assert!(report.total_checks > 10_000_000);
    }

    #[test]
    fn exhaustive_verify_macos_all_on_single_punct() {
        let bundle = SchemaBundle::load_default().unwrap();
        let (_, cfg) = standard_config_profiles()[1];
        let report =
            compile_and_verify(&bundle, TargetPlatform::MacOs, "all_on_single_punct", &cfg).expect(
                "macOS all_on_single_punct exhaustive verification must be 100% equivalent",
            );
        assert!(report.total_checks > 10_000_000);
    }

    #[test]
    fn punct_fst_all_31_transitions_compile_and_evaluate() {
        use core_engine::{ClassifyKeyEvent, LogicalKey, classify_ref};
        use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, Mods, PunctState};
        use schema::parse_punct_guard;

        let bundle = SchemaBundle::load_default().unwrap();
        let keys = physical_keys(TargetPlatform::Windows);
        let cfg_pair = ClassifyConfig {
            pair_punct: true,
            ..ClassifyConfig::default()
        };
        let cfg_single = ClassifyConfig {
            pair_punct: false,
            ..ClassifyConfig::default()
        };
        let g_pair = interp::load(
            &compile_classify(&bundle, TargetPlatform::Windows, &cfg_pair)
                .unwrap()
                .bytes,
        )
        .unwrap();
        let g_single = interp::load(
            &compile_classify(&bundle, TargetPlatform::Windows, &cfg_single)
                .unwrap()
                .bytes,
        )
        .unwrap();

        for t in &bundle.punct_fst.transition {
            let guard = parse_punct_guard(t.guard.as_deref()).unwrap();
            let logical = match t.on.as_str() {
                "Period" => LogicalKey::Period,
                "Quote" => LogicalKey::Quote,
                "Comma" => LogicalKey::Comma,
                "Digit0" => LogicalKey::Digit(0),
                "Digit1" => LogicalKey::Digit(1),
                "Digit4" => LogicalKey::Digit(4),
                "Digit6" => LogicalKey::Digit(6),
                "Digit9" => LogicalKey::Digit(9),
                "LeftBracket" => LogicalKey::LeftBracket,
                "RightBracket" => LogicalKey::RightBracket,
                "Slash" => LogicalKey::Slash,
                "Semicolon" => LogicalKey::Semicolon,
                "Backslash" => LogicalKey::Backslash,
                "Backquote" => LogicalKey::Backquote,
                "Minus" => LogicalKey::Minus,
                other => panic!("unexpected punct_fst key `{other}`"),
            };
            let code = platform::codes_for(&keys, logical)[0];
            let mods = if t.shift {
                Mods(Mods::SHIFT)
            } else {
                Mods::NONE
            };
            let st = EditState {
                punct: PunctState {
                    double_quote_open: guard.double_quote_open.unwrap_or(false),
                    single_quote_open: guard.single_quote_open.unwrap_or(false),
                    after_digit: guard.after_digit.unwrap_or(false),
                },
                ..EditState::default()
            };
            let (cfg, graph) = match guard.pair_punct {
                Some(false) => (&cfg_single, &g_single),
                _ => (&cfg_pair, &g_pair),
            };
            let expected_intent = {
                let mut chars = t.out.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if t.caret_delta == 0 => Some(KeyIntent::Char(c)),
                    _ => None,
                }
            };
            let got = interp::key(graph, &st, code, mods, CapsMode::Lower);
            let ref_res = classify_ref(
                cfg,
                &st,
                ClassifyKeyEvent {
                    key: logical,
                    mods,
                    caps: CapsMode::Lower,
                },
            );
            assert_eq!(
                got,
                (KeyVerdict::EatAndStep, expected_intent),
                "punct_fst transition `{}` mismatch in interp",
                t.id
            );
            assert_eq!(
                got, ref_res,
                "punct_fst transition `{}` mismatch vs classify_ref",
                t.id
            );
        }
    }

    #[test]
    fn keypad_shift_equivalent_add_and_multiply_verified() {
        use core_engine::{ClassifyKeyEvent, LogicalKey, classify_ref};
        use protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, ModeBits, Mods};

        let bundle = SchemaBundle::load_default().unwrap();
        let cfg = ClassifyConfig {
            page_numpad: true,
            ..ClassifyConfig::default()
        };
        let compiled = compile_classify(&bundle, TargetPlatform::Windows, &cfg).unwrap();
        let graph = interp::load(&compiled.bytes).unwrap();

        // 1. 中文标点态：VK_ADD (0x6B) 与 VK_MULTIPLY (0x6A) 不按 Shift 也直接产出 '+' / '*'
        let st_cn = EditState::default();
        for &(vk, logical, ch) in &[
            (0x6Bu32, LogicalKey::KeypadAdd, '+'),
            (0x6Au32, LogicalKey::KeypadMultiply, '*'),
        ] {
            let mods = Mods(Mods::KEYPAD);
            let got = interp::key(&graph, &st_cn, vk, mods, CapsMode::Lower);
            let exp = classify_ref(
                &cfg,
                &st_cn,
                ClassifyKeyEvent {
                    key: logical,
                    mods,
                    caps: CapsMode::Lower,
                },
            );
            assert_eq!(got, (KeyVerdict::EatAndStep, Some(KeyIntent::Char(ch))));
            assert_eq!(got, exp);
        }

        // 2. 英文标点态 + 有候选 + page_numpad=true：VK_ADD 翻下一页，VK_SUBTRACT 翻上一页
        let mut st_en_p = EditState {
            page_len: 5,
            ..EditState::default()
        };
        st_en_p.mode.set(ModeBits::ASCII_PUNCT, true);
        let mods = Mods(Mods::KEYPAD);
        assert_eq!(
            interp::key(&graph, &st_en_p, 0x6B, mods, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PageNext))
        );
        assert_eq!(
            interp::key(&graph, &st_en_p, 0x6D, mods, CapsMode::Lower),
            (KeyVerdict::EatAndStep, Some(KeyIntent::PagePrev))
        );
    }

    #[test]
    fn verifier_detects_single_node_semantic_drift() {
        use core_engine::{ClassifyKeyEvent, LogicalKey, classify_ref};
        use protocol::{CapsMode, EditState, Mods};

        let bundle = SchemaBundle::load_default().unwrap();
        let cfg = ClassifyConfig::default();
        let mut compiled = compile_classify(&bundle, TargetPlatform::Windows, &cfg).unwrap();
        // 把首个 RET_EAT_STEP(ToggleAscii) 节点改写为 RET_PASS，并重算 content_hash
        let dag_off = u32::from_le_bytes(compiled.bytes[0x24..0x28].try_into().unwrap()) as usize;
        let dag_len = u32::from_le_bytes(compiled.bytes[0x28..0x2C].try_into().unwrap()) as usize;
        let target_imm = tscg::encode_intent(protocol::KeyIntent::ToggleAscii);
        let mut patched = false;
        for i in 0..dag_len {
            let off = dag_off + i * tscg::DAG_NODE_SIZE;
            let op = compiled.bytes[off];
            let imm = u32::from_le_bytes(compiled.bytes[off + 2..off + 6].try_into().unwrap());
            if op == tscg::OP_RET_EAT_STEP && imm == target_imm {
                compiled.bytes[off] = tscg::OP_RET_PASS;
                compiled.bytes[off + 2..off + 6].copy_from_slice(&0u32.to_le_bytes());
                patched = true;
                break;
            }
        }
        assert!(patched, "must find ToggleAscii terminal node to mutate");
        let new_hash = tscg::sha256_128(&compiled.bytes[tscg::HASH_COVERAGE_OFFSET..]);
        compiled.bytes[0x0C..0x1C].copy_from_slice(&new_hash);

        let g = interp::load(&compiled.bytes).expect("mutated graph is still valid TSCG");
        let st = EditState::default();
        let got = interp::key(&g, &st, 0x20, Mods(Mods::CTRL), CapsMode::Lower);
        let exp = classify_ref(
            &cfg,
            &st,
            ClassifyKeyEvent {
                key: LogicalKey::Space,
                mods: Mods(Mods::CTRL),
                caps: CapsMode::Lower,
            },
        );
        assert_ne!(got, exp, "mutated graph must diverge from classify_ref");
    }

    #[test]
    fn runtime_windows_classify_bin_matches_compiler_byte_for_byte() {
        use protocol::{CapsMode, EditState, ModeBits, Mods, SpecialMode};

        let bundle = SchemaBundle::load_default().unwrap();
        let mut extra_configs: Vec<ClassifyConfig> =
            standard_config_profiles().iter().map(|&(_, c)| c).collect();
        extra_configs.push(ClassifyConfig {
            key_toggle_traditional: b'A',
            page_comma_period: true,
            page_brackets: true,
            page_numpad: true,
            pair_punct: false,
            ..ClassifyConfig::default()
        });
        extra_configs.push(ClassifyConfig {
            key_toggle_traditional: b'Z',
            key_toggle_ascii_ctrl_space: false,
            key_toggle_fullwidth: 0,
            key_toggle_punct: 0,
            page_minus_equal: false,
            ..ClassifyConfig::default()
        });

        for cfg in &extra_configs {
            let compiled = compile_classify(&bundle, TargetPlatform::Windows, cfg).unwrap();
            let rt_bytes = runtime::compile_windows_classify_bin(cfg).unwrap();
            assert_eq!(
                rt_bytes, compiled.bytes,
                "runtime::compile_windows_classify_bin 必须与 compiler::compile_classify 逐字节一致"
            );

            // 同步校验 runtime::classify_windows_key_sync 与 interp::key 一致
            let graph = interp::load(&rt_bytes).unwrap();
            let mut st = EditState {
                page_len: 5,
                special: SpecialMode::Calculator,
                ..EditState::default()
            };
            st.mode.set(ModeBits::VIM_APP, true);
            for &(code, mods) in &[
                (0x1Bu32, Mods::NONE),
                (0x20, Mods(Mods::CTRL)),
                (0x6B, Mods(Mods::KEYPAD)),
                (0x6A, Mods(Mods::KEYPAD)),
                (0xBE, Mods::NONE),
                (b'A' as u32, Mods::NONE),
                (b'3' as u32, Mods::NONE),
            ] {
                let g_res = interp::key(&graph, &st, code, mods, CapsMode::Lower);
                let s_res =
                    runtime::classify_windows_key_sync(cfg, &st, code, mods, CapsMode::Lower);
                assert_eq!(g_res, s_res);
            }
        }
    }
}
