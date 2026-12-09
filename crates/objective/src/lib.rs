//! 泰深输入法慢脑反事实门禁目标函数（S3-5）。
//!
//! 唯一配置真源：`crates/schema/objective.toml`（**严禁**使用 `include_str!` 或内置默认权重兜底，
//! 必须运行时显式读盘，支持产品负责人微调权重后不重编即刻重跑门禁）。
//!
//! # 指标口径与优化方向（供 S3-4 优化器与反事实门禁直接复用，详见 `docs/modules/objective/SPEC.md`）
//!
//! 本目标函数输出**无量纲加权综合损失（越低越好，lower is better）**：
//!
//! - **`kspc`**（默认权重 `0.50`，越低越好）：
//!   来源 `corpus_invert.json` 三组（`full_pinyin` / `typo_injected` / `article_words`）的 `kspc`。
//!   先取三组等权算术均值，再除以冻结基线（`tools/baseline/2026-12/corpus_invert.json`）的三组均值归一化：
//!   `kspc_norm = mean_kspc_cur / mean_kspc_baseline`（基线自身恒为 `1.0`）。
//! - **`regret`**（默认权重 `0.30`，越低越好）：
//!   来源同上三组的 `rank_distribution` 与 `samples`。
//!   `rank_1` 遗憾恒为 `0.0`，其余分桶权重从 `objective.toml` 的 `[metrics]` 读取（`rank_4_9` 取保守上界 `9.0`，
//!   `miss` 为归一化上界分母 `12.0`）。单组 `regret_g = sum(count[b] * w[b]) / (samples_g * w_miss) ∈ [0.0, 1.0]`，
//!   最终取三组等权算术均值。
//! - **`stability`**（默认权重 `0.20`，`1.0 = 完全稳定`）：
//!   定义为同一有序输入集在相邻两次权重配置下首选（top-1）候选保持不变的比例 `∈ [0.0, 1.0]`。
//!   计入损失时转换为不稳定度 `(1.0 - stability)`，从而与 `kspc` / `regret` 保持「越低越好」同向。
//!   **S3-5 边界**：单次运行无法产生跨权重对比，必须传 `Metrics.stability = None`（严禁填 `0.0` 或 `1.0` 伪造），
//!   此时 `Objective::score` 剔除 `stability` 并按 `kspc + regret` 重新归一其余两项权重（默认 `0.625 / 0.375`）。
//!   真实跨权重对比在 S3-4 启用；S3-5 仅通过单测验证同配置双次对比 `compute_stability == 1.0`。
//! - **`exam_hard_constraint`**（恒为 `true`，不参与加权）：
//!   `exam-cases.tsv` 任一基线已通过用例退化即整体判定 `FAIL`，绝不与加权总分折中。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// 三项权重之和校验容差（要求 `|(kspc + regret + stability) - 1.0| <= 1e-6`）。
pub const WEIGHT_SUM_TOLERANCE: f64 = 1e-6;

/// 目标函数加载、校验与计分错误。
#[derive(Debug)]
pub enum ObjectiveError {
    /// 读取配置文件失败（文件缺失或权限问题）；打印期望路径，绝不回落默认值。
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// TOML 解析失败（语法错误、类型错误、缺必填键或出现未知键）。
    Parse {
        path: Option<PathBuf>,
        message: String,
    },
    /// 单个权重值非法（NaN / inf / 负数）。
    InvalidWeight {
        field: &'static str,
        value: f64,
        reason: &'static str,
    },
    /// 三项权重之和偏离 1.0 超出容差。
    WeightSumMismatch {
        sum: f64,
        expected: f64,
        tolerance: f64,
    },
    /// `exam_hard_constraint` 为 `false`（硬约束不允许关闭）。
    ExamHardConstraintDisabled,
    /// `[metrics]` 口径配置非法（空说明、非有限数、负值或破坏单调性）。
    InvalidMetricPolicy {
        field: &'static str,
        message: String,
    },
    /// 待计分指标值非法（NaN / inf / 越界）。
    InvalidMetricValue {
        field: &'static str,
        value: f64,
        reason: &'static str,
    },
    /// `stability = None` 时剩余有效权重（`kspc + regret`）之和为 0，无法重归一。
    NoActiveWeights,
    /// 语料反演输入数据非法（空样本、桶计数与样本数不符、未知桶名或非正基线 KSPC）。
    CorpusData {
        group: &'static str,
        message: String,
    },
    /// 稳定性输入非法（空切片或两次快照长度不一致）。
    StabilityInput { message: String },
    /// exam 结果解析或自洽校验失败。
    ExamData { message: String },
}

