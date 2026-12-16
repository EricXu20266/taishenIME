//! `classify.bin`（ISA v1 TSCG）离线编译器。
//!
//! 消费 `crates/schema/{classify.toml, punct_fst.toml, keymaps/*.toml, settings.toml}` 与
//! `ClassifyConfig`，编译期特化配置开关并产出可通过 `interp::load()` 校验的紧凑二进制图。
//!
//! C3：DAG / Mealy / TSCG 二进制编码统一收敛至 `crates/classify_dag`（与 runtime 共享单源，
//! 消除双实现漂移源）；本模块保留 TOML 加载与全空间验证入口。

use core_engine::ClassifyConfig;

use crate::platform::{TargetPlatform, physical_keys};
use crate::schema::{CLASSIFY_RULE_SPEC, KeymapSchema, PunctFstSchema, SchemaBundle};
use crate::tscg::{KeymapRecord, MealyRecord, StrPoolBuilder, emit_tscg};
use classify_dag::mealy::{
    KeymapBindInput, PunctTransitionInput, build_keymap_records, build_mealy_records,
};
use classify_dag::{PhysicalKey as DagPhysicalKey, build_rule_dag};

/// 编译统计信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileStats {
    pub platform: TargetPlatform,
    pub total_bytes: usize,
    pub keymap_entries: usize,
    pub dag_nodes: usize,
    pub mealy_entries: usize,
    pub strpool_bytes: usize,
    pub content_hash: [u8; 16],
}

/// 单条规则到历史 C++ 行号的追踪记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleTrace {
    pub index: usize,
    pub id: &'static str,
    pub cpp_ref: &'static str,
    pub active_in_config: bool,
}

/// 完整编译产物。
#[derive(Clone, Debug)]
pub struct CompiledClassify {
    pub bytes: Vec<u8>,
    pub stats: CompileStats,
    pub rule_traces: Vec<RuleTrace>,
}

/// 将 `keymaps/*.toml` 编译为排序后的 `KeymapRecord` 列表（按 `when_setting` 特化）。
fn compile_keymap(
    schema: &KeymapSchema,
    cfg: &ClassifyConfig,
) -> Result<Vec<KeymapRecord>, String> {
    let mod_refs: Vec<Vec<&str>> = schema
        .bind
        .iter()
        .map(|b| b.mods.iter().map(String::as_str).collect())
        .collect();
    let binds: Vec<KeymapBindInput> = schema
        .bind
        .iter()
        .zip(mod_refs.iter())
        .map(|(b, mods)| KeymapBindInput {
            code: b.code,
            keypad: b.keypad,
            mods,
            intent: &b.intent,
            when_setting: b.when_setting.as_deref(),
        })
        .collect();
    build_keymap_records(&binds, cfg)
}

/// 将 `punct_fst.toml`（按 `cfg.pair_punct` 编译期特化）与半角直出/小键盘符号表编译为 Mealy 表。
fn compile_mealy(
    punct_fst: &PunctFstSchema,
    cfg: &ClassifyConfig,
    strpool: &mut StrPoolBuilder,
) -> Result<Vec<MealyRecord>, String> {
    let transitions: Vec<PunctTransitionInput> = punct_fst
        .transition
        .iter()
        .map(|t| PunctTransitionInput {
            on: &t.on,
            shift: t.shift,
            guard: t.guard.as_deref(),
            out: &t.out,
            caret_delta: t.caret_delta,
            toggle_double_quote: t.toggle_double_quote,
            toggle_single_quote: t.toggle_single_quote,
            set_after_digit: t.set_after_digit,
        })
        .collect();
    build_mealy_records(&transitions, cfg, strpool)
}

fn build_rule_traces(cfg: &ClassifyConfig) -> Vec<RuleTrace> {
    CLASSIFY_RULE_SPEC
        .iter()
        .enumerate()
        .map(|(index, &(id, cpp_ref))| {
            let active_in_config = match id {
                "pre_toggle_ascii_ctrl_space" => cfg.key_toggle_ascii_ctrl_space,
                "pre_toggle_fullwidth" => cfg.key_toggle_fullwidth == 1,
                "pre_toggle_punct" => cfg.key_toggle_punct == 1,
                "pre_toggle_traditional" => cfg.key_toggle_traditional.is_ascii_uppercase(),
                "page_comma_period" => cfg.page_comma_period,
                "page_minus_equal_or_numpad" => cfg.page_minus_equal || cfg.page_numpad,
                "page_brackets" => cfg.page_brackets,
                _ => true,
            };
            RuleTrace {
                index,
                id,
                cpp_ref,
                active_in_config,
            }
        })
        .collect()
}

/// 将全套 schema 与给定配置编译为 `classify.bin`（TSCG ISA v1）。
pub fn compile_classify(
    bundle: &SchemaBundle,
    platform: TargetPlatform,
    cfg: &ClassifyConfig,
    isa_version: u16,
) -> Result<CompiledClassify, String> {
    let keymap_schema = match platform {
        TargetPlatform::Windows => &bundle.keymap_win,
        TargetPlatform::MacOs => &bundle.keymap_mac,
    };
    let keys = physical_keys(platform);
    let keymap = compile_keymap(keymap_schema, cfg)?;
    let mut strpool = StrPoolBuilder::new();
    let mealy = compile_mealy(&bundle.punct_fst, cfg, &mut strpool)?;
    let dag_keys: Vec<DagPhysicalKey> = keys
        .iter()
        .map(|k| DagPhysicalKey {
            code: k.code,
            logical: k.logical,
        })
        .collect();
    let dag = build_rule_dag(&dag_keys, cfg)?;
    let bytes = emit_tscg(&keymap, &dag, &mealy, strpool.as_bytes(), isa_version)?;

    // 编译后即刻由真实 interp::load 校验（确保任何编译产物 100% 合法）
    let loaded = interp::load(&bytes).ok_or_else(|| {
        format!(
            "compiler 产出的 {} classify.bin 未通过 interp::load 校验",
            platform.as_str()
        )
    })?;

    let stats = CompileStats {
        platform,
        total_bytes: bytes.len(),
        keymap_entries: keymap.len(),
        dag_nodes: dag.len(),
        mealy_entries: mealy.len(),
        strpool_bytes: strpool.as_bytes().len(),
        content_hash: loaded.content_hash(),
    };

    Ok(CompiledClassify {
        bytes,
        stats,
        rule_traces: build_rule_traces(cfg),
    })
}
