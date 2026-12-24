//! 宿主运行时状态机与会话表（`RuntimeHost` / `SessionMap`，S1-6）。
//!
//! 职责：
//! - 维护多会话 `SessionMap<u64, RuntimeSession>`（支持 Windows `taishen_server`、macOS `nsh`、CLI 评测与并发单测）；
//! - 全部语义状态转移 100% 委托 `core_engine::step`，单次解码同时通过 `SessionMemoryView` 捕获只读 `StepMetadata`（零二次解码）；
//! - 落实组合期 `PinnedMemoryView`（N9）、安全模式丢弃全部 `MemoryDelta`（N11）、`Provenance` 补全（N6）与 N12 语音会话；
//! - 向 `wire.rs` / `ffi.rs`（Windows `taishen_step`）与进程内 Rust 调用方（macOS `nsh`、`exam`、`lat_probe`、`corpus_invert`）提供统一真源接口。

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use core_engine::{
    CandidateDiag, ClassifyConfig, ClassifyKeyEvent, DecodeOptions, MemoryFullEntry, MemoryView,
    MemoryWordEntry, StepMetadata, classify_ref, step,
};
use dict::LexiconSnapshot;
use dict::pinyin;
use protocol::{
    CandidateKind, CandidateOpKind, EditState, Hash128, InputEvent, InputLattice, KeyIntent,
    KeyVerdict, LatticeArc, MemoryDelta, ModeBits, PresentationModel, Provenance, StepOutput,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::classify_builder;
use crate::event_recorder::{
    DEFAULT_EVENT_LOG_RETENTION_DAYS, EVENT_LOG_KEY_NAME, EventLogError, EventRecord,
    EventStreamRecorder, clear_all, prune_older_than, write_encrypted_session,
};
use crate::lexicon_store::{AppDomainProfile, LexiconStore, unix_now_ms, unix_now_secs};
use crate::log_sink;
use crate::neural_lm;
use crate::secret::{SecretError, SecretKeyProvider};
use crate::speculative::{SpeculativeConfig, SpeculativeController, is_spontaneous};
use crate::tuning;
use crate::user_memory::{CompositionEpochGuard, PinnedMemoryView, UserMemoryView};
use crate::voice::{self, VoiceError, VoiceMode, VoiceSession};
use crate::wal::MemoryOp;

/// 宿主可配置的全局默认会话选项。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeConfig {
    pub page_size: u8,
    pub fuzzy_enabled: bool,
    pub fuzzy_flags: u32,
    pub correction_enabled: bool,
    pub mix_mode_enabled: bool,
    pub completion_enabled: bool,
    pub context_assoc_enabled: bool,
    pub phrase_enabled: bool,
    pub emoji_enabled: bool,
    pub shuangpin_mode: bool,
    pub shuangpin_scheme: u8,
    pub shuangpin_full_preedit: bool,
    pub sort_mode: u8,
    pub auto_tick: bool,
    pub event_log_enabled: bool,
    pub event_log_retention_days: u16,
    /// S4-2c-1：每次普通事件预生成的投机帧上限（0 = 关闭，默认；待 V2a 实验定论后调整）。
    #[serde(default)]
    pub spec_max_frames: usize,
    // Why: DecodeOptions 不 derive serde（core 零依赖约束），注入点仅进程内生效，故 skip 不参与序列化。
    #[serde(skip)]
    pub decode_options_override: Option<DecodeOptions>,
}

/// 全 9 组模糊音位掩码（与 `core_engine::fuzzy::FUZZY_ALL` 一致）。
pub const FUZZY_ALL_FLAGS: u32 = 0x1FF;

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            page_size: 7,
            fuzzy_enabled: false,
            fuzzy_flags: 0,
            correction_enabled: true,
            mix_mode_enabled: true,
            completion_enabled: true,
            context_assoc_enabled: true,
            phrase_enabled: true,
            emoji_enabled: false,
            shuangpin_mode: false,
            shuangpin_scheme: 0,
            shuangpin_full_preedit: true,
            sort_mode: 0,
            auto_tick: false,
            event_log_enabled: true,
            event_log_retention_days: DEFAULT_EVENT_LOG_RETENTION_DAYS,
            spec_max_frames: 0,
            decode_options_override: None,
        }
    }
}

impl RuntimeConfig {
    pub fn to_decode_options(&self) -> DecodeOptions {
        if let Some(opts) = self.decode_options_override {
            return opts;
        }
        let effective_fuzzy = if self.fuzzy_enabled {
            if self.fuzzy_flags != 0 {
                self.fuzzy_flags & FUZZY_ALL_FLAGS
            } else {
                FUZZY_ALL_FLAGS
            }
        } else {
            self.fuzzy_flags & FUZZY_ALL_FLAGS
        };
        let base = DecodeOptions {
            page_size: self.page_size.clamp(1, 9),
            fuzzy_flags: effective_fuzzy,
            correction_enabled: self.correction_enabled,
            mix_mode_enabled: self.mix_mode_enabled,
            completion_enabled: self.completion_enabled,
            context_enabled: self.context_assoc_enabled,
            phrase_enabled: self.phrase_enabled,
            emoji_enabled: self.emoji_enabled,
            shuangpin_mode: self.shuangpin_mode,
            shuangpin_scheme: self.shuangpin_scheme,
            shuangpin_full_preedit: self.shuangpin_full_preedit,
            sort_mode: self.sort_mode,
            ..DecodeOptions::default()
        };
        tuning::tuning().apply_to_decode_options(base)
    }

    /// 设置 DecodeOptions 注入点（S3-4-2 A2a）：置位后 [`Self::to_decode_options`] 直接返回该值，
    /// 不再经过进程级 `tuning()` 单例——供 weight_opt 对任意权重做进程内评测。
    pub fn with_decode_options(mut self, opts: DecodeOptions) -> Self {
        self.decode_options_override = Some(opts);
        self
    }
}

/// 候选窗口单条呈现快照（用于单次 `taishen_step` 往返直接回传宿主渲染层）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateSnapshotItem {
    pub text: String,
    pub comment: Option<String>,
    pub source_name: String,
    pub kind: u8,
    pub tier: u8,
    pub match_level: Option<u8>,
    pub form: u8,
    pub reasons: u32,
    pub score: Option<i32>,
    pub word_source: i32,
}

/// 单个会话的完整只读呈现快照。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session_id: u64,
    pub pinyin: String,
    pub preedit: String,
    pub syllable_display: String,
    pub cursor: u8,
    pub current_page: u16,
    pub total_pages: u16,
    pub total_candidates: u32,
    pub page_size: u8,
    pub page_candidates: Vec<CandidateSnapshotItem>,
    pub in_compose: bool,
    pub compose_prefix: String,
    pub compose_remaining: String,
    pub mode_bits: u16,
    pub input_mode: u8,
    pub is_symbol_prefix: bool,
    pub semicolon_active: bool,
    pub view_rev: u64,
    pub memory_epoch: u64,
    pub edit_state_bytes: Vec<u8>,
    /// F3：权威数字槽位半开区间 `[start, end)`（§3.6），源自 core
    /// `PresentationModel.grid.digit_slots`。候选窗据此判定编号，不再自算。
    /// 位于线格式末尾：旧 runtime 缺字段时 C++ 解码保持默认（候选窗回退自算）。
    /// 页上限 9（F1），u8 足够。
    pub digit_slot_start: u8,
    pub digit_slot_end: u8,
    /// B1/F5：权威 `EditState.punct.after_digit`（光标前是否 ASCII 数字）。
    /// server 据此写入 `stateB64`，DLL 侧据此覆盖本地镜像——标点语义决策权唯一在 core。
    /// 位于线格式末尾：旧 runtime 缺字段时 C++ 解码保持默认 false。
    pub after_digit: bool,
    /// B1/F5：权威 `EditState.punct.double_quote_open`（双引号奇偶）。
    /// 与 after_digit 同链路写入 `stateB64`，DLL 侧覆盖本地镜像。
    pub double_quote_open: bool,
    /// B1/F5：权威 `EditState.punct.single_quote_open`（单引号奇偶）。
    pub single_quote_open: bool,
}

/// 一次步进动作的完整回复（含上屏文本与最新会话呈现快照）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepReply {
    pub committed_text: Option<String>,
    pub consumed: bool,
    pub snapshot: SessionSnapshot,
    /// `postcard` 编码的 `Vec<protocol::SpecFrame>`；空 = 本次回复无投机帧。
    /// 用字节而非结构体承载：`SpecFrame` 含 `EditState`，直接内嵌会牵连 protocol 的 `Eq` 派生链。
    pub speculative: Vec<u8>,
    /// 投机帧所属会话纪元（DLL 调 `taishen_interp_spec_match` 需要）。
    pub spec_epoch: u32,
    /// 权威 `EditState` 哈希（DLL 调 `taishen_interp_spec_match` 需要）。
    pub state_hash: u64,
    /// B1/F5：宿主提交事务的光标相对偏移（字素簇）。配对符 `-1` = 上屏后左移 1 字，
    /// 普通/双字符标点 `0` = 留在末尾。位于线格式末尾：旧 runtime 缺字段时
    /// C++ 解码保持默认 0（不移动光标），兼容前序字段。
    pub caret_delta: i16,
}

/// 会话全量配置快照（便于宿主双向同步设置面板）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSettings {
    pub ascii_mode: bool,
    pub ascii_punct: bool,
    pub traditional: bool,
    pub full_width: bool,
    pub fuzzy: bool,
    pub fuzzy_flags: u32,
    pub correction: bool,
    pub mix_mode: bool,
    pub completion: bool,
    pub context_assoc: bool,
    pub phrase_enabled: bool,
    pub emoji: bool,
    pub shuangpin: bool,
    pub shuangpin_scheme: u8,
    pub shuangpin_full_preedit: bool,
    pub sort_mode: u8,
    pub page_size: u8,
}

/// S4-2c-1：投机帧元数据侧表项（host 私有；控制器不感知 `StepMetadata`）。
pub(crate) struct SpecMetaEntry {
    /// 基座态学习候选拼音串（`Consumed` 命中后 `apply_memory_deltas` 的学习提示）。
    prev_learn_pinyins: Vec<String>,
    /// 帧生成时预测器捕获的单步元数据（命中后回填 `last_meta`，保证快照与真实路径一致）。
    meta: Option<StepMetadata>,
}

fn learn_pinyins_for_state(
    state: &EditState,
    opts: &DecodeOptions,
    last_meta: Option<&StepMetadata>,
) -> Vec<String> {
    if opts.shuangpin_mode
        && let Some(meta) = last_meta
        && !meta.learn_pinyins.is_empty()
    {
        return meta.learn_pinyins.clone();
    }
    let raw: String = state.buffer.iter().collect();
    if raw.is_empty() {
        Vec::new()
    } else {
        vec![raw]
    }
}

/// 运行时会话（由 `SessionMap` 持有，单会话串行推进 `EditState`）。
pub struct RuntimeSession {
    pub id: u64,
    pub state: EditState,
    pub opts: DecodeOptions,
    pub auto_tick: bool,
    pub pinned_memory: Option<PinnedMemoryView>,
    pub last_meta: Option<StepMetadata>,
    pub last_view: PresentationModel,
    pub last_provenance: Provenance,
    pub last_commit_ms: Option<u64>,
    pub(crate) event_recorder: EventStreamRecorder,
    /// S4-2c-1：投机帧控制器（只承担帧缓存 + `Consumed` 处理；权威态仍是 `Self::state`）。
    pub(crate) spec: SpeculativeController,
    /// S4-2c-1：投机帧元数据侧表——`(base_hash, intent)` → 基座缓冲 + 预测器捕获的元数据。
    pub(crate) spec_meta: HashMap<(u64, KeyIntent), SpecMetaEntry>,
}

impl RuntimeSession {
    fn new(id: u64, cfg: &RuntimeConfig, memory_epoch: u64) -> Self {
        let state = EditState {
            memory_epoch,
            ..EditState::default()
        };
        let spec_initial_state = state.clone();
        Self {
            id,
            state,
            opts: cfg.to_decode_options(),
            auto_tick: cfg.auto_tick,
            pinned_memory: None,
            last_meta: None,
            last_view: PresentationModel::default(),
            last_provenance: Provenance::default(),
            last_commit_ms: None,
            event_recorder: EventStreamRecorder::in_memory(),
            spec: SpeculativeController::new(
                spec_initial_state,
                SpeculativeConfig {
                    max_frames: cfg.spec_max_frames,
                },
            ),
            spec_meta: HashMap::new(),
        }
    }

    pub fn settings(&self) -> SessionSettings {
        SessionSettings {
            ascii_mode: self.state.mode.contains(ModeBits::ASCII),
            ascii_punct: self.state.mode.contains(ModeBits::ASCII_PUNCT),
            traditional: self.state.mode.contains(ModeBits::TRADITIONAL),
            full_width: self.state.mode.contains(ModeBits::FULL_WIDTH),
            fuzzy: self.opts.fuzzy_flags != 0,
            fuzzy_flags: self.opts.fuzzy_flags,
            correction: self.opts.correction_enabled,
            mix_mode: self.opts.mix_mode_enabled,
            completion: self.opts.completion_enabled,
            context_assoc: self.opts.context_enabled,
            phrase_enabled: self.opts.phrase_enabled,
            emoji: self.opts.emoji_enabled,
            shuangpin: self.opts.shuangpin_mode,
            shuangpin_scheme: self.opts.shuangpin_scheme,
            shuangpin_full_preedit: self.opts.shuangpin_full_preedit,
            sort_mode: self.opts.sort_mode,
            page_size: self.opts.page_size,
        }
    }
}

/// 跨按键纯函数整句词图格子只读记忆化缓存（严格按 `(lex_hash, mem_epoch, mem_hash, profile)` 自动失效，
/// 与无缓存纯计算 100% 比特等价，零墙钟、零跨词库/跨记忆污染）。
const SPAN_CACHE_CAPACITY: usize = 8192;

