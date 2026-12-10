//! 排序参数外置（`tuning.json`，审计报告 §4.9）。
//!
//! 1. **范围钳制**：每个字段有合法区间，越界取边界并记录日志；
//! 2. **缺省回退**：文件缺失 / 解析失败 / 字段缺失 → 内置默认值，不 panic；
//! 3. **不做热更新**：进程内首次读取后固定，保证复现性。

use std::path::PathBuf;
use std::sync::OnceLock;

use core_engine::DecodeOptions;

use crate::log_sink;
use crate::protocol::BASELINE_RANKING_WEIGHTS;

const DEFAULT_CREDIBLE_EXACT_FREQ: u32 = 1600;
const DEFAULT_LOW_FREQ_CUTOFF: u32 = 260;
const DEFAULT_BIGRAM_MIN_COUNT: u32 = 2;

/// 影响候选顺序的可调参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub context_weight_cap: u32,
    pub context_builtin_weight: u32,
    pub context_file_weight: u32,
    pub context_prior_max_weight: u32,
    pub learned_context_cap: usize,
    pub demote_position: usize,
    pub cluster_slot_limit: usize,
    pub sentence_delta_limit_q20: i64,
    pub sentence_abbrev_delta_limit_q20: i64,
    pub abbrev_penalty_q20: i64,
    pub edit_cost_q20: i64,
    pub low_freq_penalty_q20: i64,
    pub two_char_strong_score_q20: i64,
    pub two_char_margin_score_q20: i64,
    pub credible_exact_freq: u32,
    pub low_freq_cutoff: u32,
    pub bigram_min_count: u32,
    pub english_prefix_demote_oov: u32,
    pub sentence_lm_floor_q20: i64,
    pub neural_lm_weight_milli: i64,
    pub neural_rerank_top_n: usize,
    pub neural_beam_width: usize,
    pub neural_sentence_lm_floor_q20: i64,
}

