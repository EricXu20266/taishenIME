//! 泰深输入法升级门禁类型（N8，ARCHITECTURE-OMNIPLATFORM.md §9）。
//!
//! 慢脑权重补丁、词库、`decode`、模型的升级都必须经过反事实门禁。本 crate 在**类型层**
//! 锁死这一点：[`GatedUpgrade<T>`] 的字段私有，唯一构造入口是 [`GatedUpgrade::approve`]，
//! 且 `approve` 只在三项门禁全过时才产出实例。没有 `From`、没有 `Default`、没有任何
//! 返回 `&mut T` 的方法——绕过门禁在编译期即失败。
//!
//! 用户操作与在线学词不受此约束（N8 原文），因此本类型只约束「升级产物」。
//!
//! # 无法绕过门禁的三条编译期证明
//!
//! 字面量构造（字段私有）：
//!
//! ```compile_fail
//! use gated::{GateRecord, GatedUpgrade};
//! let record = GateRecord {
//!     exam_passed: true,
//!     corpus_top1_not_decreasing: true,
//!     objective_score_q20: 2000,
//! };
//! let _u = GatedUpgrade { value: 1i32, record };
//! ```
//!
//! `From` 转换（无 `From` 实现）：
//!
//! ```compile_fail
//! use gated::GatedUpgrade;
//! let _u: GatedUpgrade<i32> = GatedUpgrade::from(1i32);
//! ```
//!
//! 取内部可变值（无可变出口）：
//!
//! ```compile_fail
//! use gated::{GateRecord, GatedUpgrade};
//! let record = GateRecord {
//!     exam_passed: true,
//!     corpus_top1_not_decreasing: true,
//!     objective_score_q20: 2000,
//! };
//! let u = GatedUpgrade::approve(1i32, record, 1000).unwrap();
//! let _r: &mut i32 = u.value();
//! ```

#![forbid(unsafe_code)]

/// 一次门禁判定的三项读数（反事实回放产出）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateRecord {
    /// exam 硬约束是否通过（任一基线用例退化即 false）。
    pub exam_passed: bool,
    /// 语料反演 Top-1 是否未退化。
    pub corpus_top1_not_decreasing: bool,
    /// 新版本门禁综合分（Q20 定点；本门禁语义下越高越优）。
    pub objective_score_q20: i64,
}

/// 经门禁放行的升级产物。字段私有，只能由 [`GatedUpgrade::approve`] 构造。
#[derive(Debug, Clone)]
pub struct GatedUpgrade<T> {
    value: T,
    record: GateRecord,
}

/// 门禁拒绝原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateError {
    /// exam 硬约束退化。
    ExamRegressed,
    /// 语料反演 Top-1 退化。
    CorpusTop1Regressed,
    /// 门禁综合分未严格优于当前版本。
    ObjectiveNotImproved,
}

impl<T> GatedUpgrade<T> {
    /// 唯一构造入口：三项门禁全过才产出。
    ///
    /// 依次校验 `exam_passed`、`corpus_top1_not_decreasing` 必为 `true`，
    /// 且 `record.objective_score_q20` 必须**严格大于** `current_score_q20`
    /// （严格优于才允许升级）；任一项不满足返回对应 [`GateError`]。
    pub fn approve(
        value: T,
        record: GateRecord,
        current_score_q20: i64,
    ) -> Result<Self, GateError> {
        if !record.exam_passed {
            return Err(GateError::ExamRegressed);
        }
        if !record.corpus_top1_not_decreasing {
            return Err(GateError::CorpusTop1Regressed);
        }
        if record.objective_score_q20 <= current_score_q20 {
            return Err(GateError::ObjectiveNotImproved);
        }
        Ok(Self { value, record })
    }

    /// 只读返回升级产物。
    pub fn value(&self) -> &T {
        &self.value
    }

    /// 只读返回门禁读数。
    pub fn record(&self) -> &GateRecord {
        &self.record
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(exam: bool, corpus: bool, score: i64) -> GateRecord {
        GateRecord {
            exam_passed: exam,
            corpus_top1_not_decreasing: corpus,
            objective_score_q20: score,
        }
    }

    #[test]
    fn exam_regressed_is_rejected() {
        let result = GatedUpgrade::approve(1i32, record(false, true, 3000), 2000);
        assert!(matches!(result, Err(GateError::ExamRegressed)));
    }

    #[test]
    fn corpus_top1_regressed_is_rejected() {
        let result = GatedUpgrade::approve(1i32, record(true, false, 3000), 2000);
        assert!(matches!(result, Err(GateError::CorpusTop1Regressed)));
    }

    #[test]
    fn objective_not_improved_is_rejected() {
        // 边界：相等必须拒绝（严格优于才允许升级）。
        let equal = GatedUpgrade::approve(1i32, record(true, true, 2000), 2000);
        assert!(matches!(equal, Err(GateError::ObjectiveNotImproved)));
        // 分数更低（更差）同样拒绝。
        let worse = GatedUpgrade::approve(1i32, record(true, true, 1000), 2000);
        assert!(matches!(worse, Err(GateError::ObjectiveNotImproved)));
    }

    #[test]
    fn happy_path_passes_all_gates() {
        let rec = record(true, true, 2500);
        let upgraded = GatedUpgrade::approve(42i32, rec, 2000).expect("三项全过应放行");
        assert_eq!(upgraded.value(), &42);
        assert_eq!(upgraded.record(), &rec);
    }
}
