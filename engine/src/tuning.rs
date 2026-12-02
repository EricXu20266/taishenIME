//! 排序参数外置（审计报告 §4.9）。
//!
//! 影响候选顺序的参数原先全是编译期常量，改一个数就要重新编译发版。
//! 这里允许用一份 `tuning.json` 覆盖，三条硬约束：
//!
//! 1. **范围钳制**：每个字段有合法区间，越界取边界并记录日志，不静默接受；
//! 2. **缺省回退**：文件缺失 / 解析失败 / 字段缺失 → 用内置默认值，不 panic；
//! 3. **不做热更新**：进程内首次读取后固定。热更新会让"这次输入为什么变了"
//!    无法复现，收益不抵成本。
//!
//! 读取优先级（只取第一个存在且可读的）：
//! 1. 环境变量 `TAISHEN_TUNING` 指向的文件（便于测试与临时调参）；
//! 2. 可执行文件同目录 `tuning.json`（安装包随包下发）；
//! 3. `%APPDATA%/taishen-ime/tuning.json`（用户本机覆盖）。

use std::path::PathBuf;
use std::sync::OnceLock;

/// 影响候选顺序的可调参数。默认值与改造前的编译期常量逐项一致。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    /// 上下文权重上限（单个后词最多前移多少位）
    pub context_weight_cap: u32,
    /// 内置精选搭配权重
    pub context_builtin_weight: u32,
    /// 外部搭配表权重
    pub context_file_weight: u32,
    /// 离线先验权重上限
    pub context_prior_max_weight: u32,
    /// 每个前词保留的学习型后词数上限
    pub learned_context_cap: usize,
    /// 降权词插入位置（前 N 位保留给非降权词）
    pub demote_position: usize,
    /// 同簇形态变体坑位上限（默认 2：文本本体 + 1 个变体，范围 1..=5）
    pub cluster_slot_limit: usize,
    /// 全拼整句 K-best 次优候选取舍分差门槛（nats，v2）
    pub sentence_delta_limit: f64,
    /// 简拼/混拼整句次优分差门槛（nats，v2）
    pub sentence_abbrev_delta_limit: f64,
    /// 伪段候选的固定降权（nats，v2）
    pub abbrev_penalty: f64,
    /// 一次编辑（多打 / 打错 / 漏打）的代价（nats，v2）
    pub edit_cost: f64,
    /// 低频词额外扣分（nats，v2）
    pub low_freq_penalty: f64,
    /// 2 音节解码强二元搭配绝对得分门槛（nats，v2）
    pub two_char_strong_score: f64,
    /// 2 音节解码领先次优时的强搭配兜底分门槛（nats，v2）
    pub two_char_margin_score: f64,
    /// 精确键可信词频门槛（v2）
    pub credible_exact_freq: u32,
    /// 低频词判定门槛（v2）
    pub low_freq_cutoff: u32,
    /// 搭配档位的最低共现证据门槛（v2）
    pub bigram_min_count: u32,
    /// P3.0 实验开关（v2，0/1）：英文强前缀输入下把词库截断层与纠错推断层压入 Foreign，
    /// 让 English 候选排到其前。默认 0（关闭）。
    pub english_prefix_demote_oov: u32,
    /// 整句候选的 LM 分下限（v2）：`sentence_score <= floor` 的整句判为低质，
    /// 在严格模式下压掉。默认 -20.0（正确整句约 -14~-16，垃圾整句约 -26 以下）。
    pub sentence_lm_floor: f64,
    /// 字级神经 LM 整句重排权重（v3，G6 默认 1.2 开启；置 0.0 或 `TS_NEURAL_LM_OFF=1` 一键回退，范围 0.0..=10.0）。
    pub neural_lm_weight: f64,
    /// 字级神经 LM 参与精排的粗排 Top-N 候选上限（v3，默认 16，范围 1..=64）。
    pub neural_rerank_top_n: usize,
    /// 开启字级神经 LM 重排时的内部束宽（v3，默认 12，范围 4..=64；`TS_BEAM_WIDTH` 环境变量仍优先）。
    pub neural_beam_width: usize,
    /// 经神经 LM 重排后的整句严格模式每字分下限（v3，默认 -13.2，范围 -60.0..=0.0）。
    /// 未经神经 LM 打分的 2 音节整句与熔断回退整句仍使用 `sentence_lm_floor`（-6.5），避免两套量纲混用。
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
            sentence_delta_limit: crate::SENTENCE_DELTA_LIMIT,
            sentence_abbrev_delta_limit: crate::SENTENCE_ABBREV_DELTA_LIMIT,
            abbrev_penalty: crate::sentence::ABBREV_PENALTY,
            edit_cost: crate::sentence::EDIT_COST,
            low_freq_penalty: crate::sentence::LOW_FREQ_PENALTY,
            two_char_strong_score: crate::sentence::TWO_CHAR_STRONG_SCORE,
            two_char_margin_score: crate::sentence::TWO_CHAR_MARGIN_SCORE,
            credible_exact_freq: crate::CREDIBLE_EXACT_FREQ,
            low_freq_cutoff: crate::sentence::LOW_FREQ_CUTOFF,
            bigram_min_count: crate::sentence::BIGRAM_MIN_COUNT,
            // v3：默认启用严格模式（产品红线：垃圾优先于分数）。
            // 2 = 无条件压掉 freq==None 的 Dictionary/Correction/Combo/Sentence 候选。
            // 代价：整句候选基本消失（sentence/* 63.2%→0.6%），exam 290→274。
            // 待词表扩张完成后可回调 0 或 1。
            english_prefix_demote_oov: 2,
            sentence_lm_floor: -6.5,
            neural_lm_weight: 1.2,
            neural_rerank_top_n: 16,
            neural_beam_width: 12,
            neural_sentence_lm_floor: -13.2,
        }
    }
}