impl Default for Tuning {
    fn default() -> Self {
        let a = BASELINE_RANKING_WEIGHTS;
        Self {
            context_weight_cap: 20,
            context_builtin_weight: 32,
            context_file_weight: 12,
            context_prior_max_weight: 6,
            learned_context_cap: 8,
            demote_position: 10,
            cluster_slot_limit: 2,
            sentence_delta_limit_q20: a.sentence_delta_limit_q20,
            sentence_abbrev_delta_limit_q20: a.sentence_abbrev_delta_limit_q20,
            abbrev_penalty_q20: a.abbrev_penalty_q20,
            edit_cost_q20: a.edit_cost_q20,
            low_freq_penalty_q20: a.low_freq_penalty_q20,
            two_char_strong_score_q20: a.two_char_strong_score_q20,
            two_char_margin_score_q20: a.two_char_margin_score_q20,
            credible_exact_freq: DEFAULT_CREDIBLE_EXACT_FREQ,
            low_freq_cutoff: DEFAULT_LOW_FREQ_CUTOFF,
            bigram_min_count: DEFAULT_BIGRAM_MIN_COUNT,
            english_prefix_demote_oov: 2,
            sentence_lm_floor_q20: a.sentence_lm_floor_q20,
            neural_lm_weight_milli: a.neural_lm_weight_milli,
            neural_rerank_top_n: 16,
            neural_beam_width: 12,
            neural_sentence_lm_floor_q20: a.neural_sentence_lm_floor_q20,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    Int,
    Signed,
}

struct FieldSpec {
    key: &'static str,
    kind: FieldKind,
    min_schema: u64,
    min: i64,
    max: i64,
    default: i64,
}

const FIELDS: &[FieldSpec] = &[
    FieldSpec {
        key: "context_weight_cap",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1,
        max: 100,
        default: 20,
    },
    FieldSpec {
        key: "context_builtin_weight",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 0,
        max: 1000,
        default: 32,
    },
    FieldSpec {
        key: "context_file_weight",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 0,
        max: 1000,
        default: 12,
    },
    FieldSpec {
        key: "context_prior_max_weight",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 0,
        max: 1000,
        default: 6,
    },
    FieldSpec {
        key: "learned_context_cap",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1,
        max: 1000,
        default: 8,
    },
    FieldSpec {
        key: "demote_position",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1,
        max: 100,
        default: 10,
    },
    FieldSpec {
        key: "cluster_slot_limit",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1,
        max: 5,
        default: 2,
    },
    FieldSpec {
        key: "sentence_delta_limit_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: 0,
        max: 20_971_520,
        default: BASELINE_RANKING_WEIGHTS.sentence_delta_limit_q20,
    },
    FieldSpec {
        key: "sentence_abbrev_delta_limit_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: 0,
        max: 20_971_520,
        default: BASELINE_RANKING_WEIGHTS.sentence_abbrev_delta_limit_q20,
    },
    FieldSpec {
        key: "abbrev_penalty_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: 0,
        max: 31_457_280,
        default: BASELINE_RANKING_WEIGHTS.abbrev_penalty_q20,
    },
    FieldSpec {
        key: "edit_cost_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: 0,
        max: 31_457_280,
        default: BASELINE_RANKING_WEIGHTS.edit_cost_q20,
    },
    FieldSpec {
        key: "low_freq_penalty_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: 0,
        max: 20_971_520,
        default: BASELINE_RANKING_WEIGHTS.low_freq_penalty_q20,
    },
    FieldSpec {
        key: "two_char_strong_score_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: -41_943_040,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.two_char_strong_score_q20,
    },
    FieldSpec {
        key: "two_char_margin_score_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: -41_943_040,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.two_char_margin_score_q20,
    },
    FieldSpec {
        key: "credible_exact_freq",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0,
        max: 10000,
        default: DEFAULT_CREDIBLE_EXACT_FREQ as i64,
    },
    FieldSpec {
        key: "low_freq_cutoff",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0,
        max: 5000,
        default: DEFAULT_LOW_FREQ_CUTOFF as i64,
    },
    FieldSpec {
        key: "bigram_min_count",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 1,
        max: 100,
        default: DEFAULT_BIGRAM_MIN_COUNT as i64,
    },
    FieldSpec {
        key: "english_prefix_demote_oov",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0,
        max: 2,
        default: 0,
    },
    FieldSpec {
        key: "sentence_lm_floor_q20",
        kind: FieldKind::Signed,
        min_schema: 2,
        min: -62_914_560,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.sentence_lm_floor_q20,
    },
    FieldSpec {
        key: "neural_lm_weight_milli",
        kind: FieldKind::Signed,
        min_schema: 3,
        min: 0,
        max: 10_000,
        default: BASELINE_RANKING_WEIGHTS.neural_lm_weight_milli,
    },
    FieldSpec {
        key: "neural_rerank_top_n",
        kind: FieldKind::Int,
        min_schema: 3,
        min: 1,
        max: 64,
        default: 16,
    },
    FieldSpec {
        key: "neural_beam_width",
        kind: FieldKind::Int,
        min_schema: 3,
        min: 4,
        max: 64,
        default: 12,
    },
    FieldSpec {
        key: "neural_sentence_lm_floor_q20",
        kind: FieldKind::Signed,
        min_schema: 3,
        min: -62_914_560,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.neural_sentence_lm_floor_q20,
    },
];

impl Tuning {
    /// 将本调参表以纯定点整数注入 `DecodeOptions`（支持 `TS_BEAM_WIDTH` 环境变量覆盖）。
    pub fn apply_to_decode_options(&self, mut opts: DecodeOptions) -> DecodeOptions {
        opts.context_weight_cap = self.context_weight_cap;
        opts.context_builtin_weight = self.context_builtin_weight;
        opts.cluster_slot_limit = self.cluster_slot_limit.clamp(1, 5) as u8;
        opts.sentence_delta_limit_q20 = self.sentence_delta_limit_q20;
        opts.sentence_abbrev_delta_limit_q20 = self.sentence_abbrev_delta_limit_q20;
        opts.abbrev_penalty_q20 = self.abbrev_penalty_q20;
        opts.edit_cost_q20 = self.edit_cost_q20;
        opts.low_freq_penalty_q20 = self.low_freq_penalty_q20;
        opts.two_char_strong_score_q20 = self.two_char_strong_score_q20;
        opts.two_char_margin_score_q20 = self.two_char_margin_score_q20;
        opts.credible_exact_freq = self.credible_exact_freq;
        opts.low_freq_cutoff = self.low_freq_cutoff;
        opts.bigram_min_count = self.bigram_min_count;
        opts.english_prefix_demote_oov = self.english_prefix_demote_oov;
        opts.sentence_lm_floor_q20 = self.sentence_lm_floor_q20;
        opts.neural_lm_weight_milli = self.neural_lm_weight_milli;
        opts.neural_rerank_top_n = self.neural_rerank_top_n.clamp(1, 64) as u16;
        let beam = std::env::var("TS_BEAM_WIDTH")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&w| (4..=64).contains(&w))
            .unwrap_or(self.neural_beam_width);
        opts.neural_beam_width = beam.clamp(4, 64) as u16;
        opts.neural_sentence_lm_floor_q20 = self.neural_sentence_lm_floor_q20;
        opts
    }

    /// 解析 JSON：缺失字段用默认值，越界钳制，非法值回退并记录告警。
    pub fn parse(json: &str) -> (Self, Vec<String>) {
        let mut tuning = Self::default();
        let mut warnings = Vec::new();

        let value: serde_json::Value = match serde_json::from_str(json) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("解析失败，全部回退默认值: {e}"));
                return (tuning, warnings);
            }
        };
        let Some(map) = value.as_object() else {
            warnings.push("顶层不是 JSON 对象，全部回退默认值".to_string());
            return (tuning, warnings);
        };
        let effective_schema = match map.get("schema_version") {
            None => 3,
            Some(v) if v.as_u64() == Some(3) => 3,
            Some(v) if v.as_u64() == Some(2) => 2,
            Some(v) if v.as_u64() == Some(1) => {
                warnings.push(
                    "schema_version=1 为旧版格式，仅按 7 个 v1 字段解析，建议升级到 schema_version=2/3"
                        .to_string(),
                );
                1
            }
            Some(v) => {
                warnings.push(format!("schema_version={v} 非当前支持的 3，仍按 3 解析"));
                3
            }
        };

        for spec in FIELDS {
            if spec.min_schema > effective_schema {
                continue;
            }
            let Some(raw) = map.get(spec.key) else {
                continue;
            };
            match spec.kind {
                FieldKind::Int => {
                    let Some(n) = raw.as_u64() else {
                        warnings.push(format!(
                            "{}={} 不是非负整数，回退默认值 {}",
                            spec.key, raw, spec.default as u64
                        ));
                        continue;
                    };
                    let min = spec.min as u64;
                    let max = spec.max as u64;
                    let clamped = n.clamp(min, max);
                    if clamped != n {
                        warnings.push(format!(
                            "{}={} 越界（允许 {}..={}），已钳制为 {}",
                            spec.key, n, min, max, clamped
                        ));
                    }
                    let clamped = clamped as usize;
                    match spec.key {
                        "context_weight_cap" => tuning.context_weight_cap = clamped as u32,
                        "context_builtin_weight" => tuning.context_builtin_weight = clamped as u32,
                        "context_file_weight" => tuning.context_file_weight = clamped as u32,
                        "context_prior_max_weight" => {
                            tuning.context_prior_max_weight = clamped as u32
                        }
                        "learned_context_cap" => tuning.learned_context_cap = clamped,
                        "demote_position" => tuning.demote_position = clamped,
                        "cluster_slot_limit" => tuning.cluster_slot_limit = clamped,
                        "credible_exact_freq" => tuning.credible_exact_freq = clamped as u32,
                        "low_freq_cutoff" => tuning.low_freq_cutoff = clamped as u32,
                        "bigram_min_count" => tuning.bigram_min_count = clamped as u32,
                        "english_prefix_demote_oov" => {
                            tuning.english_prefix_demote_oov = clamped as u32
                        }
                        "neural_rerank_top_n" => tuning.neural_rerank_top_n = clamped,
                        "neural_beam_width" => tuning.neural_beam_width = clamped,
                        _ => {}
                    }
                }
                FieldKind::Signed => {
                    let Some(v) = raw.as_i64() else {
                        warnings.push(format!(
                            "{}={} 不是合法整数，回退默认值 {}",
                            spec.key, raw, spec.default
                        ));
                        continue;
                    };
                    let clamped = v.clamp(spec.min, spec.max);
                    if clamped != v {
                        warnings.push(format!(
                            "{}={} 越界（允许 {}..={}），已钳制为 {}",
                            spec.key, v, spec.min, spec.max, clamped
                        ));
                    }
                    match spec.key {
                        "sentence_delta_limit_q20" => tuning.sentence_delta_limit_q20 = clamped,
                        "sentence_abbrev_delta_limit_q20" => {
                            tuning.sentence_abbrev_delta_limit_q20 = clamped
                        }
                        "abbrev_penalty_q20" => tuning.abbrev_penalty_q20 = clamped,
                        "edit_cost_q20" => tuning.edit_cost_q20 = clamped,
                        "low_freq_penalty_q20" => tuning.low_freq_penalty_q20 = clamped,
                        "two_char_strong_score_q20" => tuning.two_char_strong_score_q20 = clamped,
                        "two_char_margin_score_q20" => tuning.two_char_margin_score_q20 = clamped,
                        "sentence_lm_floor_q20" => tuning.sentence_lm_floor_q20 = clamped,
                        "neural_lm_weight_milli" => tuning.neural_lm_weight_milli = clamped,
                        "neural_sentence_lm_floor_q20" => {
                            tuning.neural_sentence_lm_floor_q20 = clamped
                        }
                        _ => {}
                    }
                }
            }
        }
        (tuning, warnings)
    }

    fn load_from_disk() -> Self {
        let Some(path) = Self::candidate_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let (tuning, warnings) = Self::parse(&text);
                for w in &warnings {
                    log_sink::error(&format!("[tuning] {}: {w}", path.display()));
                }
                if tuning != Self::default() {
                    log_sink::info(&format!(
                        "[tuning] 已加载 {}（context_weight_cap={} demote_position={} sentence_delta_limit_q20={} sentence_lm_floor_q20={} neural_lm_weight_milli={} neural_rerank_top_n={} neural_beam_width={}）",
                        path.display(),
                        tuning.context_weight_cap,
                        tuning.demote_position,
                        tuning.sentence_delta_limit_q20,
                        tuning.sentence_lm_floor_q20,
                        tuning.neural_lm_weight_milli,
                        tuning.neural_rerank_top_n,
                        tuning.neural_beam_width
                    ));
                }
                tuning
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                log_sink::error(&format!("[tuning] 读取 {} 失败: {e}", path.display()));
                Self::default()
            }
        }
    }

    fn candidate_path() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("TAISHEN_TUNING")
            && !p.trim().is_empty()
        {
            return Some(PathBuf::from(p));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let p = dir.join("tuning.json");
            if p.exists() {
                return Some(p);
            }
        }
        std::env::var("APPDATA")
            .ok()
            .map(|dir| PathBuf::from(dir).join("taishen-ime").join("tuning.json"))
    }
}

