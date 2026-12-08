//! `#![no_std] + alloc` 组合内只读用户记忆契约（[`MemoryView`] 与 [`EmptyMemoryView`]）。
//!
//! 约束：
//! - **A1 / N9**：所有方法均为纯 `&self` 只读查询，按 `EditState.memory_epoch` 钉住快照，
//!   与后台 WAL 落盘、并发写入及线程调度完全解耦；不读取系统时钟；
//! - **N6**：[`MemoryView::content_hash128`] 返回当前 epoch 的 128 位增量哈希链头，
//!   填入 `protocol::Provenance.memory`；
//! - **N10**：置顶/降权判定优先尊重用户显式操作，自动策略不得覆写。

use alloc::string::String;
use alloc::vec::Vec;
use dict::Sha256;
use protocol::Hash128;

/// 完整拼音用户词单条记录 `(word, freq)`。
pub type MemoryFullEntry = (String, u32);

/// 用户词库只读词条快照（与 `runtime::UserWordEntry` 同构，严格 `#![no_std]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWordEntry {
    pub word: String,
    pub freq: u32,
    pub last_used: i64,
    pub pinyin_len: usize,
}

/// 空用户记忆（epoch = 0）的创世 128 位哈希链头（域分离 SHA-256 截断 128 位）。
pub fn genesis_memory_hash() -> Hash128 {
    let mut h = Sha256::new();
    h.update(b"taishen.memory.genesis.v1");
    h.finalize_trunc128()
}

/// 组合期间按 `memory_epoch` 钉住的只读用户记忆视图契约（架构 §3.10）。
///
/// 设计约束：
/// - 全部方法只接受 `&self`（零写方法、对象安全，可供 `core::step` 消费）；
/// - 实现方（`runtime::UserMemoryView`）通过多版本叠加层保证：同一 `epoch` 视图的内容
///   在组合期间永不漂移，后台线程调度与异步落盘不影响任何查询结果（N9）。
pub trait MemoryView: Send + Sync {
    /// 本视图对应的 `memory_epoch`（组合边界才前进）。
    fn epoch(&self) -> u64;

    /// 本视图对应的 128 位增量哈希链头（对应 `Provenance.memory`，N6）。
    fn content_hash128(&self) -> Hash128;

    /// 快捷短语精确查询（`code` 应已小写化）。
    fn lookup_phrase(&self, code: &str) -> Option<&str>;

    /// `code` 是否为用户显式配置的短语键（T0 优先级）。
    fn is_user_phrase(&self, code: &str) -> bool {
        let _ = code;
        false
    }

    /// 离线上下文先验搭配表（`prev -> [(next, weight)]`）。
    fn context_prior(&self, prev: &str) -> &[(String, u32)];

    /// 用户在线学习型上下文搭配表（`prev -> [(next, weight)]`，命中时优先于离线先验）。
    fn learned_context(&self, prev: &str) -> &[(String, u32)] {
        let _ = prev;
        &[]
    }

    /// 词级置顶判定（N10：用户显式置顶优先于自动策略）。
    fn is_pinned(&self, word: &str) -> bool;

    /// 词级降权判定（N10：用户显式降权优先于自动策略）。
    fn is_demoted(&self, word: &str) -> bool;

    /// 编码级置顶判定（编码级优先，回退词级置顶；N10）。
    fn is_pinned_for(&self, pinyin: &str, word: &str) -> bool {
        let _ = pinyin;
        !self.is_demoted(word) && self.is_pinned(word)
    }

    /// 精确编码级置顶判定（不含词级全局置顶，供部分选段免压规则区分编码级与词级置顶）。
    fn is_scoped_pinned(&self, pinyin: &str, word: &str) -> bool {
        self.is_pinned_for(pinyin, word) && !self.is_pinned(word)
    }

    /// 编码级降权判定（编码级优先，回退词级降权；N10）。
    fn is_demoted_for(&self, pinyin: &str, word: &str) -> bool {
        let _ = pinyin;
        self.is_demoted(word)
    }

    /// 词是否存在于用户词库中。
    fn is_user_word(&self, word: &str) -> bool {
        let _ = word;
        false
    }

    /// 指定领域 ID 的当前运行期热度（只读快照）。
    fn domain_heat(&self, domain_id: usize) -> i64 {
        let _ = domain_id;
        0
    }

