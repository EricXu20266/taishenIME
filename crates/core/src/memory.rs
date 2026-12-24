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

/// 纯整数解码配置快照（非吞键设置项，经 `MemoryView::decode_options` 传入 `core::step`）。
///
/// 零浮点、零 `std`，默认值与生产基线（`page_size=7`、全拼、纠错/混输/补全/联想开启）逐位一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeOptions {
    pub page_size: u8,
    pub max_pages: u8,
    pub fuzzy_flags: u32,
    pub shuangpin_mode: bool,
    /// 双拼方案索引：`0=mspy`, `1=flypy`, `2=sogou`, `3=zrm`, `4=ziguang(→mspy)`, `5=jiajia(→mspy)`
    pub shuangpin_scheme: u8,
    pub shuangpin_full_preedit: bool,
    pub correction_enabled: bool,
    pub polyphone_correction_enabled: bool,
    pub mix_mode_enabled: bool,
    pub completion_enabled: bool,
    pub phrase_enabled: bool,
    pub context_enabled: bool,
    pub emoji_enabled: bool,
    pub use_builtin_phrases: bool,
    pub use_builtin_pins: bool,
    /// 候选排序模式：`0=默认`, `1=单字优先`, `2=长词优先`
    pub sort_mode: u8,
    pub cluster_slot_limit: u8,
    pub credible_exact_freq: u32,
    pub context_weight_cap: u32,
    pub context_builtin_weight: u32,
    pub english_prefix_demote_oov: u32,
    pub sentence_delta_limit_q20: i64,
    pub sentence_abbrev_delta_limit_q20: i64,
    pub sentence_lm_floor_q20: i64,
    pub neural_sentence_lm_floor_q20: i64,
    pub abbrev_penalty_q20: i64,
    pub edit_cost_q20: i64,
    pub low_freq_cutoff: u32,
    pub low_freq_penalty_q20: i64,
    pub bigram_min_count: u32,
    pub two_char_strong_score_q20: i64,
    pub two_char_margin_score_q20: i64,
    pub neural_lm_weight_milli: i64,
    pub neural_rerank_top_n: u16,
    pub neural_beam_width: u16,
    /// 神经 LM 上文汉字数（`0..=32`，`0` = 关闭上下文）。追加在哈希末尾，不插中间。
    pub neural_context_chars: u8,
    /// Q2b：单字候选神经重排 Top-K（`0` = 关闭，`0..=16`）。追加在哈希末尾，不插中间。
    pub neural_short_rerank_top_k: u8,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            page_size: 7,
            max_pages: 8,
            fuzzy_flags: 0,
            shuangpin_mode: false,
            shuangpin_scheme: 0,
            shuangpin_full_preedit: true,
            correction_enabled: true,
            polyphone_correction_enabled: true,
            mix_mode_enabled: true,
            completion_enabled: true,
            phrase_enabled: true,
            context_enabled: true,
            emoji_enabled: false,
            use_builtin_phrases: true,
            use_builtin_pins: true,
            sort_mode: 0,
            cluster_slot_limit: 2,
            credible_exact_freq: 1600,
            context_weight_cap: 20,
            context_builtin_weight: 32,
            english_prefix_demote_oov: 2,
            sentence_delta_limit_q20: 2 * (1i64 << 20),
            sentence_abbrev_delta_limit_q20: 2_936_013,
            sentence_lm_floor_q20: -6_815_744,
            neural_sentence_lm_floor_q20: -12_792_627,
            abbrev_penalty_q20: 4 * (1i64 << 20),
            edit_cost_q20: 8 * (1i64 << 20),
            low_freq_cutoff: 260,
            low_freq_penalty_q20: 1i64 << 20,
            bigram_min_count: 2,
            two_char_strong_score_q20: -16_357_786,
            two_char_margin_score_q20: -18_454_938,
            // Why: core 为 no_std、不能依赖 protocol 的 codegen 常量，此值与
            // `crates/schema/ranking_weights.toml` 真源手工同步；`tuning::tests`
            // 的 default_matches_decode_options_defaults 会在二者漂移时直接失败。
            // 2026-12-11 A4a：1200 → 800。
            neural_lm_weight_milli: 800,
            neural_rerank_top_n: 16,
            neural_beam_width: 12,
            neural_context_chars: 16,
            neural_short_rerank_top_k: 0,
        }
    }
}

