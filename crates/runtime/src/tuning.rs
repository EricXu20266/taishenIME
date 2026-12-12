//! 排序参数外置（单一真源 `crates/schema/ranking_weights.toml`，审计报告 §4.9）。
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
    pub neural_context_chars: usize,
    /// Q2b：单字候选神经重排 Top-K（`0` = 关闭）。
    pub neural_short_rerank_top_k: usize,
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
            neural_context_chars: 16,
            neural_short_rerank_top_k: 0,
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
    min: i64,
    max: i64,
    default: i64,
}

const FIELDS: &[FieldSpec] = &[
    FieldSpec {
        key: "context_weight_cap",
        kind: FieldKind::Int,
        min: 1,
        max: 100,
        default: 20,
    },
    FieldSpec {
        key: "context_builtin_weight",
        kind: FieldKind::Int,
        min: 0,
        max: 1000,
        default: 32,
    },
    FieldSpec {
        key: "context_file_weight",
        kind: FieldKind::Int,
        min: 0,
        max: 1000,
        default: 12,
    },
    FieldSpec {
        key: "context_prior_max_weight",
        kind: FieldKind::Int,
        min: 0,
        max: 1000,
        default: 6,
    },
    FieldSpec {
        key: "learned_context_cap",
        kind: FieldKind::Int,
        min: 1,
        max: 1000,
        default: 8,
    },
    FieldSpec {
        key: "demote_position",
        kind: FieldKind::Int,
        min: 1,
        max: 100,
        default: 10,
    },
    FieldSpec {
        key: "cluster_slot_limit",
        kind: FieldKind::Int,
        min: 1,
        max: 5,
        default: 2,
    },
    FieldSpec {
        key: "sentence_delta_limit_q20",
        kind: FieldKind::Signed,
        min: 0,
        max: 20_971_520,
        default: BASELINE_RANKING_WEIGHTS.sentence_delta_limit_q20,
    },
    FieldSpec {
        key: "sentence_abbrev_delta_limit_q20",
        kind: FieldKind::Signed,
        min: 0,
        max: 20_971_520,
        default: BASELINE_RANKING_WEIGHTS.sentence_abbrev_delta_limit_q20,
    },
    FieldSpec {
        key: "abbrev_penalty_q20",
        kind: FieldKind::Signed,
        min: 0,
        max: 31_457_280,
        default: BASELINE_RANKING_WEIGHTS.abbrev_penalty_q20,
    },
    FieldSpec {
        key: "edit_cost_q20",
        kind: FieldKind::Signed,
        min: 0,
        max: 31_457_280,
        default: BASELINE_RANKING_WEIGHTS.edit_cost_q20,
    },
    FieldSpec {
        key: "low_freq_penalty_q20",
        kind: FieldKind::Signed,
        min: 0,
        max: 20_971_520,
        default: BASELINE_RANKING_WEIGHTS.low_freq_penalty_q20,
    },
    FieldSpec {
        key: "two_char_strong_score_q20",
        kind: FieldKind::Signed,
        min: -41_943_040,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.two_char_strong_score_q20,
    },
    FieldSpec {
        key: "two_char_margin_score_q20",
        kind: FieldKind::Signed,
        min: -41_943_040,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.two_char_margin_score_q20,
    },
    FieldSpec {
        key: "credible_exact_freq",
        kind: FieldKind::Int,
        min: 0,
        max: 10000,
        default: DEFAULT_CREDIBLE_EXACT_FREQ as i64,
    },
    FieldSpec {
        key: "low_freq_cutoff",
        kind: FieldKind::Int,
        min: 0,
        max: 5000,
        default: DEFAULT_LOW_FREQ_CUTOFF as i64,
    },
    FieldSpec {
        key: "bigram_min_count",
        kind: FieldKind::Int,
        min: 1,
        max: 100,
        default: DEFAULT_BIGRAM_MIN_COUNT as i64,
    },
    FieldSpec {
        key: "english_prefix_demote_oov",
        kind: FieldKind::Int,
        min: 0,
        max: 2,
        default: 0,
    },
    FieldSpec {
        key: "sentence_lm_floor_q20",
        kind: FieldKind::Signed,
        min: -62_914_560,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.sentence_lm_floor_q20,
    },
    FieldSpec {
        key: "neural_lm_weight_milli",
        kind: FieldKind::Signed,
        min: 0,
        max: 10_000,
        default: BASELINE_RANKING_WEIGHTS.neural_lm_weight_milli,
    },
    FieldSpec {
        key: "neural_rerank_top_n",
        kind: FieldKind::Int,
        min: 1,
        max: 64,
        default: 16,
    },
    FieldSpec {
        key: "neural_beam_width",
        kind: FieldKind::Int,
        min: 4,
        max: 64,
        default: 12,
    },
    FieldSpec {
        key: "neural_sentence_lm_floor_q20",
        kind: FieldKind::Signed,
        min: -62_914_560,
        max: 0,
        default: BASELINE_RANKING_WEIGHTS.neural_sentence_lm_floor_q20,
    },
    FieldSpec {
        key: "neural_context_chars",
        kind: FieldKind::Int,
        min: 0,
        max: 32,
        default: 16,
    },
    FieldSpec {
        key: "neural_short_rerank_top_k",
        kind: FieldKind::Int,
        min: 0,
        max: 16,
        default: 0,
    },
];

