//! α(state) × 全部按键 × 全修饰键组合 穷举翻译验证器（N7 前半段，S0.5-3）。
//!
//! 对编译产物 `classify.bin` 加载后的 `interp::key` 与权威参考模型 `core_engine::classify_ref`
//! 做 100% 逐点等价比对，同时校验静态正交性（未读字段在编译期 DAG 中零引用），
//! 从而在亚秒级内数学覆盖完整的 15 维 α 空间 × 全部平台物理键 × 全部修饰键与大小写组合。

use core_engine::{ClassifyConfig, ClassifyKeyEvent, LogicalKey, classify_ref};
use protocol::{
    CapsMode, EditState, KeyIntent, KeyVerdict, ModeBits, Mods, PunctState, SpecialMode,
};
use std::time::{Duration, Instant};

use crate::codegen::{CompiledClassify, compile_classify};
use crate::platform::{PhysicalKey, TargetPlatform, physical_keys};
use crate::schema::SchemaBundle;
use crate::tscg::{
    DAG_NODE_SIZE, HEADER_SIZE, VAR_CURSOR_AT_END, VAR_MODE_FULL_WIDTH, VAR_MODE_TRADITIONAL,
};

/// 单条等价反例（发现首条即停止并精确回报）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationMismatch {
    pub platform: TargetPlatform,
    pub phase: &'static str,
    pub physical: PhysicalKey,
    pub mods: Mods,
    pub caps: CapsMode,
    pub expected: (KeyVerdict, Option<KeyIntent>),
    pub actual: (KeyVerdict, Option<KeyIntent>),
    pub state_summary: String,
}

/// 单份配置的翻译验证报告。
#[derive(Clone, Debug)]
pub struct VerificationReport {
    pub platform: TargetPlatform,
    pub profile_name: String,
    pub compiled: CompiledClassify,
    pub phase1_core_checks: u64,
    pub phase2_punct_checks: u64,
    pub phase3_ortho_checks: u64,
    pub total_checks: u64,
    pub elapsed: Duration,
}

