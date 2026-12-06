//! 泰深输入法离线图编译器（S0.5-3：schema + config → `classify.bin` + 翻译验证器）。
//!
//! 本 crate 仅供离线构建与测试工具使用，严禁被任何运行时 crate 依赖（架构 §2.3）。

pub mod codegen;
pub mod platform;
pub mod schema;
pub mod tscg;

pub use codegen::{CompileStats, CompiledClassify, RuleTrace, compile_classify};
pub use platform::{PhysicalKey, TargetPlatform, physical_keys};
pub use schema::{CLASSIFY_RULE_SPEC, SchemaBundle};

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
}