impl fmt::Display for ObjectiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(
                f,
                "读取目标函数配置失败（期望路径: {}）: {source}",
                path.display()
            ),
            Self::Parse {
                path: Some(p),
                message,
            } => write!(f, "解析目标函数配置失败（{}）: {message}", p.display()),
            Self::Parse {
                path: None,
                message,
            } => write!(f, "解析目标函数配置失败: {message}"),
            Self::InvalidWeight {
                field,
                value,
                reason,
            } => write!(f, "权重 `{field}` 非法（值={value}）: {reason}"),
            Self::WeightSumMismatch {
                sum,
                expected,
                tolerance,
            } => write!(
                f,
                "权重之和必须为 {expected:.6}（容差 {tolerance:.0e}），实际总和={sum:.6}"
            ),
            Self::ExamHardConstraintDisabled => {
                write!(f, "`exam_hard_constraint` 必须为 true（硬约束不允许关闭）")
            }
            Self::InvalidMetricPolicy { field, message } => {
                write!(f, "[metrics].`{field}` 校验失败: {message}")
            }
            Self::InvalidMetricValue {
                field,
                value,
                reason,
            } => write!(f, "指标 `{field}` 非法（值={value}）: {reason}"),
            Self::NoActiveWeights => write!(
                f,
                "stability 未参与计分且 kspc + regret 权重和为 0，无法重归一"
            ),
            Self::CorpusData { group, message } => {
                write!(f, "语料组 `{group}` 数据异常: {message}")
            }
            Self::StabilityInput { message } => write!(f, "stability 输入异常: {message}"),
            Self::ExamData { message } => write!(f, "exam 结果异常: {message}"),
        }
    }
}

impl Error for ObjectiveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// `[metrics]` 段：各指标说明与 `regret` 分桶代价权重（与 `crates/schema/objective.toml` 一一对应）。
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MetricPolicy {
    pub kspc_description: String,
    pub regret_description: String,
    pub stability_description: String,
    pub exam_description: String,
    pub regret_rank2_weight: f64,
    pub regret_rank3_weight: f64,
    pub regret_rank4_9_weight: f64,
    pub regret_rank10_plus_weight: f64,
    pub regret_miss_weight: f64,
}

impl MetricPolicy {
    /// 校验说明非空、分桶权重有限非负且满足单调不变量：
    /// `0 <= rank2 <= rank3 <= rank4_9 <= rank10_plus < miss`（且 `miss > 0`）。
    pub fn validate(&self) -> Result<(), ObjectiveError> {
        for (field, desc) in [
            ("kspc_description", &self.kspc_description),
            ("regret_description", &self.regret_description),
            ("stability_description", &self.stability_description),
            ("exam_description", &self.exam_description),
        ] {
            if desc.trim().is_empty() {
                return Err(ObjectiveError::InvalidMetricPolicy {
                    field,
                    message: "指标说明不能为空".to_string(),
                });
            }
        }

        let weights = [
            ("regret_rank2_weight", self.regret_rank2_weight),
            ("regret_rank3_weight", self.regret_rank3_weight),
            ("regret_rank4_9_weight", self.regret_rank4_9_weight),
            ("regret_rank10_plus_weight", self.regret_rank10_plus_weight),
            ("regret_miss_weight", self.regret_miss_weight),
        ];
        for (field, val) in weights {
            if !val.is_finite() || val < 0.0 {
                return Err(ObjectiveError::InvalidMetricPolicy {
                    field,
                    message: format!("必须为有限非负数，实际={val}"),
                });
            }
        }

        if self.regret_miss_weight <= 0.0 {
            return Err(ObjectiveError::InvalidMetricPolicy {
                field: "regret_miss_weight",
                message: "必须严格大于 0（作为遗憾率归一化分母）".to_string(),
            });
        }
        if self.regret_rank2_weight > self.regret_rank3_weight {
            return Err(ObjectiveError::InvalidMetricPolicy {
                field: "regret_rank3_weight",
                message: format!(
                    "必须 >= regret_rank2_weight（{} < {}）",
                    self.regret_rank3_weight, self.regret_rank2_weight
                ),
            });
        }
        if self.regret_rank3_weight > self.regret_rank4_9_weight {
            return Err(ObjectiveError::InvalidMetricPolicy {
                field: "regret_rank4_9_weight",
                message: format!(
                    "必须 >= regret_rank3_weight（{} < {}）",
                    self.regret_rank4_9_weight, self.regret_rank3_weight
                ),
            });
        }
        if self.regret_rank4_9_weight > self.regret_rank10_plus_weight {
            return Err(ObjectiveError::InvalidMetricPolicy {
                field: "regret_rank10_plus_weight",
                message: format!(
                    "必须 >= regret_rank4_9_weight（{} < {}）",
                    self.regret_rank10_plus_weight, self.regret_rank4_9_weight
                ),
            });
        }
        if self.regret_rank10_plus_weight >= self.regret_miss_weight {
            return Err(ObjectiveError::InvalidMetricPolicy {
                field: "regret_miss_weight",
                message: format!(
                    "必须严格大于 regret_rank10_plus_weight（{} <= {}）",
                    self.regret_miss_weight, self.regret_rank10_plus_weight
                ),
            });
        }
        Ok(())
    }