/// `ranking_weights.toml` 按节反序列化；字段一律 `Option` 容忍缺键，
/// 未知节（[user_memory]/[linear_tiebreak]/[bounds.*] 等）由 serde 默认行为忽略。
#[derive(serde::Deserialize)]
struct WeightsToml {
    #[serde(default)]
    meta: Option<MetaSection>,
    #[serde(default)]
    invariants: Option<InvariantsSection>,
    #[serde(default)]
    context: Option<ContextSection>,
    #[serde(default)]
    credibility: Option<CredibilitySection>,
    #[serde(default)]
    sentence: Option<SentenceSection>,
    #[serde(default)]
    neural_lm: Option<NeuralLmSection>,
    #[serde(default)]
    filter: Option<FilterSection>,
}

#[derive(serde::Deserialize)]
struct MetaSection {
    #[serde(default)]
    schema_version: Option<i64>,
}

#[derive(serde::Deserialize)]
struct InvariantsSection {
    #[serde(default)]
    respect_user_pin_demote: Option<bool>,
}

#[derive(serde::Deserialize)]
struct ContextSection {
    #[serde(default)]
    context_weight_cap: Option<i64>,
    #[serde(default)]
    context_builtin_weight: Option<i64>,
    #[serde(default)]
    bigram_min_count: Option<i64>,
}

#[derive(serde::Deserialize)]
struct CredibilitySection {
    #[serde(default)]
    credible_exact_freq: Option<i64>,
    #[serde(default)]
    english_prefix_demote_oov: Option<i64>,
}

#[derive(serde::Deserialize)]
struct SentenceSection {
    #[serde(default)]
    sentence_delta_limit_q20: Option<i64>,
    #[serde(default)]
    sentence_abbrev_delta_limit_q20: Option<i64>,
    #[serde(default)]
    abbrev_penalty_q20: Option<i64>,
    #[serde(default)]
    edit_cost_q20: Option<i64>,
    #[serde(default)]
    low_freq_penalty_q20: Option<i64>,
    #[serde(default)]
    two_char_strong_score_q20: Option<i64>,
    #[serde(default)]
    two_char_margin_score_q20: Option<i64>,
    #[serde(default)]
    sentence_lm_floor_q20: Option<i64>,
    #[serde(default)]
    low_freq_cutoff: Option<i64>,
}

#[derive(serde::Deserialize)]
struct NeuralLmSection {
    #[serde(default)]
    neural_lm_weight_milli: Option<i64>,
    #[serde(default)]
    neural_rerank_top_n: Option<i64>,
    #[serde(default)]
    neural_beam_width: Option<i64>,
    #[serde(default)]
    neural_sentence_lm_floor_q20: Option<i64>,
    #[serde(default)]
    neural_context_chars: Option<i64>,
    #[serde(default)]
    neural_short_rerank_top_k: Option<i64>,
}

#[derive(serde::Deserialize)]
struct FilterSection {
    #[serde(default)]
    cluster_slot_limit: Option<i64>,
}

