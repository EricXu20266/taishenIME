//! 排序参数外置（`tuning.json`，审计报告 §4.9）。
//!
//! 1. **范围钳制**：每个字段有合法区间，越界取边界并记录日志；
//! 2. **缺省回退**：文件缺失 / 解析失败 / 字段缺失 → 内置默认值，不 panic；
//! 3. **不做热更新**：进程内首次读取后固定，保证复现性。

use std::path::PathBuf;
use std::sync::OnceLock;

use core_engine::DecodeOptions;

use crate::log_sink;

const DEFAULT_SENTENCE_DELTA_LIMIT: f64 = 2.0;
const DEFAULT_SENTENCE_ABBREV_DELTA_LIMIT: f64 = 2.8;
const DEFAULT_ABBREV_PENALTY: f64 = 4.0;
const DEFAULT_EDIT_COST: f64 = 8.0;
const DEFAULT_LOW_FREQ_PENALTY: f64 = 1.0;
const DEFAULT_TWO_CHAR_STRONG_SCORE: f64 = -15.6;
const DEFAULT_TWO_CHAR_MARGIN_SCORE: f64 = -17.6;
const DEFAULT_CREDIBLE_EXACT_FREQ: u32 = 1600;
const DEFAULT_LOW_FREQ_CUTOFF: u32 = 260;
const DEFAULT_BIGRAM_MIN_COUNT: u32 = 2;

const Q20_SCALE: f64 = 1_048_576.0;

#[inline]
fn f64_to_q20_i64(v: f64) -> i64 {
    (v * Q20_SCALE).round() as i64
}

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
    pub sentence_delta_limit: f64,
    pub sentence_abbrev_delta_limit: f64,
    pub abbrev_penalty: f64,
    pub edit_cost: f64,
    pub low_freq_penalty: f64,
    pub two_char_strong_score: f64,
    pub two_char_margin_score: f64,
    pub credible_exact_freq: u32,
    pub low_freq_cutoff: u32,
    pub bigram_min_count: u32,
    pub english_prefix_demote_oov: u32,
    pub sentence_lm_floor: f64,
    pub neural_lm_weight: f64,
    pub neural_rerank_top_n: usize,
    pub neural_beam_width: usize,
    pub neural_sentence_lm_floor: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            context_weight_cap: 20,
            context_builtin_weight: 32,
            context_file_weight: 12,
            context_prior_max_weight: 6,
            learned_context_cap: 8,
            demote_position: 10,
            cluster_slot_limit: 2,
            sentence_delta_limit: DEFAULT_SENTENCE_DELTA_LIMIT,
            sentence_abbrev_delta_limit: DEFAULT_SENTENCE_ABBREV_DELTA_LIMIT,
            abbrev_penalty: DEFAULT_ABBREV_PENALTY,
            edit_cost: DEFAULT_EDIT_COST,
            low_freq_penalty: DEFAULT_LOW_FREQ_PENALTY,
            two_char_strong_score: DEFAULT_TWO_CHAR_STRONG_SCORE,
            two_char_margin_score: DEFAULT_TWO_CHAR_MARGIN_SCORE,
            credible_exact_freq: DEFAULT_CREDIBLE_EXACT_FREQ,
            low_freq_cutoff: DEFAULT_LOW_FREQ_CUTOFF,
            bigram_min_count: DEFAULT_BIGRAM_MIN_COUNT,
            english_prefix_demote_oov: 2,
            sentence_lm_floor: -6.5,
            neural_lm_weight: 1.2,
            neural_rerank_top_n: 16,
            neural_beam_width: 12,
            neural_sentence_lm_floor: -12.2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    Int,
    Float,
}

struct FieldSpec {
    key: &'static str,
    kind: FieldKind,
    min_schema: u64,
    min: f64,
    max: f64,
    default: f64,
}