type SpanCacheTag = (Hash128, u64, Hash128, AppDomainProfile);
type SpanCacheEntry = Vec<(String, u32, u8)>;
type AbbrevSpanCacheEntry = Vec<(String, u32, u8, u32)>;

struct SpanCacheInner {
    tag: SpanCacheTag,
    span: HashMap<(String, usize), SpanCacheEntry>,
    abbrev: HashMap<(String, usize), AbbrevSpanCacheEntry>,
}

impl Default for SpanCacheInner {
    fn default() -> Self {
        Self {
            tag: ([0u8; 16], u64::MAX, [0u8; 16], AppDomainProfile::None),
            span: HashMap::new(),
            abbrev: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct RuntimeSpanCache {
    inner: RwLock<SpanCacheInner>,
}

impl RuntimeSpanCache {
    fn get_span(&self, tag: SpanCacheTag, key: &str, limit: usize) -> Option<SpanCacheEntry> {
        let g = self.inner.read().ok()?;
        if g.tag != tag {
            return None;
        }
        g.span.get(&(key.to_string(), limit)).cloned()
    }

    fn put_span(&self, tag: SpanCacheTag, key: &str, limit: usize, val: &[(String, u32, u8)]) {
        if let Ok(mut g) = self.inner.write() {
            if g.tag != tag {
                g.span.clear();
                g.abbrev.clear();
                g.tag = tag;
            } else if g.span.len() >= SPAN_CACHE_CAPACITY {
                g.span.clear();
            }
            g.span.insert((key.to_string(), limit), val.to_vec());
        }
    }

    fn get_abbrev(
        &self,
        tag: SpanCacheTag,
        key: &str,
        limit: usize,
    ) -> Option<AbbrevSpanCacheEntry> {
        let g = self.inner.read().ok()?;
        if g.tag != tag {
            return None;
        }
        g.abbrev.get(&(key.to_string(), limit)).cloned()
    }

    fn put_abbrev(
        &self,
        tag: SpanCacheTag,
        key: &str,
        limit: usize,
        val: &[(String, u32, u8, u32)],
    ) {
        if let Ok(mut g) = self.inner.write() {
            if g.tag != tag {
                g.span.clear();
                g.abbrev.clear();
                g.tag = tag;
            } else if g.abbrev.len() >= SPAN_CACHE_CAPACITY {
                g.abbrev.clear();
            }
            g.abbrev.insert((key.to_string(), limit), val.to_vec());
        }
    }
}

/// 包装 `UserMemoryView` + `AppDomainProfile` + `DecodeOptions` + 单步只读元数据捕获槽的 `MemoryView`。
struct SessionMemoryView<'a> {
    base: &'a UserMemoryView,
    profile: AppDomainProfile,
    opts: DecodeOptions,
    capture_meta: bool,
    meta_slot: Mutex<Option<StepMetadata>>,
    span_cache: &'a RuntimeSpanCache,
}

impl<'a> SessionMemoryView<'a> {
    fn new(
        base: &'a UserMemoryView,
        profile: AppDomainProfile,
        opts: DecodeOptions,
        capture_meta: bool,
        span_cache: &'a RuntimeSpanCache,
    ) -> Self {
        Self {
            base,
            profile,
            opts,
            capture_meta,
            meta_slot: Mutex::new(None),
            span_cache,
        }
    }

    #[inline]
    fn cache_tag(&self, lex_hash: Hash128) -> SpanCacheTag {
        (
            lex_hash,
            MemoryView::epoch(self.base),
            MemoryView::content_hash128(self.base),
            self.profile,
        )
    }

    fn take_meta(self) -> Option<StepMetadata> {
        self.meta_slot.into_inner().ok().flatten()
    }
}

impl MemoryView for SessionMemoryView<'_> {
    fn epoch(&self) -> u64 {
        MemoryView::epoch(self.base)
    }

    fn content_hash128(&self) -> Hash128 {
        MemoryView::content_hash128(self.base)
    }

    fn lookup_phrase(&self, code: &str) -> Option<&str> {
        MemoryView::lookup_phrase(self.base, code)
    }

    fn is_user_phrase(&self, code: &str) -> bool {
        MemoryView::is_user_phrase(self.base, code)
    }

    fn context_prior(&self, prev: &str) -> &[(String, u32)] {
        MemoryView::context_prior(self.base, prev)
    }

    fn learned_context(&self, prev: &str) -> &[(String, u32)] {
        MemoryView::learned_context(self.base, prev)
    }

    fn is_pinned(&self, word: &str) -> bool {
        MemoryView::is_pinned(self.base, word)
    }

    fn is_demoted(&self, word: &str) -> bool {
        MemoryView::is_demoted(self.base, word)
    }

    fn is_pinned_for(&self, pinyin: &str, word: &str) -> bool {
        MemoryView::is_pinned_for(self.base, pinyin, word)
    }

    fn is_scoped_pinned(&self, pinyin: &str, word: &str) -> bool {
        MemoryView::is_scoped_pinned(self.base, pinyin, word)
    }

    fn is_demoted_for(&self, pinyin: &str, word: &str) -> bool {
        MemoryView::is_demoted_for(self.base, pinyin, word)
    }

    fn is_user_word(&self, word: &str) -> bool {
        MemoryView::is_user_word(self.base, word)
    }

    fn domain_heat(&self, domain_id: usize) -> i64 {
        MemoryView::domain_heat(self.base, domain_id)
    }

    fn has_active_domain_heat(&self) -> bool {
        MemoryView::has_active_domain_heat(self.base)
    }

    fn has_active_app_domain(&self) -> bool {
        self.profile != AppDomainProfile::None
    }

    fn app_domain_bonus_q20(&self, domain_name: &str) -> i64 {
        self.profile.domain_bonus_q20(domain_name)
    }

    fn user_prefix_entries(&self, prefix: &str, out: &mut Vec<MemoryWordEntry>) {
        MemoryView::user_prefix_entries(self.base, prefix, out);
    }

    fn user_short_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        MemoryView::user_short_entries(self.base, initials, out);
    }

    fn user_short_full_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        MemoryView::user_short_full_entries(self.base, initials, out);
    }

    fn user_full_entries(&self, pinyin: &str, out: &mut Vec<MemoryFullEntry>) {
        MemoryView::user_full_entries(self.base, pinyin, out);
    }

    fn user_word_readings(&self, word: &str, out: &mut Vec<(String, u32, i64)>) {
        MemoryView::user_word_readings(self.base, word, out);
    }

    fn has_user_word_readings(&self, word: &str) -> bool {
        MemoryView::has_user_word_readings(self.base, word)
    }

    fn for_each_user_full(&self, f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool) {
        MemoryView::for_each_user_full(self.base, f);
    }

    fn for_each_user_full_range(
        &self,
        lo: &str,
        hi: Option<&str>,
        f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool,
    ) {
        MemoryView::for_each_user_full_range(self.base, lo, hi, f);
    }

    fn user_decay_eval(&self, raw_freq: u32, last_used: i64, now_secs: i64) -> (bool, u32) {
        MemoryView::user_decay_eval(self.base, raw_freq, last_used, now_secs)
    }

    fn decode_options(&self) -> DecodeOptions {
        self.opts
    }

    fn wants_step_metadata(&self) -> bool {
        self.capture_meta
    }

    fn observe_step(&self, meta: &StepMetadata) {
        if self.capture_meta
            && let Ok(mut g) = self.meta_slot.lock()
        {
            *g = Some(meta.clone());
        }
    }

    fn cached_span_candidates(
        &self,
        lex_hash: Hash128,
        key: &str,
        limit: usize,
    ) -> Option<Vec<(String, u32, u8)>> {
        self.span_cache
            .get_span(self.cache_tag(lex_hash), key, limit)
    }

    fn store_span_candidates(
        &self,
        lex_hash: Hash128,
        key: &str,
        limit: usize,
        entries: &[(String, u32, u8)],
    ) {
        self.span_cache
            .put_span(self.cache_tag(lex_hash), key, limit, entries);
    }

    fn cached_abbrev_span_candidates(
        &self,
        lex_hash: Hash128,
        key: &str,
        limit: usize,
    ) -> Option<Vec<(String, u32, u8, u32)>> {
        self.span_cache
            .get_abbrev(self.cache_tag(lex_hash), key, limit)
    }

    fn store_abbrev_span_candidates(
        &self,
        lex_hash: Hash128,
        key: &str,
        limit: usize,
        entries: &[(String, u32, u8, u32)],
    ) {
        self.span_cache
            .put_abbrev(self.cache_tag(lex_hash), key, limit, entries);
    }
}

/// 权威 `EditState` 64 位确定性内容哈希（与 `StepOutput::state_hash` 域分离 SHA-256 前 8 字节完全一致，供事件流录制与溯源使用）。
///
/// 字段喂入序唯一真源为 `protocol::EditState::feed_hash`（C3：消除 core/runtime 双副本漂移源），
/// 本函数仅为 4 行薄封装；对照单测锁死与 core::step 输出逐字节一致。
pub fn edit_state_hash(state: &EditState) -> u64 {
    let mut h = dict::Sha256::new();
    state.feed_hash(|b| h.update(b));
    let digest = h.finalize();
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

/// 组合 `classify_ref` 与 `core_engine::step` 的宿主薄辅助（替代原 `core::step_key` 导出，严守 C4）。
pub fn step_key(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    cfg: &ClassifyConfig,
    state: &EditState,
    key: ClassifyKeyEvent,
) -> (KeyVerdict, Option<protocol::StepOutput>) {
    let (verdict, intent) = classify_ref(cfg, state, key);
    match (verdict, intent) {
        (KeyVerdict::EatAndStep, Some(intent)) => {
            let out = step(dict, memory, state, InputEvent::Key { intent });
            (verdict, Some(out))
        }
        _ => (verdict, None),
    }
}

/// 返回编译期构建标识（对齐原 `engine_build_id`）。
pub fn build_id() -> &'static str {
    concat!(
        "taishen-runtime-",
        env!("CARGO_PKG_VERSION"),
        " (",
        env!("CARGO_PKG_NAME"),
        ")"
    )
}

#[inline]
fn candidate_kind_to_u8(kind: CandidateKind) -> u8 {
    match kind {
        CandidateKind::Normal => 0,
        CandidateKind::Sentence => 1,
        CandidateKind::English => 2,
        CandidateKind::Phrase => 3,
        CandidateKind::Symbol => 4,
        CandidateKind::Emoji => 5,
        CandidateKind::Calculator => 6,
        _ => 0,
    }
}

struct EventLogController {
    dir: PathBuf,
    key: Option<[u8; 32]>,
    enabled: bool,
    retention_days: u16,
}

impl Drop for EventLogController {
    fn drop(&mut self) {
        if let Some(ref mut k) = self.key {
            k.zeroize();
        }
    }
}

/// 进程/宿主级统一运行时（持有 `LexiconStore`、`SessionMap`、`VoiceSession`、`EventLog` 控制器与全局默认配置）。
pub struct RuntimeHost {
    store: Arc<LexiconStore>,
    sessions: Mutex<HashMap<u64, RuntimeSession>>,
    next_session_id: AtomicU64,
    default_config: RwLock<RuntimeConfig>,
    voice: Mutex<VoiceSession>,
    span_cache: RuntimeSpanCache,
    event_log: Mutex<Option<EventLogController>>,
    event_log_active: AtomicBool,
}

impl Drop for RuntimeHost {
    fn drop(&mut self) {
        if self.event_log_active.load(Ordering::Relaxed) {
            let _ = self.flush_event_log();
        }
    }
}

impl Default for RuntimeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeHost {
    /// 创建独立 `RuntimeHost` 实例（默认内置词库，不共享全局单例）。
    ///
    /// 经由 [`Self::with_store`] 构造；在生产构建（`not(test)`）中按默认配置自动激活加密 EventLog，
    /// 单元测试中自动跳过默认目录激活以避免污染用户 `%LOCALAPPDATA%`。
    pub fn new() -> Self {
        Self::with_store(Arc::new(LexiconStore::new()))
    }

    /// 创建显式关闭 EventLog 自动激活的独立 `RuntimeHost`（供离线评测、性能探针与非 EventLog 集成测试使用，零 `%LOCALAPPDATA%` 写入）。
    pub fn new_without_event_log() -> Self {
        Self::with_store_and_config(
            Arc::new(LexiconStore::new()),
            RuntimeConfig {
                event_log_enabled: false,
                ..RuntimeConfig::default()
            },
        )
    }

    /// 创建空词库 `RuntimeHost`（纯单测用，显式关闭 EventLog 激活）。
    pub fn empty() -> Self {
        Self::with_store_and_config(
            Arc::new(LexiconStore::empty()),
            RuntimeConfig {
                event_log_enabled: false,
                ..RuntimeConfig::default()
            },
        )
    }

    /// 使用指定的 `LexiconStore` 与默认配置构造 `RuntimeHost`。
    pub fn with_store(store: Arc<LexiconStore>) -> Self {
        Self::with_store_and_config(store, RuntimeConfig::default())
    }

    /// 使用指定的 `LexiconStore` 与 [`RuntimeConfig`] 构造 `RuntimeHost`。
    ///
    /// 当 `cfg.event_log_enabled == true` 且处于非单元测试构建（`#[cfg(not(test))]`）时，
    /// 自动尝试按平台默认路径激活静态加密 EventLog；任何密钥/目录失败均只记 warn 并优雅降级。
    pub fn with_store_and_config(store: Arc<LexiconStore>, cfg: RuntimeConfig) -> Self {
        let host = Self {
            store,
            sessions: Mutex::new(HashMap::new()),
            next_session_id: AtomicU64::new(1),
            default_config: RwLock::new(cfg.clone()),
            voice: Mutex::new(VoiceSession::default()),
            span_cache: RuntimeSpanCache::default(),
            event_log: Mutex::new(None),
            event_log_active: AtomicBool::new(false),
        };
        // 预建默认会话 0，兼容单会话宿主直连（传 session_id = 0 即可开箱使用）
        let epoch = host.store.memory().current_epoch();
        host.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(0, RuntimeSession::new(0, &cfg, epoch));
        #[cfg(not(test))]
        if cfg.event_log_enabled {
            host.activate_default_event_log();
        }
        host
    }

