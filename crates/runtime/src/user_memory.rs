//! 多版本用户记忆（`UserMemory` / `UserMemoryView` / `PinnedMemoryView`，S1-4）。
//!
//! 对应 `ARCHITECTURE-OMNIPLATFORM.md` §3.8、§3.10、§9（N6 / N9 / N10 / N11）：
//! - **多版本叠加层**：每次变更同步写入轻量 `OverlayState`（微秒级），产生新 `memory_epoch`；
//!   历史 pinned epoch 持有不可变 `(Arc<MemoryBase>, Arc<OverlayState>)`，彻底隔离并发写入、
//!   后台 WAL 落盘与压实（N9）；
//! - **128 位增量哈希链**：`H(n+1) = H(H(n) || op)`，O(1) 增量计算，不扫描全量记忆，
//!   填入 `Provenance.memory`（N6）；
//! - **组合边界推进**：组合期间钉住 `EditState.memory_epoch`，仅在上屏、取消、失焦边界推进；
//! - **无墙钟依赖**：本模块所有查询与变更均接受显式时间戳（`now_secs` / `ts_secs`），
//!   不读取 `SystemTime::now()`，满足 N9；
//! - **用户显式优先（N10）**：用户显式 Pin / Demote / Delete 在类型与查询两层均不可被自动策略覆写；
//! - **安全模式硬边界（N11）**：`secure = true` 时 `apply_*_guarded` 丢弃全部 `MemoryDelta`，
//!   不推进 epoch、不改哈希链、不写 WAL。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crate::genesis_memory_hash;
use core_engine::{MemoryFullEntry, MemoryView, MemoryWordEntry};
use dict::Sha256;
use protocol::{EditState, Hash128, MemoryDelta};

use crate::log_sink;
use crate::wal::{
    AsyncWalWriter, AutoPolicyKind, MemoryOp, WalEntry, advance_memory_hash, replay_wal,
    wal_path_for_db,
};
use crate::write_back::{self, MemoryCheckpointMeta};

/// 用户词前缀索引单条记录：`(word, frequency, last_used_secs, key_or_pinyin_len)`。
pub type UserWordEntry = (String, u32, i64, usize);

/// 默认保留的未钉住历史 epoch 数量（便于投机/回溯查询，同时严控内存上限）。
const DEFAULT_MAX_RETAINED_EPOCHS: usize = 64;
/// 叠加层累计达到该变更数后，在下一次写入时自动物化新 `Arc<MemoryBase>`（不破坏旧 epoch）。
const OVERLAY_COMPACT_THRESHOLD: usize = 64;
/// 领域热度上限（热词探测 v2 + P1-A4）。
const DOMAIN_HEAT_CAP: i64 = 64;
/// 领域跨领域衰减间隔（每 8 次命中对其他超出基准热度的领域各衰减 1）。
const DOMAIN_DECAY_INTERVAL: u64 = 8;

/// 热词/温词默认近窗（秒）：7 天。
pub const HOT_WINDOW_SECS: i64 = 7 * 24 * 3600;
/// 用户词衰减半衰期（14 天）。
const USER_DECAY_HALF_LIFE_SECS: f64 = 14.0 * 86400.0;
/// 短期热身半衰期（6 小时）。
const USER_WARMUP_HALF_LIFE_SECS: f64 = 6.0 * 3600.0;
/// 极短期连选冲刺半衰期（30 分钟）。
const USER_RECENT_HALF_LIFE_SECS: f64 = 30.0 * 60.0;

/// 声母提取器对（紧凑声母 `zh/ch/sh -> z/c/s` + 完整声母保留 `zh/ch/sh`）。
#[derive(Clone, Copy)]
pub struct InitialExtractors {
    pub compact: fn(&str) -> String,
    pub full: fn(&str) -> String,
}