    /// 按 `[metrics]` 分桶代价权重计算单组语料的遗憾率 `∈ [0.0, 1.0]`。
    pub fn compute_group_regret(
        &self,
        group: &'static str,
        mode: &ModeMetrics,
    ) -> Result<f64, ObjectiveError> {
        self.validate()?;
        if mode.samples == 0 {
            return Err(ObjectiveError::CorpusData {
                group,
                message: "samples 必须 > 0".to_string(),
            });
        }

        let mut counted = 0usize;
        let mut penalty_sum = 0.0f64;
        for (bucket, &count) in &mode.rank_distribution {
            let weight = match bucket.as_str() {
                "rank_1" => 0.0,
                "rank_2" => self.regret_rank2_weight,
                "rank_3" => self.regret_rank3_weight,
                "rank_4_9" => self.regret_rank4_9_weight,
                "rank_10_plus" => self.regret_rank10_plus_weight,
                "miss" => self.regret_miss_weight,
                unknown => {
                    return Err(ObjectiveError::CorpusData {
                        group,
                        message: format!("rank_distribution 出现未知分桶 `{unknown}`"),
                    });
                }
            };
            counted = counted.saturating_add(count);
            penalty_sum += (count as f64) * weight;
        }

        if counted != mode.samples {
            return Err(ObjectiveError::CorpusData {
                group,
                message: format!(
                    "rank_distribution 分桶总和 ({counted}) 与 samples ({}) 不一致",
                    mode.samples
                ),
            });
        }

        let denom = (mode.samples as f64) * self.regret_miss_weight;
        Ok(penalty_sum / denom)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectiveFileRaw {
    objective: ObjectiveWeightsRaw,
    metrics: MetricPolicy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectiveWeightsRaw {
    kspc: f64,
    regret: f64,
    stability: f64,
    exam_hard_constraint: bool,
}

/// 目标函数配置（运行时从 `crates/schema/objective.toml` 加载）。
#[derive(Clone, Debug, PartialEq)]
pub struct Objective {
    pub kspc: f64,
    pub regret: f64,
    pub stability: f64,
    pub exam_hard_constraint: bool,
    pub metrics: MetricPolicy,
}

/// 待计分的三项归一化指标。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// 归一化 KSPC（三组均值 / 冻结基线均值，基线 = `1.0`，越低越好）。
    pub kspc: f64,
    /// 遗憾率（三组加权分桶遗憾率算术均值，范围 `[0.0, 1.0]`，越低越好）。
    pub regret: f64,
    /// 位置稳定性（相邻两次权重下首选不变比例，范围 `[0.0, 1.0]`，`1.0` = 完全稳定）。
    /// S3-5 无跨权重样本时必须为 `None`（禁止填假值），计分时由 `kspc + regret` 重归一。
    pub stability: Option<f64>,
}

/// 目标函数分解得分（越低越好），禁止只返回单一总分。
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ScoreBreakdown {
    /// 加权总损失（越低越好）。
    pub total: f64,
    /// KSPC 贡献项：`effective_kspc_weight * metrics.kspc`。
    pub kspc_term: f64,
    /// Regret 贡献项：`effective_regret_weight * metrics.regret`。
    pub regret_term: f64,
    /// Stability 损失贡献项：`Some(effective_stability_weight * (1.0 - stability))`；
    /// 当 `metrics.stability` 为 `None` 时为 `None`。
    pub stability_term: Option<f64>,
    /// 本次计分实际生效的 `kspc` 权重。
    pub effective_kspc_weight: f64,
    /// 本次计分实际生效的 `regret` 权重。
    pub effective_regret_weight: f64,
    /// 本次计分实际生效的 `stability` 权重（缺省时为 `0.0`）。
    pub effective_stability_weight: f64,
}

impl Objective {
    /// 运行时从指定路径加载并校验 `objective.toml`（严禁 `include_str!`，文件缺失直接报错）。
    pub fn load(path: &Path) -> Result<Self, ObjectiveError> {
        let raw = fs::read_to_string(path).map_err(|source| ObjectiveError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let parsed: ObjectiveFileRaw = toml::from_str(&raw).map_err(|e| ObjectiveError::Parse {
            path: Some(path.to_path_buf()),
            message: e.to_string(),
        })?;
        let obj = Self {
            kspc: parsed.objective.kspc,
            regret: parsed.objective.regret,
            stability: parsed.objective.stability,
            exam_hard_constraint: parsed.objective.exam_hard_constraint,
            metrics: parsed.metrics,
        };
        obj.validate()?;
        Ok(obj)
    }

    /// 从 TOML 文本解析并校验（供测试与工具复用；不提供任何默认权重兜底）。
    pub fn parse_toml_str(raw: &str) -> Result<Self, ObjectiveError> {
        let parsed: ObjectiveFileRaw = toml::from_str(raw).map_err(|e| ObjectiveError::Parse {
            path: None,
            message: e.to_string(),
        })?;
        let obj = Self {
            kspc: parsed.objective.kspc,
            regret: parsed.objective.regret,
            stability: parsed.objective.stability,
            exam_hard_constraint: parsed.objective.exam_hard_constraint,
            metrics: parsed.metrics,
        };
        obj.validate()?;
        Ok(obj)
    }

    /// 校验权重非负有限、三项和为 1.0（容差 `1e-6`）、`exam_hard_constraint == true` 及 `[metrics]` 不变量。
    pub fn validate(&self) -> Result<(), ObjectiveError> {
        for (field, value) in [
            ("kspc", self.kspc),
            ("regret", self.regret),
            ("stability", self.stability),
        ] {
            if !value.is_finite() {
                return Err(ObjectiveError::InvalidWeight {
                    field,
                    value,
                    reason: "权重必须为有限浮点数（拒绝 NaN / inf）",
                });
            }
            if value < 0.0 {
                return Err(ObjectiveError::InvalidWeight {
                    field,
                    value,
                    reason: "权重必须 >= 0.0",
                });
            }
        }

        let sum = self.kspc + self.regret + self.stability;
        if (sum - 1.0).abs() > WEIGHT_SUM_TOLERANCE {
            return Err(ObjectiveError::WeightSumMismatch {
                sum,
                expected: 1.0,
                tolerance: WEIGHT_SUM_TOLERANCE,
            });
        }

        if !self.exam_hard_constraint {
            return Err(ObjectiveError::ExamHardConstraintDisabled);
        }

        self.metrics.validate()?;
        Ok(())
    }

    /// 计算三项分解得分（越低越好）。
    ///
    /// - 当 `m.stability` 为 `Some(s)` 时：按原始权重计算 `kspc_term`、`regret_term` 与
    ///   `stability_term = Some(w_stability * (1.0 - s))`。
    /// - 当 `m.stability` 为 `None`（S3-5 单配置运行）时：剔除 `stability`，将 `kspc` 与 `regret`
    ///   按 `kspc + regret` 重新归一，并返回 `stability_term = None`。
    pub fn score(&self, m: &Metrics) -> Result<ScoreBreakdown, ObjectiveError> {
        self.validate()?;

        if !m.kspc.is_finite() || m.kspc < 0.0 {
            return Err(ObjectiveError::InvalidMetricValue {
                field: "kspc",
                value: m.kspc,
                reason: "必须为有限非负数",
            });
        }
        if !m.regret.is_finite() || !(0.0..=1.0).contains(&m.regret) {
            return Err(ObjectiveError::InvalidMetricValue {
                field: "regret",
                value: m.regret,
                reason: "必须位于 [0.0, 1.0] 区间内",
            });
        }

        match m.stability {
            Some(s) => {
                if !s.is_finite() || !(0.0..=1.0).contains(&s) {
                    return Err(ObjectiveError::InvalidMetricValue {
                        field: "stability",
                        value: s,
                        reason: "必须位于 [0.0, 1.0] 区间内",
                    });
                }
                let kspc_term = self.kspc * m.kspc;
                let regret_term = self.regret * m.regret;
                let stability_term = self.stability * (1.0 - s);
                Ok(ScoreBreakdown {
                    total: kspc_term + regret_term + stability_term,
                    kspc_term,
                    regret_term,
                    stability_term: Some(stability_term),
                    effective_kspc_weight: self.kspc,
                    effective_regret_weight: self.regret,
                    effective_stability_weight: self.stability,
                })
            }
            None => {
                let active_sum = self.kspc + self.regret;
                if active_sum <= 1e-12 {
                    return Err(ObjectiveError::NoActiveWeights);
                }
                let eff_kspc = self.kspc / active_sum;
                let eff_regret = self.regret / active_sum;
                let kspc_term = eff_kspc * m.kspc;
                let regret_term = eff_regret * m.regret;
                Ok(ScoreBreakdown {
                    total: kspc_term + regret_term,
                    kspc_term,
                    regret_term,
                    stability_term: None,
                    effective_kspc_weight: eff_kspc,
                    effective_regret_weight: eff_regret,
                    effective_stability_weight: 0.0,
                })
            }
        }
    }

    /// 从当前语料反演报告与冻结基线报告计算归一化 `kspc` 与 `regret` 明细。
    pub fn compute_corpus_metrics(
        &self,
        current: &CorpusReport,
        baseline: &CorpusReport,
    ) -> Result<CorpusMetricsBreakdown, ObjectiveError> {
        self.validate()?;

        let validate_kspc = |group: &'static str, v: f64| -> Result<f64, ObjectiveError> {
            if !v.is_finite() || v <= 0.0 {
                return Err(ObjectiveError::CorpusData {
                    group,
                    message: format!("kspc 必须为有限正数，实际={v}"),
                });
            }
            Ok(v)
        };

        let cur_fp = validate_kspc("full_pinyin", current.full_pinyin.kspc)?;
        let cur_ty = validate_kspc("typo_injected", current.typo_injected.kspc)?;
        let cur_aw = validate_kspc("article_words", current.article_words.kspc)?;

        let base_fp = validate_kspc("baseline.full_pinyin", baseline.full_pinyin.kspc)?;
        let base_ty = validate_kspc("baseline.typo_injected", baseline.typo_injected.kspc)?;
        let base_aw = validate_kspc("baseline.article_words", baseline.article_words.kspc)?;

        let kspc_raw_mean = (cur_fp + cur_ty + cur_aw) / 3.0;
        let kspc_baseline_mean = (base_fp + base_ty + base_aw) / 3.0;
        let kspc_norm = kspc_raw_mean / kspc_baseline_mean;

        let regret_full_pinyin = self
            .metrics
            .compute_group_regret("full_pinyin", &current.full_pinyin)?;
        let regret_typo_injected = self
            .metrics
            .compute_group_regret("typo_injected", &current.typo_injected)?;
        let regret_article_words = self
            .metrics
            .compute_group_regret("article_words", &current.article_words)?;
        let regret_mean = (regret_full_pinyin + regret_typo_injected + regret_article_words) / 3.0;

        Ok(CorpusMetricsBreakdown {
            kspc_full_pinyin: cur_fp,
            kspc_typo_injected: cur_ty,
            kspc_article_words: cur_aw,
            kspc_raw_mean,
            kspc_baseline_mean,
            kspc_norm,
            regret_full_pinyin,
            regret_typo_injected,
            regret_article_words,
            regret_mean,
        })
    }
}

/// 与 `tools/corpus_invert` 输出及 `tools/baseline/2026-12/corpus_invert.json` 对齐的报告结构。
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct CorpusReport {
    pub full_pinyin: ModeMetrics,
    pub typo_injected: ModeMetrics,
    pub article_words: ModeMetrics,
}

/// 单组语料反演指标。
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct ModeMetrics {
    pub samples: usize,
    pub top1_exact_pct: f64,
    pub top1_char_acc_pct: f64,
    pub top1_char_acc_ci95: [f64; 2],
    pub kspc: f64,
    pub rank_distribution: BTreeMap<String, usize>,
}

/// 三组语料反演推导出的 `kspc` 与 `regret` 明细。
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct CorpusMetricsBreakdown {
    pub kspc_full_pinyin: f64,
    pub kspc_typo_injected: f64,
    pub kspc_article_words: f64,
    pub kspc_raw_mean: f64,
    pub kspc_baseline_mean: f64,
    pub kspc_norm: f64,
    pub regret_full_pinyin: f64,
    pub regret_typo_injected: f64,
    pub regret_article_words: f64,
    pub regret_mean: f64,
}

impl CorpusMetricsBreakdown {
    /// 组装为可供 `Objective::score` 消费的 `Metrics`。
    /// S3-5 阶段传入 `None`（严禁填假值），S3-4 传入真实跨权重 `Some(stability)`。
    pub fn to_metrics(self, stability: Option<f64>) -> Metrics {
        Metrics {
            kspc: self.kspc_norm,
            regret: self.regret_mean,
            stability,
        }
    }
}

/// 计算位置稳定性：同一有序输入集在相邻两次权重配置下首选（top-1）候选不变的比例 `∈ [0.0, 1.0]`。
///
/// - 同一配置连续执行两次时，由于引擎严格确定性，结果必为 `1.0`。
/// - 空输入集或长度不匹配一律返回错误，绝不回落 `0.0` 或 `1.0`。
pub fn compute_stability<S: AsRef<str>>(
    prev_top1: &[S],
    next_top1: &[S],
) -> Result<f64, ObjectiveError> {
    if prev_top1.is_empty() {
        return Err(ObjectiveError::StabilityInput {
            message: "输入快照不能为空".to_string(),
        });
    }
    if prev_top1.len() != next_top1.len() {
        return Err(ObjectiveError::StabilityInput {
            message: format!(
                "两次快照长度不一致（prev={}, next={}）",
                prev_top1.len(),
                next_top1.len()
            ),
        });
    }
    let unchanged = prev_top1
        .iter()
        .zip(next_top1.iter())
        .filter(|(a, b)| a.as_ref() == b.as_ref())
        .count();
    Ok((unchanged as f64) / (prev_top1.len() as f64))
}

/// `exam-cases.tsv` 考试结果摘要（用于硬约束判定）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExamSummary {
    pub pass: usize,
    pub all: usize,
    pub failed_cases: Vec<String>,
}

impl ExamSummary {
    /// 自洽校验：`all > 0`、`pass <= all` 且去重后的 `failed_cases` 条数严格等于 `all - pass`。
    pub fn validate(&self) -> Result<(), ObjectiveError> {
        if self.all == 0 {
            return Err(ObjectiveError::ExamData {
                message: "exam 用例总数 all 必须 > 0".to_string(),
            });
        }
        if self.pass > self.all {
            return Err(ObjectiveError::ExamData {
                message: format!("exam pass ({}) > all ({})", self.pass, self.all),
            });
        }
        let unique_failed: BTreeSet<&str> = self.failed_cases.iter().map(String::as_str).collect();
        let expected_failed = self.all - self.pass;
        if unique_failed.len() != expected_failed {
            return Err(ObjectiveError::ExamData {
                message: format!(
                    "exam 失败明细条数与总计不一致（统计失败 {expected_failed} 条，明细去重后 {} 条）",
                    unique_failed.len()
                ),
            });
        }
        Ok(())
    }