/// 字段解析类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    Int,
    Float,
}

/// 单个字段的取值区间、最低 schema 版本与默认值。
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
        default: crate::SENTENCE_DELTA_LIMIT,
    },
    FieldSpec {
        key: "sentence_abbrev_delta_limit",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 20.0,
        default: crate::SENTENCE_ABBREV_DELTA_LIMIT,
    },
    FieldSpec {
        key: "abbrev_penalty",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 30.0,
        default: crate::sentence::ABBREV_PENALTY,
    },
    FieldSpec {
        key: "edit_cost",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 30.0,
        default: crate::sentence::EDIT_COST,
    },
    FieldSpec {
        key: "low_freq_penalty",
        kind: FieldKind::Float,
        min_schema: 2,
        min: 0.0,
        max: 20.0,
        default: crate::sentence::LOW_FREQ_PENALTY,
    },
    FieldSpec {
        key: "two_char_strong_score",
        kind: FieldKind::Float,
        min_schema: 2,
        min: -40.0,
        max: 0.0,
        default: crate::sentence::TWO_CHAR_STRONG_SCORE,
    },
    FieldSpec {
        key: "two_char_margin_score",
        kind: FieldKind::Float,
        min_schema: 2,
        min: -40.0,
        max: 0.0,
        default: crate::sentence::TWO_CHAR_MARGIN_SCORE,
    },
    FieldSpec {
        key: "credible_exact_freq",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0.0,
        max: 10000.0,
        default: crate::CREDIBLE_EXACT_FREQ as f64,
    },
    FieldSpec {
        key: "low_freq_cutoff",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 0.0,
        max: 5000.0,
        default: crate::sentence::LOW_FREQ_CUTOFF as f64,
    },
    FieldSpec {
        key: "bigram_min_count",
        kind: FieldKind::Int,
        min_schema: 2,
        min: 1.0,
        max: 100.0,
        default: crate::sentence::BIGRAM_MIN_COUNT as f64,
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
        default: -13.2,
    },
];