    /// 进程默认单例（供 `taishen_step(null, ...)` 与 Windows `taishen_server`、macOS `nsh` 使用，默认开启 `auto_tick`）。
    ///
    /// 经由 `RuntimeHost::new()` → `RuntimeHost::with_store()` 构造，故首次初始化即按默认配置激活加密 EventLog。
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<RuntimeHost> = OnceLock::new();
        GLOBAL.get_or_init(|| {
            let host = RuntimeHost::new();
            host.set_auto_tick(true);
            host
        })
    }

    /// 返回当前 EventLog 是否已激活并处于录制状态。
    #[inline]
    pub fn is_event_log_active(&self) -> bool {
        self.event_log_active.load(Ordering::Acquire)
    }

    /// 按指定事件目录与密钥提供器、结合 `default_config` 尝试激活 EventLog。
    ///
    /// 失败（目录缺失、`SecretError::Unsupported` / `Io` / `Platform` 等）均仅记一条 warn 并保持关闭，
    /// 不 panic、不返回错误、不阻塞输入法启动。
    fn activate_event_log_with(
        &self,
        events_dir: Option<PathBuf>,
        provider: Result<&dyn SecretKeyProvider, SecretError>,
    ) {
        let (enabled, retention_days) = {
            let cfg = self
                .default_config
                .read()
                .unwrap_or_else(|e| e.into_inner());
            (cfg.event_log_enabled, cfg.event_log_retention_days)
        };
        if !enabled {
            return;
        }
        let Some(dir) = events_dir else {
            log_sink::warn("EventLog 激活失败，保持关闭: 无法确定平台默认 events 目录");
            return;
        };
        let provider = match provider {
            Ok(p) => p,
            Err(e) => {
                log_sink::warn(&format!("EventLog 激活失败，保持关闭: {e}"));
                return;
            }
        };
        match self.attach_event_log(dir, provider, true, retention_days) {
            Ok(()) => log_sink::info("EventLog: 已激活加密日志"),
            Err(e) => log_sink::warn(&format!("EventLog 激活失败，保持关闭: {e}")),
        }
    }

    #[cfg(not(test))]
    fn activate_default_event_log(&self) {
        let dir = crate::event_recorder::default_events_dir();
        match crate::secret::PlatformSecretProvider::default_location() {
            Ok(provider) => self.activate_event_log_with(dir, Ok(&provider)),
            Err(e) => self.activate_event_log_with(dir, Err(e)),
        }
    }

    #[inline]
    pub fn store(&self) -> &Arc<LexiconStore> {
        &self.store
    }

    pub fn set_auto_tick(&self, enabled: bool) {
        self.default_config
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .auto_tick = enabled;
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        for s in map.values_mut() {
            s.auto_tick = enabled;
        }
    }

    /// 新建独立会话并返回唯一 `session_id`（`>= 1`）。
    pub fn create_session(&self) -> u64 {
        let id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let cfg = self
            .default_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let epoch = self.store.memory().current_epoch();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(id, RuntimeSession::new(id, &cfg, epoch));
        id
    }

    /// 挂载按会话分块的静态加密 EventLog（S3-3）。
    ///
    /// - 当 `enabled == false` 时，不触碰 `provider` 也不创建 `dir`（严格零写入）；
    /// - 当 `enabled == true` 时，通过 `provider` 加载/创建 `event_log` 主密钥，并对已存在的 `dir` 执行一次过期滚动清理。
    pub fn attach_event_log(
        &self,
        dir: PathBuf,
        provider: &dyn SecretKeyProvider,
        enabled: bool,
        retention_days: u16,
    ) -> Result<(), EventLogError> {
        let clamped_days = retention_days.clamp(7, 90);
        {
            let mut def = self
                .default_config
                .write()
                .unwrap_or_else(|e| e.into_inner());
            def.event_log_enabled = enabled;
            def.event_log_retention_days = clamped_days;
        }
        if !enabled {
            {
                let mut g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
                *g = Some(EventLogController {
                    dir,
                    key: None,
                    enabled: false,
                    retention_days: clamped_days,
                });
            }
            self.event_log_active.store(false, Ordering::Release);
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for s in map.values_mut() {
                s.event_recorder.clear_buffer();
            }
            return Ok(());
        }

        let key = provider.load_or_create(EVENT_LOG_KEY_NAME)?;
        if dir.exists() {
            let _ = prune_older_than(&dir, clamped_days);
        }
        {
            let mut g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some(EventLogController {
                dir,
                key: Some(key),
                enabled: true,
                retention_days: clamped_days,
            });
        }
        self.event_log_active.store(true, Ordering::Release);
        Ok(())
    }

    /// 切换 EventLog 录制开关；关闭时立即清空内存未刷盘缓冲并确保后续零磁盘写入。
    pub fn set_event_log_enabled(&self, enabled: bool) {
        self.default_config
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .event_log_enabled = enabled;
        let active_now = {
            let mut g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ctrl) = g.as_mut() {
                ctrl.enabled = enabled;
                ctrl.enabled && ctrl.key.is_some()
            } else {
                false
            }
        };
        self.event_log_active.store(active_now, Ordering::Release);
        if !active_now {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for s in map.values_mut() {
                s.event_recorder.clear_buffer();
            }
        }
    }

    /// 更新 EventLog 滚动保留天数（范围对齐 `settings.toml`：`7..=90`）。
    pub fn set_event_log_retention_days(&self, days: u16) {
        let clamped = days.clamp(7, 90);
        self.default_config
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .event_log_retention_days = clamped;
        let mut g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ctrl) = g.as_mut() {
            ctrl.retention_days = clamped;
        }
    }

    fn flush_records_to_event_log(
        &self,
        chunks: Vec<Vec<EventRecord>>,
    ) -> Result<Vec<PathBuf>, EventLogError> {
        let g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctrl) = g.as_ref() else {
            return Ok(Vec::new());
        };
        if !ctrl.enabled {
            return Ok(Vec::new());
        }
        let Some(ref key) = ctrl.key else {
            return Ok(Vec::new());
        };
        let mut written = Vec::new();
        for recs in chunks {
            if recs.is_empty() {
                continue;
            }
            let path = write_encrypted_session(&ctrl.dir, &recs, key)?;
            written.push(path);
        }
        if ctrl.dir.exists() {
            let _ = prune_older_than(&ctrl.dir, ctrl.retention_days);
        }
        Ok(written)
    }

    /// 将全部活跃会话当前已缓冲的 EventLog 整块加密落盘并执行过期滚动清理。
    pub fn flush_event_log(&self) -> Result<Vec<PathBuf>, EventLogError> {
        if !self.event_log_active.load(Ordering::Acquire) {
            return Ok(Vec::new());
        }
        let chunks: Vec<Vec<EventRecord>> = {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.values_mut()
                .map(|s| s.event_recorder.take_records())
                .filter(|v| !v.is_empty())
                .collect()
        };
        if chunks.is_empty() {
            return Ok(Vec::new());
        }
        self.flush_records_to_event_log(chunks)
    }

    /// 按当前保留天数清理过期的本地 EventLog 会话文件（无需解密）。
    pub fn prune_event_log(&self) -> io::Result<usize> {
        let g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctrl) = g.as_ref() else {
            return Ok(0);
        };
        prune_older_than(&ctrl.dir, ctrl.retention_days)
    }

    /// 一键清除入口（D4）：清空全部会话内存事件缓冲与 `events/` 目录下全部历史会话文件。
    pub fn clear_event_log(&self) -> io::Result<usize> {
        {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            for s in map.values_mut() {
                s.event_recorder.clear_buffer();
            }
        }
        let g = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctrl) = g.as_ref() else {
            return Ok(0);
        };
        clear_all(&ctrl.dir)
    }

    /// 销毁指定会话（保留默认会话 0 仅重置其状态；若启用 EventLog 则先将该会话事件整块加密落盘）。
    pub fn destroy_session(&self, session_id: u64) {
        let pending_records = {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if session_id == 0 {
                let recs = map
                    .get_mut(&0)
                    .map(|s| s.event_recorder.take_records())
                    .unwrap_or_default();
                let cfg = self
                    .default_config
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let epoch = self.store.memory().current_epoch();
                map.insert(0, RuntimeSession::new(0, &cfg, epoch));
                recs
            } else {
                map.remove(&session_id)
                    .map(|mut s| s.event_recorder.take_records())
                    .unwrap_or_default()
            }
        };
        if !pending_records.is_empty() && self.event_log_active.load(Ordering::Acquire) {
            let _ = self.flush_records_to_event_log(vec![pending_records]);
        }
    }

    /// 确保目标会话存在并在闭锁中访问。
    fn with_session_mut<R>(&self, session_id: u64, f: impl FnOnce(&mut RuntimeSession) -> R) -> R {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let session = map.entry(session_id).or_insert_with(|| {
            let cfg = self
                .default_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let epoch = self.store.memory().current_epoch();
            RuntimeSession::new(session_id, &cfg, epoch)
        });
        f(session)
    }

    /// 执行一次统一事件步进（核心单入口：100% 走 `core_engine::step`，含 N9 钉住、N11 安全边界与单次元数据捕获）。
    pub fn step_event(&self, session_id: u64, event: InputEvent) -> StepReply {
        let lex = self.store.snapshot();
        let profile = self.store.foreground_profile();
        let models_hash = self.store.models_provenance();
        let mem = self.store.memory();
        let log_active = self.event_log_active.load(Ordering::Relaxed);

        self.with_session_mut(session_id, |session| {
            // 交互宿主模式：组合启动或按键时注入逻辑时钟 Tick（N9：时钟只在宿主边界注入）
            if session.auto_tick
                && matches!(
                    event,
                    InputEvent::Key {
                        intent: KeyIntent::Char(_)
                    }
                )
            {
                let now_ms = unix_now_ms();
                if session.state.buffer.is_empty()
                    || now_ms.saturating_sub(session.state.last_ts_ms) >= 1000
                {
                    session.state.last_ts_ms = now_ms;
                }
            }

            // N9 组合期钉住 UserMemory epoch；若组合尚未开始，先对齐最新 epoch
            let was_empty = session.state.buffer.is_empty();
            if was_empty && session.pinned_memory.is_none() {
                session.state.memory_epoch = mem.current_epoch();
            }
            if !was_empty && session.pinned_memory.is_none() {
                session.pinned_memory =
                    Some(CompositionEpochGuard::pin_on_start(mem, &mut session.state));
            }
            let prev_learn_pinyins = if let InputEvent::CommitWord { pinyin, .. } = &event {
                if pinyin.is_empty() {
                    Vec::new()
                } else {
                    vec![pinyin.clone()]
                }
            } else {
                learn_pinyins_for_state(&session.state, &session.opts, session.last_meta.as_ref())
            };

            let state_before_hash = if log_active {
                edit_state_hash(&session.state)
            } else {
                0
            };

            let (mut out, meta) = {
                let pinned_view_holder: UserMemoryView;
                let mem_view_ref: &UserMemoryView = if let Some(ref pinned) = session.pinned_memory
                {
                    pinned.view()
                } else {
                    pinned_view_holder = mem.latest_view();
                    &pinned_view_holder
                };

                let view_wrapper = SessionMemoryView::new(
                    mem_view_ref,
                    profile,
                    session.opts,
                    true,
                    &self.span_cache,
                );
                let out = step(lex.as_ref(), &view_wrapper, &session.state, event.clone());
                let meta = view_wrapper.take_meta();
                (out, meta)
            };

            // 补全 `Provenance.models`（`lexicon`/`memory`/`config` 已由 `core::step` 填入）
            out.provenance.models = models_hash;

            let is_secure = out.next_state.mode.contains(ModeBits::SECURE)
                || session.state.mode.contains(ModeBits::SECURE);
            if is_secure {
                neural_lm::clear_global_cache();
            }

            // S3-3：按会话记录事件流（N11 安全边界由 `EventStreamRecorder::record` 最外层强制拦截）
            if log_active {
                let _ = session.event_recorder.record(
                    is_secure,
                    state_before_hash,
                    event.clone(),
                    &out,
                );
            }

            // F4c 第二刀：记录本步是否产生删除用户词增量——Ctrl+Delete 删词后需立即
            // 重建候选视图，避免回包候选列表残留已删词（对齐旧 CandidateMemoryOp 路径）。
            let had_delete_user_word = out
                .memory
                .iter()
                .any(|d| matches!(d, MemoryDelta::DeleteUserWord { .. }));

            // 应用长期记忆增量（N11 安全模式严格丢弃全部增量）
            if !is_secure && !out.memory.is_empty() {
                let at_secs = if matches!(event, InputEvent::CommitWord { .. }) {
                    // F6：外部词条提交零墙钟兜底——统一取 state.last_ts_ms / 1000（为 0 传 0）
                    (out.next_state.last_ts_ms / 1000) as i64
                } else if out.next_state.last_ts_ms > 0 {
                    (out.next_state.last_ts_ms / 1000) as i64
                } else {
                    unix_now_secs()
                };
                self.apply_memory_deltas(&prev_learn_pinyins, &out.memory, at_secs);
            }

            // 检查组合边界：空缓冲 → 释放钉住并推进 `memory_epoch`；非空缓冲 → 确保已钉住
            let committed_text = out.host_tx.as_ref().and_then(|tx| tx.commit_text.clone());
            // B1/F5：透传 core 宿主事务的光标相对偏移（配对符 -1 / 普通 0）
            let caret_delta = out.host_tx.as_ref().map_or(0, |tx| tx.caret_delta);
            let now_empty = out.next_state.buffer.is_empty();
            let prev_page_cursor = session.state.page_cursor;
            session.state = out.next_state;
            if now_empty {
                session.pinned_memory = None;
                CompositionEpochGuard::advance_on_boundary(mem, &mut session.state);
                if committed_text.is_some() && session.state.last_ts_ms > 0 {
                    session.last_commit_ms = Some(session.state.last_ts_ms);
                }
            } else if session.pinned_memory.is_none() {
                session.pinned_memory =
                    Some(CompositionEpochGuard::pin_on_start(mem, &mut session.state));
            }

            session.last_view = out.view;
            session.last_meta = meta;
            session.last_provenance = out.provenance;

            // F4c 第二刀：删除用户词后立即重建候选视图（对齐旧 CandidateMemoryOp 路径的
            // apply_memory_op_and_refresh），使回包候选列表不残留已删词。
            // Why 重钉：组合期 pinned_memory 钉住旧 epoch，DeleteUserWord 已推进到新 epoch，
            // 须重钉最新 epoch 再刷新，否则 refresh_session_locked 仍读到旧视图。
            // N9 显式例外（唯一）：Ctrl+Delete 属 N10 用户主权显式操作，必须即时重钉刷新；
            // 任何非显式记忆写入在组合期内绝不改变 memory_epoch。
            if !is_secure && had_delete_user_word {
                session.pinned_memory = if session.state.buffer.is_empty() {
                    session.state.memory_epoch = mem.current_epoch();
                    None
                } else {
                    Some(CompositionEpochGuard::pin_on_start(mem, &mut session.state))
                };
                self.refresh_session_locked(session);
            }

            // 翻页键在边界（首/末页）无可翻时回退为不消费（对齐旧 HandleKeyDown：engine_page
            // 返回 0 时不吞键，主键盘 -/= 落回标点、PgUp/PgDn 与小键盘透传）。
            let page_boundary_noop = matches!(
                &event,
                InputEvent::Key {
                    intent: KeyIntent::PagePrev | KeyIntent::PageNext
                }
            ) && session.state.page_cursor == prev_page_cursor;
            let consumed = !page_boundary_noop
                && (out.host_tx.is_some()
                    || !session.state.buffer.is_empty()
                    || committed_text.is_some());
            let snap_view_holder: UserMemoryView;
            let snap_mem_ref: &UserMemoryView = if let Some(ref pinned) = session.pinned_memory {
                pinned.view()
            } else {
                snap_view_holder = mem.latest_view();
                &snap_view_holder
            };
            let snapshot = self.build_snapshot_with(session, lex.as_ref(), snap_mem_ref);

            // S4-2c-1：投机帧控制器同步——默认 `max_frames=0` 关闭态下本块只同步镜像态，
            // 零帧生成、零额外 `core::step` 调用，既有行为与接线前逐位一致。
            let state_hash = edit_state_hash(&session.state);
            let (speculative, spec_epoch) = if is_spontaneous(&event) {
                session.spec.sync_spontaneous_event(
                    event.clone(),
                    session.state.clone(),
                    state_hash,
                );
                (Vec::new(), session.spec.epoch())
            } else {
                session.spec_meta.clear();
                let opts = session.opts;
                let base_learn_pinyins =
                    learn_pinyins_for_state(&session.state, &opts, session.last_meta.as_ref());
                let mut predict = |st: &EditState, intent: KeyIntent| -> StepOutput {
                    let view =
                        SessionMemoryView::new(snap_mem_ref, profile, opts, true, &self.span_cache);
                    let out = step(lex.as_ref(), &view, st, InputEvent::Key { intent });
                    let meta = view.take_meta();
                    let prev_learn_pinyins = if st.buffer == session.state.buffer {
                        base_learn_pinyins.clone()
                    } else {
                        learn_pinyins_for_state(st, &opts, None)
                    };
                    session.spec_meta.insert(
                        (edit_state_hash(st), intent),
                        SpecMetaEntry {
                            prev_learn_pinyins,
                            meta,
                        },
                    );
                    out
                };
                session.spec.sync_normal_event(
                    session.state.clone(),
                    state_hash,
                    &session.last_view,
                    &mut predict,
                );
                (session.spec.encode_spec_frames(), session.spec.epoch())
            };

            StepReply {
                committed_text,
                consumed,
                snapshot,
                speculative,
                spec_epoch,
                state_hash,
                caret_delta,
            }
        })
    }

    /// S4-2c-1：宿主回报已消费投机帧（`ReportConsumed { base_hash, intent }`）。
    ///
    /// - **命中（路径 A/B）**：采用控制器收敛后的 `StepOutput`，走与 `step_event` 相同的后处理
    ///   （事件录制、学习写回、组合边界钉住、meta 回填），返回收敛后的 `StepReply`；
    ///   路径 A 零重算（`recompute_count == 0`）。
    /// - **未命中（路径 C：过期/伪造/从未生成，或权威态已偏离）**：返回 `consumed: false`，
    ///   **绝不触碰权威态**。
    pub fn report_consumed(&self, session_id: u64, base_hash: u64, intent: KeyIntent) -> StepReply {
        let lex = self.store.snapshot();
        let profile = self.store.foreground_profile();
        let models_hash = self.store.models_provenance();
        let mem = self.store.memory();
        let log_active = self.event_log_active.load(Ordering::Relaxed);

        self.with_session_mut(session_id, |session| {
            // 单一真源守卫：权威态若已被 `step_event` 之外的路径推进（SetOption/置顶/
            // notify_punctuation 等），旧帧全部失效——作废缓存并走未命中。
            let authoritative_hash = edit_state_hash(&session.state);
            if session.spec.state_hash() != authoritative_hash {
                session
                    .spec
                    .invalidate(session.state.clone(), authoritative_hash);
                session.spec_meta.clear();
            }

            let consumed_holder: UserMemoryView;
            let consumed_mem_ref: &UserMemoryView = if let Some(ref pinned) = session.pinned_memory
            {
                pinned.view()
            } else {
                consumed_holder = mem.latest_view();
                &consumed_holder
            };
            let consumed_view = SessionMemoryView::new(
                consumed_mem_ref,
                profile,
                session.opts,
                false,
                &self.span_cache,
            );
            let outcome =
                session
                    .spec
                    .apply_consumed(lex.as_ref(), &consumed_view, base_hash, intent);
            let Ok(outcome) = outcome else {
                // 路径 C：未命中——绝不触碰权威态。
                let snapshot = self.build_snapshot_with(session, lex.as_ref(), consumed_mem_ref);
                return StepReply {
                    committed_text: None,
                    consumed: false,
                    snapshot,
                    speculative: Vec::new(),
                    spec_epoch: session.spec.epoch(),
                    state_hash: edit_state_hash(&session.state),
                    caret_delta: 0,
                };
            };

            // 命中：从侧表取回 meta 与学习提示（帧生成时由预测器捕获）。
            let side = session.spec_meta.remove(&(base_hash, intent));
            session.spec_meta.clear();

            let mut out = outcome.output;
            out.provenance.models = models_hash;

            let is_secure = out.next_state.mode.contains(ModeBits::SECURE)
                || session.state.mode.contains(ModeBits::SECURE);
            if is_secure {
                neural_lm::clear_global_cache();
            }

            if log_active {
                let state_before_hash = edit_state_hash(&session.state);
                let _ = session.event_recorder.record(
                    is_secure,
                    state_before_hash,
                    InputEvent::Key { intent },
                    &out,
                );
            }

            // 学习写回（N11 安全模式严格丢弃全部增量）。
            if !is_secure && !out.memory.is_empty() {
                let prev_learn_pinyins = side
                    .as_ref()
                    .map(|s| s.prev_learn_pinyins.clone())
                    .unwrap_or_default();
                let at_secs = if out.next_state.last_ts_ms > 0 {
                    (out.next_state.last_ts_ms / 1000) as i64
                } else {
                    unix_now_secs()
                };
                self.apply_memory_deltas(&prev_learn_pinyins, &out.memory, at_secs);
            }

            // 组合边界钉住管理（与 `step_event` 逐位一致）。
            let committed_text = out.host_tx.as_ref().and_then(|tx| tx.commit_text.clone());
            // B1/F5：透传 core 宿主事务的光标相对偏移（配对符 -1 / 普通 0）
            let caret_delta = out.host_tx.as_ref().map_or(0, |tx| tx.caret_delta);
            let now_empty = out.next_state.buffer.is_empty();
            let prev_page_cursor = session.state.page_cursor;
            session.state = out.next_state;
            if now_empty {
                session.pinned_memory = None;
                CompositionEpochGuard::advance_on_boundary(mem, &mut session.state);
                if committed_text.is_some() && session.state.last_ts_ms > 0 {
                    session.last_commit_ms = Some(session.state.last_ts_ms);
                }
            } else if session.pinned_memory.is_none() {
                session.pinned_memory =
                    Some(CompositionEpochGuard::pin_on_start(mem, &mut session.state));
            }

            session.last_meta = side.and_then(|s| s.meta);
            session.last_view = out.view;
            session.last_provenance = out.provenance;

            // 用 host 预测器再生成下一批投机帧（meta 入侧表，保证二轮 `Consumed` 快照一致）。
            let state_hash = edit_state_hash(&session.state);
            let post_holder: UserMemoryView;
            let post_mem_ref: &UserMemoryView = if let Some(ref pinned) = session.pinned_memory {
                pinned.view()
            } else {
                post_holder = mem.latest_view();
                &post_holder
            };
            let opts = session.opts;
            let base_learn_pinyins =
                learn_pinyins_for_state(&session.state, &opts, session.last_meta.as_ref());
            let mut predict = |st: &EditState, ki: KeyIntent| -> StepOutput {
                let view =
                    SessionMemoryView::new(post_mem_ref, profile, opts, true, &self.span_cache);
                let o = step(lex.as_ref(), &view, st, InputEvent::Key { intent: ki });
                let meta = view.take_meta();
                let prev_learn_pinyins = if st.buffer == session.state.buffer {
                    base_learn_pinyins.clone()
                } else {
                    learn_pinyins_for_state(st, &opts, None)
                };
                session.spec_meta.insert(
                    (edit_state_hash(st), ki),
                    SpecMetaEntry {
                        prev_learn_pinyins,
                        meta,
                    },
                );
                o
            };
            session.spec.sync_normal_event(
                session.state.clone(),
                state_hash,
                &session.last_view,
                &mut predict,
            );

            let page_boundary_noop = matches!(intent, KeyIntent::PagePrev | KeyIntent::PageNext)
                && session.state.page_cursor == prev_page_cursor;
            let consumed = !page_boundary_noop
                && (out.host_tx.is_some()
                    || !session.state.buffer.is_empty()
                    || committed_text.is_some());
            let snapshot = self.build_snapshot_with(session, lex.as_ref(), post_mem_ref);
            StepReply {
                committed_text,
                consumed,
                snapshot,
                speculative: session.spec.encode_spec_frames(),
                spec_epoch: session.spec.epoch(),
                state_hash,
                caret_delta,
            }
        })
    }

    /// 无缓冲事件时刷新当前会话的候选与呈现快照（例如切换简繁/每页条数/置顶/降权后）。
    fn refresh_session_locked(&self, session: &mut RuntimeSession) {
        if session.state.buffer.is_empty() {
            session.last_meta = None;
            session.last_view = PresentationModel::default();
            return;
        }
        let lex = self.store.snapshot();
        let profile = self.store.foreground_profile();
        let models_hash = self.store.models_provenance();
        let mem = self.store.memory();
        let pinned_view_holder: UserMemoryView;
        let mem_view_ref: &UserMemoryView = if let Some(ref pinned) = session.pinned_memory {
            pinned.view()
        } else {
            pinned_view_holder = mem.latest_view();
            &pinned_view_holder
        };
        let view_wrapper =
            SessionMemoryView::new(mem_view_ref, profile, session.opts, true, &self.span_cache);
        let rev = session.state.view_rev;
        let mut out = step(
            lex.as_ref(),
            &view_wrapper,
            &session.state,
            InputEvent::PreeditTap {
                rev,
                grapheme_index: u16::from(session.state.cursor),
            },
        );
        out.provenance.models = models_hash;
        session.state = out.next_state;
        session.last_view = out.view;
        session.last_meta = view_wrapper.take_meta();
        session.last_provenance = out.provenance;
    }

    fn apply_memory_deltas(&self, learn_pinyins: &[String], deltas: &[MemoryDelta], at_secs: i64) {
        let mem = self.store.memory();
        let t = tuning::tuning();
        let mut ops: Vec<MemoryOp> = Vec::with_capacity(deltas.len());
        for d in deltas {
            match d {
                MemoryDelta::LearnWord { word, weight } => {
                    if let Some(resolved_py) = self
                        .store
                        .resolve_learn_pinyin_candidates(learn_pinyins, word)
                    {
                        ops.push(MemoryOp::LearnWord {
                            pinyin: resolved_py,
                            word: word.clone(),
                            weight: *weight,
                            ts_secs: at_secs,
                        });
                    }
                }
                MemoryDelta::RecordDomainHit { domain, word } => {
                    ops.push(MemoryOp::RecordDomainHit {
                        domain_id: u16::from(*domain),
                        word: word.clone(),
                    });
                }
                MemoryDelta::LearnContextPair { prev, next } => {
                    ops.push(MemoryOp::LearnContextPair {
                        prev: prev.clone(),
                        next: next.clone(),
                        weight_cap: t.context_weight_cap,
                        per_prev_cap: t.learned_context_cap,
                    });
                }
                MemoryDelta::PinWord { word } => {
                    ops.push(MemoryOp::PinWord { word: word.clone() });
                }
                MemoryDelta::DemoteWord { word } => {
                    ops.push(MemoryOp::DemoteWord { word: word.clone() });
                }
                MemoryDelta::DeleteUserWord { word } => {
                    ops.push(MemoryOp::DeleteUserWord { word: word.clone() });
                }
                _ => {}
            }
        }
        if !ops.is_empty() {
            mem.apply_ops(&ops);
        }
    }

    fn build_snapshot(&self, session: &RuntimeSession) -> SessionSnapshot {
        let lex = self.store.snapshot();
        let mem_view = self.store.memory().latest_view();
        self.build_snapshot_with(session, lex.as_ref(), &mem_view)
    }

    fn build_snapshot_with(
        &self,
        session: &RuntimeSession,
        // D4：store 快照为 trait object（可能是 HybridLexicon），此处只消费 LexiconSnapshot 方法
        lex: &dyn LexiconSnapshot,
        mem_view: &UserMemoryView,
    ) -> SessionSnapshot {
        let page_size = session.opts.page_size.clamp(1, 9);
        let page_index = session.state.page_cursor;
        let offset = usize::from(page_index) * usize::from(page_size);

        let (
            pinyin,
            preedit,
            syllable_display,
            total_candidates,
            total_pages,
            compose_prefix,
            compose_remaining,
            input_mode,
            is_symbol_prefix,
            all_cands,
        ) = if let Some(ref meta) = session.last_meta {
            (
                meta.pinyin.clone(),
                meta.preedit.clone(),
                meta.syllable_display.clone(),
                meta.total_candidates as u32,
                meta.total_pages as u16,
                meta.compose_prefix.clone(),
                meta.compose_remaining.clone(),
                meta.input_mode,
                meta.symbol_prefix,
                Some(meta.all_candidates.as_slice()),
            )
        } else {
            let raw: String = session.state.buffer.iter().collect();
            (
                raw.clone(),
                session
                    .last_view
                    .preedit
                    .as_ref()
                    .map(|p| p.text.clone())
                    .unwrap_or(raw),
                String::new(),
                session.last_view.items.len() as u32,
                if session.last_view.items.is_empty() {
                    0
                } else {
                    1
                },
                String::new(),
                String::new(),
                0,
                false,
                None,
            )
        };

        let mut page_candidates = Vec::with_capacity(session.last_view.items.len());
        for (idx, item) in session.last_view.items.iter().enumerate() {
            let diag = all_cands.and_then(|all| all.get(offset + idx));
            let source_name = diag
                .map(|d| d.source_name.to_string())
                .unwrap_or_else(|| "Dictionary".to_string());
            let tier = diag.map_or(0, |d| d.tier);
            let match_level = diag.and_then(|d| d.match_level);
            let form = diag.map_or(0, |d| d.form);
            let reasons = diag.map_or(0, |d| d.reasons);
            let score = diag.and_then(|d| d.score);
            let word_source = if item.kind == CandidateKind::Normal {
                if mem_view.has_user_word_readings(&item.text) {
                    1
                } else if lex.word_domain(&item.text).is_some() {
                    2
                } else {
                    3
                }
            } else {
                0
            };
            page_candidates.push(CandidateSnapshotItem {
                text: item.text.clone(),
                comment: item.comment.clone(),
                source_name,
                kind: candidate_kind_to_u8(item.kind),
                tier,
                match_level,
                form,
                reasons,
                score,
                word_source,
            });
        }

        let edit_state_bytes =
            classify_builder::encode_edit_state(&session.state).unwrap_or_default();

        // F3：权威数字槽位取自 core PresentationModel.grid.digit_slots（§3.6）。
        let digit_slot_start = u8::try_from(session.last_view.grid.digit_slots.start).unwrap_or(0);
        let digit_slot_end = u8::try_from(session.last_view.grid.digit_slots.end).unwrap_or(0);

        SessionSnapshot {
            session_id: session.id,
            pinyin,
            preedit,
            syllable_display,
            cursor: session.state.cursor,
            current_page: page_index,
            total_pages,
            total_candidates,
            page_size,
            page_candidates,
            in_compose: session.state.in_compose,
            compose_prefix,
            compose_remaining,
            mode_bits: session.state.mode.0,
            input_mode,
            is_symbol_prefix,
            semicolon_active: session.state.semicolon_active,
            view_rev: session.state.view_rev,
            memory_epoch: session.state.memory_epoch,
            edit_state_bytes,
            digit_slot_start,
            digit_slot_end,
            after_digit: session.state.punct.after_digit,
            double_quote_open: session.state.punct.double_quote_open,
            single_quote_open: session.state.punct.single_quote_open,
        }
    }

    // ─── 便捷高层会话操作（供 wire.rs、macOS nsh、CLI 工具与测试共用）───

    pub fn session_snapshot(&self, session_id: u64) -> SessionSnapshot {
        self.with_session_mut(session_id, |s| self.build_snapshot(s))
    }

    pub fn session_settings(&self, session_id: u64) -> SessionSettings {
        self.with_session_mut(session_id, |s| s.settings())
    }

    pub fn session_all_candidates(&self, session_id: u64) -> Vec<CandidateDiag> {
        self.with_session_mut(session_id, |s| {
            s.last_meta
                .as_ref()
                .map(|m| m.all_candidates.clone())
                .unwrap_or_default()
        })
    }

    pub fn session_provenance(&self, session_id: u64) -> Provenance {
        self.with_session_mut(session_id, |s| s.last_provenance)
    }

    pub fn session_edit_state(&self, session_id: u64) -> EditState {
        self.with_session_mut(session_id, |s| s.state.clone())
    }

    /// 字符准入 100% 交由 `core::step` 唯一裁决（`should_insert_into_buffer`），
    /// runtime 不再保留重复准入逻辑（F6）。
    pub fn process_key(&self, session_id: u64, ch: char) -> StepReply {
        self.step_event(
            session_id,
            InputEvent::Key {
                intent: KeyIntent::Char(ch),
            },
        )
    }

    pub fn backspace(&self, session_id: u64) -> StepReply {
        self.step_event(
            session_id,
            InputEvent::Key {
                intent: KeyIntent::Backspace,
            },
        )
    }

    /// 按音节退格（`Ctrl+BackSpace`）：转发 core 的 `KeyIntent::BackspaceSyllable`（F4c 已实现同口径）。
    pub fn backspace_syllable(&self, session_id: u64) -> StepReply {
        self.step_event(
            session_id,
            InputEvent::Key {
                intent: KeyIntent::BackspaceSyllable,
            },
        )
    }

    /// 移动光标：`±1` 按音节、`±2` 按字符、`-3`/`+3` 跳至首/尾（对齐 `render_ipc.h::CursorDeltaForNavKey`）。
    pub fn move_cursor(&self, session_id: u64, delta: i32) -> StepReply {
        match delta {
            -3 => self.step_event(
                session_id,
                InputEvent::Key {
                    intent: KeyIntent::MoveHome,
                },
            ),
            3 => self.step_event(
                session_id,
                InputEvent::Key {
                    intent: KeyIntent::MoveEnd,
                },
            ),
            -2 => self.step_event(
                session_id,
                InputEvent::Key {
                    intent: KeyIntent::MoveLeft,
                },
            ),
            2 => self.step_event(
                session_id,
                InputEvent::Key {
                    intent: KeyIntent::MoveRight,
                },
            ),
            -1 => self.step_event(
                session_id,
                InputEvent::Key {
                    intent: KeyIntent::MoveSyllableLeft,
                },
            ),
            1 => self.step_event(
                session_id,
                InputEvent::Key {
                    intent: KeyIntent::MoveSyllableRight,
                },
            ),
            _ => StepReply {
                committed_text: None,
                consumed: false,
                snapshot: self.session_snapshot(session_id),
                speculative: Vec::new(),
                spec_epoch: 0,
                state_hash: 0,
                caret_delta: 0,
            },
        }
    }

    pub fn page(&self, session_id: u64, delta: i32) -> StepReply {
        // F2（BUG-2026-12-12 验收判据 #2 · 产品决策「测试为准」）：废除「3 次翻页进组词」启发式。
        // 翻页只发 PageNext/PagePrev；进组词交由 core::step 的部分选词增量组词（apply_candidate_selection）。
        let intent = if delta > 0 {
            KeyIntent::PageNext
        } else {
            KeyIntent::PagePrev
        };
        self.step_event(session_id, InputEvent::Key { intent })
    }

    pub fn select_candidate(&self, session_id: u64, page_index: u8) -> StepReply {
        let rev = self.with_session_mut(session_id, |s| s.state.view_rev);
        self.step_event(
            session_id,
            InputEvent::CandidateOp {
                rev,
                index: u16::from(page_index),
                op: CandidateOpKind::Click,
            },
        )
    }

    /// 全局（跨页）候选点击（macOS `engine_bridge::select` 调用约定，签名保持不变）。
    /// F6：不再私改 `page_cursor`，纯转发 `InputEvent::GlobalCandidateSelect` 由 core 原生定位。
    pub fn select_global_candidate(&self, session_id: u64, global_index: usize) -> StepReply {
        let rev = self.with_session_mut(session_id, |s| s.state.view_rev);
        let index = u32::try_from(global_index).unwrap_or(u32::MAX);
        self.step_event(session_id, InputEvent::GlobalCandidateSelect { rev, index })
    }

    pub fn confirm(&self, session_id: u64) -> StepReply {
        self.step_event(
            session_id,
            InputEvent::Key {
                intent: KeyIntent::Confirm,
            },
        )
    }

    /// 以词定字（`[` 首字 / `]` 末字）。
    pub fn take_char(&self, session_id: u64, first: bool) -> StepReply {
        let intent = if first {
            KeyIntent::SelectEdgeLeft
        } else {
            KeyIntent::SelectEdgeRight
        };
        self.step_event(session_id, InputEvent::Key { intent })
    }

    /// 注入语音转写文本为当前会话的唯一候选（对齐原 `engine_voice_result(text)`）。
    /// F6：走 `InputEvent::LatticeInput` 统一事件通道，候选来自 `core::step` 的
    /// `PresentationModel.items`（不再有 runtime 私有 `voice_candidate` 旁路）。
    pub fn inject_voice_result(&self, session_id: u64, text: &str) -> (bool, SessionSnapshot) {
        if text.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let _ = self.reset(session_id);
        let lattice = InputLattice {
            arcs: vec![LatticeArc {
                from: 0,
                to: 1,
                symbol: text.to_string(),
                weight: 0,
            }],
        };
        let reply = self.step_event(session_id, InputEvent::LatticeInput(lattice));
        let ok = !reply.snapshot.page_candidates.is_empty();
        (ok, reply.snapshot)
    }

    pub fn commit_raw(&self, session_id: u64) -> StepReply {
        self.step_event(
            session_id,
            InputEvent::Key {
                intent: KeyIntent::CommitRaw,
            },
        )
    }

    pub fn compose_undo(&self, session_id: u64) -> StepReply {
        let in_compose = self.with_session_mut(session_id, |s| s.state.in_compose);
        if !in_compose {
            return StepReply {
                committed_text: None,
                consumed: false,
                snapshot: self.session_snapshot(session_id),
                speculative: Vec::new(),
                spec_epoch: 0,
                state_hash: 0,
                caret_delta: 0,
            };
        }
        self.backspace(session_id)
    }

    pub fn reset(&self, session_id: u64) -> StepReply {
        self.step_event(
            session_id,
            InputEvent::Key {
                intent: KeyIntent::Cancel,
            },
        )
    }

    pub fn clear_context(&self, session_id: u64) -> SessionSnapshot {
        neural_lm::clear_global_cache();
        self.with_session_mut(session_id, |s| {
            s.state.rolling_cjk.clear();
            s.last_commit_ms = None;
            self.build_snapshot(s)
        })
    }

    /// F6：标点通知归位 `core::step`——经 `SurroundingSync` 统一维护引号奇偶 / `after_digit` /
    /// 句末清滚动（绝不发 `KeyIntent::Char`：macOS 调用方本地提交后调用，不得触发二次提交或清 buffer）。
    pub fn notify_punctuation(&self, session_id: u64, ch: char) -> SessionSnapshot {
        self.step_event(
            session_id,
            InputEvent::SurroundingSync {
                before: ch.to_string(),
                after: String::new(),
            },
        )
        .snapshot
    }

    /// 直接上屏词条并学习（供语音输入/外部直接提交路径调用，遵循 N11 安全边界）。
    ///
    /// F6：
    /// - 组合外守卫：`buffer` 非空或 `in_compose` 时直接拒绝，返回当前快照（不写学习、不改状态、
    ///   杜绝重复上屏）；
    /// - 统一通道：`InputEvent::CommitWord` 由 `core::step` 维护滚动上文/标点更新，并以
    ///   `MemoryDelta` 经统一 `apply_memory_deltas`（含 WAL）写回；时间取 `state.last_ts_ms / 1000`
    ///   （为 0 传 0），零墙钟兜底。
    pub fn commit_word(&self, session_id: u64, pinyin_str: &str, word: &str) -> SessionSnapshot {
        let rejected = self.with_session_mut(session_id, |s| {
            !s.state.buffer.is_empty() || s.state.in_compose
        });
        if rejected {
            return self.session_snapshot(session_id);
        }
        self.step_event(
            session_id,
            InputEvent::CommitWord {
                pinyin: pinyin_str.to_string(),
                word: word.to_string(),
            },
        )
        .snapshot
    }

    /// 批量设置会话选项与模式位（同步更新 `default_config` 使后续新会话继承）。
    pub fn apply_session_config(
        &self,
        session_id: u64,
        update: impl FnOnce(&mut EditState, &mut DecodeOptions, &mut RuntimeConfig),
    ) -> SessionSnapshot {
        let mut def = self
            .default_config
            .write()
            .unwrap_or_else(|e| e.into_inner());
        self.with_session_mut(session_id, |s| {
            let old_opts = s.opts;
            let old_mode = s.state.mode;
            update(&mut s.state, &mut s.opts, &mut def);
            s.opts.page_size = s.opts.page_size.clamp(1, 9);
            if s.state.mode.contains(ModeBits::ASCII) && !old_mode.contains(ModeBits::ASCII) {
                s.state.buffer.clear();
                s.state.cursor = 0;
                s.state.in_compose = false;
                s.state.compose_stack.clear();
                s.state.compose_text.clear();
                s.state.compose_text_lens.clear();
                s.state.page_cursor = 0;
                s.state.page_len = 0;
                s.pinned_memory = None;
                s.last_meta = None;
                s.last_view = PresentationModel::default();
            } else if !s.state.buffer.is_empty() && (s.opts != old_opts || s.state.mode != old_mode)
            {
                self.refresh_session_locked(s);
            }
            self.build_snapshot(s)
        })
    }

    // ─── 置顶 / 降权 / 删词（含全局词级与编码级）───

    fn apply_memory_op_and_refresh(&self, session_id: u64, op: MemoryOp) -> SessionSnapshot {
        let mem = self.store.memory();
        mem.apply_op(op);
        self.with_session_mut(session_id, |s| {
            // N9 组合期钉住的唯一显式例外（仅限 N10 用户主权显式操作：候选窗右键置顶/降权/删词）：
            // 用户显式操作必须即时重钉最新 epoch 并刷新当前候选窗；非显式记忆写入绝不重钉。
            s.pinned_memory = if s.state.buffer.is_empty() {
                s.state.memory_epoch = mem.current_epoch();
                None
            } else {
                Some(CompositionEpochGuard::pin_on_start(mem, &mut s.state))
            };
            self.refresh_session_locked(s);
            self.build_snapshot(s)
        })
    }

    pub fn pin_word(&self, session_id: u64, word: &str) -> (bool, SessionSnapshot) {
        if word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let already = self.store.memory().latest_view().is_pinned(word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::PinWord {
                word: word.to_string(),
            },
        );
        (!already, snap)
    }

    pub fn unpin_word(&self, session_id: u64, word: &str) -> (bool, SessionSnapshot) {
        if word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let was = self.store.memory().latest_view().is_pinned(word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::UnpinWord {
                word: word.to_string(),
            },
        );
        (was, snap)
    }

    pub fn demote_word(&self, session_id: u64, word: &str) -> (bool, SessionSnapshot) {
        if word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let already = self.store.memory().latest_view().is_demoted(word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::DemoteWord {
                word: word.to_string(),
            },
        );
        (!already, snap)
    }

    pub fn undemote_word(&self, session_id: u64, word: &str) -> (bool, SessionSnapshot) {
        if word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let was = self.store.memory().latest_view().is_demoted(word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::UndemoteWord {
                word: word.to_string(),
            },
        );
        (was, snap)
    }

    fn normalize_scope_key(raw: &str) -> String {
        let (stripped, _) = pinyin::parse_delimited(raw);
        pinyin::normalize_v(&stripped.to_lowercase())
    }

    /// 解析编码级作用域键：若传入 `raw` 为空，自动取指定会话当前活跃编码键（对齐 `engine_*_scoped(NULL, word)`）。
    fn resolve_scope_key(&self, session_id: u64, raw: &str) -> String {
        let explicit = Self::normalize_scope_key(raw);
        if !explicit.is_empty() {
            return explicit;
        }
        let active = self.with_session_mut(session_id, |s| {
            if s.state.in_compose
                && let Some(ref m) = s.last_meta
                && !m.compose_remaining.is_empty()
            {
                return m.compose_remaining.clone();
            }
            if let Some(ref m) = s.last_meta
                && !m.pinyin.is_empty()
            {
                return m.pinyin.clone();
            }
            s.state.buffer.iter().collect::<String>()
        });
        Self::normalize_scope_key(&active)
    }

    pub fn pin_word_scoped(
        &self,
        session_id: u64,
        pinyin_str: &str,
        word: &str,
    ) -> (bool, SessionSnapshot) {
        let key = self.resolve_scope_key(session_id, pinyin_str);
        if key.is_empty() || word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let already = self
            .store
            .memory()
            .latest_view()
            .is_scoped_pinned(&key, word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::ScopedPin {
                pinyin: key,
                word: word.to_string(),
            },
        );
        (!already, snap)
    }

    pub fn unpin_word_scoped(
        &self,
        session_id: u64,
        pinyin_str: &str,
        word: &str,
    ) -> (bool, SessionSnapshot) {
        let key = self.resolve_scope_key(session_id, pinyin_str);
        if key.is_empty() || word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let was = self.store.memory().latest_view().is_pinned_for(&key, word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::ScopedUnpin {
                pinyin: key,
                word: word.to_string(),
            },
        );
        (was, snap)
    }

    pub fn demote_word_scoped(
        &self,
        session_id: u64,
        pinyin_str: &str,
        word: &str,
    ) -> (bool, SessionSnapshot) {
        let key = self.resolve_scope_key(session_id, pinyin_str);
        if key.is_empty() || word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let already = self.store.memory().latest_view().is_demoted_for(&key, word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::ScopedDemote {
                pinyin: key,
                word: word.to_string(),
            },
        );
        (!already, snap)
    }

    pub fn undemote_word_scoped(
        &self,
        session_id: u64,
        pinyin_str: &str,
        word: &str,
    ) -> (bool, SessionSnapshot) {
        let key = self.resolve_scope_key(session_id, pinyin_str);
        if key.is_empty() || word.is_empty() {
            return (false, self.session_snapshot(session_id));
        }
        let was = self.store.memory().latest_view().is_demoted_for(&key, word);
        let snap = self.apply_memory_op_and_refresh(
            session_id,
            MemoryOp::ScopedUndemote {
                pinyin: key,
                word: word.to_string(),
            },
        );
        (was, snap)
    }

    pub fn delete_candidate(&self, session_id: u64, page_index: u8) -> (bool, SessionSnapshot) {
        let word = self.with_session_mut(session_id, |s| {
            s.last_view
                .items
                .get(usize::from(page_index))
                .map(|c| c.text.clone())
        });
        let Some(w) = word else {
            return (false, self.session_snapshot(session_id));
        };
        let had = self.store.memory().latest_view().has_user_word_readings(&w);
        if !had {
            return (false, self.session_snapshot(session_id));
        }
        let snap =
            self.apply_memory_op_and_refresh(session_id, MemoryOp::DeleteUserWord { word: w });
        (true, snap)
    }

    pub fn is_pinned(&self, word: &str) -> bool {
        self.store.memory().latest_view().is_pinned(word)
    }

    pub fn is_demoted(&self, word: &str) -> bool {
        self.store.memory().latest_view().is_demoted(word)
    }

    pub fn is_pinned_scoped(&self, session_id: u64, pinyin_str: &str, word: &str) -> bool {
        let key = self.resolve_scope_key(session_id, pinyin_str);
        if key.is_empty() {
            return self.is_pinned(word);
        }
        self.store.memory().latest_view().is_pinned_for(&key, word)
    }

    pub fn is_demoted_scoped(&self, session_id: u64, pinyin_str: &str, word: &str) -> bool {
        let key = self.resolve_scope_key(session_id, pinyin_str);
        if key.is_empty() {
            return self.is_demoted(word);
        }
        self.store.memory().latest_view().is_demoted_for(&key, word)
    }

    /// 跨页全局索引查询候选显示文本（对齐 `engine_get_candidate_at`）。
    pub fn candidate_at(&self, session_id: u64, global_index: usize) -> Option<String> {
        self.with_session_mut(session_id, |s| {
            let c = s.last_meta.as_ref()?.all_candidates.get(global_index)?;
            Some(match &c.comment {
                Some(cmt) if !cmt.is_empty() => format!("{}\t{cmt}", c.text),
                _ => c.text.clone(),
            })
        })
    }

    /// 组词模式当前待选音节提示串（对齐 `engine_compose_info`）。
    pub fn compose_info(&self, session_id: u64) -> String {
        self.with_session_mut(session_id, |s| {
            if !s.state.in_compose {
                return String::new();
            }
            let rem = s
                .last_meta
                .as_ref()
                .map(|m| m.compose_remaining.as_str())
                .unwrap_or("");
            if rem.is_empty() {
                return String::new();
            }
            let norm = pinyin::normalize_v(&rem.to_lowercase());
            pinyin::split_first_syllable(&norm)
                .map(|(first, _)| first.to_string())
                .unwrap_or_else(|| rem.to_string())
        })
    }

    // ─── 短语加载 ───

    pub fn load_phrases_from_file(&self, path: &Path) -> Result<usize, String> {
        let content = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut ops = Vec::new();
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(eq) = line.find('=') {
                let code = line[..eq].trim().to_lowercase();
                let text = line[eq + 1..].trim().to_string();
                if !code.is_empty() && !text.is_empty() {
                    ops.push(MemoryOp::SetPhrase {
                        code,
                        text,
                        is_user_explicit: true,
                    });
                }
            }
        }
        let count = ops.len();
        if !ops.is_empty() {
            self.store.memory().apply_ops(&ops);
        }
        Ok(count)
    }

    pub fn set_phrases(&self, entries: Vec<(String, String)>) {
        let ops: Vec<MemoryOp> = entries
            .into_iter()
            .filter_map(|(code, text)| {
                let c = code.trim().to_lowercase();
                if c.is_empty() || text.is_empty() {
                    None
                } else {
                    Some(MemoryOp::SetPhrase {
                        code: c,
                        text,
                        is_user_explicit: true,
                    })
                }
            })
            .collect();
        if !ops.is_empty() {
            self.store.memory().apply_ops(&ops);
        }
    }

    // ─── 再转换（Q3.1 ITfFnReconversion）───

    pub fn reconvert(&self, text: &str, max_count: usize) -> (String, Vec<String>) {
        let is_cjk = |c: char| {
            ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c)
        };
        if text.is_empty() || text.chars().count() > 16 || !text.chars().any(is_cjk) {
            return (String::new(), Vec::new());
        }
        let raw_pinyin = if let Some(full) = self.store.canonical_pinyin_for_word(text) {
            full
        } else {
            let mut joined = String::new();
            let mut char_buf = [0u8; 4];
            let mut any_resolved = false;
            for ch in text.chars() {
                if !is_cjk(ch) {
                    continue;
                }
                let s = ch.encode_utf8(&mut char_buf);
                let Some(syl) = self.store.canonical_pinyin_for_word(s) else {
                    return (String::new(), Vec::new());
                };
                joined.push_str(&syl);
                any_resolved = true;
            }
            if !any_resolved {
                return (String::new(), Vec::new());
            }
            joined
        };
        let py: String = raw_pinyin
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .filter(|c| c.is_ascii_lowercase())
            .collect();
        if py.is_empty() {
            return (String::new(), Vec::new());
        }

        let limit = max_count.clamp(1, 20);
        let lex = self.store.snapshot();
        let mem_view = self.store.memory().latest_view();
        let profile = self.store.foreground_profile();
        let opts = tuning::tuning().apply_to_decode_options(DecodeOptions::default());

        let mut st = EditState::default();
        let mut last_meta = None;
        for ch in py.chars() {
            let mv = SessionMemoryView::new(&mem_view, profile, opts, true, &self.span_cache);
            let out = step(
                lex.as_ref(),
                &mv,
                &st,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            st = out.next_state;
            last_meta = mv.take_meta();
        }

        let mut out = Vec::with_capacity(limit);
        if let Some(meta) = last_meta {
            for c in meta.all_candidates {
                if out.len() >= limit {
                    break;
                }
                if !out.iter().any(|existing| existing == &c.text) {
                    out.push(c.text);
                }
            }
        }
        if !out.iter().any(|existing| existing == text) {
            if out.len() < limit {
                out.push(text.to_string());
            } else if let Some(last) = out.last_mut() {
                *last = text.to_string();
            }
        }
        (py, out)
    }

    // ─── 语音会话（严格 N12 回环边界）───

    pub fn voice_start(&self, server_url: &str, language: &str) -> Result<(), VoiceError> {
        let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.start_with(server_url, language)
    }

    pub fn voice_stop(&self) {
        let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.stop();
    }

    pub fn voice_resume(&self) {
        let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.resume();
    }

    pub fn voice_state(&self) -> VoiceMode {
        let v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.mode()
    }

    pub fn voice_set_vad_config(&self, threshold: f32, silence_sec: f32, min_speech_sec: f32) {
        let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.set_vad_config(threshold, silence_sec, min_speech_sec);
    }

    pub fn voice_vad_process(&self, samples: &[f32]) -> i32 {
        let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.process_frame(samples)
    }

    pub fn voice_flush(&self) -> bool {
        let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.flush_remaining_segment()
    }

    pub fn voice_transcribe(&self, wav: &[u8]) -> Result<String, VoiceError> {
        let (url, lang) = {
            let v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
            (v.server_url().to_string(), v.language().to_string())
        };
        if url.is_empty() {
            return Err(VoiceError::NonLoopbackBlocked(
                "voice server URL 未配置".to_string(),
            ));
        }
        match voice::transcribe(wav, &url, &lang) {
            Ok(text) => {
                let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
                v.set_last_result(text.clone());
                v.on_transcribe_done();
                Ok(text)
            }
            Err(err) => {
                log_sink::error(&format!("voice transcribe 失败: {err}"));
                let mut v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
                v.on_transcribe_error();
                Err(err)
            }
        }
    }

    pub fn voice_result(&self) -> String {
        let v = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        v.last_result().to_string()
    }

    pub fn detect_taishen(&self, taishen_bin: Option<&Path>, port: i32) -> i32 {
        voice::detect_taishen(taishen_bin, port)
    }
}