    /// 解析 `exam.exe` 标准输出文本（与 `tools/baseline/collect_baseline.py` 逐字同口径）。
    pub fn parse_exam_stdout(text: &str) -> Result<Self, ObjectiveError> {
        let mut total_pair: Option<(usize, usize)> = None;
        let mut in_real_failures = false;
        let mut failed_set: BTreeSet<String> = BTreeSet::new();

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if let Some(rest) = line.strip_prefix("总计") {
                let first_token = rest.split_whitespace().next().unwrap_or("");
                if let Some((p_str, a_str)) = first_token.split_once('/')
                    && let (Ok(pass), Ok(all)) = (p_str.parse::<usize>(), a_str.parse::<usize>())
                {
                    total_pair = Some((pass, all));
                }
            }
            if line.starts_with("失败明细（不计已知缺陷）") {
                in_real_failures = true;
                continue;
            }
            if in_real_failures {
                if line.is_empty() || line.starts_with("已知缺陷 FAIL 明细") {
                    in_real_failures = false;
                    continue;
                }
                if line.starts_with('[')
                    && let Some((case_id, _)) = line.split_once('→')
                {
                    let trimmed = case_id.trim();
                    if !trimmed.is_empty() {
                        failed_set.insert(trimmed.to_string());
                    }
                }
            }
        }