fn push_opt(flat: &mut Vec<(&'static str, i64)>, key: &'static str, v: Option<i64>) {
    if let Some(v) = v {
        flat.push((key, v));
    }
}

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
        opts.neural_context_chars = self.neural_context_chars.clamp(0, 32) as u8;
        opts.neural_short_rerank_top_k = self.neural_short_rerank_top_k.clamp(0, 16) as u8;
        opts
    }

    /// 解析 TOML：缺失字段用默认值，越界钳制，非法值回退并记录告警。
    ///
    /// 只消费 [context]/[credibility]/[sentence]/[neural_lm]/[filter] 的 20 个同名键；
    /// 其余节（[user_memory]/[linear_tiebreak]/[bounds.*] 等）忽略；
    /// 4 个 Tuning 独有字段（context_file_weight/context_prior_max_weight/learned_context_cap/demote_position）
    /// 在 TOML 中无对应键，恒保持默认值。
    pub fn parse_toml(text: &str) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let doc: WeightsToml = match toml::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("解析失败，全部回退默认值: {e}"));
                return (Self::default(), warnings);
            }
        };
        if let Some(sv) = doc.meta.as_ref().and_then(|m| m.schema_version)
            && sv != 1
        {
            warnings.push(format!(
                "schema_version={sv} 非当前支持的 1，全部回退默认值"
            ));
            return (Self::default(), warnings);
        }
        if let Some(flag) = doc
            .invariants
            .as_ref()
            .and_then(|i| i.respect_user_pin_demote)
            && !flag
        {
            warnings.push(
                "invariants.respect_user_pin_demote=false 违反 N10 硬锁，全部回退默认值"
                    .to_string(),
            );
            return (Self::default(), warnings);
        }

        let mut flat: Vec<(&'static str, i64)> = Vec::new();
        if let Some(sec) = doc.context.as_ref() {
            push_opt(&mut flat, "context_weight_cap", sec.context_weight_cap);
            push_opt(
                &mut flat,
                "context_builtin_weight",
                sec.context_builtin_weight,
            );
            push_opt(&mut flat, "bigram_min_count", sec.bigram_min_count);
        }
        if let Some(sec) = doc.credibility.as_ref() {
            push_opt(&mut flat, "credible_exact_freq", sec.credible_exact_freq);
            push_opt(
                &mut flat,
                "english_prefix_demote_oov",
                sec.english_prefix_demote_oov,
            );
        }
        if let Some(sec) = doc.sentence.as_ref() {
            push_opt(
                &mut flat,
                "sentence_delta_limit_q20",
                sec.sentence_delta_limit_q20,
            );
            push_opt(
                &mut flat,
                "sentence_abbrev_delta_limit_q20",
                sec.sentence_abbrev_delta_limit_q20,
            );
            push_opt(&mut flat, "abbrev_penalty_q20", sec.abbrev_penalty_q20);
            push_opt(&mut flat, "edit_cost_q20", sec.edit_cost_q20);
            push_opt(&mut flat, "low_freq_penalty_q20", sec.low_freq_penalty_q20);
            push_opt(
                &mut flat,
                "two_char_strong_score_q20",
                sec.two_char_strong_score_q20,
            );
            push_opt(
                &mut flat,
                "two_char_margin_score_q20",
                sec.two_char_margin_score_q20,
            );
            push_opt(
                &mut flat,
                "sentence_lm_floor_q20",
                sec.sentence_lm_floor_q20,
            );
            push_opt(&mut flat, "low_freq_cutoff", sec.low_freq_cutoff);
        }
        if let Some(sec) = doc.neural_lm.as_ref() {
            push_opt(
                &mut flat,
                "neural_lm_weight_milli",
                sec.neural_lm_weight_milli,
            );
            push_opt(&mut flat, "neural_rerank_top_n", sec.neural_rerank_top_n);
            push_opt(&mut flat, "neural_beam_width", sec.neural_beam_width);
            push_opt(
                &mut flat,
                "neural_sentence_lm_floor_q20",
                sec.neural_sentence_lm_floor_q20,
            );
            push_opt(&mut flat, "neural_context_chars", sec.neural_context_chars);
            push_opt(
                &mut flat,
                "neural_short_rerank_top_k",
                sec.neural_short_rerank_top_k,
            );
        }
        if let Some(sec) = doc.filter.as_ref() {
            push_opt(&mut flat, "cluster_slot_limit", sec.cluster_slot_limit);
        }

        let mut tuning = Self::default();
        for spec in FIELDS {
            let Some(v) = flat
                .iter()
                .find(|entry| entry.0 == spec.key)
                .map(|entry| entry.1)
            else {
                continue;
            };
            match spec.kind {
                FieldKind::Int => {
                    if v < 0 {
                        warnings.push(format!(
                            "{}={} 不是非负整数，回退默认值 {}",
                            spec.key, v, spec.default
                        ));
                        continue;
                    }
                    let clamped = v.clamp(spec.min, spec.max);
                    if clamped != v {
                        warnings.push(format!(
                            "{}={} 越界（允许 {}..={}），已钳制为 {}",
                            spec.key, v, spec.min, spec.max, clamped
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
                        "neural_context_chars" => tuning.neural_context_chars = clamped,
                        "neural_short_rerank_top_k" => tuning.neural_short_rerank_top_k = clamped,
                        _ => {}
                    }
                }
                FieldKind::Signed => {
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
                let (tuning, warnings) = Self::parse_toml(&text);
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
        if let Ok(p) = std::env::var("TAISHEN_RANKING_WEIGHTS")
            && !p.trim().is_empty()
        {
            return Some(PathBuf::from(p));
        }
        if let Ok(p) = std::env::var("TAISHEN_TUNING")
            && !p.trim().is_empty()
        {
            log_sink::warn(
                "[tuning] TAISHEN_TUNING 为旧变量名（兼容路径），按 TOML 解析；建议改用 TAISHEN_RANKING_WEIGHTS",
            );
            return Some(PathBuf::from(p));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let p = dir.join("ranking_weights.toml");
            if p.exists() {
                return Some(p);
            }
        }
        std::env::var("APPDATA").ok().map(|dir| {
            PathBuf::from(dir)
                .join("taishen-ime")
                .join("ranking_weights.toml")
        })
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

    const RAW: &str = include_str!("../../schema/ranking_weights.toml");

    #[test]
    fn default_matches_decode_options_defaults() {
        let t = Tuning::default();
        let applied = t.apply_to_decode_options(DecodeOptions::default());
        assert_eq!(applied, DecodeOptions::default());
    }

    #[test]
    fn baseline_toml_matches_tuning_default() {
        let (t, w) = Tuning::parse_toml(RAW);
        assert!(w.is_empty(), "基线 TOML 解析不应有告警: {w:?}");
        assert_eq!(t, Tuning::default());
    }

    #[test]
    fn parse_overrides_and_clamps() {
        let (t, w) = Tuning::parse_toml(
            r#"
[meta]
schema_version = 1

[context]
context_weight_cap = 50

[neural_lm]
neural_lm_weight_milli = 0
neural_rerank_top_n = 20
"#,
        );
        assert!(w.is_empty());
        assert_eq!(t.context_weight_cap, 50);
        assert_eq!(t.neural_lm_weight_milli, 0);
        assert_eq!(t.neural_rerank_top_n, 20);

        let (tc, wc) = Tuning::parse_toml(
            r#"
[context]
context_weight_cap = 9999
"#,
        );
        assert_eq!(tc.context_weight_cap, 100);
        assert_eq!(wc.len(), 1);
    }

    #[test]
    fn parse_signed_integer_clamps() {
        let (t, w) = Tuning::parse_toml(
            r#"
[sentence]
sentence_lm_floor_q20 = -999999999
"#,
        );
        assert_eq!(t.sentence_lm_floor_q20, -62_914_560);
        assert_eq!(w.len(), 1);

        let (t2, w2) = Tuning::parse_toml(
            r#"
[sentence]
two_char_strong_score_q20 = 123
"#,
        );
        assert_eq!(t2.two_char_strong_score_q20, 0);
        assert_eq!(w2.len(), 1);
    }

    #[test]
    fn neural_context_chars_out_of_range_clamps_to_hard_cap() {
        // Q1 判据 4：写 64 应被钳到硬上限 32；告警生产经 log_sink 落 ime_debug.log，
        // sentence_eval 未挂 sink，故此处以单测捕获告警原文作为可见证据。
        let (t, w) = Tuning::parse_toml(
            r#"
[meta]
schema_version = 1

[neural_lm]
neural_context_chars = 64
"#,
        );
        assert_eq!(t.neural_context_chars, 32, "64 应被钳到硬上限 32");
        let clamp = w
            .iter()
            .find(|msg| msg.contains("neural_context_chars"))
            .expect("应产生 neural_context_chars 钳制告警");
        assert!(clamp.contains("已钳制为 32"), "告警应说明钳制结果: {clamp}");
        println!("钳制日志原文: {clamp}");
    }

    #[test]
    fn rejects_respect_user_pin_demote_false() {
        let text = RAW.replace(
            "respect_user_pin_demote = true",
            "respect_user_pin_demote = false",
        );
        let (t, w) = Tuning::parse_toml(&text);
        assert_eq!(t, Tuning::default());
        assert!(!w.is_empty());
    }

    #[test]
    fn rejects_schema_version_2() {
        let text = RAW.replace("schema_version = 1", "schema_version = 2");
        let (t, w) = Tuning::parse_toml(&text);
        assert_eq!(t, Tuning::default());
        assert!(!w.is_empty());
    }
}