#[cfg(test)]
mod event_log_tests {
    use super::*;
    use crate::event_recorder::load_encrypted_session;
    use crate::secret::FixedKeyProvider;
    use protocol::ContextSignal;
    use std::fs;
    use std::sync::atomic::AtomicU64;

    static HOST_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = HOST_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "taishen_host_eventlog_{tag}_{}_{seq}",
            std::process::id()
        ))
    }

    /// C3：runtime 侧 `edit_state_hash` 薄封装必须与 `protocol::EditState::feed_hash` 单源逐字节一致；
    /// 且与 `core::step` 计算的 `StepOutput::state_hash` 逐字节一致（锁死两份输出一致）。
    #[test]
    fn edit_state_hash_matches_core_step_and_feed_hash_single_source() {
        use core_engine::EmptyMemoryView;
        use protocol::SpecialMode;

        // 1. feed_hash 单源手动计算 vs runtime 封装
        let mut st = EditState::default();
        for ch in ['n', 'i', 'h', 'a', 'o'] {
            let _ = st.buffer.push(ch);
        }
        st.cursor = 3;
        st.page_len = 5;
        st.mode.set(ModeBits::ASCII_PUNCT, true);
        st.special = SpecialMode::Calculator;
        st.punct.after_digit = true;
        st.page_cursor = 2;
        st.memory_epoch = 7;
        st.view_rev = 9;
        st.last_ts_ms = 123_456;

        let mut h = dict::Sha256::new();
        st.feed_hash(|b| h.update(b));
        let digest = h.finalize();
        let manual = u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]);
        assert_eq!(
            edit_state_hash(&st),
            manual,
            "runtime edit_state_hash 必须与 feed_hash 单源逐字节一致"
        );

        // 2. 两份输出逐字节一致：core::step 的 state_hash vs runtime 封装
        let out = step(
            &dict::EmptyLexicon,
            &EmptyMemoryView,
            &st,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        assert_eq!(
            out.state_hash,
            edit_state_hash(&out.next_state),
            "core::step 的 state_hash 必须与 runtime edit_state_hash 逐字节一致"
        );
    }

    #[test]
    fn host_event_log_records_selection_flushes_on_destroy_and_clears_all() {
        let dir = temp_dir("e2e");
        let _ = fs::remove_dir_all(&dir);
        let provider = FixedKeyProvider::deterministic_for_test();
        let key = provider.load_or_create(EVENT_LOG_KEY_NAME).unwrap();

        let host = RuntimeHost::new();
        host.attach_event_log(dir.clone(), &provider, true, 30)
            .expect("attach event log");

        let sid = host.create_session();
        for ch in "nihao".chars() {
            host.process_key(sid, ch);
        }
        // 进入 secure 模式输入密码，必须零录制
        host.step_event(
            sid,
            InputEvent::ContextUpdate(ContextSignal {
                secure: true,
                ..ContextSignal::default()
            }),
        );
        for ch in "secretpass".chars() {
            host.process_key(sid, ch);
        }
        host.step_event(
            sid,
            InputEvent::ContextUpdate(ContextSignal {
                secure: false,
                ..ContextSignal::default()
            }),
        );

        // 正常输入并点击第 1 个候选（0-based index 0）
        for ch in "ni".chars() {
            host.process_key(sid, ch);
        }
        let reply = host.select_candidate(sid, 0);
        assert!(reply.committed_text.is_some());

        // 销毁会话自动整块加密落盘
        host.destroy_session(sid);

        let files: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("read events dir")
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "expected 1 encrypted session chunk file");

        let raw = fs::read(&files[0]).unwrap();
        assert!(!raw.windows("secretpass".len()).any(|w| w == b"secretpass"));
        let records = load_encrypted_session(&files[0], &key).expect("decrypt session");
        assert!(
            records
                .iter()
                .any(|r| r.selected_index == Some(0) && r.select_elapsed_ms.is_some()),
            "selection record must carry selected_index=Some(0) and select_elapsed_ms"
        );
        assert!(
            records
                .iter()
                .all(|r| !matches!(r.event, InputEvent::ContextUpdate(c) if c.secure)),
            "secure context update must never appear in EventLog"
        );

        // 一键清除入口：清空 events/ 下全部文件
        let removed = host.clear_event_log().expect("clear_event_log");
        assert_eq!(removed, 1);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_event_log_disabled_writes_nothing() {
        let dir = temp_dir("disabled");
        let _ = fs::remove_dir_all(&dir);
        let provider = FixedKeyProvider::deterministic_for_test();

        let host = RuntimeHost::new();
        host.attach_event_log(dir.clone(), &provider, false, 30)
            .expect("attach disabled");
        let sid = host.create_session();
        for ch in "nihao".chars() {
            host.process_key(sid, ch);
        }
        host.confirm(sid);
        host.destroy_session(sid);
        assert!(host.flush_event_log().unwrap().is_empty());
        assert!(
            !dir.exists(),
            "events directory must not be created when event_log_enabled=false"
        );
    }

    struct FailingKeyProvider(SecretError);

    impl SecretKeyProvider for FailingKeyProvider {
        fn load_or_create(&self, _name: &str) -> Result<[u8; 32], SecretError> {
            Err(self.0.clone())
        }
    }

    #[test]
    fn unit_test_constructors_skip_default_event_log_activation() {
        assert!(!RuntimeHost::new().is_event_log_active());
        assert!(!RuntimeHost::empty().is_event_log_active());
        assert!(!RuntimeHost::new_without_event_log().is_event_log_active());
        assert!(!RuntimeHost::with_store(Arc::new(LexiconStore::new())).is_event_log_active());
    }

    #[test]
    fn activate_event_log_with_degrades_gracefully_and_logs_warn() {
        use crate::log_sink::{LogLevel, set_log_sink};
        use std::sync::OnceLock;

        static CAPTURED: OnceLock<Mutex<Vec<(LogLevel, String)>>> = OnceLock::new();
        fn capture_sink(level: LogLevel, msg: &str) {
            let store = CAPTURED.get_or_init(|| Mutex::new(Vec::new()));
            store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((level, msg.to_string()));
        }

        set_log_sink(capture_sink);
        let clear_logs = || {
            CAPTURED
                .get_or_init(|| Mutex::new(Vec::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        };
        let take_logs = || -> Vec<(LogLevel, String)> {
            CAPTURED
                .get_or_init(|| Mutex::new(Vec::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect()
        };

        let dir = temp_dir("degrade");
        let _ = fs::remove_dir_all(&dir);

        // 1. 缺省目录不可定位 -> 仅记 warn，不 panic，host 仍可用
        clear_logs();
        let host = RuntimeHost::new();
        let ok_provider = FixedKeyProvider::deterministic_for_test();
        host.activate_event_log_with(None, Ok(&ok_provider));
        assert!(!host.is_event_log_active());
        assert!(
            take_logs().iter().any(|(lvl, _)| *lvl == LogLevel::Warn),
            "missing dir must emit warn"
        );

        // 2. SecretError 三种变体（Unsupported / Io / Platform）无论在构造或 load_or_create 失败均优雅降级
        for err in [
            SecretError::Unsupported("non-windows unsupported"),
            SecretError::Io("simulated io error".to_string()),
            SecretError::Platform("simulated dpapi error".to_string()),
        ] {
            clear_logs();
            let h1 = RuntimeHost::new();
            h1.activate_event_log_with(Some(dir.clone()), Err(err.clone()));
            assert!(!h1.is_event_log_active());
            assert!(
                take_logs().iter().any(|(lvl, _)| *lvl == LogLevel::Warn),
                "provider init error must emit warn: {err}"
            );

            clear_logs();
            let h2 = RuntimeHost::new();
            let failing = FailingKeyProvider(err.clone());
            h2.activate_event_log_with(Some(dir.clone()), Ok(&failing));
            assert!(!h2.is_event_log_active());
            assert!(
                take_logs().iter().any(|(lvl, _)| *lvl == LogLevel::Warn),
                "provider load_or_create error must emit warn: {err}"
            );

            // 降级后 host 仍可正常 step 并上屏
            let sid = h2.create_session();
            for ch in "nihao".chars() {
                assert!(h2.process_key(sid, ch).consumed);
            }
            assert!(h2.confirm(sid).committed_text.is_some());
            h2.destroy_session(sid);
        }

        // 3. 正常 provider 激活成功 -> active == true，记 info，且 set_event_log_enabled(false) 可关闭
        clear_logs();
        let h_ok = RuntimeHost::new();
        h_ok.activate_event_log_with(Some(dir.clone()), Ok(&ok_provider));
        assert!(h_ok.is_event_log_active());
        assert!(
            take_logs().iter().any(|(lvl, _)| *lvl == LogLevel::Info),
            "successful activation must emit info"
        );
        h_ok.set_event_log_enabled(false);
        assert!(!h_ok.is_event_log_active());

        let _ = fs::remove_dir_all(&dir);
    }

    /// F6 回归①：组合中调用 `commit_word` 必须被拒绝——返回当前快照、不改状态、不写学习、
    /// 不记事件，且后续 `confirm` 只上屏一次（杜绝重复上屏）。
    #[test]
    fn f6_commit_word_rejected_during_composition_no_double_commit() {
        let host = RuntimeHost::new();
        let sid = host.create_session();
        for ch in "ni".chars() {
            host.process_key(sid, ch);
        }
        let before_state = host.session_edit_state(sid);
        let before_snap = host.session_snapshot(sid);
        let before_epoch = host.store().memory().current_epoch();
        let before_records = host.with_session_mut(sid, |s| s.event_recorder.records().len());

        let rejected_snap = host.commit_word(sid, "ni", "你");
        assert_eq!(
            rejected_snap, before_snap,
            "组合中 commit_word 必须直接返回当前快照"
        );
        assert_eq!(
            host.session_edit_state(sid),
            before_state,
            "组合中 commit_word 不得修改状态"
        );
        assert_eq!(
            host.store().memory().current_epoch(),
            before_epoch,
            "组合中 commit_word 不得写学习"
        );
        assert_eq!(
            host.with_session_mut(sid, |s| s.event_recorder.records().len()),
            before_records,
            "被拒绝的 commit_word 不得产生事件记录"
        );

        // 只上屏一次
        let confirm = host.confirm(sid);
        assert!(confirm.committed_text.is_some(), "confirm 必须正常上屏");
        assert!(
            host.session_edit_state(sid).buffer.is_empty(),
            "上屏后输入缓冲清空"
        );
        let second = host.confirm(sid);
        assert!(second.committed_text.is_none(), "已上屏后不得重复上屏");
    }

    /// F6 回归②：EventLog 回放（含 notify_punctuation / commit_word /
    /// select_global_candidate / inject_voice_result）后逐帧 state_hash 与实时一致。
    #[test]
    fn f6_event_log_replay_state_hash_matches_live_frame_by_frame() {
        let dir = temp_dir("f6replay");
        let _ = fs::remove_dir_all(&dir);
        let provider = FixedKeyProvider::deterministic_for_test();
        let host = RuntimeHost::new();
        host.attach_event_log(dir.clone(), &provider, true, 30)
            .expect("attach event log");
        let sid = host.create_session();
        let mut checkpoints: Vec<(usize, u64)> = Vec::new();
        let mut mark = || {
            let (n, h) = host.with_session_mut(sid, |s| {
                (s.event_recorder.records().len(), edit_state_hash(&s.state))
            });
            checkpoints.push((n, h));
        };

        // 1. notify_punctuation（引号奇偶 + 句末清滚动）
        host.notify_punctuation(sid, '“');
        mark();
        host.notify_punctuation(sid, '”');
        mark();

        // 2. commit_word（组合外，含学习拼音参数）
        host.commit_word(sid, "nihao", "你好");
        mark();

        // 3. select_global_candidate（跨页全局槽位）
        for ch in "nihao".chars() {
            host.process_key(sid, ch);
        }
        let picked = host.select_global_candidate(sid, 0);
        assert!(picked.committed_text.is_some(), "全局选词必须上屏");
        mark();

        // 4. inject_voice_result → 候选来自 view.items（Source::Voice）→ 确认提交
        let (ok, v_snap) = host.inject_voice_result(sid, "语音测试结果");
        assert!(ok);
        assert_eq!(v_snap.page_candidates.len(), 1);
        assert_eq!(v_snap.page_candidates[0].text, "语音测试结果");
        assert_eq!(v_snap.page_candidates[0].source_name, "Voice");
        mark();
        let v_pick = host.select_global_candidate(sid, 0);
        assert_eq!(v_pick.committed_text.as_deref(), Some("语音测试结果"));
        mark();

        let files = host.flush_event_log().expect("flush event log");
        assert_eq!(files.len(), 1, "应落盘 1 个加密会话块");
        let key = provider.load_or_create(EVENT_LOG_KEY_NAME).unwrap();
        let records = load_encrypted_session(&files[0], &key).expect("load encrypted records");
        assert!(!records.is_empty());
        assert_eq!(
            records.len(),
            checkpoints.last().expect("checkpoints").0,
            "checkpoint 计数应与录制记录数一致"
        );

        // 回放：全新 host 逐条重放 EventLog 事件，按 checkpoint 比对实时 state_hash
        let replay = RuntimeHost::new();
        let rsid = replay.create_session();
        for (i, rec) in records.iter().enumerate() {
            let _ = replay.step_event(rsid, rec.event.clone());
            let n = i + 1;
            if let Some(&(_, expected)) = checkpoints.iter().find(|(c, _)| *c == n) {
                assert_eq!(
                    edit_state_hash(&replay.session_edit_state(rsid)),
                    expected,
                    "EventLog 回放第 {n} 帧 state_hash 必须与实时一致"
                );
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    /// F6 回归③：`inject_voice_result` 候选统一来自 `view.items`（Source::Voice）且不误触发
    /// 特殊模式；组合期内任何非显式记忆写入绝不改变 `session.state.memory_epoch`（N9 钉住）。
    #[test]
    fn f6_voice_candidate_view_items_and_non_explicit_write_keeps_epoch_pinned() {
        let host = RuntimeHost::new();
        let sid = host.create_session();

        // 语音文本以 c1 开头：若误用 special 标记会触发计算器规则 9；core 必须保持 None
        let (ok, snap) = host.inject_voice_result(sid, "c1语音候选");
        assert!(ok);
        assert_eq!(snap.page_candidates.len(), 1);
        assert_eq!(snap.page_candidates[0].text, "c1语音候选");
        assert_eq!(snap.page_candidates[0].source_name, "Voice");
        let all = host.session_all_candidates(sid);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].text, "c1语音候选");
        assert_eq!(all[0].source_name, "Voice");
        let state = host.session_edit_state(sid);
        assert_eq!(
            state.special,
            protocol::SpecialMode::None,
            "语音候选不得误触发特殊模式（classify 规则 9）"
        );
        assert_eq!(snap.pinyin, "", "语音候选不暴露为拼音组合串");
        assert_eq!(snap.preedit, "");

        // 组合期钉住 memory_epoch
        let pinned = state.memory_epoch;
        let mem = host.store().memory();
        assert_eq!(pinned, mem.current_epoch());

        // 非显式记忆写入（模拟自动学习/自动策略）推进记忆层 epoch
        mem.apply_ops(&[crate::wal::MemoryOp::LearnWord {
            pinyin: "nihao".to_string(),
            word: "你好".to_string(),
            weight: 1,
            ts_secs: 123,
        }]);
        assert!(mem.current_epoch() > pinned, "非显式写入应推进记忆层 epoch");

        // 组合期内继续步进（非显式写入后）不得漂移 state.memory_epoch
        let reply = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        assert_eq!(
            host.session_edit_state(sid).memory_epoch,
            pinned,
            "非显式写入绝不改变组合期钉住的 memory_epoch"
        );
        assert_eq!(reply.snapshot.memory_epoch, pinned);

        // 普通拼音组合同样受 N9 钉住保护
        let host2 = RuntimeHost::new();
        let sid2 = host2.create_session();
        for ch in "ni".chars() {
            host2.process_key(sid2, ch);
        }
        let pinned2 = host2.session_edit_state(sid2).memory_epoch;
        host2
            .store()
            .memory()
            .apply_ops(&[crate::wal::MemoryOp::LearnWord {
                pinyin: "hao".to_string(),
                word: "好".to_string(),
                weight: 1,
                ts_secs: 456,
            }]);
        let r2 = host2.step_event(
            sid2,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        assert_eq!(r2.snapshot.memory_epoch, pinned2);
        assert_eq!(host2.session_edit_state(sid2).memory_epoch, pinned2);

        // 对照：N10 用户显式操作（pin_word）必须立即重钉 epoch 刷新候选窗
        let before_pin_epoch = host2.session_edit_state(sid2).memory_epoch;
        let (_, pin_snap) = host2.pin_word_scoped(sid2, "", "你好");
        assert_ne!(
            pin_snap.memory_epoch, before_pin_epoch,
            "N10 显式操作必须即时重钉最新 epoch"
        );
        assert_eq!(
            pin_snap.memory_epoch,
            host2.store().memory().current_epoch()
        );
    }
}

#[cfg(test)]
mod speculative_wiring_tests {
    use super::*;
    use crate::decode_edit_state;
    use crate::wire::{RuntimeRequest, RuntimeResponse, handle_request};
    use protocol::{ContextSignal, SpecFrame};

    /// 开启投机的内存宿主（内置兜底词库 + 纯内存 UserMemory，零磁盘 `system_dict.db`）。
    fn spec_host(page_size: u8, max_frames: usize) -> RuntimeHost {
        RuntimeHost::with_store_and_config(
            Arc::new(LexiconStore::new()),
            RuntimeConfig {
                page_size,
                spec_max_frames: max_frames,
                ..RuntimeConfig::default()
            },
        )
    }

    /// 逐字符敲入拼音前缀，返回最后一个 `StepReply`。
    fn type_prefix(host: &RuntimeHost, sid: u64, s: &str) -> StepReply {
        let mut last = StepReply::default();
        for ch in s.chars() {
            last = host.step_event(
                sid,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
        }
        last
    }

    fn decode_frames(bytes: &[u8]) -> Vec<SpecFrame> {
        postcard::from_bytes(bytes).expect("decode speculative frames")
    }

    // ── R3 帧一致性：controller 帧与真实 host 路径 step_event 逐位对拍 ──

    /// 对同一 `EditState`，每个 `SpecFrame` 的 `next_state` / `next_hash` / `host_tx`
    /// 必须与 `step_event(session, Key { intent })` 的结果逐位一致。
    /// 覆盖三种状态：有候选 / 无候选 / 翻页。
    #[test]
    fn spec_frames_match_real_step_event_bit_for_bit() {
        // 有候选：默认 page_size=7，"ni" → 你好/年（不满页 → 无 PageNext 帧）。
        check_frames_for_prefix(7, "ni", FrameExpect::WithCandidates);
        // 无候选："zz" 无匹配词条 → 仅 Backspace 帧。
        check_frames_for_prefix(7, "zz", FrameExpect::OnlyBackspace);
        // 翻页：page_size=2，两个候选满页 → 必须出现 PageNext 帧。
        check_frames_for_prefix(2, "ni", FrameExpect::WithPageNext);
    }

    enum FrameExpect {
        WithCandidates,
        OnlyBackspace,
        WithPageNext,
    }

    fn check_frames_for_prefix(page_size: u8, prefix: &str, expect: FrameExpect) {
        let mut cfg = RuntimeConfig {
            page_size,
            spec_max_frames: 8,
            ..RuntimeConfig::default()
        };
        if matches!(expect, FrameExpect::OnlyBackspace) {
            // 无候选场景：关闭纠错/联想/混输，确保前缀在全通道零匹配
            // （内置词库无 zz 条目，但默认纠错通道会把 zz 救活成候选）。
            cfg.correction_enabled = false;
            cfg.completion_enabled = false;
            cfg.mix_mode_enabled = false;
        }
        let host_a = RuntimeHost::with_store_and_config(Arc::new(LexiconStore::new()), cfg.clone());
        let sid_a = host_a.create_session();
        let reply = type_prefix(&host_a, sid_a, prefix);
        let frames = decode_frames(&reply.speculative);
        assert!(
            !frames.is_empty(),
            "prefix {prefix} 应产生投机帧（内置词库需生成候选）"
        );
        match expect {
            FrameExpect::OnlyBackspace => {
                assert_eq!(frames.len(), 1, "无候选时仅 Backspace 一帧");
                assert_eq!(frames[0].intent, KeyIntent::Backspace);
            }
            FrameExpect::WithCandidates => {
                assert_eq!(frames[0].intent, KeyIntent::Confirm);
                assert!(!frames.iter().any(|f| f.intent == KeyIntent::PageNext));
            }
            FrameExpect::WithPageNext => {
                assert!(
                    frames.iter().any(|f| f.intent == KeyIntent::PageNext),
                    "满页必须预测 PageNext"
                );
            }
        }
        for frame in &frames {
            // 裁判：关闭投机的新鲜 host 用同一配置重放同一前缀，再直接 step_event 该 intent。
            let host_b = RuntimeHost::with_store_and_config(
                Arc::new(LexiconStore::new()),
                RuntimeConfig {
                    spec_max_frames: 0,
                    ..cfg.clone()
                },
            );
            let sid_b = host_b.create_session();
            type_prefix(&host_b, sid_b, prefix);
            let ref_reply = host_b.step_event(
                sid_b,
                InputEvent::Key {
                    intent: frame.intent,
                },
            );
            assert_eq!(
                frame.host_tx.as_ref().and_then(|tx| tx.commit_text.clone()),
                ref_reply.committed_text,
                "帧 {:?} host_tx.commit_text 必须一致",
                frame.intent
            );
            // 帧 next_state 与 step_event 终态的唯一合法差异：提交类意图后 host 后处理
            // （学习写回推进 epoch → advance_on_boundary）会推进 `memory_epoch`。
            // 该字段是 N9 记账位而非按键语义结果，归一化后其余字段必须逐位一致。
            let mut ref_state =
                decode_edit_state(&ref_reply.snapshot.edit_state_bytes).expect("decode state");
            ref_state.memory_epoch = frame.next_state.memory_epoch;
            assert_eq!(
                frame.next_state, ref_state,
                "帧 {:?} next_state 必须逐位一致（memory_epoch 记账位除外）",
                frame.intent
            );
            assert_eq!(
                frame.next_hash,
                edit_state_hash(&ref_state),
                "帧 {:?} next_hash 必须与归一化终态哈希一致",
                frame.intent
            );
            // 帧自洽：next_hash 必须等于自身 next_state 的哈希（core 域一致）。
            assert_eq!(frame.next_hash, edit_state_hash(&frame.next_state));
        }
    }

    // ── R4 路径 A 零重算：命中后与直接 step_event 一致且 recompute_count == 0 ──

    #[test]
    fn report_consumed_path_a_matches_step_event_with_zero_recompute() {
        for intent in [KeyIntent::Confirm, KeyIntent::Backspace] {
            let host_a = spec_host(7, 8);
            let sid_a = host_a.create_session();
            let reply = type_prefix(&host_a, sid_a, "ni");
            let base_hash = reply.state_hash;

            let hit = host_a.report_consumed(sid_a, base_hash, intent);
            assert!(hit.consumed, "intent {intent:?} 命中后必须 consumed");

            // 裁判：关闭投机的新鲜 host 同前缀后直接 step_event 该 intent。
            let host_b = spec_host(7, 0);
            let sid_b = host_b.create_session();
            type_prefix(&host_b, sid_b, "ni");
            let ref_reply = host_b.step_event(sid_b, InputEvent::Key { intent });

            assert_eq!(
                hit.committed_text, ref_reply.committed_text,
                "intent {intent:?} committed_text 必须一致"
            );
            assert_eq!(
                hit.snapshot, ref_reply.snapshot,
                "intent {intent:?} snapshot 必须逐位一致"
            );

            let rc = host_a.with_session_mut(sid_a, |s| s.spec.recompute_count());
            assert_eq!(rc, 0, "intent {intent:?} 路径 A 必须零重算");
        }
    }

    // ── R5 关闭态：max_frames=0 恒空，且权威态与开启态逐位一致（帧生成零泄漏）──

    #[test]
    fn disabled_state_publishes_no_frames_and_preserves_behavior() {
        let host = RuntimeHost::new(); // 默认配置 spec_max_frames=0
        let sid = host.create_session();
        let reply = type_prefix(&host, sid, "ni");
        assert!(reply.speculative.is_empty(), "关闭态 speculative 必须恒空");
        assert_eq!(reply.spec_epoch, 0);
        // 既有行为不变：Confirm 正常上屏。
        let confirm = host.confirm(sid);
        assert!(confirm.committed_text.is_some());
        assert!(confirm.speculative.is_empty());

        // 状态等价：开启投机的 host 敲同一前缀，权威态哈希与快照必须逐位一致
        // （证明帧生成是纯计算，对权威态零泄漏）。
        let host_on = spec_host(7, 8);
        let sid_on = host_on.create_session();
        let reply_on = type_prefix(&host_on, sid_on, "ni");
        assert!(!reply_on.speculative.is_empty());
        assert_eq!(
            reply.state_hash, reply_on.state_hash,
            "关闭/开启 host 权威态哈希必须一致"
        );
        assert_eq!(reply.snapshot, reply_on.snapshot);
    }

    // ── R6 安全态：SECURE 恒空、旧帧清零、迟到 Consumed 必未命中 ──

    #[test]
    fn secure_state_clears_frames_and_never_speculates() {
        let host = spec_host(7, 8);
        let sid = host.create_session();
        let reply = type_prefix(&host, sid, "ni");
        assert!(!reply.speculative.is_empty());
        let base_hash = reply.state_hash;

        let secure_reply = host.step_event(
            sid,
            InputEvent::ContextUpdate(ContextSignal {
                secure: true,
                ..ContextSignal::default()
            }),
        );
        assert!(
            secure_reply.speculative.is_empty(),
            "SECURE 切入必须清空发布帧"
        );
        let frames_left = host.with_session_mut(sid, |s| s.spec.spec_frames().len());
        assert_eq!(frames_left, 0, "SECURE 态旧帧必须清零");

        // 安全态下继续输入仍恒空。
        let more = type_prefix(&host, sid, "abc");
        assert!(more.speculative.is_empty(), "SECURE 态严禁预计算任何帧");

        // 迟到的 Consumed 必未命中且不破坏状态。
        let before = host.session_edit_state(sid);
        let miss = host.report_consumed(sid, base_hash, KeyIntent::Confirm);
        assert!(!miss.consumed);
        assert_eq!(host.session_edit_state(sid), before);
    }

    // ── R7 未命中不破坏：伪造 base_hash / 未预测 intent → consumed=false，态不变 ──

    #[test]
    fn report_consumed_miss_preserves_authoritative_state() {
        let host = spec_host(7, 8);
        let sid = host.create_session();
        let reply = type_prefix(&host, sid, "ni");
        let base_hash = reply.state_hash;
        let before_state = host.session_edit_state(sid);
        let before_epoch = host.with_session_mut(sid, |s| s.spec.epoch());

        // 伪造 base_hash → 未命中。
        let miss = host.report_consumed(sid, 0xDEAD_BEEF_CAFE_F00D, KeyIntent::Confirm);
        assert!(!miss.consumed);
        assert!(miss.committed_text.is_none());
        assert!(miss.speculative.is_empty());
        assert_eq!(miss.state_hash, base_hash);
        assert_eq!(host.session_edit_state(sid), before_state);
        assert_eq!(host.with_session_mut(sid, |s| s.spec.epoch()), before_epoch);

        // 真实 base_hash 但未被预测的 intent → 未命中。
        let miss2 = host.report_consumed(sid, base_hash, KeyIntent::VimEscape);
        assert!(!miss2.consumed);
        assert_eq!(host.session_edit_state(sid), before_state);

        // wire 层：ReportConsumed 请求 → RuntimeResponse::Step。
        let resp = handle_request(
            &host,
            RuntimeRequest::ReportConsumed {
                session_id: sid,
                base_hash: 0xDEAD_BEEF_CAFE_F00D,
                intent: KeyIntent::Confirm,
            },
        );
        match resp {
            RuntimeResponse::Step(r) => assert!(!r.consumed),
            other => panic!("expected Step response, got {other:?}"),
        }
    }

    #[test]
    fn page_intent_at_boundary_is_not_consumed() {
        let host = RuntimeHost::new_without_event_log();
        let sid = host.create_session();
        let _ = type_prefix(&host, sid, "shi");
        let before = host.session_edit_state(sid);
        assert!(before.page_len > 0, "输入 shi 后应有候选");
        // 首面 PagePrev 无可翻 → consumed=false（key 回退给宿主），page_cursor 不变
        let r = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::PagePrev,
            },
        );
        assert!(!r.consumed, "首面 PagePrev 应回退不消费");
        assert_eq!(host.session_edit_state(sid).page_cursor, 0);
        // 有下一页时 PageNext 照常消费
        let r2 = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        if r2.snapshot.total_pages > 1 {
            assert!(r2.consumed, "可翻页时 PageNext 必须消费");
            assert_eq!(host.session_edit_state(sid).page_cursor, 1);
        }
        // 末页继续 PageNext → consumed=false
        let _ = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        let r_end = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::PageNext,
            },
        );
        if r_end.snapshot.total_pages <= 2 {
            assert!(!r_end.consumed, "末页 PageNext 应回退不消费");
        }
    }
}