        let (pass, all) = total_pair.ok_or_else(|| ObjectiveError::ExamData {
            message: "未在 exam 输出中找到 `总计 <pass>/<all>` 行".to_string(),
        })?;
        let summary = Self {
            pass,
            all,
            failed_cases: failed_set.into_iter().collect(),
        };
        summary.validate()?;
        Ok(summary)
    }
}

/// `exam-cases.tsv` 硬约束判定结果。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExamGateVerdict {
    pub passed: bool,
    pub current_pass: usize,
    pub current_all: usize,
    pub baseline_pass: usize,
    pub baseline_all: usize,
    pub new_failures: Vec<String>,
    pub fixed_cases: Vec<String>,
}

/// 判定 `exam` 硬约束：通过数不低于基线且逐用例零新增失败（防一升一降掩盖退化）。
pub fn evaluate_exam_hard_constraint(
    current: &ExamSummary,
    baseline: &ExamSummary,
) -> Result<ExamGateVerdict, ObjectiveError> {
    current.validate()?;
    baseline.validate()?;

    let base_failed: BTreeSet<&str> = baseline.failed_cases.iter().map(String::as_str).collect();
    let cur_failed: BTreeSet<&str> = current.failed_cases.iter().map(String::as_str).collect();

    let new_failures: Vec<String> = cur_failed
        .difference(&base_failed)
        .map(|s| (*s).to_string())
        .collect();
    let fixed_cases: Vec<String> = base_failed
        .difference(&cur_failed)
        .map(|s| (*s).to_string())
        .collect();

    let passed = current.pass >= baseline.pass && new_failures.is_empty();
    Ok(ExamGateVerdict {
        passed,
        current_pass: current.pass,
        current_all: current.all,
        baseline_pass: baseline.pass,
        baseline_all: baseline.all,
        new_failures,
        fixed_cases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    fn valid_toml() -> &'static str {
        r#"
[objective]
kspc = 0.50
regret = 0.30
stability = 0.20
exam_hard_constraint = true

[metrics]
kspc_description = "kspc desc"
regret_description = "regret desc"
stability_description = "stability desc"
exam_description = "exam desc"
regret_rank2_weight = 1.0
regret_rank3_weight = 2.0
regret_rank4_9_weight = 9.0
regret_rank10_plus_weight = 10.0
regret_miss_weight = 12.0
"#
    }

    #[test]
    fn loads_repo_objective_toml_with_default_weights() {
        let path = repo_root().join("crates/schema/objective.toml");
        let obj = Objective::load(&path).expect("repo objective.toml must load and validate");
        assert!((obj.kspc - 0.50).abs() < 1e-12);
        assert!((obj.regret - 0.30).abs() < 1e-12);
        assert!((obj.stability - 0.20).abs() < 1e-12);
        assert!(obj.exam_hard_constraint);
        assert!((obj.metrics.regret_rank4_9_weight - 9.0).abs() < 1e-12);
        assert!((obj.metrics.regret_miss_weight - 12.0).abs() < 1e-12);
    }

    #[test]
    fn missing_file_errors_with_expected_path_and_no_fallback() {
        let missing = repo_root().join("crates/schema/does_not_exist_objective.toml");
        let err = Objective::load(&missing).expect_err("missing file must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("does_not_exist_objective.toml"),
            "error must report expected path, got: {msg}"
        );
    }

    #[test]
    fn rejects_weight_sum_mismatch_and_invalid_floats() {
        let bad_sum = valid_toml().replace("kspc = 0.50", "kspc = 0.60");
        assert!(matches!(
            Objective::parse_toml_str(&bad_sum),
            Err(ObjectiveError::WeightSumMismatch { .. })
        ));

        let neg = valid_toml()
            .replace("kspc = 0.50", "kspc = -0.10")
            .replace("regret = 0.30", "regret = 0.90");
        assert!(matches!(
            Objective::parse_toml_str(&neg),
            Err(ObjectiveError::InvalidWeight { field: "kspc", .. })
        ));

        let mut obj = Objective::parse_toml_str(valid_toml()).unwrap();
        obj.kspc = f64::NAN;
        assert!(matches!(
            obj.validate(),
            Err(ObjectiveError::InvalidWeight { field: "kspc", .. })
        ));

        obj.kspc = f64::INFINITY;
        assert!(matches!(
            obj.validate(),
            Err(ObjectiveError::InvalidWeight { field: "kspc", .. })
        ));
    }

    #[test]
    fn rejects_false_or_missing_exam_hard_constraint() {
        let disabled = valid_toml().replace(
            "exam_hard_constraint = true",
            "exam_hard_constraint = false",
        );
        assert!(matches!(
            Objective::parse_toml_str(&disabled),
            Err(ObjectiveError::ExamHardConstraintDisabled)
        ));

        let missing = valid_toml().replace("exam_hard_constraint = true\n", "");
        assert!(matches!(
            Objective::parse_toml_str(&missing),
            Err(ObjectiveError::Parse { .. })
        ));
    }

    #[test]
    fn rejects_unknown_fields_and_non_numeric_weight() {
        let unknown_key = format!("{}\nextra_typo = 1.0\n", valid_toml());
        assert!(matches!(
            Objective::parse_toml_str(&unknown_key),
            Err(ObjectiveError::Parse { .. })
        ));

        let bad_type = valid_toml().replace("kspc = 0.50", "kspc = abc");
        let err = Objective::parse_toml_str(&bad_type).expect_err("non-numeric weight must fail");
        assert!(matches!(err, ObjectiveError::Parse { .. }));
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn rejects_non_monotonic_regret_bucket_weights() {
        let bad_bucket =
            valid_toml().replace("regret_miss_weight = 12.0", "regret_miss_weight = 9.0");
        assert!(matches!(
            Objective::parse_toml_str(&bad_bucket),
            Err(ObjectiveError::InvalidMetricPolicy {
                field: "regret_miss_weight",
                ..
            })
        ));
    }

    #[test]
    fn score_with_and_without_stability_returns_exact_breakdown() {
        let obj = Objective::parse_toml_str(valid_toml()).unwrap();

        // S3-5 模式：stability=None -> 剔除并按 kspc+regret=0.80 重归一为 0.625 / 0.375
        let s35 = obj
            .score(&Metrics {
                kspc: 1.0,
                regret: 0.4,
                stability: None,
            })
            .unwrap();
        assert!((s35.effective_kspc_weight - 0.625).abs() < 1e-12);
        assert!((s35.effective_regret_weight - 0.375).abs() < 1e-12);
        assert_eq!(s35.effective_stability_weight, 0.0);
        assert!((s35.kspc_term - 0.625).abs() < 1e-12);
        assert!((s35.regret_term - 0.15).abs() < 1e-12);
        assert_eq!(s35.stability_term, None);
        assert!((s35.total - 0.775).abs() < 1e-12);

        // S3-4 模式：stability=Some(0.90) -> 损失项 = 0.20 * (1.0 - 0.90) = 0.02
        let s34 = obj
            .score(&Metrics {
                kspc: 1.0,
                regret: 0.4,
                stability: Some(0.90),
            })
            .unwrap();
        assert!((s34.kspc_term - 0.50).abs() < 1e-12);
        assert!((s34.regret_term - 0.12).abs() < 1e-12);
        assert!((s34.stability_term.unwrap() - 0.02).abs() < 1e-12);
        assert!((s34.total - 0.64).abs() < 1e-12);

        // 稳定性下降（0.90 -> 0.70）必须使损失严格上升
        let worse_stab = obj
            .score(&Metrics {
                kspc: 1.0,
                regret: 0.4,
                stability: Some(0.70),
            })
            .unwrap();
        assert!(worse_stab.total > s34.total);
    }

    #[test]
    fn stability_same_config_twice_is_exact_one() {
        let run1 = vec!["你好", "世界", "输入法", "今天天气"];
        let run2 = vec!["你好", "世界", "输入法", "今天天气"];
        let stab = compute_stability(&run1, &run2).unwrap();
        assert_eq!(stab, 1.0);

        let shifted = vec!["你好", "世界", "输入", "今天天气"];
        assert!((compute_stability(&run1, &shifted).unwrap() - 0.75).abs() < 1e-12);

        assert!(matches!(
            compute_stability::<&str>(&[], &[]),
            Err(ObjectiveError::StabilityInput { .. })
        ));
        assert!(matches!(
            compute_stability(&run1, &["你好"]),
            Err(ObjectiveError::StabilityInput { .. })
        ));
    }

    #[test]
    fn frozen_baseline_corpus_metrics_are_repeatable_and_unit_kspc() {
        let root = repo_root();
        let obj = Objective::load(&root.join("crates/schema/objective.toml")).unwrap();
        let raw = fs::read_to_string(root.join("tools/baseline/2026-12/corpus_invert.json"))
            .expect("read frozen baseline corpus_invert.json");
        let base: CorpusReport = serde_json::from_str(&raw).expect("parse corpus_invert.json");

        let m1 = obj.compute_corpus_metrics(&base, &base).unwrap();
        let m2 = obj.compute_corpus_metrics(&base, &base).unwrap();
        assert_eq!(m1, m2);
        assert!((m1.kspc_norm - 1.0).abs() < 1e-12);
        assert!((0.0..=1.0).contains(&m1.regret_mean));
        // full_pinyin: (44*1 + 6*2 + 1*9 + 59*12) / (500*12) = 773/6000
        assert!((m1.regret_full_pinyin - 773.0 / 6000.0).abs() < 1e-12);
        // typo_injected: (1*1 + 461*12) / (500*12) = 5533/6000
        assert!((m1.regret_typo_injected - 5533.0 / 6000.0).abs() < 1e-12);
        // article_words: (8*1 + 5*2 + 2*9 + 9*12) / (69*12) = 144/828
        assert!((m1.regret_article_words - 144.0 / 828.0).abs() < 1e-12);
    }

    #[test]
    fn exam_hard_constraint_detects_new_case_regression() {
        let base = ExamSummary {
            pass: 291,
            all: 296,
            failed_cases: vec![
                "case_a".into(),
                "case_b".into(),
                "case_c".into(),
                "case_d".into(),
                "case_e".into(),
            ],
        };
        // 同基线：通过
        let same = evaluate_exam_hard_constraint(&base, &base).unwrap();
        assert!(same.passed);
        assert!(same.new_failures.is_empty());

        // 一升一降（总分仍为 291/296，但新增了 case_f 失败）：硬约束必须 FAIL
        let swapped = ExamSummary {
            pass: 291,
            all: 296,
            failed_cases: vec![
                "case_a".into(),
                "case_b".into(),
                "case_c".into(),
                "case_d".into(),
                "case_f".into(),
            ],
        };
        let verdict = evaluate_exam_hard_constraint(&swapped, &base).unwrap();
        assert!(!verdict.passed);
        assert_eq!(verdict.new_failures, vec!["case_f"]);
        assert_eq!(verdict.fixed_cases, vec!["case_e"]);

        // 模拟 exam.exe stdout 解析
        let stdout = "\
总计 291/296 通过（98.3%）
已知缺陷 11/11 通过（100.0%，FAIL 不计入总计与退出码）

失败明细（不计已知缺陷）：
  [L3-A] a b → 范围 1，miss
        实际: #1 x
  [L3-B] c d → 范围 1，miss
  [L4-A] e f → 范围 1，miss
  [L4-B] g h → 范围 1，miss
  [L5-B] i j → 范围 1，miss

已知缺陷 FAIL 明细：
  [L9] z y → 范围 1，miss
";
        let parsed = ExamSummary::parse_exam_stdout(stdout).unwrap();
        assert_eq!(parsed.pass, 291);
        assert_eq!(parsed.all, 296);
        assert_eq!(parsed.failed_cases.len(), 5);
    }

    #[test]
    fn rejects_unknown_rank_bucket_and_sample_count_mismatch() {
        let obj = Objective::parse_toml_str(valid_toml()).unwrap();
        let bad_bucket = ModeMetrics {
            samples: 10,
            top1_exact_pct: 50.0,
            top1_char_acc_pct: 90.0,
            top1_char_acc_ci95: [88.0, 92.0],
            kspc: 3.0,
            rank_distribution: BTreeMap::from([
                ("rank_1".to_string(), 9),
                ("rank_mystery".to_string(), 1),
            ]),
        };
        assert!(matches!(
            obj.metrics.compute_group_regret("full_pinyin", &bad_bucket),
            Err(ObjectiveError::CorpusData {
                group: "full_pinyin",
                ..
            })
        ));

        let mismatch_count = ModeMetrics {
            samples: 10,
            top1_exact_pct: 50.0,
            top1_char_acc_pct: 90.0,
            top1_char_acc_ci95: [88.0, 92.0],
            kspc: 3.0,
            rank_distribution: BTreeMap::from([("rank_1".to_string(), 9)]),
        };
        assert!(matches!(
            obj.metrics
                .compute_group_regret("full_pinyin", &mismatch_count),
            Err(ObjectiveError::CorpusData {
                group: "full_pinyin",
                ..
            })
        ));
    }

    #[test]
    fn rejects_zero_active_weights_when_stability_missing() {
        let only_stability = valid_toml()
            .replace("kspc = 0.50", "kspc = 0.0")
            .replace("regret = 0.30", "regret = 0.0")
            .replace("stability = 0.20", "stability = 1.0");
        let obj = Objective::parse_toml_str(&only_stability).unwrap();
        assert!(matches!(
            obj.score(&Metrics {
                kspc: 1.0,
                regret: 0.2,
                stability: None,
            }),
            Err(ObjectiveError::NoActiveWeights)
        ));
    }

    #[test]
    fn load_reflects_disk_edits_at_runtime() {
        let tmp = std::env::temp_dir().join(format!(
            "taishen_objective_runtime_test_{}.toml",
            std::process::id()
        ));
        fs::write(&tmp, valid_toml()).unwrap();
        let first = Objective::load(&tmp).unwrap();
        assert!((first.kspc - 0.50).abs() < 1e-12);

        let updated = valid_toml()
            .replace("kspc = 0.50", "kspc = 0.40")
            .replace("regret = 0.30", "regret = 0.40");
        fs::write(&tmp, updated).unwrap();
        let second = Objective::load(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        assert!((second.kspc - 0.40).abs() < 1e-12);
        assert!((second.regret - 0.40).abs() < 1e-12);
    }
}