/// 进程内只读一次的参数表。
pub fn tuning() -> &'static Tuning {
    static CACHE: OnceLock<Tuning> = OnceLock::new();
    CACHE.get_or_init(Tuning::load_from_disk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_matches_decode_options_defaults() {
        let t = Tuning::default();
        let applied = t.apply_to_decode_options(DecodeOptions::default());
        assert_eq!(applied, DecodeOptions::default());
    }

    #[test]
    fn parse_overrides_and_clamps() {
        let (t, w) = Tuning::parse(
            r#"{
                "schema_version": 3,
                "context_weight_cap": 50,
                "neural_lm_weight_milli": 0,
                "neural_rerank_top_n": 20
            }"#,
        );
        assert!(w.is_empty());
        assert_eq!(t.context_weight_cap, 50);
        assert_eq!(t.neural_lm_weight_milli, 0);
        assert_eq!(t.neural_rerank_top_n, 20);

        let (tc, wc) = Tuning::parse(r#"{"context_weight_cap":9999,"demote_position":0}"#);
        assert_eq!(tc.context_weight_cap, 100);
        assert_eq!(tc.demote_position, 1);
        assert_eq!(wc.len(), 2);
    }

    #[test]
    fn parse_signed_integer_clamps() {
        let (t, w) = Tuning::parse(r#"{"sentence_lm_floor_q20":-999999999}"#);
        assert_eq!(t.sentence_lm_floor_q20, -62_914_560);
        assert_eq!(w.len(), 1);

        let (t2, w2) = Tuning::parse(r#"{"two_char_strong_score_q20":123}"#);
        assert_eq!(t2.two_char_strong_score_q20, 0);
        assert_eq!(w2.len(), 1);
    }
}