impl Tuning {
    /// 解析 JSON：缺失字段用默认值，越界钳制，非法值回退并记录告警。
    /// 返回 (结果, 告警列表)。纯函数，便于单测。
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
        let map = match value.as_object() {
            Some(m) => m,
            None => {
                warnings.push("顶层不是 JSON 对象，全部回退默认值".to_string());
                return (tuning, warnings);
            }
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
            let raw = match map.get(spec.key) {
                None => continue,
                Some(v) => v,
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

    /// 从磁盘读一次。任何异常都回退默认值，绝不 panic。
    fn load_from_disk() -> Self {
        let Some(path) = Self::candidate_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let (tuning, warnings) = Self::parse(&text);
                for w in &warnings {
                    crate::log::error(&format!("[tuning] {}: {w}", path.display()));
                }
                if tuning != Self::default() {
                    crate::log::info(&format!(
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
                crate::log::error(&format!("[tuning] 读取 {} 失败: {e}", path.display()));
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

/// 进程内只读一次的参数表。调用方拿到的是 `&'static Tuning`。
pub fn tuning() -> &'static Tuning {
    static CACHE: OnceLock<Tuning> = OnceLock::new();
    CACHE.get_or_init(Tuning::load_from_disk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_matches_previous_constants() {
        let t = Tuning::default();
        assert_eq!(t.context_weight_cap, 20);
        assert_eq!(t.context_builtin_weight, 32);
        assert_eq!(t.context_file_weight, 12);
        assert_eq!(t.context_prior_max_weight, 6);
        assert_eq!(t.learned_context_cap, 8);
        assert_eq!(t.demote_position, 10);
        assert_eq!(t.cluster_slot_limit, 2);
        assert_eq!(t.sentence_delta_limit, 2.0);
        assert_eq!(t.sentence_abbrev_delta_limit, 2.8);
        assert_eq!(t.abbrev_penalty, 4.0);
        assert_eq!(t.edit_cost, 8.0);
        assert_eq!(t.low_freq_penalty, 1.0);
        assert_eq!(t.two_char_strong_score, -15.6);
        assert_eq!(t.two_char_margin_score, -17.6);
        assert_eq!(t.credible_exact_freq, 1600);
        assert_eq!(t.low_freq_cutoff, 260);
        assert_eq!(t.bigram_min_count, 2);
    }

    #[test]
    fn parse_overrides_fields() {
        let (t, w) = Tuning::parse(
            r#"{
                "schema_version": 2,
                "context_weight_cap": 50,
                "demote_position": 4,
                "cluster_slot_limit": 3,
                "sentence_delta_limit": 1.5,
                "sentence_abbrev_delta_limit": 3.2,
                "abbrev_penalty": 2,
                "edit_cost": 6.5,
                "low_freq_penalty": 0.75,
                "two_char_strong_score": -14.5,
                "two_char_margin_score": -18.2,
                "credible_exact_freq": 1200,
                "low_freq_cutoff": 300,
                "bigram_min_count": 3
            }"#,
        );
        assert_eq!(t.context_weight_cap, 50);
        assert_eq!(t.demote_position, 4);
        assert_eq!(t.cluster_slot_limit, 3);
        assert_eq!(t.sentence_delta_limit, 1.5);
        assert_eq!(t.sentence_abbrev_delta_limit, 3.2);
        assert_eq!(t.abbrev_penalty, 2.0);
        assert_eq!(t.edit_cost, 6.5);
        assert_eq!(t.low_freq_penalty, 0.75);
        assert_eq!(t.two_char_strong_score, -14.5);
        assert_eq!(t.two_char_margin_score, -18.2);
        assert_eq!(t.credible_exact_freq, 1200);
        assert_eq!(t.low_freq_cutoff, 300);
        assert_eq!(t.bigram_min_count, 3);
        // 未给出的字段保持默认
        assert_eq!(t.context_builtin_weight, 32);
        assert!(w.is_empty(), "合法配置不应有告警: {w:?}");
    }

    #[test]
    fn parse_v1_compat_warns_and_ignores_v2_fields() {
        let (t, w) = Tuning::parse(
            r#"{"schema_version":1,"context_weight_cap":50,"abbrev_penalty":2.0,"credible_exact_freq":800}"#,
        );
        assert_eq!(t.context_weight_cap, 50);
        assert_eq!(t.abbrev_penalty, 4.0, "schema_version=1 不应启用 v2 字段");
        assert_eq!(
            t.credible_exact_freq, 1600,
            "schema_version=1 不应启用 v2 字段"
        );
        assert_eq!(w.len(), 1, "v1 应提示升级到 schema_version=2: {w:?}");
        assert!(w[0].contains("schema_version=2"), "告警应提示升级: {w:?}");
    }

    #[test]
    fn parse_unknown_schema_version_warns() {
        let (t, w) = Tuning::parse(r#"{"schema_version":4,"abbrev_penalty":2.5}"#);
        assert_eq!(t.abbrev_penalty, 2.5);
        assert_eq!(w.len(), 1, "未知 schema_version 应告警: {w:?}");
    }

    #[test]
    fn parse_v3_neural_fields_and_v2_compat() {
        let def = Tuning::default();
        assert!((def.neural_lm_weight - 1.2).abs() < 1e-12);
        assert_eq!(def.neural_rerank_top_n, 16);
        assert_eq!(def.neural_beam_width, 12);
        assert_eq!(def.neural_sentence_lm_floor, -13.2);

        // schema_version=3 正常解析（含 0.0 一键回退关闭）且无告警
        let (t3, w3) = Tuning::parse(
            r#"{"schema_version":3,"neural_lm_weight":0.0,"neural_rerank_top_n":20,"neural_beam_width":24,"neural_sentence_lm_floor":-13.0}"#,
        );
        assert!(w3.is_empty(), "v3 合法配置不应告警: {w3:?}");
        assert_eq!(t3.neural_lm_weight, 0.0);
        assert_eq!(t3.neural_rerank_top_n, 20);
        assert_eq!(t3.neural_beam_width, 24);
        assert!((t3.neural_sentence_lm_floor - (-13.0)).abs() < 1e-12);

        // schema_version=2 保持向后兼容，无告警且不覆盖 v3 字段
        let (t2, w2) = Tuning::parse(
            r#"{"schema_version":2,"english_prefix_demote_oov":0,"neural_lm_weight":0.0}"#,
        );
        assert!(w2.is_empty(), "v2 合法配置不应告警: {w2:?}");
        assert_eq!(t2.english_prefix_demote_oov, 0);
        assert!(
            (t2.neural_lm_weight - 1.2).abs() < 1e-12,
            "v2 不应覆盖 v3 默认字段"
        );

        // 越界钳制与告警
        let (tc, wc) = Tuning::parse(
            r#"{"schema_version":3,"neural_lm_weight":99.0,"neural_rerank_top_n":0,"neural_beam_width":200}"#,
        );
        assert_eq!(tc.neural_lm_weight, 10.0);
        assert_eq!(tc.neural_rerank_top_n, 1);
        assert_eq!(tc.neural_beam_width, 64);
        assert_eq!(wc.len(), 3, "v3 越界应逐条告警: {wc:?}");
    }

    #[test]
    fn parse_clamps_out_of_range() {
        let (t, w) = Tuning::parse(r#"{"context_weight_cap":9999,"demote_position":0}"#);
        assert_eq!(t.context_weight_cap, 100, "应钳制到上限");
        assert_eq!(t.demote_position, 1, "应钳制到下限");
        assert_eq!(w.len(), 2, "越界应逐条告警: {w:?}");
    }

    #[test]
    fn parse_clamps_float_out_of_range() {
        let (t, w) = Tuning::parse(
            r#"{"schema_version":2,"abbrev_penalty":-1.0,"edit_cost":99.0,"two_char_strong_score":-99.0,"two_char_margin_score":5.0,"bigram_min_count":0}"#,
        );
        assert_eq!(t.abbrev_penalty, 0.0);
        assert_eq!(t.edit_cost, 30.0);
        assert_eq!(t.two_char_strong_score, -40.0);
        assert_eq!(t.two_char_margin_score, 0.0);
        assert_eq!(t.bigram_min_count, 1);
        assert_eq!(w.len(), 5, "浮点与整数越界应逐条告警: {w:?}");
    }

    #[test]
    fn parse_missing_and_invalid_falls_back() {
        let (t, w) = Tuning::parse(r#"{"context_weight_cap":"big"}"#);
        assert_eq!(t.context_weight_cap, 20, "非整数回退默认值");
        assert_eq!(w.len(), 1);
        let (t2, w2) = Tuning::parse("not json");
        assert_eq!(t2, Tuning::default(), "整体解析失败回退默认值");
        assert_eq!(w2.len(), 1);
        let (t3, _) = Tuning::parse("{}");
        assert_eq!(t3, Tuning::default());
    }

    #[test]
    fn parse_invalid_float_and_int_types_fall_back() {
        let (t, w) = Tuning::parse(
            r#"{"schema_version":2,"edit_cost":"high","abbrev_penalty":true,"credible_exact_freq":1600.5,"low_freq_cutoff":-10}"#,
        );
        assert_eq!(t.edit_cost, 8.0);
        assert_eq!(t.abbrev_penalty, 4.0);
        assert_eq!(t.credible_exact_freq, 1600);
        assert_eq!(t.low_freq_cutoff, 260);
        assert_eq!(w.len(), 4, "非法类型应逐条回退并告警: {w:?}");
    }

    #[test]
    fn parse_negative_rejects() {
        let (t, w) = Tuning::parse(r#"{"learned_context_cap":-3}"#);
        assert_eq!(t.learned_context_cap, 8);
        assert_eq!(w.len(), 1, "负数应回退默认值并告警");
    }
}