const FIELDS: &[FieldSpec] = &[
    FieldSpec {
        key: "context_weight_cap",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1.0,
        max: 100.0,
        default: 20.0,
    },
    FieldSpec {
        key: "context_builtin_weight",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 0.0,
        max: 1000.0,
        default: 32.0,
    },
    FieldSpec {
        key: "context_file_weight",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 0.0,
        max: 1000.0,
        default: 12.0,
    },
    FieldSpec {
        key: "context_prior_max_weight",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 0.0,
        max: 1000.0,
        default: 6.0,
    },
    FieldSpec {
        key: "learned_context_cap",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1.0,
        max: 1000.0,
        default: 8.0,
    },
    FieldSpec {
        key: "demote_position",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1.0,
        max: 100.0,
        default: 10.0,
    },
    FieldSpec {
        key: "cluster_slot_limit",
        kind: FieldKind::Int,
        min_schema: 1,
        min: 1.0,
        max: 5.0,
        default: 2.0,
    },
    FieldSpec {
        key: "sentence_delta_limit",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 20.0,
        default: DEFAULT_SENTENCE_DELTA_LIMIT,
    },
    FieldSpec {
        key: "sentence_abbrev_delta_limit",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 20.0,
        default: DEFAULT_SENTENCE_ABBREV_DELTA_LIMIT,
    },
    FieldSpec {
        key: "abbrev_penalty",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 30.0,
        default: DEFAULT_ABBREV_PENALTY,
    },
    FieldSpec {
        key: "edit_cost",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 30.0,
        default: DEFAULT_EDIT_COST,
    },
    FieldSpec {
        key: "low_freq_penalty",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 20.0,
        default: DEFAULT_LOW_FREQ_PENALTY,
    },
    FieldSpec {
        key: "two_char_strong_score",
        kind: FieldKind::Float,
        min_schema: 2,
        min: -40.0,
        max: 0.0,
        default: DEFAULT_TWO_CHAR_STRONG_SCORE,
    },
    FieldSpec {
        key: "two_char_margin_score",
        kind: FieldKind::Float,
        min_schema: 2,
        min: -40.0,
        max: 0.0,
        default: DEFAULT_TWO_CHAR_MARGIN_SCORE,
    },
    FieldSpec {
        key: "credible_exact_freq",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0.0,
        max: 10000.0,
        default: DEFAULT_CREDIBLE_EXACT_FREQ as f64,
    },
    FieldSpec {
        key: "low_freq_cutoff",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0.0,
        max: 5000.0,
        default: DEFAULT_LOW_FREQ_CUTOFF as f64,
    },
    FieldSpec {
        key: "bigram_min_count",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 1.0,
        max: 100.0,
        default: DEFAULT_BIGRAM_MIN_COUNT as f64,
    },
    FieldSpec {
        key: "english_prefix_demote_oov",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0.0,
        max: 2.0,
        default: 0.0,
    },
    FieldSpec {
        key: "sentence_lm_floor",
        kind: FieldKind::Float,
        min_schema: 2,
        min: -60.0,
        max: 0.0,
        default: -6.5,
    },
    FieldSpec {
        key: "neural_lm_weight",
        kind: FieldKind::Float,
        min_schema: 3,
        min: 0.0,
        max: 10.0,
        default: 1.2,
    },
    FieldSpec {
        key: "neural_rerank_top_n",
        kind: FieldKind::Int,
        min_schema: 3,
        min: 1.0,
        max: 64.0,
        default: 16.0,
    },
    FieldSpec {
        key: "neural_beam_width",
        kind: FieldKind::Int,
        min_schema: 3,
        min: 4.0,
        max: 64.0,
        default: 12.0,
    },
    FieldSpec {
        key: "neural_sentence_lm_floor",
        kind: FieldKind::Float,
        min_schema: 3,
        min: -60.0,
        max: 0.0,
        default: -12.2,
    },
];