fn default_compact_initials(py: &str) -> String {
    let mut out = String::new();
    for seg in py.split('\'').filter(|s| !s.is_empty()) {
        if let Some(ch) = seg.chars().next()
            && ch.is_ascii_alphabetic()
        {
            out.push(ch.to_ascii_lowercase());
        }
    }
    if out.is_empty()
        && let Some(ch) = py.chars().next()
        && ch.is_ascii_alphabetic()
    {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn default_full_initials(py: &str) -> String {
    let mut out = String::new();
    for seg in py.split('\'').filter(|s| !s.is_empty()) {
        let low = seg.to_ascii_lowercase();
        let b = low.as_bytes();
        if b.len() >= 2 && matches!(&b[..2], b"zh" | b"ch" | b"sh") {
            out.push_str(&low[..2]);
        } else if let Some(ch) = low.chars().next()
            && ch.is_ascii_alphabetic()
        {
            out.push(ch);
        }
    }
    out
}

impl Default for InitialExtractors {
    fn default() -> Self {
        Self {
            compact: default_compact_initials,
            full: default_full_initials,
        }
    }
}

/// 计算用户词的连续指数衰减有效频次与排序分（×100 定点整数；显式注入 `now_secs`，不读墙钟）。
pub fn effective_user_decay(raw_freq: u32, last_used: i64, now_secs: i64) -> (f64, u32) {
    if raw_freq == 0 {
        return (0.0, 0);
    }
    if last_used <= 0 {
        let score = (10.0 * (1.0 + raw_freq as f64).ln() * 100.0)
            .round()
            .clamp(0.0, u32::MAX as f64) as u32;
        return (raw_freq as f64, score);
    }
    let age = (now_secs - last_used).max(0) as f64;
    let decayed = (raw_freq as f64) * 0.5_f64.powf(age / USER_DECAY_HALF_LIFE_SECS);
    let hist = 10.0 * (1.0 + decayed).ln();
    let recent = 15.0
        * (1.0 + raw_freq.min(10) as f64).ln()
        * 0.5_f64.powf(age / USER_RECENT_HALF_LIFE_SECS);
    let warmup =
        6.0 * (1.0 + raw_freq.min(5) as f64).ln() * 0.5_f64.powf(age / USER_WARMUP_HALF_LIFE_SECS);
    let score = ((hist + recent + warmup) * 100.0)
        .round()
        .clamp(0.0, u32::MAX as f64) as u32;
    (decayed, score)
}

/// 最近使用判定（7 天窗口内；显式注入 `now_secs`）。
#[inline]
pub fn is_recent(last_used: i64, now_secs: i64) -> bool {
    now_secs - last_used <= HOT_WINDOW_SECS
}

/// 用户词活跃态判定（显式注入 `now_secs`）：7 天内使用过或连续衰减有效频次 ≥ 1.0。
#[inline]
pub fn is_user_active(frequency: u32, last_used: i64, now_secs: i64) -> bool {
    if frequency == 0 {
        return false;
    }
    if last_used <= 0 || is_recent(last_used, now_secs) {
        return true;
    }
    effective_user_decay(frequency, last_used, now_secs).0 >= 1.0
}

/// 用户词前缀排序：精确拼音优先 + 词频降序 + 最近使用降序 + 词文本字典序全序决胜。
pub fn sort_by_exact_then_freq_user(entries: &mut [UserWordEntry], key_len: usize) {
    entries.sort_by(|a, b| {
        let a_exact = (a.3 == key_len) as u8;
        let b_exact = (b.3 == key_len) as u8;
        b_exact
            .cmp(&a_exact)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
}

/// 不可变基线快照（按 `BTreeMap`/`BTreeSet` 确定性存储，可供多个 epoch 共享）。
#[derive(Clone, Debug, Default)]
struct MemoryBase {
    user_index: BTreeMap<String, Vec<UserWordEntry>>,
    user_short_index: BTreeMap<String, Vec<UserWordEntry>>,
    user_short_full_index: BTreeMap<String, Vec<UserWordEntry>>,
    user_full_index: BTreeMap<String, Vec<(String, u32)>>,
    user_word_readings: BTreeMap<String, Vec<(String, u32, i64)>>,
    user_words: BTreeSet<String>,
    /// 用户显式/内置词级置顶
    pin_words: BTreeSet<String>,
    /// 用户显式词级降权
    demoted_words: BTreeSet<String>,
    /// 用户显式编码级置顶 `(norm_pinyin, word)`
    scoped_pins: BTreeSet<(String, String)>,
    /// 用户显式编码级降权 `(norm_pinyin, word)`
    scoped_demotes: BTreeSet<(String, String)>,
    /// 自动策略建议（N10：仅在无用户显式标记时生效）
    auto_policy: BTreeMap<String, AutoPolicyKind>,
    /// 快捷短语：`code -> (text, is_user_explicit)`
    phrase_map: BTreeMap<String, (String, bool)>,
    /// 学习型上下文搭配：`prev -> [(next, weight)]`
    context_map: BTreeMap<String, Vec<(String, u32)>>,
    /// 离线上下文先验（进程级只读共享，压实零拷贝）
    context_prior: Arc<BTreeMap<String, Vec<(String, u32)>>>,
    /// 领域默认基准热度（随领域词库切换更新）
    domain_base_heat: Arc<[i64]>,
    /// 领域当前运行期热度
    domain_heat: Vec<i64>,
    /// 领域命中累计次数
    domain_hit_counter: u64,
}

impl MemoryBase {
    fn is_completely_empty(&self) -> bool {
        self.user_words.is_empty()
            && self.pin_words.is_empty()
            && self.demoted_words.is_empty()
            && self.scoped_pins.is_empty()
            && self.scoped_demotes.is_empty()
            && self.auto_policy.is_empty()
            && self.phrase_map.is_empty()
            && self.context_map.is_empty()
            && self.context_prior.is_empty()
            && self.domain_heat.is_empty()
            && self.domain_hit_counter == 0
    }

    fn add_user_entry_inner(
        &mut self,
        pinyin_str: String,
        word: String,
        frequency: u32,
        last_used: i64,
        extractors: InitialExtractors,
        sort_now: bool,
    ) {
        add_user_entry_maps(
            &mut self.user_index,
            &mut self.user_short_index,
            &mut self.user_short_full_index,
            &mut self.user_full_index,
            &mut self.user_word_readings,
            &mut self.user_words,
            pinyin_str,
            word,
            frequency,
            last_used,
            extractors,
            sort_now,
        );
    }

    fn sort_all_user_prefixes(&mut self) {
        for (prefix, entries) in self.user_index.iter_mut() {
            sort_by_exact_then_freq_user(entries, prefix.len());
        }
    }

    /// 计算非空基线的确定性 128 位内容哈希（空基线返回 [`genesis_memory_hash`]）。
    fn deterministic_hash128(&self) -> Hash128 {
        if self.is_completely_empty() {
            return genesis_memory_hash();
        }
        let mut h = Sha256::new();
        h.update(b"taishen.memory.base.v1");

        h.update(&(self.user_word_readings.len() as u64).to_le_bytes());
        for (word, readings) in &self.user_word_readings {
            h.update_len_prefixed(word.as_bytes());
            let mut sorted_r = readings.clone();
            sorted_r.sort_by(|a, b| a.0.cmp(&b.0));
            h.update(&(sorted_r.len() as u64).to_le_bytes());
            for (py, freq, ts) in sorted_r {
                h.update_len_prefixed(py.as_bytes());
                h.update(&freq.to_le_bytes());
                h.update(&ts.to_le_bytes());
            }
        }

        for set in [&self.pin_words, &self.demoted_words] {
            h.update(&(set.len() as u64).to_le_bytes());
            for w in set {
                h.update_len_prefixed(w.as_bytes());
            }
        }
        for set in [&self.scoped_pins, &self.scoped_demotes] {
            h.update(&(set.len() as u64).to_le_bytes());
            for (py, w) in set {
                h.update_len_prefixed(py.as_bytes());
                h.update_len_prefixed(w.as_bytes());
            }
        }

        h.update(&(self.auto_policy.len() as u64).to_le_bytes());
        for (w, kind) in &self.auto_policy {
            h.update_len_prefixed(w.as_bytes());
            let tag: u8 = match kind {
                AutoPolicyKind::Boost => 1,
                AutoPolicyKind::Demote => 2,
            };
            h.update(&[tag]);
        }

        h.update(&(self.phrase_map.len() as u64).to_le_bytes());
        for (code, (text, is_user)) in &self.phrase_map {
            h.update_len_prefixed(code.as_bytes());
            h.update_len_prefixed(text.as_bytes());
            h.update(&[u8::from(*is_user)]);
        }

        h.update(&(self.context_map.len() as u64).to_le_bytes());
        for (prev, list) in &self.context_map {
            h.update_len_prefixed(prev.as_bytes());
            h.update(&(list.len() as u64).to_le_bytes());
            for (next, w) in list {
                h.update_len_prefixed(next.as_bytes());
                h.update(&w.to_le_bytes());
            }
        }

        h.update(&(self.domain_heat.len() as u64).to_le_bytes());
        for &heat in &self.domain_heat {
            h.update(&heat.to_le_bytes());
        }
        h.update(&self.domain_hit_counter.to_le_bytes());

        h.finalize_trunc128()
    }
}

#[allow(clippy::too_many_arguments)]
fn add_user_entry_maps(
    user_index: &mut BTreeMap<String, Vec<UserWordEntry>>,
    user_short_index: &mut BTreeMap<String, Vec<UserWordEntry>>,
    user_short_full_index: &mut BTreeMap<String, Vec<UserWordEntry>>,
    user_full_index: &mut BTreeMap<String, Vec<(String, u32)>>,
    user_word_readings: &mut BTreeMap<String, Vec<(String, u32, i64)>>,
    user_words: &mut BTreeSet<String>,
    pinyin_str: String,
    word: String,
    frequency: u32,
    last_used: i64,
    extractors: InitialExtractors,
    sort_now: bool,
) {
    if pinyin_str.is_empty() || word.is_empty() {
        return;
    }
    user_words.insert(word.clone());

    let mut byte_boundaries: Vec<usize> = pinyin_str
        .char_indices()
        .skip(1)
        .map(|(idx, _)| idx)
        .collect();
    byte_boundaries.push(pinyin_str.len());

    for end in byte_boundaries {
        let prefix = &pinyin_str[..end];
        let entries = user_index.entry(prefix.to_string()).or_default();
        if let Some(existing) = entries.iter_mut().find(|(w, _, _, _)| *w == word) {
            existing.1 = existing.1.saturating_add(frequency);
            existing.2 = existing.2.max(last_used);
            existing.3 = existing.3.min(pinyin_str.len());
        } else {
            entries.push((word.clone(), frequency, last_used, pinyin_str.len()));
        }
        if sort_now {
            sort_by_exact_then_freq_user(entries, prefix.len());
        }
    }

    let short = (extractors.compact)(&pinyin_str);
    if !short.is_empty() {
        let mut s_bounds: Vec<usize> = short.char_indices().skip(1).map(|(i, _)| i).collect();
        s_bounds.push(short.len());
        for end in s_bounds {
            let sprefix = &short[..end];
            let sentries = user_short_index.entry(sprefix.to_string()).or_default();
            if let Some(existing) = sentries.iter_mut().find(|(w, _, _, _)| *w == word) {
                existing.1 = existing.1.saturating_add(frequency);
                existing.2 = existing.2.max(last_used);
            } else {
                sentries.push((word.clone(), frequency, last_used, pinyin_str.len()));
            }
        }
    }

    let short_full = (extractors.full)(&pinyin_str);
    if !short_full.is_empty() && short_full != short {
        let mut sf_bounds: Vec<usize> = short_full.char_indices().skip(1).map(|(i, _)| i).collect();
        sf_bounds.push(short_full.len());
        for end in sf_bounds {
            let sprefix = &short_full[..end];
            let sentries = user_short_full_index
                .entry(sprefix.to_string())
                .or_default();
            if let Some(existing) = sentries.iter_mut().find(|(w, _, _, _)| *w == word) {
                existing.1 = existing.1.saturating_add(frequency);
                existing.2 = existing.2.max(last_used);
            } else {
                sentries.push((word.clone(), frequency, last_used, short_full.len()));
            }
        }
    }

    let uentries = user_full_index.entry(pinyin_str.clone()).or_default();
    if let Some(existing) = uentries.iter_mut().find(|(w, _)| *w == word) {
        existing.1 = existing.1.saturating_add(frequency);
    } else {
        uentries.push((word.clone(), frequency));
    }

    let readings = user_word_readings.entry(word).or_default();
    if let Some(existing) = readings.iter_mut().find(|(py, _, _)| *py == pinyin_str) {
        existing.1 = existing.1.saturating_add(frequency);
        existing.2 = existing.2.max(last_used);
    } else {
        readings.push((pinyin_str, frequency, last_used));
    }
}

/// 叠加层显式覆盖标记（N10 用户显式操作）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExplicitMark {
    Pinned,
    Demoted,
    Cleared,
}

/// 轻量增量叠加层（仅保存自 `base` 以来被修改的键，克隆成本微秒级）。
#[derive(Clone, Debug, Default)]
struct OverlayState {
    ops_since_base: usize,
    cleared_all_user_words: bool,
    /// 当前仍处于删除态的词（墓碑）
    deleted_words: BTreeSet<String>,
    /// 基线中的词条需要被忽略的词（含已删除词，以及删除后又重学的词）
    reset_words: BTreeSet<String>,
    user_index: BTreeMap<String, Vec<UserWordEntry>>,
    user_short_index: BTreeMap<String, Vec<UserWordEntry>>,
    user_short_full_index: BTreeMap<String, Vec<UserWordEntry>>,
    user_full_index: BTreeMap<String, Vec<(String, u32)>>,
    user_word_readings: BTreeMap<String, Vec<(String, u32, i64)>>,
    user_words: BTreeSet<String>,
    global_marks: BTreeMap<String, ExplicitMark>,
    scoped_marks: BTreeMap<(String, String), ExplicitMark>,
    auto_policy: BTreeMap<String, AutoPolicyKind>,
    phrase_overrides: BTreeMap<String, Option<(String, bool)>>,
    context_overrides: BTreeMap<String, Vec<(String, u32)>>,
    domain_heat: Option<Vec<i64>>,
    domain_hit_counter: Option<u64>,
}

impl OverlayState {
    #[inline]
    fn user_words_untouched(&self) -> bool {
        !self.cleared_all_user_words
            && self.deleted_words.is_empty()
            && self.reset_words.is_empty()
            && self.user_words.is_empty()
    }
}

/// 单个 `memory_epoch` 对应的不可变多版本快照。
#[derive(Clone, Debug)]
struct EpochSnapshot {
    epoch: u64,
    hash: Hash128,
    base: Arc<MemoryBase>,
    overlay: Arc<OverlayState>,
}

impl EpochSnapshot {
    fn effective_global_mark(&self, word: &str) -> ExplicitMark {
        if let Some(&m) = self.overlay.global_marks.get(word) {
            return m;
        }
        if self.base.demoted_words.contains(word) {
            ExplicitMark::Demoted
        } else if self.base.pin_words.contains(word) {
            ExplicitMark::Pinned
        } else {
            ExplicitMark::Cleared
        }
    }

    fn effective_scoped_mark(&self, pinyin: &str, word: &str) -> ExplicitMark {
        let key = (pinyin.to_string(), word.to_string());
        if let Some(&m) = self.overlay.scoped_marks.get(&key) {
            return m;
        }
        if self.base.scoped_demotes.contains(&key) {
            ExplicitMark::Demoted
        } else if self.base.scoped_pins.contains(&key) {
            ExplicitMark::Pinned
        } else {
            ExplicitMark::Cleared
        }
    }

    fn has_explicit_user_override(&self, word: &str) -> bool {
        if self.overlay.deleted_words.contains(word) {
            return true;
        }
        !matches!(self.effective_global_mark(word), ExplicitMark::Cleared)
    }

    fn current_domain_heat_slice(&self) -> &[i64] {
        self.overlay
            .domain_heat
            .as_deref()
            .unwrap_or(&self.base.domain_heat)
    }

    fn current_domain_hit_counter(&self) -> u64 {
        self.overlay
            .domain_hit_counter
            .unwrap_or(self.base.domain_hit_counter)
    }

    /// 将 `(base + overlay)` 物化为全新 `MemoryBase`（用于压实与批量 LRU 裁剪；不影响任何旧 epoch）。
    fn materialize_base(&self, extractors: InitialExtractors) -> MemoryBase {
        let mut next = MemoryBase {
            context_prior: Arc::clone(&self.base.context_prior),
            domain_base_heat: Arc::clone(&self.base.domain_base_heat),
            domain_heat: self.current_domain_heat_slice().to_vec(),
            domain_hit_counter: self.current_domain_hit_counter(),
            ..MemoryBase::default()
        };

        // 1. 合并用户词读音表并一次性重建全部索引
        let mut merged_readings: BTreeMap<(String, String), (u32, i64)> = BTreeMap::new();
        if !self.overlay.cleared_all_user_words {
            for (word, readings) in &self.base.user_word_readings {
                if self.overlay.reset_words.contains(word) {
                    continue;
                }
                for (py, freq, ts) in readings {
                    let slot = merged_readings
                        .entry((py.clone(), word.clone()))
                        .or_insert((0, 0));
                    slot.0 = slot.0.saturating_add(*freq);
                    slot.1 = slot.1.max(*ts);
                }
            }
        }
        for (word, readings) in &self.overlay.user_word_readings {
            if self.overlay.deleted_words.contains(word) {
                continue;
            }
            for (py, freq, ts) in readings {
                let slot = merged_readings
                    .entry((py.clone(), word.clone()))
                    .or_insert((0, 0));
                slot.0 = slot.0.saturating_add(*freq);
                slot.1 = slot.1.max(*ts);
            }
        }
        for ((py, word), (freq, ts)) in merged_readings {
            next.add_user_entry_inner(py, word, freq, ts, extractors, false);
        }
        next.sort_all_user_prefixes();

        // 2. 合并全局置顶/降权
        next.pin_words = self.base.pin_words.clone();
        next.demoted_words = self.base.demoted_words.clone();
        for (w, mark) in &self.overlay.global_marks {
            match mark {
                ExplicitMark::Pinned => {
                    next.demoted_words.remove(w);
                    next.pin_words.insert(w.clone());
                }
                ExplicitMark::Demoted => {
                    next.pin_words.remove(w);
                    next.demoted_words.insert(w.clone());
                }
                ExplicitMark::Cleared => {
                    next.pin_words.remove(w);
                    next.demoted_words.remove(w);
                }
            }
        }

        // 3. 合并编码级置顶/降权
        next.scoped_pins = self.base.scoped_pins.clone();
        next.scoped_demotes = self.base.scoped_demotes.clone();
        for (pair, mark) in &self.overlay.scoped_marks {
            match mark {
                ExplicitMark::Pinned => {
                    next.scoped_demotes.remove(pair);
                    next.scoped_pins.insert(pair.clone());
                }
                ExplicitMark::Demoted => {
                    next.scoped_pins.remove(pair);
                    next.scoped_demotes.insert(pair.clone());
                }
                ExplicitMark::Cleared => {
                    next.scoped_pins.remove(pair);
                    next.scoped_demotes.remove(pair);
                }
            }
        }

        // 4. 合并自动策略建议（再次强制过滤已有显式标记的词，N10）
        next.auto_policy = self.base.auto_policy.clone();
        for (w, &kind) in &self.overlay.auto_policy {
            next.auto_policy.insert(w.clone(), kind);
        }
        next.auto_policy.retain(|w, _| {
            !next.pin_words.contains(w)
                && !next.demoted_words.contains(w)
                && !self.overlay.deleted_words.contains(w)
        });

        // 5. 合并短语表
        next.phrase_map = self.base.phrase_map.clone();
        for (code, val) in &self.overlay.phrase_overrides {
            match val {
                Some(entry) => {
                    next.phrase_map.insert(code.clone(), entry.clone());
                }
                None => {
                    next.phrase_map.remove(code);
                }
            }
        }

        // 6. 合并学习型上下文搭配表
        next.context_map = self.base.context_map.clone();
        for (prev, list) in &self.overlay.context_overrides {
            next.context_map.insert(prev.clone(), list.clone());
        }

        next
    }
}

/// 组合内不可变只读视图（实现 [`core_engine::MemoryView`]，零锁消费，跨线程安全）。
#[derive(Clone, Debug)]
pub struct UserMemoryView {
    snap: Arc<EpochSnapshot>,
}

impl UserMemoryView {
    /// 查询全拼前缀用户词列表（未命中叠加层时零分配返回借用切片）。
    pub fn user_prefix_entries(&self, prefix: &str) -> Cow<'_, [UserWordEntry]> {
        let ov = &self.snap.overlay;
        if ov.user_words_untouched()
            || (!ov.cleared_all_user_words
                && ov.deleted_words.is_empty()
                && ov.reset_words.is_empty()
                && !ov.user_index.contains_key(prefix))
        {
            return Cow::Borrowed(
                self.snap
                    .base
                    .user_index
                    .get(prefix)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
        }
        if ov.cleared_all_user_words {
            return Cow::Borrowed(ov.user_index.get(prefix).map(Vec::as_slice).unwrap_or(&[]));
        }
        let mut merged: Vec<UserWordEntry> = Vec::new();
        if let Some(base_entries) = self.snap.base.user_index.get(prefix) {
            for e in base_entries {
                if !ov.reset_words.contains(&e.0) {
                    merged.push(e.clone());
                }
            }
        }
        if let Some(ov_entries) = ov.user_index.get(prefix) {
            for e in ov_entries {
                if let Some(slot) = merged.iter_mut().find(|m| m.0 == e.0) {
                    slot.1 = slot.1.saturating_add(e.1);
                    slot.2 = slot.2.max(e.2);
                    slot.3 = slot.3.min(e.3);
                } else {
                    merged.push(e.clone());
                }
            }
        }
        sort_by_exact_then_freq_user(&mut merged, prefix.len());
        Cow::Owned(merged)
    }

    /// 查询紧凑声母简拼用户词列表（未命中叠加层时零分配）。
    pub fn user_short_entries(&self, prefix: &str) -> Cow<'_, [UserWordEntry]> {
        self.merge_short_entries(
            prefix,
            self.snap.base.user_short_index.get(prefix),
            self.snap.overlay.user_short_index.get(prefix),
        )
    }

    /// 查询完整声母简拼（保留 `zh/ch/sh`）用户词列表（未命中叠加层时零分配）。
    pub fn user_short_full_entries(&self, prefix: &str) -> Cow<'_, [UserWordEntry]> {
        self.merge_short_entries(
            prefix,
            self.snap.base.user_short_full_index.get(prefix),
            self.snap.overlay.user_short_full_index.get(prefix),
        )
    }

    fn merge_short_entries<'a>(
        &'a self,
        _prefix: &str,
        base_opt: Option<&'a Vec<UserWordEntry>>,
        ov_opt: Option<&'a Vec<UserWordEntry>>,
    ) -> Cow<'a, [UserWordEntry]> {
        let ov = &self.snap.overlay;
        if ov.user_words_untouched()
            || (!ov.cleared_all_user_words
                && ov.deleted_words.is_empty()
                && ov.reset_words.is_empty()
                && ov_opt.is_none())
        {
            return Cow::Borrowed(base_opt.map(Vec::as_slice).unwrap_or(&[]));
        }
        if ov.cleared_all_user_words {
            return Cow::Borrowed(ov_opt.map(Vec::as_slice).unwrap_or(&[]));
        }
        let mut merged: Vec<UserWordEntry> = Vec::new();
        if let Some(base_entries) = base_opt {
            for e in base_entries {
                if !ov.reset_words.contains(&e.0) {
                    merged.push(e.clone());
                }
            }
        }
        if let Some(ov_entries) = ov_opt {
            for e in ov_entries {
                if let Some(slot) = merged.iter_mut().find(|m| m.0 == e.0) {
                    slot.1 = slot.1.saturating_add(e.1);
                    slot.2 = slot.2.max(e.2);
                } else {
                    merged.push(e.clone());
                }
            }
        }
        Cow::Owned(merged)
    }

    /// 查询完整拼音精确用户词列表。
    pub fn user_full_entries(&self, pinyin: &str) -> Cow<'_, [(String, u32)]> {
        let ov = &self.snap.overlay;
        if ov.user_words_untouched()
            || (!ov.cleared_all_user_words
                && ov.deleted_words.is_empty()
                && ov.reset_words.is_empty()
                && !ov.user_full_index.contains_key(pinyin))
        {
            return Cow::Borrowed(
                self.snap
                    .base
                    .user_full_index
                    .get(pinyin)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
        }
        if ov.cleared_all_user_words {
            return Cow::Borrowed(
                ov.user_full_index
                    .get(pinyin)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
        }
        let mut merged: Vec<(String, u32)> = Vec::new();
        if let Some(base_entries) = self.snap.base.user_full_index.get(pinyin) {
            for (w, f) in base_entries {
                if !ov.reset_words.contains(w) {
                    merged.push((w.clone(), *f));
                }
            }
        }
        if let Some(ov_entries) = ov.user_full_index.get(pinyin) {
            for (w, f) in ov_entries {
                if let Some(slot) = merged.iter_mut().find(|m| m.0 == *w) {
                    slot.1 = slot.1.saturating_add(*f);
                } else {
                    merged.push((w.clone(), *f));
                }
            }
        }
        Cow::Owned(merged)
    }

    /// 按词反查用户词规范读音列表：`[(pinyin, freq, last_used)]`。
    pub fn user_word_readings(&self, word: &str) -> Cow<'_, [(String, u32, i64)]> {
        let ov = &self.snap.overlay;
        if ov.deleted_words.contains(word) {
            return Cow::Borrowed(&[]);
        }
        if ov.user_words_untouched()
            || (!ov.cleared_all_user_words
                && !ov.reset_words.contains(word)
                && !ov.user_word_readings.contains_key(word))
        {
            return Cow::Borrowed(
                self.snap
                    .base
                    .user_word_readings
                    .get(word)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
        }
        if ov.cleared_all_user_words || ov.reset_words.contains(word) {
            return Cow::Borrowed(
                ov.user_word_readings
                    .get(word)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
        }
        let mut merged: Vec<(String, u32, i64)> = self
            .snap
            .base
            .user_word_readings
            .get(word)
            .cloned()
            .unwrap_or_default();
        if let Some(ov_r) = ov.user_word_readings.get(word) {
            for (py, f, ts) in ov_r {
                if let Some(slot) = merged.iter_mut().find(|m| m.0 == *py) {
                    slot.1 = slot.1.saturating_add(*f);
                    slot.2 = slot.2.max(*ts);
                } else {
                    merged.push((py.clone(), *f, *ts));
                }
            }
        }
        Cow::Owned(merged)
    }

    /// 判断 `word` 在读音反查表中是否有记录。
    pub fn has_user_word_readings(&self, word: &str) -> bool {
        !self.user_word_readings(word).is_empty()
    }

    /// 完整拼音索引全量有序遍历（用于混拼/缩写查询）。回调返回 `false` 提前终止。
    pub fn for_each_user_full(&self, f: impl FnMut(&str, &[(String, u32)]) -> bool) {
        self.for_each_user_full_bounds(Bound::Unbounded, Bound::Unbounded, f);
    }

    /// 完整拼音索引闭开区间 `[lo, hi)` 有序遍历（严格字典序归并 base + overlay）。
    pub fn for_each_user_full_range(
        &self,
        lo: &str,
        hi: Option<&str>,
        f: impl FnMut(&str, &[(String, u32)]) -> bool,
    ) {
        let start = Bound::Included(lo);
        let end = match hi {
            Some(u) => Bound::Excluded(u),
            None => Bound::Unbounded,
        };
        self.for_each_user_full_bounds(start, end, f);
    }

    fn for_each_user_full_bounds(
        &self,
        start: Bound<&str>,
        end: Bound<&str>,
        mut f: impl FnMut(&str, &[(String, u32)]) -> bool,
    ) {
        let ov = &self.snap.overlay;
        if ov.user_words_untouched() {
            for (py, words) in self.snap.base.user_full_index.range::<str, _>((start, end)) {
                if !words.is_empty() && !f(py, words) {
                    break;
                }
            }
            return;
        }
        if ov.cleared_all_user_words {
            for (py, words) in ov.user_full_index.range::<str, _>((start, end)) {
                if !words.is_empty() && !f(py, words) {
                    break;
                }
            }
            return;
        }
        let mut base_it = self
            .snap
            .base
            .user_full_index
            .range::<str, _>((start, end))
            .peekable();
        let mut ov_it = ov.user_full_index.range::<str, _>((start, end)).peekable();
        let mut scratch: Vec<(String, u32)> = Vec::new();

        loop {
            match (base_it.peek(), ov_it.peek()) {
                (Some(&(bk, _)), Some(&(ok, _))) => match bk.cmp(ok) {
                    std::cmp::Ordering::Less => {
                        let (py, words) = base_it.next().unwrap();
                        if ov.reset_words.is_empty() {
                            if !words.is_empty() && !f(py, words) {
                                break;
                            }
                        } else {
                            scratch.clear();
                            for (w, freq) in words {
                                if !ov.reset_words.contains(w) {
                                    scratch.push((w.clone(), *freq));
                                }
                            }
                            if !scratch.is_empty() && !f(py, &scratch) {
                                break;
                            }
                        }
                    }
                    std::cmp::Ordering::Greater => {
                        let (py, words) = ov_it.next().unwrap();
                        if !words.is_empty() && !f(py, words) {
                            break;
                        }
                    }
                    std::cmp::Ordering::Equal => {
                        let (py, b_words) = base_it.next().unwrap();
                        let (_, o_words) = ov_it.next().unwrap();
                        scratch.clear();
                        for (w, freq) in b_words {
                            if !ov.reset_words.contains(w) {
                                scratch.push((w.clone(), *freq));
                            }
                        }
                        for (w, freq) in o_words {
                            if let Some(slot) = scratch.iter_mut().find(|m| m.0 == *w) {
                                slot.1 = slot.1.saturating_add(*freq);
                            } else {
                                scratch.push((w.clone(), *freq));
                            }
                        }
                        if !scratch.is_empty() && !f(py, &scratch) {
                            break;
                        }
                    }
                },
                (Some(_), None) => {
                    let (py, words) = base_it.next().unwrap();
                    if ov.reset_words.is_empty() {
                        if !words.is_empty() && !f(py, words) {
                            break;
                        }
                    } else {
                        scratch.clear();
                        for (w, freq) in words {
                            if !ov.reset_words.contains(w) {
                                scratch.push((w.clone(), *freq));
                            }
                        }
                        if !scratch.is_empty() && !f(py, &scratch) {
                            break;
                        }
                    }
                }
                (None, Some(_)) => {
                    let (py, words) = ov_it.next().unwrap();
                    if !words.is_empty() && !f(py, words) {
                        break;
                    }
                }
                (None, None) => break,
            }
        }
    }

    /// 唯一 `(pinyin, word)` 用户词条总数。
    pub fn user_entry_count(&self) -> usize {
        let ov = &self.snap.overlay;
        if ov.user_words_untouched() {
            return self
                .snap
                .base
                .user_word_readings
                .values()
                .map(Vec::len)
                .sum();
        }
        if ov.cleared_all_user_words {
            return ov.user_word_readings.values().map(Vec::len).sum();
        }
        let mut total = 0usize;
        for (word, readings) in &self.snap.base.user_word_readings {
            if ov.reset_words.contains(word) {
                continue;
            }
            total += readings.len();
        }
        for (word, readings) in &ov.user_word_readings {
            if ov.deleted_words.contains(word) {
                continue;
            }
            if ov.reset_words.contains(word) {
                total += readings.len();
            } else if let Some(base_r) = self.snap.base.user_word_readings.get(word) {
                for (py, _, _) in readings {
                    if !base_r.iter().any(|(bpy, _, _)| bpy == py) {
                        total += 1;
                    }
                }
            } else {
                total += readings.len();
            }
        }
        total
    }

    /// 某前缀的「精确匹配活跃用户词」数量（显式传入 `now_secs`）。
    pub fn active_user_word_count(&self, norm_prefix: &str, now_secs: i64) -> usize {
        let entries = self.user_prefix_entries(norm_prefix);
        entries
            .iter()
            .filter(|e| e.3 == norm_prefix.len() && is_user_active(e.1, e.2, now_secs))
            .count()
    }

    /// 简拼是否命中用户词（紧凑声母或完整声母任一非空）。
    pub fn user_short_hit(&self, norm_code: &str) -> bool {
        !self.user_short_entries(norm_code).is_empty()
            || !self.user_short_full_entries(norm_code).is_empty()
    }

    /// 导出全部 `(pinyin, word, freq, last_used)` 快照列表（确定性顺序）。
    pub fn all_user_entries(&self) -> Vec<(String, String, u32, i64)> {
        let mut merged: BTreeMap<(String, String), (u32, i64)> = BTreeMap::new();
        let ov = &self.snap.overlay;
        if !ov.cleared_all_user_words {
            for (word, readings) in &self.snap.base.user_word_readings {
                if ov.reset_words.contains(word) {
                    continue;
                }
                for (py, freq, ts) in readings {
                    let slot = merged.entry((py.clone(), word.clone())).or_insert((0, 0));
                    slot.0 = slot.0.saturating_add(*freq);
                    slot.1 = slot.1.max(*ts);
                }
            }
        }
        for (word, readings) in &ov.user_word_readings {
            if ov.deleted_words.contains(word) {
                continue;
            }
            for (py, freq, ts) in readings {
                let slot = merged.entry((py.clone(), word.clone())).or_insert((0, 0));
                slot.0 = slot.0.saturating_add(*freq);
                slot.1 = slot.1.max(*ts);
            }
        }
        merged
            .into_iter()
            .map(|((py, w), (f, ts))| (py, w, f, ts))
            .collect()
    }

    /// 当前快照的领域热度完整切片。
    pub fn domain_heats(&self) -> &[i64] {
        self.snap.current_domain_heat_slice()
    }

    /// 是否存在超出基准热度的活跃领域。
    pub fn has_active_domain_heat(&self) -> bool {
        self.snap
            .current_domain_heat_slice()
            .iter()
            .enumerate()
            .any(|(idx, &heat)| {
                let base = self
                    .snap
                    .base
                    .domain_base_heat
                    .get(idx)
                    .copied()
                    .unwrap_or(0);
                heat > base
            })
    }

    /// N10 自动策略查询：若用户对该词存在显式 Pin / Demote / Delete，恒返回 `None`。
    pub fn auto_policy(&self, word: &str) -> Option<AutoPolicyKind> {
        if self.snap.has_explicit_user_override(word) {
            return None;
        }
        self.snap
            .overlay
            .auto_policy
            .get(word)
            .copied()
            .or_else(|| self.snap.base.auto_policy.get(word).copied())
    }
}

impl MemoryView for UserMemoryView {
    fn epoch(&self) -> u64 {
        self.snap.epoch
    }

    fn content_hash128(&self) -> Hash128 {
        self.snap.hash
    }

    fn lookup_phrase(&self, code: &str) -> Option<&str> {
        if let Some(ov) = self.snap.overlay.phrase_overrides.get(code) {
            return ov.as_ref().map(|(text, _)| text.as_str());
        }
        self.snap
            .base
            .phrase_map
            .get(code)
            .map(|(text, _)| text.as_str())
    }

    fn is_user_phrase(&self, code: &str) -> bool {
        if let Some(ov) = self.snap.overlay.phrase_overrides.get(code) {
            return ov.as_ref().is_some_and(|(_, is_u)| *is_u);
        }
        self.snap
            .base
            .phrase_map
            .get(code)
            .is_some_and(|(_, is_u)| *is_u)
    }

    fn context_prior(&self, prev: &str) -> &[(String, u32)] {
        self.snap
            .base
            .context_prior
            .get(prev)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn learned_context(&self, prev: &str) -> &[(String, u32)] {
        if let Some(list) = self.snap.overlay.context_overrides.get(prev) {
            return list.as_slice();
        }
        self.snap
            .base
            .context_map
            .get(prev)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn is_pinned(&self, word: &str) -> bool {
        matches!(self.snap.effective_global_mark(word), ExplicitMark::Pinned)
    }

    fn is_demoted(&self, word: &str) -> bool {
        matches!(self.snap.effective_global_mark(word), ExplicitMark::Demoted)
    }

    fn is_pinned_for(&self, pinyin: &str, word: &str) -> bool {
        if !pinyin.is_empty() {
            match self.snap.effective_scoped_mark(pinyin, word) {
                ExplicitMark::Demoted => return false,
                ExplicitMark::Pinned => return true,
                ExplicitMark::Cleared => {}
            }
        }
        !self.is_demoted(word) && self.is_pinned(word)
    }

    fn is_demoted_for(&self, pinyin: &str, word: &str) -> bool {
        if !pinyin.is_empty() {
            match self.snap.effective_scoped_mark(pinyin, word) {
                ExplicitMark::Pinned => return false,
                ExplicitMark::Demoted => return true,
                ExplicitMark::Cleared => {}
            }
        }
        self.is_demoted(word)
    }

    fn is_user_word(&self, word: &str) -> bool {
        let ov = &self.snap.overlay;
        if ov.deleted_words.contains(word) {
            return false;
        }
        if ov.user_words.contains(word) {
            return true;
        }
        if ov.cleared_all_user_words {
            return false;
        }
        self.snap.base.user_words.contains(word)
    }

    fn domain_heat(&self, domain_id: usize) -> i64 {
        self.snap
            .current_domain_heat_slice()
            .get(domain_id)
            .copied()
            .unwrap_or(0)
    }

    fn has_active_domain_heat(&self) -> bool {
        UserMemoryView::has_active_domain_heat(self)
    }

    fn user_prefix_entries(&self, prefix: &str, out: &mut Vec<MemoryWordEntry>) {
        let entries = UserMemoryView::user_prefix_entries(self, prefix);
        out.extend(entries.iter().map(|(w, f, ts, py_len)| MemoryWordEntry {
            word: w.clone(),
            freq: *f,
            last_used: *ts,
            pinyin_len: *py_len,
        }));
    }

    fn user_short_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        let entries = UserMemoryView::user_short_entries(self, initials);
        out.extend(entries.iter().map(|(w, f, ts, py_len)| MemoryWordEntry {
            word: w.clone(),
            freq: *f,
            last_used: *ts,
            pinyin_len: *py_len,
        }));
    }

    fn user_short_full_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        let entries = UserMemoryView::user_short_full_entries(self, initials);
        out.extend(entries.iter().map(|(w, f, ts, py_len)| MemoryWordEntry {
            word: w.clone(),
            freq: *f,
            last_used: *ts,
            pinyin_len: *py_len,
        }));
    }

    fn user_full_entries(&self, pinyin: &str, out: &mut Vec<MemoryFullEntry>) {
        let entries = UserMemoryView::user_full_entries(self, pinyin);
        out.extend(entries.iter().cloned());
    }

    fn user_word_readings(&self, word: &str, out: &mut Vec<(String, u32, i64)>) {
        let readings = UserMemoryView::user_word_readings(self, word);
        out.extend(readings.iter().cloned());
    }

    fn has_user_word_readings(&self, word: &str) -> bool {
        UserMemoryView::has_user_word_readings(self, word)
    }

    fn for_each_user_full(&self, f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool) {
        UserMemoryView::for_each_user_full(self, f);
    }

    fn for_each_user_full_range(
        &self,
        lo: &str,
        hi: Option<&str>,
        f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool,
    ) {
        UserMemoryView::for_each_user_full_range(self, lo, hi, f);
    }

    fn user_decay_eval(&self, raw_freq: u32, last_used: i64, now_secs: i64) -> (bool, u32) {
        if raw_freq == 0 {
            return (false, 0);
        }
        let (decayed, score) = effective_user_decay(raw_freq, last_used, now_secs);
        let active = last_used <= 0 || is_recent(last_used, now_secs) || decayed >= 1.0;
        (active, score)
    }
}

/// RAII epoch 钉住句柄：持有期间保证对应 `memory_epoch` 永不被 GC 淘汰，且零锁提供 [`UserMemoryView`]。
pub struct PinnedMemoryView {
    epoch: u64,
    view: UserMemoryView,
    inner: Arc<RwLock<UserMemoryInner>>,
}

impl PinnedMemoryView {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn view(&self) -> &UserMemoryView {
        &self.view
    }
}

impl std::ops::Deref for PinnedMemoryView {
    type Target = UserMemoryView;

    fn deref(&self) -> &Self::Target {
        &self.view
    }
}

impl Drop for PinnedMemoryView {
    fn drop(&mut self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = guard.pinned_epochs.get_mut(&self.epoch) {
            if *count <= 1 {
                guard.pinned_epochs.remove(&self.epoch);
            } else {
                *count -= 1;
            }
        }
        guard.gc_unpinned_versions();
    }
}

/// 组合边界会话辅助：封装 §3.10「组合内钉住 epoch、边界前进」规则。
pub struct CompositionEpochGuard;

impl CompositionEpochGuard {
    /// 组合开始时钉住当前 `UserMemory` 的最新 epoch，写入 `state.memory_epoch`。
    pub fn pin_on_start(memory: &UserMemory, state: &mut EditState) -> PinnedMemoryView {
        let pinned = memory.pin_latest();
        state.memory_epoch = pinned.epoch();
        pinned
    }

    /// 组合边界（上屏 / 取消 / 失焦）时推进 `state.memory_epoch` 至最新 epoch。
    pub fn advance_on_boundary(memory: &UserMemory, state: &mut EditState) -> u64 {
        let latest = memory.current_epoch();
        state.memory_epoch = latest;
        latest
    }
}

struct UserMemoryInner {
    current_epoch: u64,
    versions: BTreeMap<u64, Arc<EpochSnapshot>>,
    pinned_epochs: BTreeMap<u64, usize>,
    max_retained_unpinned: usize,
    extractors: InitialExtractors,
    db_path: Option<PathBuf>,
    wal_path: Option<PathBuf>,
}

impl UserMemoryInner {
    fn latest_snap(&self) -> Arc<EpochSnapshot> {
        Arc::clone(
            self.versions
                .get(&self.current_epoch)
                .expect("UserMemory 必须始终存在 current_epoch 快照"),
        )
    }

    fn gc_unpinned_versions(&mut self) {
        if self.versions.len() <= self.max_retained_unpinned + 1 {
            return;
        }
        let mut candidates: Vec<u64> = self
            .versions
            .keys()
            .copied()
            .filter(|&e| e != self.current_epoch && !self.pinned_epochs.contains_key(&e))
            .collect();
        let unpinned_excess = candidates.len().saturating_sub(self.max_retained_unpinned);
        for e in candidates.drain(..unpinned_excess) {
            self.versions.remove(&e);
        }
    }

    fn apply_op_inner(&mut self, op: &MemoryOp) -> WalEntry {
        let prev_snap = self.latest_snap();
        let prev_epoch = prev_snap.epoch;
        let prev_hash = prev_snap.hash;
        let next_epoch = prev_epoch + 1;
        let next_hash = advance_memory_hash(prev_hash, op);

        // 批量裁剪或叠加层累积达阈值时自动物化新 base（旧 epoch 仍保留旧 Arc<MemoryBase>）
        let (base_arc, mut overlay) = match op {
            MemoryOp::PruneUserWords { .. } => {
                let fresh_base = prev_snap.materialize_base(self.extractors);
                (Arc::new(fresh_base), OverlayState::default())
            }
            _ if prev_snap.overlay.ops_since_base >= OVERLAY_COMPACT_THRESHOLD => {
                let fresh_base = prev_snap.materialize_base(self.extractors);
                (Arc::new(fresh_base), OverlayState::default())
            }
            _ => (Arc::clone(&prev_snap.base), (*prev_snap.overlay).clone()),
        };

        let mut base_arc = base_arc;
        apply_op_to_state(&mut base_arc, &mut overlay, &prev_snap, op, self.extractors);
        overlay.ops_since_base = overlay.ops_since_base.saturating_add(1);

        let next_snap = Arc::new(EpochSnapshot {
            epoch: next_epoch,
            hash: next_hash,
            base: base_arc,
            overlay: Arc::new(overlay),
        });
        self.current_epoch = next_epoch;
        self.versions.insert(next_epoch, next_snap);
        self.gc_unpinned_versions();

        WalEntry {
            epoch: next_epoch,
            prev_hash,
            next_hash,
            op: op.clone(),
        }
    }
}

fn apply_op_to_state(
    base_arc: &mut Arc<MemoryBase>,
    overlay: &mut OverlayState,
    prev_snap: &EpochSnapshot,
    op: &MemoryOp,
    extractors: InitialExtractors,
) {
    match op {
        MemoryOp::LearnWord {
            pinyin,
            word,
            weight,
            ts_secs,
        } => {
            if pinyin.is_empty() || word.is_empty() || *weight == 0 {
                return;
            }
            overlay.deleted_words.remove(word);
            add_user_entry_maps(
                &mut overlay.user_index,
                &mut overlay.user_short_index,
                &mut overlay.user_short_full_index,
                &mut overlay.user_full_index,
                &mut overlay.user_word_readings,
                &mut overlay.user_words,
                pinyin.clone(),
                word.clone(),
                u32::from(*weight),
                *ts_secs,
                extractors,
                true,
            );
        }
        MemoryOp::DeleteUserWord { word } => {
            if word.is_empty() {
                return;
            }
            overlay.deleted_words.insert(word.clone());
            overlay.reset_words.insert(word.clone());
            overlay.user_words.remove(word);
            for entries in overlay.user_index.values_mut() {
                entries.retain(|(w, _, _, _)| w != word);
            }
            for entries in overlay.user_short_index.values_mut() {
                entries.retain(|(w, _, _, _)| w != word);
            }
            for entries in overlay.user_short_full_index.values_mut() {
                entries.retain(|(w, _, _, _)| w != word);
            }
            for entries in overlay.user_full_index.values_mut() {
                entries.retain(|(w, _)| w != word);
            }
            overlay.user_word_readings.remove(word);
            // N10：显式删除同时清除自动策略残留
            overlay.auto_policy.remove(word);
        }
        MemoryOp::RecordDomainHit { domain_id, .. } => {
            let id = *domain_id as usize;
            let mut heats = overlay
                .domain_heat
                .clone()
                .unwrap_or_else(|| base_arc.domain_heat.clone());
            if id >= heats.len() {
                return;
            }
            let prev = heats[id];
            heats[id] = (prev + 1).min(DOMAIN_HEAT_CAP);
            let next_counter = overlay
                .domain_hit_counter
                .unwrap_or(base_arc.domain_hit_counter)
                .saturating_add(1);
            if next_counter.is_multiple_of(DOMAIN_DECAY_INTERVAL) {
                for (idx, h) in heats.iter_mut().enumerate() {
                    if idx == id {
                        continue;
                    }
                    let base_h = base_arc.domain_base_heat.get(idx).copied().unwrap_or(0);
                    if *h > base_h {
                        *h -= 1;
                    }
                }
            }
            overlay.domain_heat = Some(heats);
            overlay.domain_hit_counter = Some(next_counter);
        }
        MemoryOp::LearnContextPair {
            prev,
            next,
            weight_cap,
            per_prev_cap,
        } => {
            if prev.is_empty() || next.is_empty() || prev == next {
                return;
            }
            let mut list = overlay
                .context_overrides
                .get(prev)
                .cloned()
                .or_else(|| base_arc.context_map.get(prev).cloned())
                .unwrap_or_default();
            let cap = (*weight_cap).max(1);
            let max_len = (*per_prev_cap).max(1);
            if let Some(pos) = list.iter().position(|(w, _)| w == next) {
                let mut bumped = list.remove(pos);
                bumped.1 = (bumped.1 + 1).min(cap);
                list.push(bumped);
            } else {
                list.push((next.clone(), 1));
            }
            while list.len() > max_len {
                list.remove(0);
            }
            overlay.context_overrides.insert(prev.clone(), list);
        }
        MemoryOp::PinWord { word } => {
            if !word.is_empty() {
                overlay
                    .global_marks
                    .insert(word.clone(), ExplicitMark::Pinned);
                overlay.auto_policy.remove(word);
            }
        }
        MemoryOp::UnpinWord { word } => {
            if !word.is_empty()
                && matches!(prev_snap.effective_global_mark(word), ExplicitMark::Pinned)
            {
                overlay
                    .global_marks
                    .insert(word.clone(), ExplicitMark::Cleared);
            }
        }
        MemoryOp::DemoteWord { word } => {
            if !word.is_empty() {
                overlay
                    .global_marks
                    .insert(word.clone(), ExplicitMark::Demoted);
                overlay.auto_policy.remove(word);
            }
        }
        MemoryOp::UndemoteWord { word } => {
            if !word.is_empty()
                && matches!(prev_snap.effective_global_mark(word), ExplicitMark::Demoted)
            {
                overlay
                    .global_marks
                    .insert(word.clone(), ExplicitMark::Cleared);
            }
        }
        MemoryOp::ScopedPin { pinyin, word } => {
            if !pinyin.is_empty() && !word.is_empty() {
                overlay
                    .scoped_marks
                    .insert((pinyin.clone(), word.clone()), ExplicitMark::Pinned);
            }
        }
        MemoryOp::ScopedUnpin { pinyin, word } => {
            if !word.is_empty() {
                if !pinyin.is_empty()
                    && matches!(
                        prev_snap.effective_scoped_mark(pinyin, word),
                        ExplicitMark::Pinned
                    )
                {
                    overlay
                        .scoped_marks
                        .insert((pinyin.clone(), word.clone()), ExplicitMark::Cleared);
                }
                if matches!(prev_snap.effective_global_mark(word), ExplicitMark::Pinned) {
                    overlay
                        .global_marks
                        .insert(word.clone(), ExplicitMark::Cleared);
                }
            }
        }
        MemoryOp::ScopedDemote { pinyin, word } => {
            if !pinyin.is_empty() && !word.is_empty() {
                overlay
                    .scoped_marks
                    .insert((pinyin.clone(), word.clone()), ExplicitMark::Demoted);
            }
        }
        MemoryOp::ScopedUndemote { pinyin, word } => {
            if !word.is_empty() {
                if !pinyin.is_empty()
                    && matches!(
                        prev_snap.effective_scoped_mark(pinyin, word),
                        ExplicitMark::Demoted
                    )
                {
                    overlay
                        .scoped_marks
                        .insert((pinyin.clone(), word.clone()), ExplicitMark::Cleared);
                }
                if matches!(prev_snap.effective_global_mark(word), ExplicitMark::Demoted) {
                    overlay
                        .global_marks
                        .insert(word.clone(), ExplicitMark::Cleared);
                }
            }
        }
        MemoryOp::SetPhrase {
            code,
            text,
            is_user_explicit,
        } => {
            if !code.is_empty() && !text.is_empty() {
                overlay
                    .phrase_overrides
                    .insert(code.clone(), Some((text.clone(), *is_user_explicit)));
            }
        }
        MemoryOp::ApplyAutoPolicy { word, kind } => {
            // N10 硬守卫：用户存在显式 Pin / Demote / Delete 时，自动策略一律静默放弃，不得覆写
            if !word.is_empty() && !prev_snap.has_explicit_user_override(word) {
                overlay.auto_policy.insert(word.clone(), *kind);
            }
        }
        MemoryOp::ClearUserWords => {
            overlay.cleared_all_user_words = true;
            overlay.deleted_words.clear();
            overlay.reset_words.clear();
            overlay.user_index.clear();
            overlay.user_short_index.clear();
            overlay.user_short_full_index.clear();
            overlay.user_full_index.clear();
            overlay.user_word_readings.clear();
            overlay.user_words.clear();
        }
        MemoryOp::PruneUserWords { evicted, .. } => {
            // 此时 base_arc 已刚由 prev_snap 物化为独占新 MemoryBase
            let evict_set: BTreeSet<(&str, &str)> = evicted
                .iter()
                .map(|(py, w)| (py.as_str(), w.as_str()))
                .collect();
            let mut kept: Vec<(String, String, u32, i64)> = Vec::new();
            for (word, readings) in &base_arc.user_word_readings {
                for (py, freq, ts) in readings {
                    if !evict_set.contains(&(py.as_str(), word.as_str())) {
                        kept.push((py.clone(), word.clone(), *freq, *ts));
                    }
                }
            }
            let mut rebuilt = (**base_arc).clone();
            rebuilt.user_index.clear();
            rebuilt.user_short_index.clear();
            rebuilt.user_short_full_index.clear();
            rebuilt.user_full_index.clear();
            rebuilt.user_word_readings.clear();
            rebuilt.user_words.clear();
            for (py, word, freq, ts) in kept {
                rebuilt.add_user_entry_inner(py, word, freq, ts, extractors, false);
            }
            rebuilt.sort_all_user_prefixes();
            *base_arc = Arc::new(rebuilt);
        }
    }
}

/// 进程级多版本用户记忆管理器（L4 Runtime）。
pub struct UserMemory {
    inner: Arc<RwLock<UserMemoryInner>>,
    wal: Mutex<Option<AsyncWalWriter>>,
}

impl Default for UserMemory {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl UserMemory {
    /// 创建纯内存多版本 `UserMemory`（无后台线程、无磁盘 IO，供降级与单元测试使用）。
    pub fn new_in_memory() -> Self {
        Self::with_extractors(InitialExtractors::default())
    }

    /// 使用自定义声母提取器创建纯内存 `UserMemory`。
    pub fn with_extractors(extractors: InitialExtractors) -> Self {
        let base = Arc::new(MemoryBase::default());
        let hash = genesis_memory_hash();
        let snap = Arc::new(EpochSnapshot {
            epoch: 0,
            hash,
            base,
            overlay: Arc::new(OverlayState::default()),
        });
        let mut versions = BTreeMap::new();
        versions.insert(0, snap);
        Self {
            inner: Arc::new(RwLock::new(UserMemoryInner {
                current_epoch: 0,
                versions,
                pinned_epochs: BTreeMap::new(),
                max_retained_unpinned: DEFAULT_MAX_RETAINED_EPOCHS,
                extractors,
                db_path: None,
                wal_path: None,
            })),
            wal: Mutex::new(None),
        }
    }

    /// 从 SQLite 用户库路径打开并恢复 WAL（存在崩溃未检查点尾部时自动重放，断尾自动截断修复）。
    pub fn open_sqlite(db_path: &Path, extractors: InitialExtractors) -> Self {
        let mem = Self::with_extractors(extractors);
        let rows = write_back::load_user_dict_rows(db_path).unwrap_or_default();
        let (pins, demotes) = write_back::load_pin_demote_state(db_path);
        let (scoped_pins, scoped_demotes) = write_back::load_scoped_pin_demote_state(db_path);
        let pairs = write_back::load_context_pairs(db_path, 1, 16);
        mem.attach_sqlite_snapshot(
            db_path,
            rows,
            pins,
            demotes,
            scoped_pins,
            scoped_demotes,
            pairs,
            true,
        );
        mem
    }

    /// 绑定 SQLite 路径并装入基线快照，按 `replay_wal_tail` 决定是否重放伴随 `.mwal`。
    #[allow(clippy::too_many_arguments)]
    pub fn attach_sqlite_snapshot(
        &self,
        db_path: &Path,
        user_rows: Vec<(String, String, u32, i64)>,
        pins: Vec<String>,
        demotes: Vec<String>,
        scoped_pins: Vec<(String, String)>,
        scoped_demotes: Vec<(String, String)>,
        context_pairs: Vec<(String, String, i64)>,
        replay_wal_tail: bool,
    ) {
        // 先关闭旧 WAL 写线程，避免文件句柄占用
        self.close_wal_only();

        let wal_path = wal_path_for_db(db_path);
        let extractors = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            g.extractors
        };
        let (prev_prior, prev_dom_base, prev_dom_heat, prev_dom_cnt, prev_phrases) = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            let snap = g.latest_snap();
            let mat = snap.materialize_base(extractors);
            (
                mat.context_prior,
                mat.domain_base_heat,
                mat.domain_heat,
                mat.domain_hit_counter,
                mat.phrase_map,
            )
        };

        let mut base = MemoryBase {
            context_prior: prev_prior,
            domain_base_heat: prev_dom_base,
            domain_heat: prev_dom_heat,
            domain_hit_counter: prev_dom_cnt,
            phrase_map: prev_phrases,
            ..MemoryBase::default()
        };
        for (py, w, freq, ts) in user_rows {
            base.add_user_entry_inner(py, w, freq, ts, extractors, false);
        }
        base.sort_all_user_prefixes();
        for w in pins {
            if !w.is_empty() {
                base.pin_words.insert(w);
            }
        }
        for w in demotes {
            if !w.is_empty() {
                base.pin_words.remove(&w);
                base.demoted_words.insert(w);
            }
        }
        for (py, w) in scoped_pins {
            if !py.is_empty() && !w.is_empty() {
                base.scoped_pins.insert((py, w));
            }
        }
        for (py, w) in scoped_demotes {
            if !py.is_empty() && !w.is_empty() {
                base.scoped_pins.remove(&(py.clone(), w.clone()));
                base.scoped_demotes.insert((py, w));
            }
        }
        for (prev, next, count) in context_pairs {
            if !prev.is_empty() && !next.is_empty() {
                let w = count.max(1) as u32;
                let list = base.context_map.entry(prev).or_default();
                if let Some(slot) = list.iter_mut().find(|(n, _)| n == &next) {
                    slot.1 = slot.1.max(w);
                } else {
                    list.push((next, w));
                }
            }
        }

        let ckpt = if replay_wal_tail {
            write_back::load_memory_checkpoint_meta(db_path)
        } else {
            None
        };
        let (start_epoch, start_hash) = match ckpt {
            Some(meta) => (meta.epoch, meta.hash),
            None => (0, base.deterministic_hash128()),
        };

        let mut replayed_entries: Vec<WalEntry> = Vec::new();
        if replay_wal_tail {
            match replay_wal(&wal_path, start_epoch, start_hash) {
                Ok(report) => {
                    if report.truncated_tail_bytes > 0 {
                        log_sink::log_warn(&format!(
                            "UserMemory WAL 崩溃恢复: 自动截断 {} 字节损坏尾部，重放 {} 条记录",
                            report.truncated_tail_bytes,
                            report.entries.len()
                        ));
                    }
                    replayed_entries = report.entries;
                }
                Err(e) => {
                    // fail-closed：不删除 WAL（可能是篡改/损坏的唯一证据），
                    // 转存为 .corrupt-<pid> 保留证据，本次启动降级为 SQLite 基线。
                    log_sink::log_error(&format!(
                        "UserMemory WAL 重放失败（降级 SQLite 基线，原文件转存保留）: {e}"
                    ));
                    let backup = wal_path.with_file_name(format!(
                        "{}.corrupt-{}",
                        wal_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "wal".to_string()),
                        std::process::id()
                    ));
                    let _ = std::fs::rename(&wal_path, &backup);
                }
            }
        } else {
            let _ = std::fs::remove_file(&wal_path);
            write_back::clear_memory_checkpoint_meta(db_path);
        }

        {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let anchor_epoch = if guard.pinned_epochs.is_empty() {
                guard.versions.clear();
                start_epoch
            } else {
                let pinned_keys: BTreeSet<u64> = guard.pinned_epochs.keys().copied().collect();
                guard.versions.retain(|e, _| pinned_keys.contains(e));
                guard.current_epoch.saturating_add(1).max(start_epoch)
            };
            let snap = Arc::new(EpochSnapshot {
                epoch: anchor_epoch,
                hash: start_hash,
                base: Arc::new(base),
                overlay: Arc::new(OverlayState::default()),
            });
            guard.current_epoch = anchor_epoch;
            guard.versions.insert(anchor_epoch, snap);
            guard.db_path = Some(db_path.to_path_buf());
            guard.wal_path = Some(wal_path.clone());

            for entry in &replayed_entries {
                let applied = guard.apply_op_inner(&entry.op);
                debug_assert_eq!(applied.next_hash, entry.next_hash);
            }
            guard.gc_unpinned_versions();
        }

        // 将崩溃恢复出的未落盘条目补排进 SQLite write_back（附带对应检查点锚点）
        for entry in &replayed_entries {
            self.mirror_op_to_sqlite(
                db_path,
                &entry.op,
                MemoryCheckpointMeta {
                    epoch: entry.epoch,
                    hash: entry.next_hash,
                },
            );
        }

        match AsyncWalWriter::open(wal_path) {
            Ok(writer) => {
                let mut w = self.wal.lock().unwrap_or_else(|e| e.into_inner());
                *w = Some(writer);
            }
            Err(e) => {
                log_sink::log_error(&format!("UserMemory 异步 WAL 启动失败（降级纯内存）: {e}"));
            }
        }
    }

    /// 脱离磁盘用户库（禁用用户词库时调用：先检查点落盘并关闭 WAL，再清空内存用户词）。
    pub fn detach_sqlite(&self) {
        let _ = self.checkpoint();
        self.close_wal_only();
        let (db_path, epoch, hash) = {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let entry = guard.apply_op_inner(&MemoryOp::ClearUserWords);
            let db_path = guard.db_path.clone();
            guard.db_path = None;
            guard.wal_path = None;
            (db_path, entry.epoch, entry.next_hash)
        };
        // WAL 已关闭，这一帧不会落 WAL；立即把新基准写回 meta，避免留下 epoch 空洞
        if let Some(path) = db_path {
            let _ = write_back::save_memory_checkpoint_meta(
                &path,
                MemoryCheckpointMeta { epoch, hash },
            );
        }
    }

    /// 配置变更（领域热度 / 上下文先验）的统一重定基准。
    ///
    /// 这类变更不是用户数据操作，但会改变候选排序。为保证 WAL 中不出现 epoch 空洞：
    /// 1. 先 checkpoint，把已有增量落盘并清空 WAL，meta 对齐当前状态；
    /// 2. 再推进 epoch 并立刻写回 meta，使崩溃后的重放起点与内存一致。
    fn rebase_config<F>(&self, apply: F) -> Result<(), String>
    where
        F: FnOnce(&mut MemoryBase),
    {
        self.checkpoint()?;
        let (db_path, epoch, hash) = {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let extractors = guard.extractors;
            let prev = guard.latest_snap();
            let mut mat = prev.materialize_base(extractors);
            apply(&mut mat);
            let next_epoch = prev.epoch + 1;
            let next_hash = mat.deterministic_hash128();
            let snap = Arc::new(EpochSnapshot {
                epoch: next_epoch,
                hash: next_hash,
                base: Arc::new(mat),
                overlay: Arc::new(OverlayState::default()),
            });
            guard.current_epoch = next_epoch;
            guard.versions.insert(next_epoch, snap);
            guard.gc_unpinned_versions();
            (guard.db_path.clone(), next_epoch, next_hash)
        };
        if let Some(path) = db_path {
            write_back::save_memory_checkpoint_meta(&path, MemoryCheckpointMeta { epoch, hash })?;
        }
        Ok(())
    }

    /// 配置领域词库基准热度（领域词库加载/卸载时调用）。
    pub fn reset_domain_heat(&self, initial_heat: Vec<i64>) {
        let base_heat: Arc<[i64]> = Arc::from(initial_heat.clone().into_boxed_slice());
        if let Err(e) = self.rebase_config(|mat| {
            mat.domain_base_heat = base_heat;
            mat.domain_heat = initial_heat;
            mat.domain_hit_counter = 0;
        }) {
            log_sink::log_error(&format!("UserMemory 领域热度重定基准失败: {e}"));
        }
    }

    /// 安装只读离线上下文先验（启动一次，跨 epoch 零拷贝共享）。
    pub fn set_context_prior(&self, prior: BTreeMap<String, Vec<(String, u32)>>) {
        if let Err(e) = self.rebase_config(|mat| {
            mat.context_prior = Arc::new(prior);
        }) {
            log_sink::log_error(&format!("UserMemory 上下文先验重定基准失败: {e}"));
        }
    }

    /// 绑定独立 WAL 文件路径（不依赖 SQLite，供纯内存 + WAL 测试与轻量运行时使用）。
    pub fn attach_standalone_wal(&self, wal_path: PathBuf) -> Result<(), String> {
        self.close_wal_only();
        let (start_epoch, start_hash) = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            let s = g.latest_snap();
            (s.epoch, s.hash)
        };
        let report = replay_wal(&wal_path, start_epoch, start_hash)?;
        {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            guard.wal_path = Some(wal_path.clone());
            for entry in &report.entries {
                let applied = guard.apply_op_inner(&entry.op);
                debug_assert_eq!(applied.next_hash, entry.next_hash);
            }
        }
        let writer = AsyncWalWriter::open(wal_path)?;
        let mut w = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        *w = Some(writer);
        Ok(())
    }

    /// 当前最新 `memory_epoch`。
    pub fn current_epoch(&self) -> u64 {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .current_epoch
    }

    /// 当前最新 128 位增量哈希链头（对应 `Provenance.memory`，N6）。
    pub fn current_hash(&self) -> Hash128 {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .latest_snap()
            .hash
    }

    /// 获取当前最新 epoch 的只读视图（无锁消费，O(1) `Arc::clone`）。
    pub fn latest_view(&self) -> UserMemoryView {
        let snap = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .latest_snap();
        UserMemoryView { snap }
    }

    /// 按 `memory_epoch` 获取指定版本的不可变只读视图（若已被 GC 淘汰返回 `None`）。
    pub fn view_at(&self, epoch: u64) -> Option<UserMemoryView> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.versions.get(&epoch).map(|snap| UserMemoryView {
            snap: Arc::clone(snap),
        })
    }

    /// 钉住指定 `epoch` 并返回 RAII 视图句柄（组合期间保证该版本不被淘汰，N9）。
    pub fn pin_epoch(&self, epoch: u64) -> Option<PinnedMemoryView> {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let snap = Arc::clone(guard.versions.get(&epoch)?);
        *guard.pinned_epochs.entry(epoch).or_insert(0) += 1;
        Some(PinnedMemoryView {
            epoch,
            view: UserMemoryView { snap },
            inner: Arc::clone(&self.inner),
        })
    }

    /// 钉住当前最新 `epoch`（组合开始边界调用）。
    pub fn pin_latest(&self) -> PinnedMemoryView {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let epoch = guard.current_epoch;
        let snap = guard.latest_snap();
        *guard.pinned_epochs.entry(epoch).or_insert(0) += 1;
        PinnedMemoryView {
            epoch,
            view: UserMemoryView { snap },
            inner: Arc::clone(&self.inner),
        }
    }

    /// 同步写入单条 [`MemoryOp`] 到内存多版本叠加层（微秒级），推进 epoch 与哈希链，
    /// 并异步投递至 WAL 与 SQLite 写回缓冲。返回新的 `memory_epoch`。
    pub fn apply_op(&self, op: MemoryOp) -> u64 {
        let (entry, db_path) = {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let entry = guard.apply_op_inner(&op);
            let db_path = guard.db_path.clone();
            (entry, db_path)
        };
        if let Some(writer) = self.wal.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            writer.enqueue(entry.clone());
        }
        if let Some(path) = db_path {
            self.mirror_op_to_sqlite(
                &path,
                &entry.op,
                MemoryCheckpointMeta {
                    epoch: entry.epoch,
                    hash: entry.next_hash,
                },
            );
        }
        entry.epoch
    }

    /// 批量同步写入 [`MemoryOp`] 列表，返回最终 `memory_epoch`。
    pub fn apply_ops(&self, ops: &[MemoryOp]) -> u64 {
        if ops.is_empty() {
            return self.current_epoch();
        }
        let mut last_epoch = self.current_epoch();
        for op in ops {
            last_epoch = self.apply_op(op.clone());
        }
        last_epoch
    }

    /// 将 `protocol::MemoryDelta` 转换为 [`MemoryOp`] 并同步应用（显式传入 `at_secs`，N9）。
    pub fn apply_delta(&self, delta: &MemoryDelta, at_secs: i64) -> u64 {
        let op = memory_delta_to_op(delta, at_secs);
        self.apply_op(op)
    }

    /// N11 `secure` 硬守卫入口：`secure == true` 时丢弃全部 `MemoryDelta`（零写入、零 epoch 推进、零 WAL）。
    pub fn apply_deltas_guarded(&self, secure: bool, deltas: &[MemoryDelta], at_secs: i64) -> u64 {
        if secure || deltas.is_empty() {
            return self.current_epoch();
        }
        let mut epoch = self.current_epoch();
        for d in deltas {
            epoch = self.apply_delta(d, at_secs);
        }
        epoch
    }

    /// N11 `secure` 硬守卫入口（`MemoryOp` 版）。
    pub fn apply_ops_guarded(&self, secure: bool, ops: &[MemoryOp]) -> u64 {
        if secure || ops.is_empty() {
            return self.current_epoch();
        }
        self.apply_ops(ops)
    }

    /// 显式按 LRU + 连续衰减裁剪用户词库至 `max_entries` 以内（显式传入 `now_secs`）。
    /// 返回淘汰条数。
    pub fn prune_user_words_lru(
        &self,
        max_entries: usize,
        now_secs: i64,
        protect: Option<(&str, &str)>,
    ) -> usize {
        if max_entries == 0 {
            return 0;
        }
        let mut all = self.latest_view().all_user_entries();
        if all.len() <= max_entries {
            return 0;
        }
        all.sort_by(|a, b| {
            let a_prot = protect.is_some_and(|(p, w)| a.0 == p && a.1 == w);
            let b_prot = protect.is_some_and(|(p, w)| b.0 == p && b.1 == w);
            let sa = effective_user_decay(a.2, a.3, now_secs).1;
            let sb = effective_user_decay(b.2, b.3, now_secs).1;
            b_prot
                .cmp(&a_prot)
                .then_with(|| sb.cmp(&sa))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });
        let evicted: Vec<(String, String)> = all
            .split_off(max_entries)
            .into_iter()
            .map(|(py, w, _, _)| (py, w))
            .collect();
        let count = evicted.len();
        if count > 0 {
            self.apply_op(MemoryOp::PruneUserWords {
                evicted,
                prune_ts_secs: now_secs,
            });
        }
        count
    }

    /// 手动物化叠加层为新的 `Arc<MemoryBase>`（不破坏任何历史 pinned epoch）。
    pub fn compact_overlay(&self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let extractors = guard.extractors;
        let prev = guard.latest_snap();
        if prev.overlay.ops_since_base == 0 {
            return;
        }
        let fresh_base = prev.materialize_base(extractors);
        let compacted = Arc::new(EpochSnapshot {
            epoch: prev.epoch,
            hash: prev.hash,
            base: Arc::new(fresh_base),
            overlay: Arc::new(OverlayState::default()),
        });
        // 替换 current_epoch 的内部存储（对外语义与 epoch/hash 完全等价，历史 epoch 保持原 Arc）
        guard.versions.insert(prev.epoch, compacted);
        guard.gc_unpinned_versions();
    }

    /// 等待异步 WAL 写线程排空并刷新到磁盘。
    pub fn flush_wal(&self) -> Result<(), String> {
        let guard = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(writer) = guard.as_ref() {
            writer.flush()?;
        }
        Ok(())
    }

    /// 执行检查点：先排空 WAL 与 SQLite 写回队列，写入检查点 `(epoch, hash)` 元数据，再清空截断 WAL。
    pub fn checkpoint(&self) -> Result<(), String> {
        self.flush_wal()?;
        // meta 不得领先于 user_dict 真实数据：先把写回队列落盘，失败即中止
        write_back::flush_checked(true)?;
        let (db_path, epoch, hash) = {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            let snap = guard.latest_snap();
            (guard.db_path.clone(), snap.epoch, snap.hash)
        };
        if let Some(path) = db_path {
            write_back::save_memory_checkpoint_meta(&path, MemoryCheckpointMeta { epoch, hash })?;
        }
        let guard = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(writer) = guard.as_ref() {
            writer.truncate_clean()?;
        }
        Ok(())
    }

    /// 设置异步 WAL 人工写盘延迟（微秒，供 N9 调度抖动属性测试使用）。
    pub fn set_wal_artificial_delay_us(&self, delay_us: u64) {
        let guard = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(writer) = guard.as_ref() {
            writer.set_artificial_delay_us(delay_us);
        }
    }

    /// 当前已由后台线程写入 WAL 的记录计数。
    pub fn wal_written_count(&self) -> u64 {
        let guard = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map_or(0, AsyncWalWriter::written_count)
    }

    /// 当前内存中保留的历史版本总数（测试与诊断用）。
    pub fn retained_epoch_count(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .versions
            .len()
    }

    /// 当前绑定的 SQLite 用户词库路径。
    pub fn db_path(&self) -> Option<PathBuf> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .db_path
            .clone()
    }

    /// 优雅关闭 WAL 后台线程（不清空内存视图）。
    pub fn close(&self) {
        let _ = self.flush_wal();
        self.close_wal_only();
    }

    fn close_wal_only(&self) {
        let mut guard = self.wal.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut writer) = guard.take() {
            writer.shutdown();
        }
    }

    fn mirror_op_to_sqlite(&self, db_path: &Path, op: &MemoryOp, ckpt: MemoryCheckpointMeta) {
        match op {
            MemoryOp::LearnWord {
                pinyin,
                word,
                weight,
                ts_secs,
            } => {
                write_back::enqueue_user_word_with_checkpoint(
                    db_path,
                    pinyin,
                    word,
                    *weight,
                    *ts_secs,
                    Some(ckpt),
                );
            }
            MemoryOp::DeleteUserWord { word } => {
                write_back::delete_user_word_by_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::LearnContextPair { prev, next, .. } => {
                write_back::enqueue_context_pair_with_checkpoint(db_path, prev, next, Some(ckpt));
            }
            MemoryOp::PinWord { word } => {
                write_back::flush(true);
                write_back::remove_demoted_word(db_path, word);
                write_back::save_pin_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::UnpinWord { word } => {
                write_back::flush(true);
                write_back::remove_pin_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::DemoteWord { word } => {
                write_back::flush(true);
                write_back::remove_pin_word(db_path, word);
                write_back::save_demoted_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::UndemoteWord { word } => {
                write_back::flush(true);
                write_back::remove_demoted_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::ScopedPin { pinyin, word } => {
                write_back::flush(true);
                write_back::remove_scoped_demote(db_path, pinyin, word);
                write_back::save_scoped_pin(db_path, pinyin, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::ScopedUnpin { pinyin, word } => {
                write_back::flush(true);
                write_back::remove_scoped_pin(db_path, pinyin, word);
                write_back::remove_pin_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::ScopedDemote { pinyin, word } => {
                write_back::flush(true);
                write_back::remove_scoped_pin(db_path, pinyin, word);
                write_back::save_scoped_demote(db_path, pinyin, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::ScopedUndemote { pinyin, word } => {
                write_back::flush(true);
                write_back::remove_scoped_demote(db_path, pinyin, word);
                write_back::remove_demoted_word(db_path, word);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::PruneUserWords {
                evicted,
                prune_ts_secs,
            } => {
                write_back::delete_user_words(db_path, evicted, *prune_ts_secs);
                let _ = write_back::save_memory_checkpoint_meta(db_path, ckpt);
            }
            MemoryOp::RecordDomainHit { .. }
            | MemoryOp::SetPhrase { .. }
            | MemoryOp::ApplyAutoPolicy { .. }
            | MemoryOp::ClearUserWords => {}
        }
    }
}

/// 将 `protocol::MemoryDelta` 映射为 [`MemoryOp`]。
///
/// `LearnWord.word` 支持 `"pinyin\tword"` 编码约定；无制表符时以空拼音防误写前缀并保留词文本。
pub fn memory_delta_to_op(delta: &MemoryDelta, at_secs: i64) -> MemoryOp {
    match delta {
        MemoryDelta::LearnWord { word, weight } => {
            if let Some((py, w)) = word.split_once('\t') {
                MemoryOp::LearnWord {
                    pinyin: py.to_string(),
                    word: w.to_string(),
                    weight: *weight,
                    ts_secs: at_secs,
                }
            } else {
                MemoryOp::LearnWord {
                    pinyin: word.clone(),
                    word: word.clone(),
                    weight: *weight,
                    ts_secs: at_secs,
                }
            }
        }
        MemoryDelta::RecordDomainHit { domain, word } => MemoryOp::RecordDomainHit {
            domain_id: u16::from(*domain),
            word: word.clone(),
        },
        MemoryDelta::LearnContextPair { prev, next } => MemoryOp::LearnContextPair {
            prev: prev.clone(),
            next: next.clone(),
            weight_cap: 20,
            per_prev_cap: 8,
        },
        MemoryDelta::PinWord { word } => MemoryOp::PinWord { word: word.clone() },
        MemoryDelta::DemoteWord { word } => MemoryOp::DemoteWord { word: word.clone() },
        MemoryDelta::DeleteUserWord { word } => MemoryOp::DeleteUserWord { word: word.clone() },
        _ => MemoryOp::ClearUserWords,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::thread;
    use std::time::Duration;

    /// 测试用唯一临时库路径：进程 ID + 原子序号。
    ///
    /// 固定路径（如 `taishen_rt_usermem_crash_recovery.db`）会让两次运行、两个测试进程，
    /// 以及 Windows 上未释放的文件句柄互相踩踏：`remove_file` 静默失败 → 旧库/WAL 被读回 →
    /// 断言拿到上次运行的频次。独一无二的路径把这类跨进程污染从根上断掉。
    fn unique_test_db(stem: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("{stem}_{}_{seq}.db", std::process::id()))
    }

    /// 确定性 SplitMix64 伪随机数生成器（零外部依赖，跨平台同序列）。
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn gen_range(&mut self, upper: usize) -> usize {
            (self.next_u64() as usize) % upper
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct QuerySnapshot {
        epoch: u64,
        hash: Hash128,
        prefix_tai: Vec<UserWordEntry>,
        prefix_ni: Vec<UserWordEntry>,
        full_taishen: Vec<(String, u32)>,
        full_range_all: Vec<(String, Vec<(String, u32)>)>,
        readings_taishen: Vec<(String, u32, i64)>,
        pinned_taishen: bool,
        demoted_bad: bool,
        scoped_pin_l_le: bool,
        phrase_ts: Option<String>,
        ctx_zhongguo: Vec<(String, u32)>,
        domain_heats: Vec<i64>,
        active_tai: usize,
        entry_count: usize,
    }

    fn capture_view_snapshot(view: &UserMemoryView, now_secs: i64) -> QuerySnapshot {
        let mut full_range_all = Vec::new();
        view.for_each_user_full(|py, words| {
            full_range_all.push((py.to_string(), words.to_vec()));
            true
        });
        QuerySnapshot {
            epoch: view.epoch(),
            hash: view.content_hash128(),
            prefix_tai: view.user_prefix_entries("tai").into_owned(),
            prefix_ni: view.user_prefix_entries("ni").into_owned(),
            full_taishen: view.user_full_entries("taishen").into_owned(),
            full_range_all,
            readings_taishen: view.user_word_readings("泰深").into_owned(),
            pinned_taishen: view.is_pinned("泰深"),
            demoted_bad: view.is_demoted("错词"),
            scoped_pin_l_le: view.is_pinned_for("l", "了"),
            phrase_ts: view.lookup_phrase("ts").map(str::to_string),
            ctx_zhongguo: view.learned_context("中国").to_vec(),
            domain_heats: view.domain_heats().to_vec(),
            active_tai: view.active_user_word_count("tai", now_secs),
            entry_count: view.user_entry_count(),
        }
    }

    fn random_op(rng: &mut SplitMix64, step_idx: usize) -> MemoryOp {
        const WORDS: &[(&str, &str)] = &[
            ("taishen", "泰深"),
            ("nihao", "你好"),
            ("taishi", "态势"),
            ("nide", "你的"),
            ("shurufa", "输入法"),
            ("cuoci", "错词"),
            ("le", "了"),
        ];
        const PHRASES: &[(&str, &str)] = &[("ts", "泰深输入法"), ("mail", "a@example.com")];
        const CONTEXTS: &[(&str, &str)] = &[
            ("中国", "人民"),
            ("中国", "北京"),
            ("泰深", "输入法"),
            ("输入", "效率"),
        ];
        let ts_secs = 1_700_000_000 + (step_idx as i64) * 17;
        match rng.gen_range(11) {
            0..=3 => {
                let (py, w) = WORDS[rng.gen_range(WORDS.len())];
                MemoryOp::LearnWord {
                    pinyin: py.to_string(),
                    word: w.to_string(),
                    weight: (rng.gen_range(3) as u16) + 1,
                    ts_secs,
                }
            }
            4 => {
                let (_, w) = WORDS[rng.gen_range(WORDS.len())];
                MemoryOp::DeleteUserWord {
                    word: w.to_string(),
                }
            }
            5 => MemoryOp::RecordDomainHit {
                domain_id: rng.gen_range(6) as u16,
                word: "泰深".to_string(),
            },
            6 => {
                let (p, n) = CONTEXTS[rng.gen_range(CONTEXTS.len())];
                MemoryOp::LearnContextPair {
                    prev: p.to_string(),
                    next: n.to_string(),
                    weight_cap: 20,
                    per_prev_cap: 8,
                }
            }
            7 => MemoryOp::PinWord {
                word: WORDS[rng.gen_range(WORDS.len())].1.to_string(),
            },
            8 => MemoryOp::DemoteWord {
                word: WORDS[rng.gen_range(WORDS.len())].1.to_string(),
            },
            9 => MemoryOp::ScopedPin {
                pinyin: "l".to_string(),
                word: "了".to_string(),
            },
            _ => {
                let (c, t) = PHRASES[rng.gen_range(PHRASES.len())];
                MemoryOp::SetPhrase {
                    code: c.to_string(),
                    text: t.to_string(),
                    is_user_explicit: true,
                }
            }
        }
    }

    /// N9 核心属性测试：注入随机线程调度、并发写回、压实与人工 WAL 抖动，
    /// 组合期间按 `memory_epoch` 钉住的视图输出必须 100% 逐位不变，且跨运行哈希链一致。
    #[test]
    fn n9_random_thread_schedule_invariance() {
        const SEEDS: &[u64] = &[
            0x01,
            0x2A,
            0xBEEF,
            0xCAFE_BABE,
            0x1234_5678,
            0x9999_0001,
            0xDEAD_C0DE,
            0x7777_8888,
        ];
        let fixed_now = 1_700_005_000i64;

        for &seed in SEEDS {
            let mut rng = SplitMix64::new(seed);
            let setup_ops: Vec<MemoryOp> = (0..24).map(|i| random_op(&mut rng, i)).collect();
            let background_ops: Vec<MemoryOp> = (24..120).map(|i| random_op(&mut rng, i)).collect();

            // 1. 单线程参考基线
            let ref_mem = UserMemory::new_in_memory();
            ref_mem.reset_domain_heat(vec![0, 1, 0, 1, 0, 0]);
            ref_mem.apply_ops(&setup_ops);
            let mut edit_ref = EditState::default();
            let ref_pin = CompositionEpochGuard::pin_on_start(&ref_mem, &mut edit_ref);
            let expected_pinned_epoch = edit_ref.memory_epoch;
            let expected_snap = capture_view_snapshot(&ref_pin, fixed_now);

            // 验证单线程下即使继续写入 96 条并压实，已钉住的 epoch 仍纹丝不动
            ref_mem.apply_ops(&background_ops);
            ref_mem.compact_overlay();
            assert_eq!(
                capture_view_snapshot(&ref_pin, fixed_now),
                expected_snap,
                "单线程叠加/压实不得污染已钉住 epoch（seed={seed}）"
            );
            let expected_final_epoch = ref_mem.current_epoch();
            let expected_final_hash = ref_mem.current_hash();
            let expected_final_snap = capture_view_snapshot(&ref_mem.latest_view(), fixed_now);
            drop(ref_pin);

            // 2. 对抗性多线程随机调度 + 异步 WAL 延迟抖动
            let wal_file = std::env::temp_dir().join(format!(
                "taishen_n9_sched_seed_{seed:x}_{}.mwal",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&wal_file);

            let conc_mem = Arc::new(UserMemory::new_in_memory());
            conc_mem.reset_domain_heat(vec![0, 1, 0, 1, 0, 0]);
            conc_mem
                .attach_standalone_wal(wal_file.clone())
                .expect("挂接测试 WAL");
            conc_mem.set_wal_artificial_delay_us(50);
            conc_mem.apply_ops(&setup_ops);

            let mut edit_conc = EditState::default();
            let pinned = CompositionEpochGuard::pin_on_start(&conc_mem, &mut edit_conc);
            assert_eq!(edit_conc.memory_epoch, expected_pinned_epoch);

            let stop_flag = Arc::new(AtomicBool::new(false));
            let barrier = Arc::new(Barrier::new(4));

            // 线程 A：按确定序列依次施加后台变更，同时注入随机 yield / 抖动
            let mem_w = Arc::clone(&conc_mem);
            let bar_w = Arc::clone(&barrier);
            let bg_ops_clone = background_ops.clone();
            let writer_thread = thread::spawn(move || {
                let mut trng = SplitMix64::new(seed ^ 0xAAAA_1111);
                bar_w.wait();
                for op in bg_ops_clone {
                    if trng.gen_range(3) == 0 {
                        thread::yield_now();
                    }
                    mem_w.apply_op(op);
                    if trng.gen_range(7) == 0 {
                        thread::sleep(Duration::from_micros((trng.gen_range(40) as u64) + 1));
                    }
                }
            });

            // 线程 B：高频抢占式压实与 WAL flush 扰动
            let mem_c = Arc::clone(&conc_mem);
            let bar_c = Arc::clone(&barrier);
            let stop_c = Arc::clone(&stop_flag);
            let compactor_thread = thread::spawn(move || {
                let mut trng = SplitMix64::new(seed ^ 0xBBBB_2222);
                bar_c.wait();
                while !stop_c.load(Ordering::Acquire) {
                    if trng.gen_range(2) == 0 {
                        mem_c.compact_overlay();
                    } else {
                        let _ = mem_c.flush_wal();
                    }
                    thread::yield_now();
                }
            });

            // 线程 C：高频并发只读视图拉取扰动
            let mem_r = Arc::clone(&conc_mem);
            let bar_r = Arc::clone(&barrier);
            let stop_r = Arc::clone(&stop_flag);
            let reader_thread = thread::spawn(move || {
                bar_r.wait();
                while !stop_r.load(Ordering::Acquire) {
                    let v = mem_r.latest_view();
                    let _ = v.user_prefix_entries("tai");
                    let _ = v.content_hash128();
                    thread::yield_now();
                }
            });

            // 主组合线程：在随机调度风暴期间反复查询已钉住的 epoch，断言输出 100% 逐位一致
            barrier.wait();
            let mut main_rng = SplitMix64::new(seed ^ 0xCCCC_3333);
            for _ in 0..40 {
                let snap_via_guard = capture_view_snapshot(&pinned, fixed_now);
                assert_eq!(
                    snap_via_guard, expected_snap,
                    "N9 违规：随机线程调度期间 pinned 视图发生漂移（seed={seed}）"
                );
                let snap_via_lookup = capture_view_snapshot(
                    &conc_mem
                        .view_at(expected_pinned_epoch)
                        .expect("已钉住 epoch 绝不可被 GC 回收"),
                    fixed_now,
                );
                assert_eq!(
                    snap_via_lookup, expected_snap,
                    "N9 违规：view_at(pinned_epoch) 发生漂移（seed={seed}）"
                );
                if main_rng.gen_range(2) == 0 {
                    thread::yield_now();
                } else {
                    thread::sleep(Duration::from_micros(25));
                }
            }

            writer_thread.join().expect("写线程不应 panic");
            stop_flag.store(true, Ordering::Release);
            compactor_thread.join().expect("压实线程不应 panic");
            reader_thread.join().expect("读线程不应 panic");

            // 组合结束边界：释放旧 pin 并推进 memory_epoch，断言最终状态与单线程参考 100% 逐位等价
            drop(pinned);
            let next_ep = CompositionEpochGuard::advance_on_boundary(&conc_mem, &mut edit_conc);
            assert_eq!(next_ep, expected_final_epoch);
            assert_eq!(conc_mem.current_hash(), expected_final_hash);
            assert_eq!(
                capture_view_snapshot(&conc_mem.latest_view(), fixed_now),
                expected_final_snap
            );

            conc_mem.set_wal_artificial_delay_us(0);
            conc_mem.flush_wal().expect("WAL flush");
            conc_mem.close();
            let _ = std::fs::remove_file(&wal_file);
        }
    }

    #[test]
    fn n9_wall_clock_independence() {
        let m1 = UserMemory::new_in_memory();
        let m2 = UserMemory::new_in_memory();
        let op = MemoryOp::LearnWord {
            pinyin: "taishen".to_string(),
            word: "泰深".to_string(),
            weight: 3,
            ts_secs: 1_700_000_000,
        };
        m1.apply_op(op.clone());
        thread::sleep(Duration::from_millis(25));
        m2.apply_op(op);

        let v1 = m1.latest_view();
        let v2 = m2.latest_view();
        assert_eq!(v1.epoch(), v2.epoch());
        assert_eq!(v1.content_hash128(), v2.content_hash128());
        assert_eq!(
            capture_view_snapshot(&v1, 1_700_000_100),
            capture_view_snapshot(&v2, 1_700_000_100)
        );
        // 显式注入 60 天后的 Tick 时间戳，单次/低频衰减应确定性下降
        let s_now = effective_user_decay(1, 1_700_000_000, 1_700_000_100);
        let s_old = effective_user_decay(1, 1_700_000_000, 1_700_000_000 + 60 * 86400);
        assert!(s_now.1 > s_old.1);
        assert!(is_user_active(1, 1_700_000_000, 1_700_000_100));
        assert!(!is_user_active(
            1,
            1_700_000_000,
            1_700_000_000 + 60 * 86400
        ));
    }

    #[test]
    fn n10_user_explicit_always_overrides_auto_policy() {
        let mem = UserMemory::new_in_memory();
        // 1. 用户显式 Pin 后，自动 Demote 不得生效
        mem.apply_op(MemoryOp::PinWord {
            word: "泰深".to_string(),
        });
        mem.apply_op(MemoryOp::ApplyAutoPolicy {
            word: "泰深".to_string(),
            kind: AutoPolicyKind::Demote,
        });
        let v1 = mem.latest_view();
        assert!(v1.is_pinned("泰深"));
        assert!(!v1.is_demoted("泰深"));
        assert_eq!(
            v1.auto_policy("泰深"),
            None,
            "N10: 自动策略不得覆写显式 Pin"
        );

        // 2. 先有自动 Boost，用户显式 Demote 立即压倒并屏蔽自动策略
        mem.apply_op(MemoryOp::ApplyAutoPolicy {
            word: "误词".to_string(),
            kind: AutoPolicyKind::Boost,
        });
        assert_eq!(
            mem.latest_view().auto_policy("误词"),
            Some(AutoPolicyKind::Boost)
        );
        mem.apply_op(MemoryOp::DemoteWord {
            word: "误词".to_string(),
        });
        let v2 = mem.latest_view();
        assert!(v2.is_demoted("误词"));
        assert_eq!(
            v2.auto_policy("误词"),
            None,
            "N10: 显式 Demote 必须压倒先前自动策略"
        );

        // 3. 用户显式删除后，自动策略不得复活该词
        mem.apply_op(MemoryOp::LearnWord {
            pinyin: "cuoci".to_string(),
            word: "错词".to_string(),
            weight: 2,
            ts_secs: 100,
        });
        mem.apply_op(MemoryOp::DeleteUserWord {
            word: "错词".to_string(),
        });
        mem.apply_op(MemoryOp::ApplyAutoPolicy {
            word: "错词".to_string(),
            kind: AutoPolicyKind::Boost,
        });
        let v3 = mem.latest_view();
        assert!(!v3.is_user_word("错词"));
        assert_eq!(
            v3.auto_policy("错词"),
            None,
            "N10: 显式删除墓碑后自动策略不得生效"
        );

        // 4. 压实后 N10 不变量仍严格保持
        mem.compact_overlay();
        let v4 = mem.latest_view();
        assert!(v4.is_pinned("泰深"));
        assert!(v4.is_demoted("误词"));
        assert_eq!(v4.auto_policy("泰深"), None);
        assert_eq!(v4.auto_policy("误词"), None);
        assert_eq!(v4.auto_policy("错词"), None);
    }

    #[test]
    fn n11_secure_mode_drops_all_memory_deltas() {
        let mem = UserMemory::new_in_memory();
        let h0 = mem.current_hash();
        let e0 = mem.current_epoch();
        let deltas = vec![
            MemoryDelta::LearnWord {
                word: "mima\t密码".to_string(),
                weight: 5,
            },
            MemoryDelta::PinWord {
                word: "秘密".to_string(),
            },
            MemoryDelta::LearnContextPair {
                prev: "账号".to_string(),
                next: "密码".to_string(),
            },
        ];
        let e1 = mem.apply_deltas_guarded(true, &deltas, 1_700_000_000);
        assert_eq!(e1, e0, "N11: secure=true 不得推进 epoch");
        assert_eq!(mem.current_hash(), h0, "N11: secure=true 不得改变哈希链");
        let v = mem.latest_view();
        assert!(!v.is_user_word("密码"));
        assert!(!v.is_pinned("秘密"));
        assert!(v.learned_context("账号").is_empty());

        // 非安全模式下正常写入
        let e2 = mem.apply_deltas_guarded(false, &deltas, 1_700_000_000);
        assert_eq!(e2, e0 + 3);
        assert_ne!(mem.current_hash(), h0);
        let v2 = mem.latest_view();
        assert!(v2.is_user_word("密码"));
        assert!(v2.is_pinned("秘密"));
        assert_eq!(v2.learned_context("账号"), &[("密码".to_string(), 1)]);
    }

    #[test]
    fn sqlite_wal_crash_recovery_and_checkpoint_no_double_count() {
        let _g = write_back::TEST_WRITE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        write_back::close();

        let db = unique_test_db("taishen_rt_usermem_crash_recovery");
        let wal = wal_path_for_db(&db);
        for p in [
            db.clone(),
            db.with_extension("db-wal"),
            db.with_extension("db-shm"),
            wal.clone(),
        ] {
            let _ = std::fs::remove_file(p);
        }

        // 阶段 1：写入 3 条学词，仅刷新 WAL，不刷 SQLite（模拟进程崩溃前 SQLite 写回缓冲丢失）
        let (expected_epoch, expected_hash) = {
            let mem = UserMemory::open_sqlite(&db, InitialExtractors::default());
            mem.apply_op(MemoryOp::LearnWord {
                pinyin: "taishen".to_string(),
                word: "泰深".to_string(),
                weight: 2,
                ts_secs: 1000,
            });
            mem.apply_op(MemoryOp::LearnWord {
                pinyin: "taishen".to_string(),
                word: "泰深".to_string(),
                weight: 1,
                ts_secs: 1005,
            });
            mem.apply_op(MemoryOp::PinWord {
                word: "泰深".to_string(),
            });
            mem.flush_wal().expect("flush WAL");
            assert_eq!(mem.wal_written_count(), 3);
            let res = (mem.current_epoch(), mem.current_hash());
            mem.close();
            res
        };
        // 模拟崩溃回退 SQLite 到初始 epoch=0（清除表与检查点 meta），只保留 .mwal
        write_back::close();
        {
            let conn = write_back::open_user_db(&db).expect("打开测试库");
            let _ = conn.execute("DELETE FROM user_dict", []);
            let _ = conn.execute("DELETE FROM pin_words", []);
        }
        write_back::clear_memory_checkpoint_meta(&db);

        // 阶段 2：重新打开，应从 .mwal 完整恢复全部 3 条记录与精确哈希链
        let recovered = UserMemory::open_sqlite(&db, InitialExtractors::default());
        assert_eq!(recovered.current_epoch(), expected_epoch);
        assert_eq!(recovered.current_hash(), expected_hash);
        let rv = recovered.latest_view();
        assert_eq!(
            rv.user_full_entries("taishen").as_ref(),
            &[("泰深".to_string(), 3)]
        );
        assert!(rv.is_pinned("泰深"));

        // 阶段 3：执行 checkpoint（落盘 SQLite + 写入 meta + 截断 WAL），再重开不得重复累加
        recovered.checkpoint().expect("checkpoint 应成功");
        recovered.close();
        write_back::close();

        let reopened = UserMemory::open_sqlite(&db, InitialExtractors::default());
        assert_eq!(reopened.current_epoch(), expected_epoch);
        assert_eq!(reopened.current_hash(), expected_hash);
        let rov = reopened.latest_view();
        assert_eq!(
            rov.user_full_entries("taishen").as_ref(),
            &[("泰深".to_string(), 3)],
            "checkpoint 后重开严禁重复累加词频"
        );
        assert!(rov.is_pinned("泰深"));
        reopened.close();
        write_back::close();

        for p in [
            db.clone(),
            db.with_extension("db-wal"),
            db.with_extension("db-shm"),
            wal,
        ] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn reset_domain_heat_keeps_wal_epoch_continuous_across_crash() {
        let _g = write_back::TEST_WRITE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        write_back::close();

        let db = unique_test_db("taishen_rt_usermem_domain_rebase");
        let wal = wal_path_for_db(&db);
        for p in [
            db.clone(),
            db.with_extension("db-wal"),
            db.with_extension("db-shm"),
            wal.clone(),
        ] {
            let _ = std::fs::remove_file(p);
        }

        // 阶段 1：学习一条词并 checkpoint，使 meta 与 SQLite 数据对齐
        {
            let mem = UserMemory::open_sqlite(&db, InitialExtractors::default());
            mem.apply_op(MemoryOp::LearnWord {
                pinyin: "taishen".to_string(),
                word: "泰深".to_string(),
                weight: 1,
                ts_secs: 1000,
            });
            mem.checkpoint().expect("首次 checkpoint 应成功");
            mem.close();
            write_back::close();
        }

        // 阶段 2：模拟域词库异步加载（reset_domain_heat）后再学一条词，崩溃前只 flush WAL
        let (expected_epoch, expected_hash) = {
            let mem = UserMemory::open_sqlite(&db, InitialExtractors::default());
            mem.reset_domain_heat(vec![1, 2, 3]);
            mem.apply_op(MemoryOp::LearnWord {
                pinyin: "nihao".to_string(),
                word: "你好".to_string(),
                weight: 1,
                ts_secs: 1010,
            });
            mem.flush_wal().expect("flush WAL");
            let res = (mem.current_epoch(), mem.current_hash());
            // 崩溃语义：只关 WAL，不写 checkpoint meta
            mem.close();
            write_back::close();
            res
        };

        // 阶段 3：重放必须成功，WAL 不得被删除或转存为 .corrupt
        let recovered = UserMemory::open_sqlite(&db, InitialExtractors::default());
        assert_eq!(
            recovered.current_epoch(),
            expected_epoch,
            "域热度重定基准后 epoch 必须连续"
        );
        assert_eq!(recovered.current_hash(), expected_hash);
        let rv = recovered.latest_view();
        assert_eq!(
            rv.user_full_entries("nihao").as_ref(),
            &[("你好".to_string(), 1)],
            "域热度重定基准后崩溃，未落盘的学词增量必须可重放"
        );
        assert!(wal.exists(), "重放成功后 .mwal 不得被删除或转存");
        let dir = std::env::temp_dir();
        let db_name = db
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let corrupt: Vec<String> = std::fs::read_dir(&dir)
            .expect("读取临时目录")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&db_name) && n.contains(".corrupt-"))
            .collect();
        assert!(
            corrupt.is_empty(),
            "不应产生 .corrupt 转存文件: {corrupt:?}"
        );

        recovered.close();
        write_back::close();
        for p in [
            db.clone(),
            db.with_extension("db-wal"),
            db.with_extension("db-shm"),
            wal,
        ] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn delete_then_relearn_resets_base_frequency_without_leaking_old_count() {
        let mem = UserMemory::new_in_memory();
        mem.apply_op(MemoryOp::LearnWord {
            pinyin: "nihao".to_string(),
            word: "你好".to_string(),
            weight: 10,
            ts_secs: 100,
        });
        mem.compact_overlay();
        assert_eq!(
            mem.latest_view().user_full_entries("nihao").as_ref(),
            &[("你好".to_string(), 10)]
        );
        let pin_before_del = mem.pin_latest();

        mem.apply_op(MemoryOp::DeleteUserWord {
            word: "你好".to_string(),
        });
        assert!(!mem.latest_view().is_user_word("你好"));
        assert!(mem.latest_view().user_full_entries("nihao").is_empty());

        mem.apply_op(MemoryOp::LearnWord {
            pinyin: "nihao".to_string(),
            word: "你好".to_string(),
            weight: 1,
            ts_secs: 200,
        });
        assert_eq!(
            mem.latest_view().user_full_entries("nihao").as_ref(),
            &[("你好".to_string(), 1)],
            "删除后重学不得把已删基线频次 10 复活叠加"
        );
        // 删除前的 pinned 视图仍应看到旧频次 10
        assert_eq!(
            pin_before_del.user_full_entries("nihao").as_ref(),
            &[("你好".to_string(), 10)]
        );
    }

    #[test]
    fn sqlite_auto_flush_mid_wal_crash_recovery_exact() {
        let _g = write_back::TEST_WRITE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        write_back::close();

        let db = unique_test_db("taishen_rt_usermem_mid_flush_crash");
        let wal = wal_path_for_db(&db);
        for p in [
            db.clone(),
            db.with_extension("db-wal"),
            db.with_extension("db-shm"),
            wal.clone(),
        ] {
            let _ = std::fs::remove_file(p);
        }

        // 连续写入 25 条 LearnWord：前 20 条会触发 write_back 自动批量落盘并原子写入 checkpoint(epoch=20)，
        // 后 5 条仅落入 .mwal 尚未刷入 SQLite；若此时进程异常退出（丢弃内存 write_back 队列）：
        let (expected_epoch, expected_hash) = {
            let mem = UserMemory::open_sqlite(&db, InitialExtractors::default());
            for i in 1..=25u32 {
                mem.apply_op(MemoryOp::LearnWord {
                    pinyin: "taishen".to_string(),
                    word: "泰深".to_string(),
                    weight: 1,
                    ts_secs: 2000 + i64::from(i),
                });
            }
            mem.flush_wal().expect("WAL flush");
            assert_eq!(write_back::pending_count(), 5, "第 21..25 条应仍在待写缓冲");
            let res = (mem.current_epoch(), mem.current_hash());
            mem.close();
            res
        };

        // 模拟崩溃丢弃第 21..25 条未刷 SQLite 队列（先回滚 DB 中尚未写入的后 5 条）
        {
            // 用直接 SQL 把 user_dict 维持在自动落盘的第 20 条状态，清空缓冲队列
            write_back::close();
            let conn = write_back::open_user_db(&db).expect("打开测试库");
            let _ = conn.execute(
                "UPDATE user_dict SET frequency = 20, last_used = 2020 WHERE pinyin='taishen' AND word='泰深'",
                [],
            );
            // 取 WAL 第 20 条的真实 next_hash 作为自动落盘锚点
            let report = crate::wal::replay_wal(&wal, 0, genesis_memory_hash()).expect("读取 WAL");
            assert_eq!(report.entries.len(), 25);
            let e20 = &report.entries[19];
            assert_eq!(e20.epoch, 20);
            drop(conn);
            write_back::save_memory_checkpoint_meta(
                &db,
                MemoryCheckpointMeta {
                    epoch: 20,
                    hash: e20.next_hash,
                },
            )
            .expect("写入第 20 条检查点");
        }

        // 重开必须跳过已落盘的 1..=20，精确重放 21..=25，总频次严格等于 25 且哈希链逐位一致
        let recovered = UserMemory::open_sqlite(&db, InitialExtractors::default());
        assert_eq!(recovered.current_epoch(), expected_epoch);
        assert_eq!(recovered.current_hash(), expected_hash);
        assert_eq!(
            recovered
                .latest_view()
                .user_full_entries("taishen")
                .as_ref(),
            &[("泰深".to_string(), 25)],
            "自动批量落盘 + 尾部 WAL 崩溃恢复必须严格精确（既不丢也不重算）"
        );
        recovered.close();
        write_back::close();

        for p in [
            db.clone(),
            db.with_extension("db-wal"),
            db.with_extension("db-shm"),
            wal,
        ] {
            let _ = std::fs::remove_file(p);
        }
    }
}