    /// 是否存在超出默认基准热度的活跃领域。
    fn has_active_domain_heat(&self) -> bool {
        false
    }

    /// 是否激活了前台应用领域偏好档位（P1-A4；无前台应用时恒为 false）。
    fn has_active_app_domain(&self) -> bool {
        false
    }

    /// 前台宿主应用对指定领域名的 Q20 定点加分（单位 nats << 20；零配置基线下恒为 0）。
    fn app_domain_bonus_q20(&self, domain_name: &str) -> i64 {
        let _ = domain_name;
        0
    }

    /// 全拼前缀用户词列表（追加写入 `out`）。
    fn user_prefix_entries(&self, prefix: &str, out: &mut Vec<MemoryWordEntry>) {
        let _ = (prefix, out);
    }

    /// 紧凑声母简拼用户词列表（追加写入 `out`）。
    fn user_short_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        let _ = (initials, out);
    }

    /// 完整声母简拼（保留 `zh/ch/sh`）用户词列表（追加写入 `out`）。
    fn user_short_full_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        let _ = (initials, out);
    }

    /// 完整拼音精确用户词列表（追加写入 `out`）。
    fn user_full_entries(&self, pinyin: &str, out: &mut Vec<MemoryFullEntry>) {
        let _ = (pinyin, out);
    }

    /// 按词反查用户词规范读音列表：`[(pinyin, freq, last_used)]`（追加写入 `out`）。
    fn user_word_readings(&self, word: &str, out: &mut Vec<(String, u32, i64)>) {
        let _ = (word, out);
    }

    /// 判断 `word` 在用户词读音反查表中是否有记录。
    fn has_user_word_readings(&self, word: &str) -> bool {
        let _ = word;
        false
    }

    /// 完整拼音用户词全量有序遍历（回调返回 `false` 提前终止）。
    fn for_each_user_full(&self, f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool) {
        let _ = f;
    }

    /// 完整拼音用户词闭开区间 `[lo, hi)` 有序遍历（回调返回 `false` 提前终止）。
    fn for_each_user_full_range(
        &self,
        lo: &str,
        hi: Option<&str>,
        f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool,
    ) {
        let _ = (lo, hi, f);
    }

    /// 纯函数计算用户词在逻辑时刻 `now_secs` 下的 `(is_active, decay_score_x100)`（零墙钟，N9）。
    fn user_decay_eval(&self, raw_freq: u32, last_used: i64, now_secs: i64) -> (bool, u32) {
        if raw_freq == 0 {
            return (false, 0);
        }
        let active = last_used <= 0 || now_secs.saturating_sub(last_used) <= 7 * 24 * 3600;
        (active, raw_freq.saturating_mul(100))
    }
}

/// 空只读用户记忆视图（用于 `#![no_std]` 单测、Kani 桩与无用户词库降级场景）。
#[derive(Debug, Default, Clone, Copy)]
pub struct EmptyMemoryView;

impl MemoryView for EmptyMemoryView {
    fn epoch(&self) -> u64 {
        0
    }

    fn content_hash128(&self) -> Hash128 {
        genesis_memory_hash()
    }

    fn lookup_phrase(&self, _code: &str) -> Option<&str> {
        None
    }

    fn context_prior(&self, _prev: &str) -> &[(String, u32)] {
        &[]
    }

    fn is_pinned(&self, _word: &str) -> bool {
        false
    }

    fn is_demoted(&self, _word: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_memory_view_is_deterministic_and_object_safe() {
        let view: &dyn MemoryView = &EmptyMemoryView;
        assert_eq!(view.epoch(), 0);
        assert_eq!(view.content_hash128(), genesis_memory_hash());
        assert_ne!(view.content_hash128(), [0u8; 16]);
        assert_eq!(view.lookup_phrase("ts"), None);
        assert!(!view.is_user_phrase("ts"));
        assert!(view.context_prior("中国").is_empty());
        assert!(view.learned_context("中国").is_empty());
        assert!(!view.is_pinned("的"));
        assert!(!view.is_demoted("的"));
        assert!(!view.is_pinned_for("de", "的"));
        assert!(!view.is_demoted_for("de", "的"));
        assert!(!view.is_user_word("泰深"));
        assert_eq!(view.domain_heat(0), 0);
    }
}