impl Tuning {
    /// 将本调参表以纯定点整数注入 `DecodeOptions`（支持 `TS_BEAM_WIDTH` 环境变量覆盖）。
    pub fn apply_to_decode_options(&self, mut opts: DecodeOptions) -> DecodeOptions {
        opts.context_weight_cap = self.context_weight_cap;
        opts.context_builtin_weight = self.context_builtin_weight;
        opts.cluster_slot_limit = self.cluster_slot_limit.clamp(1, 5) as u8;
        opts.sentence_delta_limit_q20 = f64_to_q20_i64(self.sentence_delta_limit);
        opts.sentence_abbrev_delta_limit_q20 = f64_to_q20_i64(self.sentence_abbrev_delta_limit);
        opts.abbrev_penalty_q20 = f64_to_q20_i64(self.abbrev_penalty);
        opts.edit_cost_q20 = f64_to_q20_i64(self.edit_cost);
        opts.low_freq_penalty_q20 = f64_to_q20_i64(self.low_freq_penalty);
        opts.two_char_strong_score_q20 = f64_to_q20_i64(self.two_char_strong_score);
        opts.two_char_margin_score_q20 = f64_to_q20_i64(self.two_char_margin_score);
        opts.credible_exact_freq = self.credible_exact_freq;
        opts.low_freq_cutoff = self.low_freq_cutoff;
        opts.bigram_min_count = self.bigram_min_count;
        opts.english_prefix_demote_oov = self.english_prefix_demote_oov;
        opts.sentence_lm_floor_q20 = f64_to_q20_i64(self.sentence_lm_floor);
        opts.neural_lm_weight_milli = (self.neural_lm_weight * 1000.0).round() as i64;
        opts.neural_rerank_top_n = self.neural_rerank_top_n.clamp(1, 64) as u16;
        let beam = std::env::var("TS_BEAM_WIDTH")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&w| (4..=64).contains(&w))
            .unwrap_or(self.neural_beam_width);
        opts.neural_beam_width = beam.clamp(4, 64) as u16;
        opts.neural_sentence_lm_floor_q20 = f64_to_q20_i64(self.neural_sentence_lm_floor);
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
                FieldKind::Float => {
                    let Some(v) = raw.as_f64().filter(|x| x.is_finite()) else {
                        warnings.push(format!(
                            "{}={} 不是合法浮点数，回退默认值 {}",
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
                        "sentence_delta_limit" => tuning.sentence_delta_limit = clamped,
                        "sentence_abbrev_delta_limit" => {
                            tuning.sentence_abbrev_delta_limit = clamped
                        }
                        "abbrev_penalty" => tuning.abbrev_penalty = clamped,
                        "edit_cost" => tuning.edit_cost = clamped,
                        "low_freq_penalty" => tuning.low_freq_penalty = clamped,
                        "two_char_strong_score" => tuning.two_char_strong_score = clamped,
                        "two_char_margin_score" => tuning.two_char_margin_score = clamped,
                        "sentence_lm_floor" => tuning.sentence_lm_floor = clamped,
                        "neural_lm_weight" => tuning.neural_lm_weight = clamped,
                        "neural_sentence_lm_floor" => tuning.neural_sentence_lm_floor = clamped,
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
                        "[tuning] 已加载 {}（context_weight_cap={} demote_position={} sentence_delta_limit={} sentence_lm_floor={} neural_lm_weight={} neural_rerank_top_n={} neural_beam_width={}）",
                        path.display(),
                        tuning.context_weight_cap,
                        tuning.demote_position,
                        tuning.sentence_delta_limit,
                        tuning.sentence_lm_floor,
                        tuning.neural_lm_weight,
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
                "neural_lm_weight": 0.0,
                "neural_rerank_top_n": 20
            }"#,
        );
        assert!(w.is_empty());
        assert_eq!(t.context_weight_cap, 50);
        assert_eq!(t.neural_lm_weight, 0.0);
        assert_eq!(t.neural_rerank_top_n, 20);

        let (tc, wc) = Tuning::parse(r#"{"context_weight_cap":9999,"demote_position":0}"#);
        assert_eq!(tc.context_weight_cap, 100);
        assert_eq!(tc.demote_position, 1);
        assert_eq!(wc.len(), 2);
    }
}