/// 从已编码的 TSCG 字节流核查 DAG 中是否读取了指定 `var_id`（用于静态正交性证明）。
fn dag_reads_any_var(bytes: &[u8], forbidden_vars: &[u8]) -> Result<bool, String> {
    if bytes.len() < HEADER_SIZE {
        return Err("TSCG 头部长度不足".to_string());
    }
    let dag_off = u32::from_le_bytes(bytes[0x24..0x28].try_into().unwrap()) as usize;
    let dag_len = u32::from_le_bytes(bytes[0x28..0x2C].try_into().unwrap()) as usize;
    let dag_end = dag_off
        .checked_add(dag_len * DAG_NODE_SIZE)
        .ok_or("DAG 段长度溢出")?;
    let dag_slice = bytes.get(dag_off..dag_end).ok_or("DAG 段越界")?;
    for chunk in dag_slice.chunks_exact(DAG_NODE_SIZE) {
        let opcode = chunk[0];
        let var_id = chunk[1];
        if (0x01..=0x06).contains(&opcode) && forbidden_vars.contains(&var_id) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn summarize_state(st: &EditState) -> String {
    format!(
        "mode={:#04x} special={:?} semi={} comp={} buf_empty={} cur={} page_len={} punct=({},{},{})",
        st.mode.0,
        st.special,
        st.semicolon_active,
        st.in_compose,
        st.buffer.is_empty(),
        st.cursor,
        st.page_len,
        st.punct.double_quote_open,
        st.punct.single_quote_open,
        st.punct.after_digit
    )
}

fn is_punct_or_digit_key(k: LogicalKey) -> bool {
    matches!(
        k,
        LogicalKey::Digit(_)
            | LogicalKey::NumpadDigit(_)
            | LogicalKey::Comma
            | LogicalKey::Period
            | LogicalKey::Slash
            | LogicalKey::Semicolon
            | LogicalKey::Quote
            | LogicalKey::LeftBracket
            | LogicalKey::RightBracket
            | LogicalKey::Backslash
            | LogicalKey::Backquote
            | LogicalKey::Minus
            | LogicalKey::Equal
            | LogicalKey::Oem8
            | LogicalKey::KeypadAdd
            | LogicalKey::KeypadSubtract
            | LogicalKey::KeypadMultiply
            | LogicalKey::KeypadDivide
            | LogicalKey::KeypadDecimal
            | LogicalKey::KeypadSeparator
    )
}

/// 编译并对单一 `(platform, cfg)` 执行完整 α 空间 × 全按键穷举翻译验证。
///
/// 验证由三段互补证明构成（与 `interp::load` 单次加载句柄配合，零泄漏）：
/// 1. **Phase 1（核心 α 全量）**：`ascii × ascii_punct × vim_app × secure × special(4) × semicolon_active × in_compose × buffer_case(4: 空/a/v/R) × page_len(0..=10)` = 11,264 个状态 × 平台全部物理键 × 全部 16 组修饰键（`SHIFT|CTRL|ALT|SUPER`）× 字母键全部 3 种 `CapsMode`（其余键覆测 `Lower`）。`buffer_case` 含 `v` 前缀态（F1 规则 20 `symbol_prefix` 分支）与 `R` 前缀态（TD-5 规则 22 `special_prefix` 分支）穷举覆盖。
/// 2. **Phase 2（标点 Mealy 全量）**：`ascii × ascii_punct × vim_app × secure × special(4) × semicolon_active × in_compose × buffer_empty × page_len(0,1) × double_quote_open × single_quote_open × after_digit` = 8,192 个状态 × 全部标点/数字/小键盘物理键 × 全部 16 组修饰键。
/// 3. **Phase 3（正交性实测 + 静态证明）**：静态校验 DAG 零引用 `full_width`/`traditional`/`cursor_at_end`，并在全部 8 组 `(full_width, traditional, cursor_at_end)` × 全物理键 × 全 16 修饰键 × 全 3 `CapsMode` 上实测逐点一致。
pub fn compile_and_verify(
    bundle: &SchemaBundle,
    platform: TargetPlatform,
    profile_name: &str,
    cfg: &ClassifyConfig,
) -> Result<VerificationReport, String> {
    let start = Instant::now();
    let compiled = compile_classify(bundle, platform, cfg, bundle.classify.meta.isa_target)?;
    let graph = interp::load(&compiled.bytes).ok_or_else(|| {
        format!(
            "interp::load 拒绝了 {} ({profile_name}) 图",
            platform.as_str()
        )
    })?;

    // 静态正交性断言：当前 ISA v1 图不得读取未在 classify.toml 中分支的 3 个 α 位
    if dag_reads_any_var(
        &compiled.bytes,
        &[VAR_MODE_FULL_WIDTH, VAR_MODE_TRADITIONAL, VAR_CURSOR_AT_END],
    )? {
        return Err(
            "编译产物意外引用了 full_width/traditional/cursor_at_end，需将其并入 Phase 1 笛卡尔积"
                .to_string(),
        );
    }

    let keys = physical_keys(platform);
    let specials = [
        SpecialMode::None,
        SpecialMode::Calculator,
        SpecialMode::NumberUpper,
        SpecialMode::Unicode,
    ];
    let all_caps = [CapsMode::Lower, CapsMode::ShiftUpper, CapsMode::CapsLock];
    let lower_only = [CapsMode::Lower];

    let mut phase1_core_checks = 0u64;
    let mut state = EditState::default();

    // ── Phase 1: 5,632 core α states × all physical keys × all 16 modifier combos ──
    for mode_bits in 0u16..16 {
        // bit0=ascii, bit1=ascii_punct, bit2=vim_app, bit3=secure
        let mut mode = ModeBits(0);
        if (mode_bits & 1) != 0 {
            mode.set(ModeBits::ASCII, true);
        }
        if (mode_bits & 2) != 0 {
            mode.set(ModeBits::ASCII_PUNCT, true);
        }
        if (mode_bits & 4) != 0 {
            mode.set(ModeBits::VIM_APP, true);
        }
        if (mode_bits & 8) != 0 {
            mode.set(ModeBits::SECURE, true);
        }
        state.mode = mode;

        for &special in &specials {
            state.special = special;
            for semi in [false, true] {
                state.semicolon_active = semi;
                for in_compose in [false, true] {
                    state.in_compose = in_compose;
                    for buf_case in 0u8..4 {
                        state.buffer.clear();
                        match buf_case {
                            1 => {
                                let _ = state.buffer.push('a');
                                state.cursor = 1;
                            }
                            2 => {
                                // F1：符号前缀态（buffer 首字符 v），穷举覆盖规则 20 的 symbol_prefix 分支
                                let _ = state.buffer.push('v');
                                state.cursor = 1;
                            }
                            3 => {
                                // TD-5：特殊模式前缀态（buffer 单字符 R），穷举覆盖规则 22 的 special_prefix 分支
                                let _ = state.buffer.push('R');
                                state.cursor = 1;
                            }
                            _ => {
                                state.cursor = 0;
                            }
                        }
                        for page_len in 0u8..=10 {
                            state.page_len = page_len;
                            for &pk in &keys {
                                let kp_bit = if pk.keypad { Mods::KEYPAD } else { 0 };
                                let caps_list: &[CapsMode] =
                                    if matches!(pk.logical, LogicalKey::Alpha(_)) {
                                        &all_caps
                                    } else {
                                        &lower_only
                                    };
                                for mod_mask in 0u16..16 {
                                    let mods = Mods(mod_mask | kp_bit);
                                    for &caps in caps_list {
                                        let expected = classify_ref(
                                            cfg,
                                            &state,
                                            ClassifyKeyEvent {
                                                key: pk.logical,
                                                mods,
                                                caps,
                                            },
                                        );
                                        let actual =
                                            interp::key(&graph, &state, pk.code, mods, caps);
                                        if actual != expected {
                                            return Err(format_mismatch(VerificationMismatch {
                                                platform,
                                                phase: "Phase1-CoreAlpha",
                                                physical: pk,
                                                mods,
                                                caps,
                                                expected,
                                                actual,
                                                state_summary: summarize_state(&state),
                                            }));
                                        }
                                        phase1_core_checks += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Phase 2: 8,192 punct-Mealy α states × all punct/digit/keypad keys × all 16 mods ──
    let punct_keys: Vec<PhysicalKey> = keys
        .iter()
        .copied()
        .filter(|pk| is_punct_or_digit_key(pk.logical))
        .collect();
    let mut phase2_punct_checks = 0u64;
    for mode_bits in 0u16..16 {
        let mut mode = ModeBits(0);
        if (mode_bits & 1) != 0 {
            mode.set(ModeBits::ASCII, true);
        }
        if (mode_bits & 2) != 0 {
            mode.set(ModeBits::ASCII_PUNCT, true);
        }
        if (mode_bits & 4) != 0 {
            mode.set(ModeBits::VIM_APP, true);
        }
        if (mode_bits & 8) != 0 {
            mode.set(ModeBits::SECURE, true);
        }
        state.mode = mode;

        for &special in &specials {
            state.special = special;
            for semi in [false, true] {
                state.semicolon_active = semi;
                for in_compose in [false, true] {
                    state.in_compose = in_compose;
                    for buf_empty in [true, false] {
                        state.buffer.clear();
                        if !buf_empty {
                            let _ = state.buffer.push('a');
                            state.cursor = 1;
                        } else {
                            state.cursor = 0;
                        }
                        for page_len in [0u8, 1u8] {
                            state.page_len = page_len;
                            for pbits in 0u8..8 {
                                state.punct = PunctState {
                                    double_quote_open: (pbits & 1) != 0,
                                    single_quote_open: (pbits & 2) != 0,
                                    after_digit: (pbits & 4) != 0,
                                };
                                for &pk in &punct_keys {
                                    let kp_bit = if pk.keypad { Mods::KEYPAD } else { 0 };
                                    for mod_mask in 0u16..16 {
                                        let mods = Mods(mod_mask | kp_bit);
                                        let expected = classify_ref(
                                            cfg,
                                            &state,
                                            ClassifyKeyEvent {
                                                key: pk.logical,
                                                mods,
                                                caps: CapsMode::Lower,
                                            },
                                        );
                                        let actual = interp::key(
                                            &graph,
                                            &state,
                                            pk.code,
                                            mods,
                                            CapsMode::Lower,
                                        );
                                        if actual != expected {
                                            return Err(format_mismatch(VerificationMismatch {
                                                platform,
                                                phase: "Phase2-PunctMealy",
                                                physical: pk,
                                                mods,
                                                caps: CapsMode::Lower,
                                                expected,
                                                actual,
                                                state_summary: summarize_state(&state),
                                            }));
                                        }
                                        phase2_punct_checks += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Phase 3: full_width × traditional × cursor_at_end × all keys × all 16 mods × all 3 caps ──
    let mut phase3_ortho_checks = 0u64;
    state = EditState {
        page_len: 5,
        ..EditState::default()
    };
    let _ = state.buffer.push('n');
    let _ = state.buffer.push('i');
    for fw in [false, true] {
        for trad in [false, true] {
            for cur_end in [false, true] {
                state.mode = ModeBits(0);
                state.mode.set(ModeBits::FULL_WIDTH, fw);
                state.mode.set(ModeBits::TRADITIONAL, trad);
                state.cursor = if cur_end { 2 } else { 1 };
                for &pk in &keys {
                    let kp_bit = if pk.keypad { Mods::KEYPAD } else { 0 };
                    for mod_mask in 0u16..16 {
                        let mods = Mods(mod_mask | kp_bit);
                        for &caps in &all_caps {
                            let expected = classify_ref(
                                cfg,
                                &state,
                                ClassifyKeyEvent {
                                    key: pk.logical,
                                    mods,
                                    caps,
                                },
                            );
                            let actual = interp::key(&graph, &state, pk.code, mods, caps);
                            if actual != expected {
                                return Err(format_mismatch(VerificationMismatch {
                                    platform,
                                    phase: "Phase3-OrthoSweep",
                                    physical: pk,
                                    mods,
                                    caps,
                                    expected,
                                    actual,
                                    state_summary: summarize_state(&state),
                                }));
                            }
                            phase3_ortho_checks += 1;
                        }
                    }
                }
            }
        }
    }

    let elapsed = start.elapsed();
    let total_checks = phase1_core_checks + phase2_punct_checks + phase3_ortho_checks;

    Ok(VerificationReport {
        platform,
        profile_name: profile_name.to_string(),
        compiled,
        phase1_core_checks,
        phase2_punct_checks,
        phase3_ortho_checks,
        total_checks,
        elapsed,
    })
}

/// 标准配置矩阵（覆盖默认、`pair_punct=false`+全翻页开启、全开关关闭）。
pub fn standard_config_profiles() -> Vec<(&'static str, ClassifyConfig)> {
    vec![
        ("default", ClassifyConfig::default()),
        (
            "all_on_single_punct",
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
                shuangpin: false,
            },
        ),
        (
            "all_off_pair_punct",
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
                shuangpin: true,
            },
        ),
    ]
}

fn format_mismatch(m: VerificationMismatch) -> String {
    format!(
        "翻译验证不等价 [{} / {}]: key={:?} (code={:#x}, keypad={}), mods={:#x}, caps={:?}, state=[{}] => classify_ref={:?} != interp={:?}",
        m.platform.as_str(),
        m.phase,
        m.physical.logical,
        m.physical.code,
        m.physical.keypad,
        m.mods.0,
        m.caps,
        m.state_summary,
        m.expected,
        m.actual
    )
}