impl DecodeOptions {
    /// 计算非吞键配置的 128 位确定性内容哈希（填入 `Provenance.config`，N6）。
    pub fn config_hash128(&self) -> Hash128 {
        let mut h = Sha256::new();
        h.update(b"taishen.decode_options.v1");
        h.update(&[
            self.page_size,
            self.max_pages,
            u8::from(self.shuangpin_mode),
            self.shuangpin_scheme,
            u8::from(self.shuangpin_full_preedit),
            u8::from(self.correction_enabled),
            u8::from(self.polyphone_correction_enabled),
            u8::from(self.mix_mode_enabled),
            u8::from(self.completion_enabled),
            u8::from(self.phrase_enabled),
            u8::from(self.context_enabled),
            u8::from(self.emoji_enabled),
            u8::from(self.use_builtin_phrases),
            u8::from(self.use_builtin_pins),
            self.sort_mode,
            self.cluster_slot_limit,
        ]);
        h.update(&self.fuzzy_flags.to_le_bytes());
        h.update(&self.credible_exact_freq.to_le_bytes());
        h.update(&self.context_weight_cap.to_le_bytes());
        h.update(&self.context_builtin_weight.to_le_bytes());
        h.update(&self.english_prefix_demote_oov.to_le_bytes());
        h.update(&self.sentence_delta_limit_q20.to_le_bytes());
        h.update(&self.sentence_abbrev_delta_limit_q20.to_le_bytes());
        h.update(&self.sentence_lm_floor_q20.to_le_bytes());
        h.update(&self.neural_sentence_lm_floor_q20.to_le_bytes());
        h.update(&self.abbrev_penalty_q20.to_le_bytes());
        h.update(&self.edit_cost_q20.to_le_bytes());
        h.update(&self.low_freq_cutoff.to_le_bytes());
        h.update(&self.low_freq_penalty_q20.to_le_bytes());
        h.update(&self.bigram_min_count.to_le_bytes());
        h.update(&self.two_char_strong_score_q20.to_le_bytes());
        h.update(&self.two_char_margin_score_q20.to_le_bytes());
        h.update(&self.neural_lm_weight_milli.to_le_bytes());
        h.update(&self.neural_rerank_top_n.to_le_bytes());
        h.update(&self.neural_beam_width.to_le_bytes());
        h.update(&[self.neural_context_chars]);
        h.update(&[self.neural_short_rerank_top_k]);
        h.finalize_trunc128()
    }
}

/// 单条候选的只读诊断与排序元数据（纯 `#![no_std]`，单遍产出供 runtime/exam/Windows IPC 消费）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateDiag {
    pub text: String,
    pub raw_word: String,
    pub comment: Option<String>,
    pub source_name: &'static str,
    pub tier: u8,
    pub match_level: Option<u8>,
    pub form: u8,
    pub reasons: u32,
    pub score: Option<i32>,
    pub consumed_syllables: u8,
    pub score_trace: Option<crate::pipeline::record::ScoreTrace>,
}

/// 单步 `core::step` 输出的只读辅助元数据（纯输出型遥测，绝不回流影响确定性计算）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepMetadata {
    pub pinyin: String,
    pub preedit: String,
    pub syllable_display: String,
    /// `buffer` 中各音节切分边界的字符偏移（用于 `Tab`/`Ctrl+左右`/`Ctrl+BackSpace`）。
    pub syllable_boundaries: Vec<u8>,
    pub compose_prefix: String,
    pub compose_remaining: String,
    pub total_candidates: usize,
    pub total_pages: usize,
    /// 0=拼音, 1=计算器c, 2=数字大写R, 3=Unicode U, 4=符号v, 5=拆字u
    pub input_mode: u8,
    pub symbol_prefix: bool,
    pub learn_pinyins: Vec<String>,
    pub all_candidates: Vec<CandidateDiag>,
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

    /// 读取当前会话的非吞键解码配置快照（只读纯值，默认生产基线）。
    fn decode_options(&self) -> DecodeOptions {
        DecodeOptions::default()
    }

    /// 是否需要 `core::step` 在单遍计算末尾产出只读 [`StepMetadata`] 辅助遥测（默认关闭，零开销）。
    fn wants_step_metadata(&self) -> bool {
        false
    }

    /// 接收单步只读 [`StepMetadata`] 遥测（纯输出型观察者，绝不回流影响 `core::step` 计算）。
    fn observe_step(&self, _meta: &StepMetadata) {}

    /// 纯函数整句词图格子只读记忆化缓存读取（按 `(lex_hash, key, limit)` 键控，缓存未命中返回 `None`，绝不改变确定性输出）。
    fn cached_span_candidates(
        &self,
        _lex_hash: Hash128,
        _key: &str,
        _limit: usize,
    ) -> Option<Vec<(String, u32, u8)>> {
        None
    }

    /// 纯函数整句词图格子只读记忆化缓存回填。
    fn store_span_candidates(
        &self,
        _lex_hash: Hash128,
        _key: &str,
        _limit: usize,
        _entries: &[(String, u32, u8)],
    ) {
    }

    /// 纯函数混拼/缩写格子只读记忆化缓存读取。
    fn cached_abbrev_span_candidates(
        &self,
        _lex_hash: Hash128,
        _key: &str,
        _limit: usize,
    ) -> Option<Vec<(String, u32, u8, u32)>> {
        None
    }

    /// 纯函数混拼/缩写格子只读记忆化缓存回填。
    fn store_abbrev_span_candidates(
        &self,
        _lex_hash: Hash128,
        _key: &str,
        _limit: usize,
        _entries: &[(String, u32, u8, u32)],
    ) {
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

    #[test]
    fn decode_options_hash_covers_neural_context_chars() {
        let base = DecodeOptions::default();
        let mut changed = base;
        changed.neural_context_chars = 8;
        assert_ne!(
            base.config_hash128(),
            changed.config_hash128(),
            "neural_context_chars 16→8 必须改变 config_hash128"
        );
        let mut zeroed = base;
        zeroed.neural_context_chars = 0;
        assert_ne!(base.config_hash128(), zeroed.config_hash128());
    }

    #[test]
    fn decode_options_hash_covers_neural_short_rerank_top_k() {
        let base = DecodeOptions::default();
        let mut changed = base;
        changed.neural_short_rerank_top_k = 8;
        assert_ne!(
            base.config_hash128(),
            changed.config_hash128(),
            "neural_short_rerank_top_k 0→8 必须改变 config_hash128"
        );
        let mut maxed = base;
        maxed.neural_short_rerank_top_k = 16;
        assert_ne!(base.config_hash128(), maxed.config_hash128());
    }
}
