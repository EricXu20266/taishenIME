//! `#![no_std] + alloc` 词库只读召回与归约事实适配器（消费 `&dyn LexiconSnapshot` + `&dyn MemoryView`）。
//!
//! 约束：
//! - 零 `std`、零 `unsafe`、零 `HashMap`/`HashSet`、零浮点、零墙钟（全部时间由 `now_secs` 注入）。
//! - 与生产 `Dictionary` 的 `query_with_split_meta` / `batch_word_facts` / `completion_candidates_meta`
//!   / `query_short_meta` / `query_abbrev_full_meta` / `query_mixed_meta` / `span_candidates` /
//!   `abbrev_span_candidates_with_mask` / `pure_initial_span_candidates` / `leading_common_word` /
//!   `phrase_group_guess` 严格同语义、同词序。

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use dict::{
    ComboMetaEntry, LM_Q_ONE, LexiconEntry, LexiconSnapshot, RangeAction, WordEntry, is_hot_domain,
};

use crate::memory::{MemoryView, MemoryWordEntry};
use crate::{correction, pinyin, trad};

/// 用户词在整句格子里的折算词频。
pub const USER_LAYER_FREQ: u32 = 3000;
/// 常用词表里有、系统词库里查不到词频的词条兜底值。
pub const COMMON_UNKNOWN_FREQ: u32 = 2500;
/// 混拼段最大长度。
pub const ABBREV_SEG_MAX_LEN: usize = 8;
const ABBREV_TABLE_SCAN_LIMIT: usize = 3000;
const ABBREV_SEG_SCAN_LIMIT: usize = 4000;
const MAX_DOMAIN_PER_QUERY: usize = 60;

// ─── Q20 定点常数（1.0 = 1 << 20 = 1_048_576） ───
pub const Q_ONE: i64 = LM_Q_ONE;
const LN_RAW_TOTAL_Q20: i64 = 18_815_648; // round(17.944 * 2^20)
const SPAN_LM_OFFSET_Q20: i64 = 1_258_291; // round(1.2 * 2^20)
const SPAN_COMMON_RANK_BONUS_Q20: i64 = 2_306_867; // round(2.2 * 2^20)
const COMMON_MULTI_BASE_Q20: i64 = 1_258_291; // round(1.2 * 2^20)
const COMMON_MULTI_BONUS_Q20: i64 = 1_572_864; // round(1.5 * 2^20)
const DOMAIN_HEAT_BONUS_CAP_Q20: i64 = 1_572_864; // round(1.5 * 2^20)

/// `min(1.2, 0.38 * ln(1 + h))` 的 Q20 精确查表（`h = 0..=64`，与 `DOMAIN_HEAT_CAP = 64` 对齐）。
const HEAT_BONUS_Q20: [i64; 65] = [
    0, 276_191, 437_752, 552_381, 641_295, 713_942, 775_365, 828_572, 875_504, 917_485, 955_463,
    990_133, 1_022_027, 1_051_556, 1_079_047, 1_104_763, 1_128_919, 1_151_694, 1_173_238,
    1_193_676, 1_213_117, 1_231_653, 1_249_366, 1_258_291, 1_258_291, 1_258_291, 1_258_291,
    1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291,
    1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291,
    1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291,
    1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291,
    1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291, 1_258_291,
];

/// 四舍五入有理数缩放（`val * num / den`，`i128` 中间计算永不溢出）。
#[inline]
pub fn scale_ratio_i64(val: i64, num: i64, den: i64) -> i64 {
    if den == 0 {
        return 0;
    }
    let prod = i128::from(val) * i128::from(num);
    let d = i128::from(den);
    let rounded = if prod >= 0 {
        (prod + d / 2) / d
    } else {
        (prod - d / 2) / d
    };
    rounded.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// 纯整数计算 `coeff_q20 * exp(-rank / decay_den)`（复用 `rescore::exp_neg_q16_to_q30`，误差 `< 3e-7`）。
#[inline]
pub fn exp_decay_bonus_q20(rank: u32, decay_den: u64, coeff_q20: i64) -> i64 {
    let x_q16 = (u64::from(rank).saturating_mul(65_536) + decay_den / 2) / decay_den;
    if x_q16 >= (20 << 16) {
        return 0;
    }
    let exp_q30 = rescore::exp_neg_q16_to_q30(-(x_q16 as i32));
    let prod = i128::from(coeff_q20) * i128::from(exp_q30);
    ((prod + (1i128 << 29)) >> 30) as i64
}

/// 将系统词频 `freq` 还原为自然对数一元概率 `freq / 365.0 - 17.944`（Q20 定点）。
#[inline]
pub fn sys_uni_q20(freq: u32) -> i64 {
    ((i64::from(freq) << 20) + 182) / 365 - LN_RAW_TOTAL_Q20
}

/// 批量归约事实（与 `engine/src/dictionary/mod.rs::WordFact` 严格同构）。
#[derive(Debug, Clone, Copy)]
pub struct WordFact {
    pub is_user: bool,
    pub user_active: bool,
    pub user_decay_score: u32,
    pub is_common: bool,
    pub common_order: Option<u32>,
    pub exact_freq: Option<u32>,
    pub user_freq: u32,
    pub sys_freq: Option<u32>,
    pub in_prefix_common: bool,
    pub valid_single_reading: bool,
}

impl Default for WordFact {
    fn default() -> Self {
        Self {
            is_user: false,
            user_active: false,
            user_decay_score: 0,
            is_common: false,
            common_order: None,
            exact_freq: None,
            user_freq: 0,
            sys_freq: None,
            in_prefix_common: false,
            valid_single_reading: true,
        }
    }
}

/// 领域热度 + 前台应用上下文对多字词的先验加分（Q20 nats，上限 1.5；零配置基线下恒为 0）。
pub fn domain_context_bonus_q20(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    word: &str,
) -> i64 {
    let has_app = memory.has_active_app_domain();
    if (!memory.has_active_domain_heat() && !has_app)
        || dict.domain_count() == 0
        || word.chars().count() < 2
    {
        return 0;
    }
    let Some(id) = dict.word_domain(word) else {
        return 0;
    };
    let Some(domain_name) = dict.domain_name(id) else {
        return 0;
    };
    let heat = memory.domain_heat(id);
    let base_heat = i64::from(is_hot_domain(domain_name));
    let active_hits = heat.saturating_sub(base_heat).max(0) as usize;
    let heat_bonus = HEAT_BONUS_Q20[active_hits.min(64)];
    let app_bonus = if has_app {
        memory.app_domain_bonus_q20(domain_name)
    } else {
        0
    };
    heat_bonus
        .saturating_add(app_bonus)
        .min(DOMAIN_HEAT_BONUS_CAP_Q20)
}

/// 某前缀的「精确匹配活跃用户词」数量（短语插入点计算用）。
pub fn user_word_count(memory: &dyn MemoryView, now_secs: i64, prefix: &str) -> usize {
    let key = pinyin::normalize_v(&prefix.to_lowercase());
    let mut entries = Vec::new();
    memory.user_prefix_entries(&key, &mut entries);
    entries
        .iter()
        .filter(|e| {
            e.pinyin_len == key.len() && memory.user_decay_eval(e.freq, e.last_used, now_secs).0
        })
        .count()
}

/// 按领域热度和词长排序并去重追加到 `WordEntry` 结果集。
fn push_domain_sorted_meta<'a>(
    memory: &dyn MemoryView,
    result: &mut Vec<WordEntry>,
    seen: &mut BTreeSet<&'a str>,
    entries: &[&'a LexiconEntry],
    key_len: usize,
    exact_key: Option<&Arc<str>>,
) {
    let slice = &entries[..entries.len().min(MAX_DOMAIN_PER_QUERY)];
    let mut indexed: Vec<(usize, &'a LexiconEntry)> = slice.iter().copied().enumerate().collect();
    indexed.sort_by(|&(ai, ea), &(bi, eb)| {
        let ca = ea.word.chars().count();
        let cb = eb.word.chars().count();
        let a_exact = ca == key_len;
        let b_exact = cb == key_len;
        let ha = memory.domain_heat(ea.freq as usize);
        let hb = memory.domain_heat(eb.freq as usize);
        b_exact
            .cmp(&a_exact)
            .then(ca.cmp(&cb))
            .then(hb.cmp(&ha))
            .then(ai.cmp(&bi))
    });
    for (_, e) in indexed {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: exact_key.cloned(),
                pinyin_len: e.pinyin_len,
                freq: 0,
                layer: 4,
            });
        }
    }
}

/// 与 `Dictionary::query_with_split_meta` 严格同语义、同词序。
pub fn query_with_split_meta(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    pinyin_prefix: &str,
) -> (Vec<WordEntry>, usize) {
    let key = pinyin::normalize_v(&pinyin_prefix.to_lowercase());
    let key_len = key.len();
    let key_arc: Arc<str> = Arc::from(key.as_str());
    let mut result: Vec<WordEntry> = Vec::new();

    let mut user_entries: Vec<MemoryWordEntry> = Vec::new();
    memory.user_prefix_entries(&key, &mut user_entries);
    let mut common_entries: Vec<LexiconEntry> = Vec::new();
    dict.lookup_common_prefix(&key, &mut common_entries);
    let mut sys_entries: Vec<LexiconEntry> = Vec::new();
    dict.lookup_prefix(&key, &mut sys_entries);
    let mut dom_entries: Vec<LexiconEntry> = Vec::new();
    dict.lookup_domain_prefix(&key, &mut dom_entries);

    let mut seen: BTreeSet<&str> = BTreeSet::new();

    // 第一层：精确匹配（pinyin_len == key_len）
    if !user_entries.is_empty() {
        let mut active: Vec<(&MemoryWordEntry, u32)> = user_entries
            .iter()
            .filter_map(|e| {
                if e.pinyin_len != key_len {
                    return None;
                }
                let (is_act, score) = memory.user_decay_eval(e.freq, e.last_used, now_secs);
                is_act.then_some((e, score))
            })
            .collect();
        active.sort_by(|a, b| {
            b.1
                .cmp(&a.1)
                .then_with(|| b.0.freq.cmp(&a.0.freq))
                .then_with(|| a.0.word.cmp(&b.0.word))
        });
        for (e, _) in active {
            if seen.insert(e.word.as_str()) {
                result.push(WordEntry {
                    word: e.word.clone(),
                    pinyin: Some(Arc::clone(&key_arc)),
                    pinyin_len: e.pinyin_len,
                    freq: e.freq,
                    layer: 0,
                });
            }
        }
    }
    for e in common_entries.iter().filter(|e| e.pinyin_len == key_len) {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: Some(Arc::clone(&key_arc)),
                pinyin_len: e.pinyin_len,
                freq: 0,
                layer: 1,
            });
        }
    }
    for e in user_entries.iter().filter(|e| {
        e.pinyin_len == key_len && !memory.user_decay_eval(e.freq, e.last_used, now_secs).0
    }) {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: Some(Arc::clone(&key_arc)),
                pinyin_len: e.pinyin_len,
                freq: e.freq,
                layer: 2,
            });
        }
    }
    for e in sys_entries.iter().filter(|e| e.pinyin_len == key_len) {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: Some(Arc::clone(&key_arc)),
                pinyin_len: e.pinyin_len,
                freq: e.freq,
                layer: 3,
            });
        }
    }
    if !dom_entries.is_empty() {
        let exact: Vec<&LexiconEntry> = dom_entries
            .iter()
            .filter(|e| e.pinyin_len == key_len)
            .take(60)
            .collect();
        push_domain_sorted_meta(
            memory,
            &mut result,
            &mut seen,
            &exact,
            key_len,
            Some(&key_arc),
        );
    }

    let exact_len = result.len();

    // 第二层：前缀扩展（pinyin_len != key_len）
    if !user_entries.is_empty() {
        let mut active: Vec<(&MemoryWordEntry, u32)> = user_entries
            .iter()
            .filter_map(|e| {
                if e.pinyin_len == key_len {
                    return None;
                }
                let (is_act, score) = memory.user_decay_eval(e.freq, e.last_used, now_secs);
                is_act.then_some((e, score))
            })
            .collect();
        active.sort_by(|a, b| {
            b.1
                .cmp(&a.1)
                .then_with(|| b.0.freq.cmp(&a.0.freq))
                .then_with(|| a.0.word.cmp(&b.0.word))
        });
        for (e, _) in active {
            if seen.insert(e.word.as_str()) {
                result.push(WordEntry {
                    word: e.word.clone(),
                    pinyin: None,
                    pinyin_len: e.pinyin_len,
                    freq: e.freq,
                    layer: 0,
                });
            }
        }
    }
    for e in common_entries.iter().filter(|e| e.pinyin_len != key_len) {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: None,
                pinyin_len: e.pinyin_len,
                freq: 0,
                layer: 1,
            });
        }
    }
    for e in user_entries.iter().filter(|e| {
        e.pinyin_len != key_len && !memory.user_decay_eval(e.freq, e.last_used, now_secs).0
    }) {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: None,
                pinyin_len: e.pinyin_len,
                freq: e.freq,
                layer: 2,
            });
        }
    }
    for e in sys_entries.iter().filter(|e| e.pinyin_len != key_len) {
        if seen.insert(e.word.as_str()) {
            result.push(WordEntry {
                word: e.word.clone(),
                pinyin: None,
                pinyin_len: e.pinyin_len,
                freq: e.freq,
                layer: 3,
            });
        }
    }
    if !dom_entries.is_empty() {
        let rest: Vec<&LexiconEntry> = dom_entries
            .iter()
            .filter(|e| e.pinyin_len != key_len)
            .take(60)
            .collect();
        push_domain_sorted_meta(memory, &mut result, &mut seen, &rest, key_len, None);
    }

    (result, exact_len)
}

/// 繁体词库带元数据查询。
pub fn query_trad_meta(dict: &dyn LexiconSnapshot, key: &str) -> Vec<WordEntry> {
    let norm = pinyin::normalize_v(&key.to_lowercase());
    let mut out = Vec::new();
    dict.lookup_trad_meta(&norm, &mut out);
    out
}

/// 校验输入键是否合法匹配某用户词完整拼音。
fn input_matches_reading(input_key: &str, full_py: &str) -> bool {
    if input_key.is_empty() || full_py.is_empty() {
        return false;
    }
    if full_py.starts_with(input_key) {
        return true;
    }
    let initials = pinyin::to_initial_string(full_py);
    if !initials.is_empty() && initials.starts_with(input_key) {
        return true;
    }
    let syls = split_into_syllables_strict(full_py);
    if syls.len() < 2 || syls.concat() != full_py {
        return false;
    }
    let ib = input_key.as_bytes();
    let n = ib.len();
    let mut reachable = vec![false; n + 1];
    reachable[0] = true;
    for syl in &syls {
        let sb = syl.as_bytes();
        let mut next = vec![false; n + 1];
        for pos in 0..n {
            if !reachable[pos] {
                continue;
            }
            let max_take = sb.len().min(n - pos);
            for take in 1..=max_take {
                if ib[pos..pos + take] == sb[..take] {
                    next[pos + take] = true;
                } else {
                    break;
                }
            }
        }
        if next[n] {
            return true;
        }
        reachable = next;
    }
    false
}

fn split_into_syllables_strict(input: &str) -> Vec<String> {
    let mut buf = [""; 16];
    if let Some(n) = pinyin::split_syllables_into(input, &mut buf) {
        return buf[..n].iter().map(|s| (*s).to_string()).collect();
    }
    if input.len() <= 16 {
        return Vec::new();
    }
    pinyin::split_syllables_slices(input)
        .map(|v| v.into_iter().map(str::to_string).collect())
        .unwrap_or_default()
}

/// 批量归约事实查询（与 `Dictionary::batch_word_facts` 严格等价）。
pub fn batch_word_facts(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    norm_input: &str,
    items: &[(&str, Option<&str>)],
) -> Vec<WordFact> {
    let mut input_user_vec = Vec::new();
    memory.user_prefix_entries(norm_input, &mut input_user_vec);
    let input_user = (!input_user_vec.is_empty()).then_some(input_user_vec.as_slice());

    let mut input_user_short_vec = Vec::new();
    memory.user_short_entries(norm_input, &mut input_user_short_vec);
    let input_user_short =
        (!input_user_short_vec.is_empty()).then_some(input_user_short_vec.as_slice());

    let mut input_user_short_full_vec = Vec::new();
    memory.user_short_full_entries(norm_input, &mut input_user_short_full_vec);
    let input_user_short_full =
        (!input_user_short_full_vec.is_empty()).then_some(input_user_short_full_vec.as_slice());

    let mut input_prefix_common_vec = Vec::new();
    dict.lookup_common_prefix(norm_input, &mut input_prefix_common_vec);
    let input_prefix_common =
        (!input_prefix_common_vec.is_empty()).then_some(input_prefix_common_vec.as_slice());

    let is_complete_input = pinyin::is_complete_pinyin(norm_input);
    let is_single_full_syl = is_complete_input
        && pinyin::split_first_syllable(norm_input).is_some_and(|(_, rem)| rem.is_empty());
    let full_dict_loaded = dict.full_key_count() >= 1000;
    let key_len = norm_input.len();

    // 批量查询外提（O(N log N) 替代 O(N²) 线性扫描，零语义变化）
    let mut sys_full_vec = Vec::new();
    let mut sys_prefix_vec = Vec::new();
    let mut common_full_vec = Vec::new();
    let mut sys_full_map: BTreeMap<&str, u32> = BTreeMap::new();
    let mut sys_prefix_map: BTreeMap<&str, u32> = BTreeMap::new();
    let mut common_full_map: BTreeMap<&str, u32> = BTreeMap::new();
    let mut common_prefix_flags: BTreeMap<&str, u8> = BTreeMap::new();
    let use_hoisted = items.len() >= 16;
    if use_hoisted {
        dict.lookup_full(norm_input, &mut sys_full_vec);
        for e in &sys_full_vec {
            sys_full_map.entry(e.word.as_str()).or_insert(e.freq);
        }
        dict.lookup_prefix(norm_input, &mut sys_prefix_vec);
        for e in &sys_prefix_vec {
            sys_prefix_map.entry(e.word.as_str()).or_insert(e.freq);
        }
        if is_complete_input {
            dict.lookup_common_full(norm_input, &mut common_full_vec);
            for e in &common_full_vec {
                common_full_map.entry(e.word.as_str()).or_insert(e.freq);
            }
        }
        if let Some(entries) = input_prefix_common {
            for e in entries {
                let bit = if e.pinyin_len == key_len { 1u8 } else { 2u8 };
                *common_prefix_flags.entry(e.word.as_str()).or_insert(0) |= bit;
            }
        }
    }

    let mut hint_user_buf: Vec<MemoryWordEntry> = Vec::new();
    let mut readings_buf: Vec<(String, u32, i64)> = Vec::new();

    items
        .iter()
        .map(|&(word, py_hint)| {
            let is_user = memory.is_user_word(word);
            let exact_user_entries: Option<&[MemoryWordEntry]> = match py_hint {
                Some(p) if p == norm_input => input_user,
                Some(p) => {
                    hint_user_buf.clear();
                    memory.user_prefix_entries(p, &mut hint_user_buf);
                    if !hint_user_buf.is_empty() {
                        Some(hint_user_buf.as_slice())
                    } else {
                        input_user
                    }
                }
                None => input_user,
            };

            let mut best_user: Option<(u32, i64, u32, bool)> = None;
            let consider_user =
                |best: &mut Option<(u32, i64, u32, bool)>, freq: u32, last_used: i64| {
                    let (active, score) = memory.user_decay_eval(freq, last_used, now_secs);
                    let better =
                        best.is_none_or(|(bf, _, bs, _)| score > bs || (score == bs && freq > bf));
                    if better {
                        *best = Some((freq, last_used, score, active));
                    }
                };
            if let Some(e) = exact_user_entries.and_then(|es| es.iter().find(|e| e.word == word)) {
                consider_user(&mut best_user, e.freq, e.last_used);
            } else {
                if let Some(e) = input_user_short.and_then(|es| es.iter().find(|e| e.word == word))
                {
                    consider_user(&mut best_user, e.freq, e.last_used);
                }
                if let Some(e) =
                    input_user_short_full.and_then(|es| es.iter().find(|e| e.word == word))
                {
                    consider_user(&mut best_user, e.freq, e.last_used);
                }
                if best_user.is_none() && is_user && (!is_complete_input || py_hint.is_none()) {
                    readings_buf.clear();
                    memory.user_word_readings(word, &mut readings_buf);
                    for (py, freq, last_used) in &readings_buf {
                        if input_matches_reading(norm_input, py) {
                            consider_user(&mut best_user, *freq, *last_used);
                        }
                    }
                }
            }

            let user_freq = best_user.map(|b| b.0).unwrap_or(0);
            let user_last_used = best_user.map(|b| b.1).unwrap_or(0);
            let (eval_active, user_decay_score) =
                memory.user_decay_eval(user_freq, user_last_used, now_secs);
            let user_active = if !is_user {
                false
            } else if let Some((_, _, _, act)) = best_user {
                act
            } else if exact_user_entries.is_some()
                || input_user_short.is_some()
                || input_user_short_full.is_some()
                || memory.has_user_word_readings(word)
            {
                false
            } else {
                let _ = eval_active;
                true
            };

            let is_common = dict.is_common_word(word);
            let common_key = py_hint.unwrap_or(norm_input);
            let common_order = if use_hoisted && common_key == norm_input && is_complete_input {
                common_full_map
                    .get(word)
                    .copied()
                    .or_else(|| dict.common_rank(word))
            } else if pinyin::is_complete_pinyin(common_key) {
                dict.common_full_rank(common_key, word)
                    .or_else(|| dict.common_rank(word))
            } else {
                dict.common_rank(word)
            };

            let exact_key = py_hint.unwrap_or(norm_input);
            let exact_freq = if use_hoisted && exact_key == norm_input {
                sys_full_map.get(word).copied()
            } else {
                dict.exact_word_freq(exact_key, word)
            };
            let sys_freq = exact_freq.or_else(|| {
                if is_single_full_syl && py_hint == Some(norm_input) && word.chars().count() == 1 {
                    None
                } else if use_hoisted {
                    sys_prefix_map.get(word).copied()
                } else {
                    dict.prefix_word_freq(norm_input, word)
                }
            });

            let in_prefix_common = if is_single_full_syl && py_hint == Some(norm_input) {
                if use_hoisted {
                    common_full_map.contains_key(word)
                } else {
                    dict.common_full_rank(norm_input, word).is_some()
                }
            } else if use_hoisted {
                common_prefix_flags
                    .get(word)
                    .copied()
                    .is_some_and(|mask| match py_hint {
                        Some(p) if p == norm_input => (mask & 1) != 0,
                        None => (mask & 2) != 0,
                        _ => mask != 0,
                    })
            } else if let Some(entries) = input_prefix_common {
                entries.iter().any(|e| {
                    e.word == word
                        && match py_hint {
                            Some(p) if p == norm_input => e.pinyin_len == key_len,
                            None => e.pinyin_len != key_len,
                            _ => true,
                        }
                })
            } else {
                false
            };

            let valid_single_reading = if is_single_full_syl
                && full_dict_loaded
                && py_hint == Some(norm_input)
                && word.chars().count() == 1
            {
                let in_exact = |w: &str| {
                    if use_hoisted {
                        sys_full_map.contains_key(w) || common_full_map.contains_key(w)
                    } else {
                        dict.exact_word_freq(norm_input, w).is_some()
                            || dict.common_full_rank(norm_input, w).is_some()
                    }
                };
                in_exact(word) || {
                    let simp = trad::to_simplified(word);
                    simp != word && in_exact(&simp)
                }
            } else {
                true
            };

            let _ = user_last_used;
            WordFact {
                is_user,
                user_active,
                is_common,
                common_order,
                exact_freq,
                user_freq,
                user_decay_score,
                sys_freq,
                in_prefix_common,
                valid_single_reading,
            }
        })
        .collect()
}

/// 前缀补全候选（恰好再多一个完整音节的多字词，与 `Dictionary::completion_candidates_meta` 同序）。
pub fn completion_candidates_meta(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    input: &str,
    limit: usize,
) -> Vec<WordEntry> {
    if limit == 0 || input.is_empty() {
        return Vec::new();
    }
    let key = pinyin::normalize_v(&input.to_lowercase());
    if !pinyin::is_complete_pinyin(&key) {
        return Vec::new();
    }

    let mut items: Vec<(u8, u32, String, String)> = Vec::new();
    memory.for_each_user_full_range(&key, None, &mut |py, words| {
        if !py.starts_with(key.as_str()) {
            return false;
        }
        if py.len() == key.len() {
            return true;
        }
        match pinyin::split_first_syllable(&py[key.len()..]) {
            Some((_, "")) => {}
            _ => return true,
        }
        for (w, v) in words {
            if pinyin::hanzi_count(w) >= 2 {
                items.push((0, *v, w.clone(), py.to_string()));
            }
        }
        true
    });

    let key_str = key.as_str();
    let mut filter_one_extra = |py: &str| -> RangeAction {
        if !py.starts_with(key_str) {
            return RangeAction::Stop;
        }
        if py.len() == key_str.len() {
            return RangeAction::Skip;
        }
        match pinyin::split_first_syllable(&py[key_str.len()..]) {
            Some((_, "")) => RangeAction::Visit,
            _ => RangeAction::Skip,
        }
    };

    dict.scan_common_full_from(key_str, &mut filter_one_extra, &mut |py, w, v| {
        if pinyin::hanzi_count(w) >= 2 {
            items.push((1, v, w.to_string(), py.to_string()));
        }
        true
    });
    dict.scan_system_full_from(key_str, &mut filter_one_extra, &mut |py, w, v| {
        if pinyin::hanzi_count(w) >= 2 {
            items.push((2, v, w.to_string(), py.to_string()));
        }
        true
    });
    dict.scan_domain_full_from(key_str, &mut filter_one_extra, &mut |py, w, v| {
        if pinyin::hanzi_count(w) >= 2 {
            items.push((3, v, w.to_string(), py.to_string()));
        }
        true
    });

    items.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            if a.0 == 1 {
                a.1.cmp(&b.1)
            } else {
                b.1.cmp(&a.1)
            }
        })
        // 同层同频按词文本字典序决胜（跨进程确定性）
        .then_with(|| a.2.cmp(&b.2))
    });

    let mut out: Vec<WordEntry> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (layer, v, w, py) in items {
        if seen.insert(w.clone()) {
            let mapped_layer = match layer {
                0 => 0,
                1 => 1,
                2 => 3,
                _ => 4,
            };
            let py_len = py.len();
            out.push(WordEntry {
                word: w,
                pinyin: Some(Arc::from(py)),
                pinyin_len: py_len,
                freq: if layer == 1 { 0 } else { v },
                layer: mapped_layer,
            });
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// 合并紧凑声母与完整声母的用户简拼候选。
fn merged_user_short_entries(
    memory: &dyn MemoryView,
    now_secs: i64,
    key: &str,
) -> Vec<(String, u32)> {
    let mut s1 = Vec::new();
    let mut s2 = Vec::new();
    memory.user_short_entries(key, &mut s1);
    memory.user_short_full_entries(key, &mut s2);
    let mut merged: Vec<(String, u32, i64)> = Vec::new();
    for list in [s1.as_slice(), s2.as_slice()] {
        for e in list {
            if let Some(slot) = merged.iter_mut().find(|(mw, _, _)| *mw == e.word) {
                slot.1 = slot.1.max(e.freq);
                slot.2 = slot.2.max(e.last_used);
            } else {
                merged.push((e.word.clone(), e.freq, e.last_used));
            }
        }
    }
    merged.sort_by(|a, b| {
        memory
            .user_decay_eval(b.1, b.2, now_secs)
            .1
            .cmp(&memory.user_decay_eval(a.1, a.2, now_secs).1)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    merged.into_iter().map(|(w, f, _)| (w, f)).collect()
}

/// 与 `Dictionary::query_short_meta` 同序同语义。
pub fn query_short_meta(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    prefix: &str,
) -> Vec<ComboMetaEntry> {
    let key = pinyin::normalize_v(&prefix.to_lowercase());
    let mut sys_raw: Vec<LexiconEntry> = Vec::new();
    dict.lookup_short_full(&key, &mut sys_raw);
    dict.lookup_short(&key, &mut sys_raw);
    let key_len = key.len();
    sys_raw.sort_by(|a, b| {
        let a_exact = a.word.chars().count() == key_len;
        let b_exact = b.word.chars().count() == key_len;
        b_exact
            .cmp(&a_exact)
            .then(b.freq.cmp(&a.freq))
            .then_with(|| a.word.cmp(&b.word))
    });

    let mut sys_freq_map: BTreeMap<&str, u32> = BTreeMap::new();
    for e in &sys_raw {
        sys_freq_map
            .entry(e.word.as_str())
            .and_modify(|cur| *cur = (*cur).max(e.freq))
            .or_insert(e.freq);
    }

    let mut common_short = Vec::new();
    let mut common_short_full = Vec::new();
    dict.lookup_common_short(&key, &mut common_short);
    dict.lookup_common_short_full(&key, &mut common_short_full);
    let mut common_key_set: BTreeSet<&str> = BTreeSet::new();
    for e in common_short.iter().chain(common_short_full.iter()) {
        common_key_set.insert(e.word.as_str());
    }

    let mut result: Vec<ComboMetaEntry> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (w, _) in merged_user_short_entries(memory, now_secs, &key) {
        if seen.insert(w.clone()) {
            let sys_f = sys_freq_map.get(w.as_str()).copied().unwrap_or(0);
            let is_com = common_key_set.contains(w.as_str());
            result.push(ComboMetaEntry {
                word: w,
                freq: sys_f,
                is_common_for_key: is_com,
                is_user_for_key: true,
                is_domain: false,
            });
        }
    }
    for e in common_short.iter().chain(common_short_full.iter()) {
        if seen.insert(e.word.clone()) {
            let sys_f = sys_freq_map.get(e.word.as_str()).copied().unwrap_or(0);
            result.push(ComboMetaEntry {
                word: e.word.clone(),
                freq: sys_f,
                is_common_for_key: true,
                is_user_for_key: false,
                is_domain: false,
            });
        }
    }
    for e in &sys_raw {
        if !seen.contains(&e.word) {
            seen.insert(e.word.clone());
            result.push(ComboMetaEntry {
                word: e.word.clone(),
                freq: e.freq,
                is_common_for_key: false,
                is_user_for_key: false,
                is_domain: false,
            });
        }
    }

    let mut dom_entries: Vec<WordEntry> = Vec::new();
    let mut dom_seen: BTreeSet<&str> = seen.iter().map(String::as_str).collect();
    let mut dom_exact = Vec::new();
    let mut dom_short = Vec::new();
    if key.len() >= 2 {
        dict.lookup_domain_exact_short(&key, &mut dom_exact);
        if !dom_exact.is_empty() {
            dom_exact.truncate(30);
            let refs: Vec<&LexiconEntry> = dom_exact.iter().collect();
            push_domain_sorted_meta(
                memory,
                &mut dom_entries,
                &mut dom_seen,
                &refs,
                key_len,
                None,
            );
        }
    }
    if key.len() != 2 {
        dict.lookup_domain_short(&key, &mut dom_short);
        if !dom_short.is_empty() {
            dom_short.truncate(60);
            let refs: Vec<&LexiconEntry> = dom_short.iter().collect();
            push_domain_sorted_meta(
                memory,
                &mut dom_entries,
                &mut dom_seen,
                &refs,
                key_len,
                None,
            );
        }
    }
    for e in dom_entries {
        result.push(ComboMetaEntry {
            word: e.word,
            freq: e.freq.min(1500),
            is_common_for_key: false,
            is_user_for_key: false,
            is_domain: true,
        });
    }
    result
}

/// 缩写+全拼混合查询（与 `Dictionary::query_abbrev_full_meta` 同序同语义）。
pub fn query_abbrev_full_meta(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    input: &str,
) -> Vec<ComboMetaEntry> {
    let input = pinyin::normalize_v(&input.to_lowercase());
    if input.len() < 3 || input.len() > 10 {
        return Vec::new();
    }
    let mut result: Vec<ComboMetaEntry> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for i in 1..input.len() {
        let prefix = &input[..i];
        let suffix = &input[i..];
        if !pinyin::is_valid_initials_prefix(prefix) || !pinyin::is_valid_pinyin_prefix(suffix) {
            continue;
        }
        memory.for_each_user_full(&mut |py, words| {
            if !py.ends_with(suffix) {
                return true;
            }
            if let Some((first_syl, _)) = pinyin::split_first_syllable(py)
                && pinyin::to_initial_full(first_syl).starts_with(prefix)
            {
                for (w, _) in words {
                    if seen.insert(w.clone()) {
                        let sys_f = dict.exact_word_freq(py, w).unwrap_or(0);
                        let is_com = dict.common_full_rank(py, w).is_some();
                        result.push(ComboMetaEntry {
                            word: w.clone(),
                            freq: sys_f,
                            is_common_for_key: is_com,
                            is_user_for_key: true,
                            is_domain: false,
                        });
                    }
                }
            }
            true
        });

        dict.scan_common_full_from(
            "",
            &mut |py| {
                if !py.ends_with(suffix) {
                    return RangeAction::Skip;
                }
                if let Some((first_syl, _)) = pinyin::split_first_syllable(py)
                    && pinyin::to_initial_full(first_syl).starts_with(prefix)
                {
                    RangeAction::Visit
                } else {
                    RangeAction::Skip
                }
            },
            &mut |py, w, _| {
                if !seen.contains(w) {
                    seen.insert(w.to_string());
                    let sys_f = dict.exact_word_freq(py, w).unwrap_or(0);
                    result.push(ComboMetaEntry {
                        word: w.to_string(),
                        freq: sys_f,
                        is_common_for_key: true,
                        is_user_for_key: false,
                        is_domain: false,
                    });
                }
                true
            },
        );

        dict.for_each_suffix(suffix, &mut |prefix_initials, word, freq| {
            if prefix_initials.starts_with(prefix) && !seen.contains(word) {
                let w = word.to_string();
                seen.insert(w.clone());
                result.push(ComboMetaEntry {
                    word: w,
                    freq,
                    is_common_for_key: false,
                    is_user_for_key: false,
                    is_domain: false,
                });
            }
            true
        });
    }
    result
}

/// 混合简拼查询（与 `Dictionary::query_mixed_meta` 同序同语义）。
pub fn query_mixed_meta(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    input: &str,
) -> Vec<ComboMetaEntry> {
    let input = pinyin::normalize_v(&input.to_lowercase());
    let mut result: Vec<ComboMetaEntry> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if input.len() < 3 || input.len() > 8 {
        return result;
    }
    const MIXED_SCAN_LIMIT: usize = 4096;
    const MIXED_OUTPUT_LIMIT: usize = 256;

    'split: for i in 1..input.len() {
        let prefix = &input[..i];
        let suffix = &input[i..];
        let mut scanned = 0usize;
        if suffix.is_empty() {
            continue;
        }
        let syllables = split_into_syllables_strict(prefix);
        if syllables.is_empty() || syllables.concat() != prefix {
            continue;
        }
        memory.for_each_user_full(&mut |py, words| {
            scanned += 1;
            if scanned > MIXED_SCAN_LIMIT {
                return false;
            }
            if !py.starts_with(prefix) || py.len() == prefix.len() {
                return true;
            }
            let rest = &py[prefix.len()..];
            if rest.as_bytes().first() != suffix.as_bytes().first() {
                return true;
            }
            let rest_initials = pinyin::to_initial_string(rest);
            if !rest_initials.is_empty() && rest_initials.starts_with(suffix) {
                for (w, _) in words {
                    if seen.insert(w.clone()) {
                        let sys_f = dict.exact_word_freq(py, w).unwrap_or(0);
                        let is_com = dict.common_full_rank(py, w).is_some();
                        result.push(ComboMetaEntry {
                            word: w.clone(),
                            freq: sys_f,
                            is_common_for_key: is_com,
                            is_user_for_key: true,
                            is_domain: false,
                        });
                    }
                }
            }
            true
        });

        dict.scan_common_full_from(
            "",
            &mut |py| {
                scanned += 1;
                if scanned > MIXED_SCAN_LIMIT {
                    return RangeAction::Stop;
                }
                if !py.starts_with(prefix) || py.len() == prefix.len() {
                    return RangeAction::Skip;
                }
                let rest = &py[prefix.len()..];
                if rest.as_bytes().first() != suffix.as_bytes().first() {
                    return RangeAction::Skip;
                }
                let rest_initials = pinyin::to_initial_string(rest);
                if !rest_initials.is_empty() && rest_initials.starts_with(suffix) {
                    RangeAction::Visit
                } else {
                    RangeAction::Skip
                }
            },
            &mut |py, w, _| {
                if !seen.contains(w) {
                    seen.insert(w.to_string());
                    let sys_f = dict.exact_word_freq(py, w).unwrap_or(0);
                    result.push(ComboMetaEntry {
                        word: w.to_string(),
                        freq: sys_f,
                        is_common_for_key: true,
                        is_user_for_key: false,
                        is_domain: false,
                    });
                }
                true
            },
        );

        let mut hit_output_limit = false;
        dict.scan_domain_full_from(
            prefix,
            &mut |py| {
                scanned += 1;
                if scanned > MIXED_SCAN_LIMIT {
                    return RangeAction::Stop;
                }
                if !py.starts_with(prefix) {
                    return RangeAction::Stop;
                }
                if py.len() == prefix.len() {
                    return RangeAction::Skip;
                }
                let rest = &py[prefix.len()..];
                if rest.as_bytes().first() != suffix.as_bytes().first() {
                    return RangeAction::Skip;
                }
                let rest_initials = pinyin::to_initial_string(rest);
                if !rest_initials.is_empty() && rest_initials.starts_with(suffix) {
                    RangeAction::Visit
                } else {
                    RangeAction::Skip
                }
            },
            &mut |_py, w, freq| {
                if !seen.contains(w) {
                    seen.insert(w.to_string());
                    result.push(ComboMetaEntry {
                        word: w.to_string(),
                        freq: freq.min(1500),
                        is_common_for_key: false,
                        is_user_for_key: false,
                        is_domain: true,
                    });
                    if result.len() >= MIXED_OUTPUT_LIMIT {
                        hit_output_limit = true;
                        return false;
                    }
                }
                true
            },
        );
        if hit_output_limit {
            break 'split;
        }

        dict.scan_system_full_from(
            prefix,
            &mut |py| {
                scanned += 1;
                if scanned > MIXED_SCAN_LIMIT {
                    return RangeAction::Stop;
                }
                if !py.starts_with(prefix) {
                    return RangeAction::Stop;
                }
                if py.len() == prefix.len() {
                    return RangeAction::Skip;
                }
                let rest = &py[prefix.len()..];
                if rest.as_bytes().first() != suffix.as_bytes().first() {
                    return RangeAction::Skip;
                }
                let rest_initials = pinyin::to_initial_string(rest);
                if !rest_initials.is_empty() && rest_initials.starts_with(suffix) {
                    RangeAction::Visit
                } else {
                    RangeAction::Skip
                }
            },
            &mut |_py, w, freq| {
                if !seen.contains(w) {
                    seen.insert(w.to_string());
                    result.push(ComboMetaEntry {
                        word: w.to_string(),
                        freq,
                        is_common_for_key: false,
                        is_user_for_key: false,
                        is_domain: false,
                    });
                }
                true
            },
        );
        if result.len() >= MIXED_OUTPUT_LIMIT {
            result.truncate(MIXED_OUTPUT_LIMIT);
            break 'split;
        }
    }
    result
}

/// 校验候选词前 `syls.len()` 个汉字是否逐字满足显式隔音边界切分出的音节序列。
pub fn word_matches_syllable_prefix(
    dict: &dyn LexiconSnapshot,
    word: &str,
    syls: &[String],
    last_is_prefix: bool,
) -> bool {
    if syls.is_empty() {
        return true;
    }
    let chars: Vec<char> = word.chars().collect();
    if chars.len() < syls.len() {
        return false;
    }
    if dict.full_key_count() < 1000 {
        return true;
    }
    for (i, syl) in syls.iter().enumerate() {
        let mut ch_buf = [0u8; 4];
        let ch_s: &str = chars[i].encode_utf8(&mut ch_buf);
        let is_prefix = i + 1 == syls.len() && last_is_prefix;
        let matches_char = |s: &str| -> bool {
            if is_prefix {
                dict.prefix_word_freq(syl.as_str(), s).is_some()
                    || dict.common_prefix_has_word(syl.as_str(), s)
                    || dict.short_word_freq(syl.as_str(), s).is_some()
            } else {
                dict.exact_word_freq(syl.as_str(), s).is_some()
                    || dict.common_full_rank(syl.as_str(), s).is_some()
            }
        };
        if matches_char(ch_s) {
            continue;
        }
        let simp = trad::to_simplified(ch_s);
        if simp != ch_s && matches_char(&simp) {
            continue;
        }
        return false;
    }
    true
}

pub fn words_match_syllable_prefix(
    dict: &dyn LexiconSnapshot,
    words: &[&str],
    syls: &[String],
    last_is_prefix: bool,
) -> Vec<bool> {
    words
        .iter()
        .map(|&w| word_matches_syllable_prefix(dict, w, syls, last_is_prefix))
        .collect()
}

// ─── 整句词图格子查词（与 `Dictionary::span_candidates` / `abbrev_span_*` 严格等价，纯 Q20 整数） ───

fn is_glue_domain_fragment(dict: &dyn LexiconSnapshot, word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some('的' | '了' | '吗' | '呢'))
        && chars.next().is_some()
        && dict.lm_unigram_log10_q20(word).is_none()
        && !dict.is_common_word(word)
}

fn char_has_syllable(dict: &dyn LexiconSnapshot, ch: char, syl: &str) -> bool {
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    dict.exact_word_freq(syl, s).is_some()
        || dict.common_full_rank(syl, s).is_some()
        || dict.domain_full_word_freq(syl, s).is_some()
}

fn user_word_matches_span_key(dict: &dyn LexiconSnapshot, key: &str, word: &str) -> bool {
    let chars: Vec<char> = word.chars().collect();
    if chars.is_empty() {
        return false;
    }
    let full_dict_loaded = dict.full_key_count() >= 1000;
    if full_dict_loaded && chars.len() == 1 {
        return false;
    }
    if dict.is_common_word(word) || dict.word_domain(word).is_some() {
        return false;
    }
    let splits = pinyin::syllable_split_variants(key, 4);
    if splits.is_empty() {
        return false;
    }
    splits.iter().any(|syls| {
        if syls.len() != chars.len() {
            return false;
        }
        if !full_dict_loaded {
            return true;
        }
        chars
            .iter()
            .zip(syls.iter())
            .all(|(&ch, syl)| !pinyin::is_hanzi(ch) || char_has_syllable(dict, ch, syl))
    })
}

fn span_prior_score_with_hint_q20(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    word: &str,
    freq: u32,
    layer: u8,
    primary: bool,
    rank_opt: Option<u32>,
) -> i64 {
    let sys_s = sys_uni_q20(freq);
    let char_len = word.chars().count();
    let lm_u_nats = if primary {
        dict.lm_unigram_nats_q20(word)
    } else {
        None
    };
    let mut s = match lm_u_nats {
        Some(u_nats) => {
            let lm_s = i64::from(u_nats) - SPAN_LM_OFFSET_Q20;
            if freq > 0 && layer == 0 {
                scale_ratio_i64(lm_s, 65, 100) + scale_ratio_i64(sys_s, 35, 100)
            } else {
                scale_ratio_i64(lm_s, 80, 100) + scale_ratio_i64(sys_s, 20, 100)
            }
        }
        None if !primary => sys_s - 2 * Q_ONE,
        None => sys_s,
    };
    if freq < 500 && lm_u_nats.is_none() {
        s -= 3 * Q_ONE;
    }
    if layer == 2 && char_len >= 2 {
        s += 6 * Q_ONE;
    }
    if primary && let Some(rank) = rank_opt {
        s += exp_decay_bonus_q20(rank, 300, SPAN_COMMON_RANK_BONUS_Q20);
        if char_len >= 2 {
            s += COMMON_MULTI_BASE_Q20 + exp_decay_bonus_q20(rank, 800, COMMON_MULTI_BONUS_Q20);
        }
    }
    s += domain_context_bonus_q20(dict, memory, word);
    s
}

pub fn span_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    pinyin_raw: &str,
    limit: usize,
) -> Vec<(String, u32, u8)> {
    let key = pinyin::normalize_v(&pinyin_raw.to_lowercase());
    if key.len() == 1 && !matches!(key.as_str(), "a" | "o" | "e") {
        return Vec::new();
    }
    let lex_hash = dict.content_hash128();
    if let Some(cached) = memory.cached_span_candidates(lex_hash, &key, limit) {
        return cached;
    }
    let mut out: Vec<(String, u32, u8)> = Vec::with_capacity(limit * 2);
    let mut seen: BTreeSet<String> = BTreeSet::new();

    let mut user_full = Vec::new();
    memory.user_full_entries(&key, &mut user_full);
    for (word, freq) in &user_full {
        let sf = dict.exact_word_freq(&key, word);
        let df = dict.domain_full_word_freq(&key, word).map(|f| {
            if f == 0 {
                if dict.lm_unigram_log10_q20(word).is_some() {
                    2200
                } else {
                    1200
                }
            } else {
                f
            }
        });
        let common_has = dict.common_full_rank(&key, word).is_some();
        if sf.is_none()
            && !common_has
            && df.is_none()
            && !user_word_matches_span_key(dict, &key, word)
        {
            continue;
        }
        if !seen.insert(word.clone()) {
            continue;
        }
        let scoring_freq = sf
            .or(df)
            .unwrap_or(if common_has {
                COMMON_UNKNOWN_FREQ
            } else {
                USER_LAYER_FREQ
            })
            .max(*freq);
        out.push((word.clone(), scoring_freq, 2));
    }

    dict.for_each_common_full(&key, &mut |word, _| {
        if !seen.contains(word) {
            let owned = word.to_string();
            seen.insert(owned.clone());
            let scoring_freq = dict
                .exact_word_freq(&key, word)
                .unwrap_or(COMMON_UNKNOWN_FREQ);
            out.push((owned, scoring_freq, 1));
        }
        true
    });

    dict.for_each_full(&key, &mut |word, freq| {
        if !seen.contains(word) {
            let owned = word.to_string();
            seen.insert(owned.clone());
            out.push((owned, freq, 0));
        }
        true
    });

    dict.for_each_domain_full(&key, &mut |word, freq| {
        if !is_glue_domain_fragment(dict, word) && !seen.contains(word) {
            let owned = word.to_string();
            seen.insert(owned.clone());
            let scoring_freq = if freq == 0 {
                if dict.lm_unigram_log10_q20(word).is_some() {
                    2200
                } else {
                    1200
                }
            } else {
                freq
            };
            out.push((owned, scoring_freq, 3));
        }
        true
    });

    let is_complete = pinyin::is_complete_pinyin(&key);
    let hint_inputs: Vec<(&str, u32)> = out.iter().map(|(w, f, _)| (w.as_str(), *f)).collect();
    let hints = dict.word_hints_batch(&key, is_complete, &hint_inputs);
    let mut scored: Vec<(i64, String, u32, u8)> = out
        .into_iter()
        .zip(hints)
        .map(|((word, freq, layer), (primary, rank_opt))| {
            let s =
                span_prior_score_with_hint_q20(dict, memory, &word, freq, layer, primary, rank_opt);
            (s, word, freq, layer)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    scored.truncate(limit);
    let final_out: Vec<(String, u32, u8)> =
        scored.into_iter().map(|(_, w, f, l)| (w, f, l)).collect();
    memory.store_span_candidates(lex_hash, &key, limit, &final_out);
    final_out
}

fn sort_abbrev_candidates_with_mask(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    key: &str,
    best: BTreeMap<String, (u32, u8, u32)>,
    limit: usize,
) -> Vec<(String, u32, u8, u32)> {
    let is_complete = pinyin::is_complete_pinyin(key);
    let items: Vec<(String, u32, u8, u32)> = best
        .into_iter()
        .map(|(w, (f, l, m))| (w, f, l, m))
        .collect();
    let hint_inputs: Vec<(&str, u32)> = items.iter().map(|(w, f, _, _)| (w.as_str(), *f)).collect();
    let hints = dict.word_hints_batch(key, is_complete, &hint_inputs);
    let mut scored: Vec<(i64, String, u32, u8, u32)> = items
        .into_iter()
        .zip(hints)
        .map(
            |((word, freq, layer, forbidden_mask), (primary, rank_opt))| {
                let s = span_prior_score_with_hint_q20(
                    dict, memory, &word, freq, layer, primary, rank_opt,
                );
                (s, word, freq, layer, forbidden_mask)
            },
        )
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    scored.truncate(limit);
    scored
        .into_iter()
        .map(|(_, w, f, l, m)| (w, f, l, m))
        .collect()
}

fn collect_short_index_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    key: &str,
    best: &mut BTreeMap<String, (u32, u8)>,
) {
    macro_rules! note {
        ($word:expr, $freq:expr, $layer:expr) => {{
            let word: &str = $word;
            let freq: u32 = $freq;
            let layer: u8 = $layer;
            if let Some(entry) = best.get_mut(word) {
                if freq > entry.0 {
                    *entry = (freq, layer);
                }
            } else {
                best.insert(word.to_string(), (freq, layer));
            }
        }};
    }

    let mut u_short = Vec::new();
    let mut u_short_full = Vec::new();
    memory.user_short_entries(key, &mut u_short);
    memory.user_short_full_entries(key, &mut u_short_full);

    if key.len() == 1 {
        for e in u_short.iter().chain(u_short_full.iter()) {
            if e.word.chars().count() == 1 {
                note!(&e.word, e.freq.max(USER_LAYER_FREQ), 2);
            }
        }
        let mut sys_single: BTreeMap<String, u32> = BTreeMap::new();
        dict.for_each_short(key, &mut |word, freq, _| {
            if word.len() <= 4 && word.chars().count() == 1 {
                sys_single.entry(word.to_string()).or_insert(freq);
            }
            true
        });
        dict.for_each_common_short(key, &mut |word, rank, _| {
            if word.len() <= 4 && word.chars().count() == 1 {
                let freq = sys_single.get(word).copied().unwrap_or(if rank < 300 {
                    3600
                } else {
                    COMMON_UNKNOWN_FREQ
                });
                note!(word, freq, 1);
            }
            true
        });
        for (word, freq) in &sys_single {
            note!(word, *freq, 0);
        }
        return;
    }

    for e in &u_short {
        if e.word.chars().count() == key.len() {
            note!(&e.word, e.freq.max(USER_LAYER_FREQ), 2);
        }
    }
    for e in &u_short_full {
        if e.pinyin_len == key.len() {
            note!(&e.word, e.freq.max(USER_LAYER_FREQ), 2);
        }
    }

    dict.for_each_common_short_full(key, &mut |word, rank, py_len| {
        if py_len == key.len() {
            let freq = dict
                .short_full_word_freq(key, word)
                .or_else(|| dict.short_word_freq(key, word))
                .unwrap_or(if rank < 300 {
                    3600
                } else {
                    COMMON_UNKNOWN_FREQ
                });
            note!(word, freq, 1);
        }
        true
    });
    dict.for_each_common_short(key, &mut |word, rank, _| {
        if word.chars().count() == key.len() {
            let freq = dict.short_word_freq(key, word).unwrap_or(if rank < 300 {
                3600
            } else {
                COMMON_UNKNOWN_FREQ
            });
            note!(word, freq, 1);
        }
        true
    });

    dict.for_each_short_full(key, &mut |word, freq, py_len| {
        if py_len == key.len() {
            let chars = word.chars().count();
            if chars <= key.len() && chars * 2 >= key.len() {
                note!(word, freq, 0);
            }
        }
        true
    });
    dict.for_each_short(key, &mut |word, freq, _| {
        if word.len() >= key.len()
            && word.len() <= key.len() * 4
            && word.chars().count() == key.len()
        {
            note!(word, freq, 0);
        }
        true
    });
}

pub fn pure_initial_span_candidates(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    seg: &str,
    limit: usize,
) -> Vec<(String, u32, u8)> {
    let key = pinyin::normalize_v(&seg.to_lowercase());
    if key.is_empty() || key.len() > ABBREV_SEG_MAX_LEN || limit == 0 {
        return Vec::new();
    }
    let mut best: BTreeMap<String, (u32, u8)> = BTreeMap::new();
    collect_short_index_candidates(dict, memory, &key, &mut best);
    let with_mask: BTreeMap<String, (u32, u8, u32)> =
        best.into_iter().map(|(w, (f, l))| (w, (f, l, 0))).collect();
    sort_abbrev_candidates_with_mask(dict, memory, &key, with_mask, limit)
        .into_iter()
        .map(|(w, f, l, _)| (w, f, l))
        .collect()
}

pub fn abbrev_span_candidates_with_mask(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    seg: &str,
    limit: usize,
) -> Vec<(String, u32, u8, u32)> {
    let key = pinyin::normalize_v(&seg.to_lowercase());
    if key.is_empty()
        || key.len() > ABBREV_SEG_MAX_LEN
        || matches!(key.as_bytes()[0], b'i' | b'u' | b'v')
    {
        return Vec::new();
    }
    let lex_hash = dict.content_hash128();
    if let Some(cached) = memory.cached_abbrev_span_candidates(lex_hash, &key, limit) {
        return cached;
    }
    let mut short_best: BTreeMap<String, (u32, u8)> = BTreeMap::new();
    collect_short_index_candidates(dict, memory, &key, &mut short_best);
    let mut best: BTreeMap<String, (u32, u8, u32, bool)> = short_best
        .into_iter()
        .map(|(w, (f, l))| (w, (f, l, 0u32, true)))
        .collect();
    if key.len() == 1 {
        let plain: BTreeMap<String, (u32, u8, u32)> = best
            .into_iter()
            .map(|(w, (f, l, m, _))| (w, (f, l, m)))
            .collect();
        let res = sort_abbrev_candidates_with_mask(dict, memory, &key, plain, limit);
        memory.store_abbrev_span_candidates(lex_hash, &key, limit, &res);
        return res;
    }

    macro_rules! note {
        ($word:expr, $freq:expr, $layer:expr, $mask:expr) => {{
            let word: &str = $word;
            let freq: u32 = $freq;
            let layer: u8 = $layer;
            let mask: u32 = $mask;
            match best.get_mut(word) {
                Some(entry) => {
                    if entry.3 {
                        if freq > entry.0 {
                            *entry = (freq, layer, mask, false);
                        } else {
                            entry.2 = mask;
                            entry.3 = false;
                        }
                    } else if freq > entry.0 {
                        *entry = (freq, layer, mask, false);
                    } else {
                        entry.2 &= mask;
                    }
                }
                None => {
                    best.insert(word.to_string(), (freq, layer, mask, false));
                }
            }
        }};
    }

    let needs_range_scan = key
        .bytes()
        .any(|b| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'v'))
        || key.contains("zh")
        || key.contains("ch")
        || key.contains("sh");
    if needs_range_scan {
        let mut scanned = 0usize;
        'scan: for (range_start, range_end) in combo_seg_ranges(&key) {
            for is_domain in [false, true] {
                let cur_mask = core::cell::Cell::new(0u32);
                let mut filter_fn = |py: &str| -> RangeAction {
                    if py >= range_end.as_str() {
                        return RangeAction::Stop;
                    }
                    scanned += 1;
                    if scanned > ABBREV_SEG_SCAN_LIMIT {
                        return RangeAction::Stop;
                    }
                    match combo_match_forbidden_next(&key, py) {
                        Some(m) => {
                            cur_mask.set(m);
                            RangeAction::Visit
                        }
                        None => RangeAction::Skip,
                    }
                };
                let mut on_entry = |_py: &str, w: &str, freq: u32| -> bool {
                    if is_domain && is_glue_domain_fragment(dict, w) {
                        return true;
                    }
                    let scoring_freq = if is_domain && freq == 0 {
                        if dict.lm_unigram_log10_q20(w).is_some() {
                            2200
                        } else {
                            1200
                        }
                    } else {
                        freq
                    };
                    note!(
                        w,
                        scoring_freq,
                        if is_domain { 3 } else { 0 },
                        cur_mask.get()
                    );
                    true
                };
                if is_domain {
                    dict.scan_domain_full_from(&range_start, &mut filter_fn, &mut on_entry);
                } else {
                    dict.scan_system_full_from(&range_start, &mut filter_fn, &mut on_entry);
                }
                if scanned > ABBREV_SEG_SCAN_LIMIT {
                    break 'scan;
                }
            }
        }
    }

    if best.len() < limit {
        let mut visited = 0usize;
        if let Some((lo, hi)) = first_char_range(&key) {
            let cur_mask = core::cell::Cell::new(0u32);
            dict.scan_common_full_from(
                &lo,
                &mut |py| {
                    if py >= hi.as_str() {
                        return RangeAction::Stop;
                    }
                    visited += 1;
                    if visited > ABBREV_TABLE_SCAN_LIMIT {
                        return RangeAction::Stop;
                    }
                    match combo_match_forbidden_next(&key, py) {
                        Some(m) => {
                            cur_mask.set(m);
                            RangeAction::Visit
                        }
                        None => RangeAction::Skip,
                    }
                },
                &mut |py, word, _| {
                    let freq = dict
                        .exact_word_freq(py, word)
                        .unwrap_or(COMMON_UNKNOWN_FREQ);
                    note!(word, freq, 1, cur_mask.get());
                    true
                },
            );
            memory.for_each_user_full_range(&lo, Some(&hi), &mut |py, words| {
                visited += 1;
                if visited > ABBREV_TABLE_SCAN_LIMIT * 2 {
                    return false;
                }
                let Some(forbidden_mask) = combo_match_forbidden_next(&key, py) else {
                    return true;
                };
                for (word, freq) in words {
                    note!(word, (*freq).max(USER_LAYER_FREQ), 2, forbidden_mask);
                }
                true
            });
        }
    }

    let plain: BTreeMap<String, (u32, u8, u32)> = best
        .into_iter()
        .map(|(w, (f, l, m, _))| (w, (f, l, m)))
        .collect();
    let res = sort_abbrev_candidates_with_mask(dict, memory, &key, plain, limit);
    memory.store_abbrev_span_candidates(lex_hash, &key, limit, &res);
    res
}

// ─── 前缀引导词 & 锚定拆组（供 pipeline 使用） ───

pub fn leading_common_word(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    prefix_seg: &str,
    target_chars: usize,
) -> Option<String> {
    if prefix_seg.is_empty() || target_chars == 0 {
        return None;
    }
    let key = pinyin::normalize_v(&prefix_seg.to_lowercase());
    let mut u_full = Vec::new();
    memory.user_full_entries(&key, &mut u_full);
    if let Some((w, _)) = u_full
        .iter()
        .find(|(w, _)| w.chars().count() == target_chars)
    {
        return Some(w.clone());
    }
    let mut c_full = Vec::new();
    dict.lookup_common_full(&key, &mut c_full);
    if let Some(e) = c_full
        .iter()
        .find(|e| e.word.chars().count() == target_chars)
    {
        return Some(e.word.clone());
    }
    if let Some((lower, upper)) = char_next_range(&key) {
        let mut best_user: Option<(u32, String)> = None;
        memory.for_each_user_full_range(&lower, Some(&upper), &mut |py, words| {
            if !combo_match(&key, py) {
                return true;
            }
            for (w, freq) in words {
                if w.chars().count() == target_chars
                    && best_user.as_ref().is_none_or(|(bf, _)| *freq > *bf)
                {
                    best_user = Some((*freq, w.clone()));
                }
            }
            true
        });
        if let Some((_, w)) = best_user {
            return Some(w);
        }
        let mut best_common: Option<(u32, String)> = None;
        dict.scan_common_full_from(
            &lower,
            &mut |py| {
                if py >= upper.as_str() {
                    return RangeAction::Stop;
                }
                if combo_match(&key, py) {
                    RangeAction::Visit
                } else {
                    RangeAction::Skip
                }
            },
            &mut |_py, w, rank| {
                if w.chars().count() == target_chars
                    && best_common.as_ref().is_none_or(|(br, _)| rank < *br)
                {
                    best_common = Some((rank, w.to_string()));
                }
                true
            },
        );
        if let Some((_, w)) = best_common {
            return Some(w);
        }
    }
    const SYS_LEADING_FREQ: u32 = 2000;
    let mut s_full = Vec::new();
    dict.lookup_full(&key, &mut s_full);
    if let Some(e) = s_full
        .iter()
        .find(|e| e.freq >= SYS_LEADING_FREQ && e.word.chars().count() == target_chars)
    {
        return Some(e.word.clone());
    }
    if let Some((lower, upper)) = char_next_range(&key) {
        let mut scanned = 0usize;
        let mut best_sys: Option<(u32, String)> = None;
        dict.scan_system_full_from(
            &lower,
            &mut |py| {
                if py >= upper.as_str() {
                    return RangeAction::Stop;
                }
                scanned += 1;
                if scanned > A2_NARROW_SCAN_LIMIT {
                    return RangeAction::Stop;
                }
                if combo_match(&key, py) {
                    RangeAction::Visit
                } else {
                    RangeAction::Skip
                }
            },
            &mut |_py, w, freq| {
                if freq >= SYS_LEADING_FREQ
                    && w.chars().count() == target_chars
                    && best_sys.as_ref().is_none_or(|(bf, _)| freq > *bf)
                {
                    best_sys = Some((freq, w.to_string()));
                }
                true
            },
        );
        if let Some((_, w)) = best_sys {
            return Some(w);
        }
    }
    None
}

// ─── `phrase_group_guess`（整句为空时的兜底拆组） ───

const A2_NARROW_SCAN_LIMIT: usize = 1200;
const A2_SCAN_LIMIT: usize = 2400;
const A2_PER_RANGE_HITS: usize = 8;
const A2_RELAX_MAX_SEG_LEN: usize = 4;
const GROUP_OUTPUT_LIMIT: usize = 8;
const GROUP_OUT_BUDGET: usize = GROUP_OUTPUT_LIMIT * 64;
const GROUP_MAX_SEGS: usize = 5;
const GROUP_MAX_SEG_LEN: usize = 8;
const GROUP_EXACT_TAKE_BASE: usize = 2;
const GROUP_EXACT_TAKE_BIGRAM: usize = 3;
const GROUP_ERR_TAKE: usize = 1;
const GROUP_MAX_ERR: usize = 2;

const COMBO_FUNCTION_CHARS: &str = "的地得是在和与就也都很有个里到从对给把被让很太更最还又再会能要想没不别说来处做用来去上下中前后们其为之以而且但或者所由向往若如因时";
const COMBO_PRONOUNS: &str = "我你他她它这那么什怎谁哪";

#[inline]
fn combo_seg_can_ever_be_anchor(seg: &str) -> bool {
    seg.chars().count() >= 2
        || seg
            .chars()
            .all(|c| COMBO_FUNCTION_CHARS.contains(c) || COMBO_PRONOUNS.contains(c))
}

fn combo_seg_is_anchor(seg: &str, seg_count: usize, has_basic_word: bool) -> bool {
    if seg.chars().count() >= 2 {
        return true;
    }
    if seg.chars().all(|c| COMBO_FUNCTION_CHARS.contains(c)) {
        return true;
    }
    seg.chars().all(|c| COMBO_PRONOUNS.contains(c)) && (seg_count >= 3 || has_basic_word)
}

type GroupSegCache<'a> = BTreeMap<(&'a str, bool, bool), Rc<(Vec<String>, bool)>>;

#[derive(Default)]
struct GroupCaches<'a> {
    segs: GroupSegCache<'a>,
    variants: BTreeMap<&'a str, Rc<Vec<String>>>,
}

fn group_seg_variants(seg: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push = |v: String| {
        if v != seg && v.len() >= 2 && pinyin::is_complete_pinyin(&v) && seen.insert(v.clone()) {
            out.push(v);
        }
    };
    for v in correction::deletion_variants(seg) {
        push(v);
    }
    for v in correction::correction_variants(seg) {
        push(v);
    }
    for v in correction::spelling_variants(seg) {
        push(v);
    }
    for v in correction::insertion_variants(seg) {
        push(v);
    }
    out
}

fn compute_stage_a_picked(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    seg: &str,
    take_n: usize,
    at_end: bool,
    at_start: bool,
) -> (Vec<String>, bool) {
    let mut picked: Vec<String> = Vec::new();
    let mut prefix_filled = false;
    let mut c_full = Vec::new();
    dict.lookup_common_full(seg, &mut c_full);
    for e in c_full.iter().take(take_n) {
        if !picked.contains(&e.word) {
            picked.push(e.word.clone());
        }
    }
    let mut s_full = Vec::new();
    if picked.len() < take_n {
        dict.lookup_full(seg, &mut s_full);
    }
    if at_end && seg.len() >= 3 && picked.len() < take_n {
        if let Some(e) = s_full.first()
            && !picked.contains(&e.word)
        {
            picked.push(e.word.clone());
        }
        if !picked.is_empty() && picked.len() < take_n {
            let (q_words, q_exact) = query_with_split_meta(dict, memory, now_secs, seg);
            if let Some(w) = q_words
                .iter()
                .skip(q_exact)
                .find(|w| w.word.chars().count() == 2 && !picked.contains(&w.word))
            {
                picked.push(w.word.clone());
            }
        }
    }
    if picked.len() < take_n {
        for e in &s_full {
            if picked.len() >= take_n {
                break;
            }
            if !picked.contains(&e.word) {
                picked.push(e.word.clone());
            }
        }
    }
    if picked.is_empty() && at_end && seg.len() >= 3 {
        let (q_words, _) = query_with_split_meta(dict, memory, now_secs, seg);
        for w in q_words.into_iter().take(take_n) {
            if !w.word.is_empty() && !picked.contains(&w.word) {
                picked.push(w.word);
            }
        }
        prefix_filled = !picked.is_empty();
    }
    if picked.is_empty() && !seg.is_empty() {
        if let Some((lower, upper)) = char_next_range(seg) {
            let mut user_hits: Vec<(u32, String)> = Vec::new();
            memory.for_each_user_full_range(&lower, Some(&upper), &mut |py, words| {
                if !combo_match(seg, py) {
                    return true;
                }
                for (w, f) in words {
                    user_hits.push((*f, w.clone()));
                }
                true
            });
            user_hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for (_, w) in user_hits {
                if picked.len() >= take_n {
                    break;
                }
                if !picked.contains(&w) {
                    picked.push(w);
                }
            }
            if picked.len() < take_n {
                let mut common_hits: Vec<(u32, String)> = Vec::new();
                dict.scan_common_full_from(
                    &lower,
                    &mut |py| {
                        if py >= upper.as_str() {
                            return RangeAction::Stop;
                        }
                        if combo_match(seg, py) {
                            RangeAction::Visit
                        } else {
                            RangeAction::Skip
                        }
                    },
                    &mut |_py, w, rank| {
                        common_hits.push((rank, w.to_string()));
                        true
                    },
                );
                common_hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                for (_, w) in common_hits {
                    if picked.len() >= take_n {
                        break;
                    }
                    if !picked.contains(&w) {
                        picked.push(w);
                    }
                }
            }
            if picked.len() < take_n {
                let mut scanned = 0usize;
                let mut sys_hits: Vec<(u32, String)> = Vec::new();
                dict.scan_system_full_from(
                    &lower,
                    &mut |py| {
                        if py >= upper.as_str() {
                            return RangeAction::Stop;
                        }
                        scanned += 1;
                        if scanned > A2_NARROW_SCAN_LIMIT {
                            return RangeAction::Stop;
                        }
                        if combo_match(seg, py) {
                            RangeAction::Visit
                        } else {
                            RangeAction::Skip
                        }
                    },
                    &mut |_py, w, freq| {
                        sys_hits.push((freq, w.to_string()));
                        true
                    },
                );
                sys_hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                for (_, w) in sys_hits {
                    if picked.len() >= take_n {
                        break;
                    }
                    if !picked.contains(&w) {
                        picked.push(w);
                    }
                }
            }
        }
        let at_edge = at_start || (at_end && seg.len() >= 3);
        if picked.is_empty()
            && at_edge
            && seg.len() <= A2_RELAX_MAX_SEG_LEN
            && is_consonant_initials(seg)
        {
            let mut hits: Vec<(u32, String)> = Vec::new();
            let mut scanned = 0usize;
            for (lower, upper) in combo_seg_ranges(seg) {
                let mut range_hits = 0usize;
                dict.scan_system_full_from(
                    &lower,
                    &mut |py| {
                        if py >= upper.as_str() || range_hits >= A2_PER_RANGE_HITS {
                            return RangeAction::Stop;
                        }
                        scanned += 1;
                        if scanned > A2_SCAN_LIMIT {
                            return RangeAction::Stop;
                        }
                        if combo_match(seg, py) {
                            range_hits += 1;
                            RangeAction::Visit
                        } else {
                            RangeAction::Skip
                        }
                    },
                    &mut |_py, w, freq| {
                        if !hits.iter().any(|(_, x)| x == w) {
                            hits.push((freq, w.to_string()));
                        }
                        true
                    },
                );
                if scanned > A2_SCAN_LIMIT {
                    break;
                }
            }
            if at_start {
                hits.sort_by(|a, b| {
                    let ca = dict.is_common_word(&a.1);
                    let cb = dict.is_common_word(&b.1);
                    cb.cmp(&ca)
                        .then(b.0.cmp(&a.0))
                        .then_with(|| a.1.cmp(&b.1))
                });
            } else {
                hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            }
            let consonant_only = seg.bytes().all(|b| b"bpmfdtnlgkhjqxzcsrwy".contains(&b));
            let a2_take = if at_start && consonant_only {
                take_n + 5
            } else {
                take_n
            };
            for (_, w) in hits {
                if picked.len() >= a2_take {
                    break;
                }
                if !picked.contains(&w) {
                    picked.push(w);
                }
            }
        }
    }
    (picked, prefix_filled)
}

fn compute_stage_b_variant_words(dict: &dyn LexiconSnapshot, seg: &str) -> Vec<String> {
    let mut all_b: Vec<String> = Vec::new();
    let mut c_buf = Vec::new();
    let mut s_buf = Vec::new();
    for v in group_seg_variants(seg) {
        let mut b_picked: Vec<String> = Vec::new();
        c_buf.clear();
        dict.lookup_common_full(&v, &mut c_buf);
        for e in c_buf.iter().take(GROUP_ERR_TAKE) {
            b_picked.push(e.word.clone());
        }
        if b_picked.len() < GROUP_ERR_TAKE {
            s_buf.clear();
            dict.lookup_full(&v, &mut s_buf);
            for e in &s_buf {
                if b_picked.len() >= GROUP_ERR_TAKE {
                    break;
                }
                if !b_picked.contains(&e.word) {
                    b_picked.push(e.word.clone());
                }
            }
        }
        all_b.extend(b_picked);
    }
    all_b
}

#[allow(clippy::too_many_arguments)]
fn group_rec<'a>(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    rest: &'a str,
    segs: &mut Vec<String>,
    errs: &mut usize,
    out: &mut Vec<(String, usize, usize, u32, usize, bool)>,
    out_seen: &mut BTreeSet<String>,
    budget: &mut usize,
    prev_word: Option<&str>,
    score: u32,
    common: usize,
    take_n: usize,
    max_err: usize,
    require_anchor: bool,
    caches: &mut GroupCaches<'a>,
) {
    if *budget == 0 {
        return;
    }
    if rest.is_empty() {
        if segs.len() >= 2 {
            let seg_count = segs.len();
            let has_basic_word = segs.iter().any(|x| x.chars().count() == 2);
            let all_multi = segs
                .iter()
                .all(|s| combo_seg_is_anchor(s, seg_count, has_basic_word));
            if require_anchor && !all_multi {
                return;
            }
            let joined: String = segs.concat();
            if out_seen.insert(joined.clone()) {
                out.push((joined, *errs, segs.len(), score, common, all_multi));
            }
        }
        return;
    }
    if segs.len() >= GROUP_MAX_SEGS || out.len() >= GROUP_OUT_BUDGET {
        return;
    }
    *budget -= 1;
    let max_i = rest.len().min(GROUP_MAX_SEG_LEN);
    let at_start = segs.is_empty();

    for i in (1..=max_i).rev() {
        let seg = &rest[..i];
        let first = seg.chars().next().unwrap_or(' ');
        if !"bpmfdtnlgkhjqxzcsrwyaeo".contains(first) {
            continue;
        }
        let at_end = i == rest.len();
        let cached = if let Some(hit) = caches.segs.get(&(seg, at_end, at_start)) {
            Rc::clone(hit)
        } else {
            let computed = Rc::new(compute_stage_a_picked(
                dict, memory, now_secs, seg, take_n, at_end, at_start,
            ));
            caches
                .segs
                .insert((seg, at_end, at_start), Rc::clone(&computed));
            computed
        };
        let picked = &cached.0;
        let prefix_filled = cached.1;
        let seg_err = usize::from((seg.chars().count() == 1 && at_end) || prefix_filled);
        if *errs + seg_err > max_err {
            continue;
        }
        let mut ranked: Vec<(u32, &String)> = picked
            .iter()
            .filter(|w| !require_anchor || combo_seg_can_ever_be_anchor(w))
            .map(|w| {
                let add = match prev_word {
                    Some(p) => dict.bigram_score(p, w),
                    None => 0,
                };
                (add, w)
            })
            .collect();
        if ranked.is_empty() {
            continue;
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        for (add, w) in ranked {
            let next_common = common + usize::from(dict.is_common_word(w));
            segs.push(w.clone());
            *errs += seg_err;
            group_rec(
                dict,
                memory,
                now_secs,
                &rest[i..],
                segs,
                errs,
                out,
                out_seen,
                budget,
                Some(w.as_str()),
                score + add,
                next_common,
                take_n,
                max_err,
                require_anchor,
                caches,
            );
            *errs -= seg_err;
            segs.pop();
            if out.len() >= GROUP_OUT_BUDGET {
                return;
            }
        }
    }

    if *errs < max_err {
        for i in (2..=max_i).rev() {
            let seg = &rest[..i];
            let first = seg.chars().next().unwrap_or(' ');
            if !"bpmfdtnlgkhjqxzcsrwyaeo".contains(first) {
                continue;
            }
            let variant_words = if let Some(hit) = caches.variants.get(seg) {
                Rc::clone(hit)
            } else {
                let computed = Rc::new(compute_stage_b_variant_words(dict, seg));
                caches.variants.insert(seg, Rc::clone(&computed));
                computed
            };
            if !variant_words.is_empty() {
                *errs += 1;
                for w in variant_words.iter() {
                    if require_anchor && !combo_seg_can_ever_be_anchor(w) {
                        continue;
                    }
                    let add = match prev_word {
                        Some(p) => dict.bigram_score(p, w),
                        None => 0,
                    };
                    let next_common = common + usize::from(dict.is_common_word(w));
                    segs.push(w.clone());
                    group_rec(
                        dict,
                        memory,
                        now_secs,
                        &rest[i..],
                        segs,
                        errs,
                        out,
                        out_seen,
                        budget,
                        Some(w.as_str()),
                        score + add,
                        next_common,
                        take_n,
                        max_err,
                        require_anchor,
                        caches,
                    );
                    segs.pop();
                    if out.len() >= GROUP_OUT_BUDGET {
                        *errs -= 1;
                        return;
                    }
                }
                *errs -= 1;
            }
        }
    }
}

pub fn phrase_group_guess(
    dict: &dyn LexiconSnapshot,
    memory: &dyn MemoryView,
    now_secs: i64,
    input: &str,
    node_budget: usize,
) -> Vec<String> {
    let input = pinyin::normalize_v(&input.to_lowercase());
    if input.len() < 6
        || input.len() > 24
        || (!pinyin::is_complete_pinyin(&input) && input.len() > 16)
    {
        return Vec::new();
    }
    let mut out: Vec<(String, usize, usize, u32, usize, bool)> = Vec::new();
    let mut out_seen: BTreeSet<String> = BTreeSet::new();
    let mut segs: Vec<String> = Vec::new();
    let mut errs: usize = 0;
    let require_anchor = input.len() >= 8;
    let mut caches = GroupCaches::default();
    let take_n = if dict.bigram_available() {
        GROUP_EXACT_TAKE_BIGRAM
    } else {
        GROUP_EXACT_TAKE_BASE
    };

    let mut budget = node_budget;
    group_rec(
        dict,
        memory,
        now_secs,
        &input,
        &mut segs,
        &mut errs,
        &mut out,
        &mut out_seen,
        &mut budget,
        None,
        0,
        0,
        take_n,
        0,
        require_anchor,
        &mut caches,
    );
    if !out
        .iter()
        .any(|(_, e, _, _, cm, am)| *e == 0 && *cm >= 1 && (input.len() < 8 || *am))
    {
        budget = node_budget;
        group_rec(
            dict,
            memory,
            now_secs,
            &input,
            &mut segs,
            &mut errs,
            &mut out,
            &mut out_seen,
            &mut budget,
            None,
            0,
            0,
            take_n,
            1,
            require_anchor,
            &mut caches,
        );
    }
    if !out.iter().any(|(_, _, _, _, _, am)| input.len() < 8 || *am) {
        budget = node_budget;
        group_rec(
            dict,
            memory,
            now_secs,
            &input,
            &mut segs,
            &mut errs,
            &mut out,
            &mut out_seen,
            &mut budget,
            None,
            0,
            0,
            take_n,
            GROUP_MAX_ERR,
            require_anchor,
            &mut caches,
        );
    }

    out.sort_by(|a, b| {
        a.1
            .cmp(&b.1)
            .then(a.2.cmp(&b.2))
            .then(b.4.cmp(&a.4))
            .then(b.3.cmp(&a.3))
            .then(b.0.chars().count().cmp(&a.0.chars().count()))
            // 同分同长最终按词文本字典序决胜（跨进程确定性）
            .then(a.0.cmp(&b.0))
    });
    if input.len() >= 8 {
        out.retain(|x| x.5);
    }
    out.truncate(GROUP_OUTPUT_LIMIT);
    out.into_iter().map(|(w, _, _, _, _, _)| w).collect()
}

// ─── 段匹配与区间计算辅助（纯 `#![no_std]`） ───

#[inline]
fn combo_prefilter(input: &str, word_pinyin: &str) -> bool {
    let ib = input.as_bytes();
    let wb = word_pinyin.as_bytes();
    if ib.is_empty() || wb.len() < ib.len() || ib[0] != wb[0] {
        return false;
    }
    let mut wi = 1usize;
    for &b in &ib[1..] {
        while wi < wb.len() && wb[wi] != b {
            wi += 1;
        }
        if wi >= wb.len() {
            return false;
        }
        wi += 1;
    }
    true
}

fn combo_match(input: &str, word_pinyin: &str) -> bool {
    if !combo_prefilter(input, word_pinyin) {
        return false;
    }
    if word_pinyin.len() > input.len() * 6 {
        return false;
    }
    if input.len() == 1 {
        return pinyin::is_valid_syllable(word_pinyin);
    }
    let mut buf = [""; 16];
    if let Some(n) = pinyin::split_syllables_into(word_pinyin, &mut buf) {
        return n > 0 && combo_rec_slices(input.as_bytes(), &buf[..n], 0);
    }
    if word_pinyin.len() <= 16 {
        return false;
    }
    match pinyin::split_syllables_slices(word_pinyin) {
        Some(syls) if !syls.is_empty() => combo_rec_slices(input.as_bytes(), &syls, 0),
        _ => false,
    }
}

fn combo_rec_slices(input: &[u8], syls: &[&str], idx: usize) -> bool {
    if input.is_empty() {
        return idx == syls.len();
    }
    let rem_syls = syls.len() - idx;
    if rem_syls == 0 || input.len() < rem_syls {
        return false;
    }
    let sb = syls[idx].as_bytes();
    let max_match = sb.len().min(input.len() - (rem_syls - 1));
    let mut lcp = 0usize;
    while lcp < max_match && input[lcp] == sb[lcp] {
        lcp += 1;
    }
    for i in (1..=lcp).rev() {
        if combo_rec_slices(&input[i..], syls, idx + 1) {
            return true;
        }
    }
    false
}

#[inline]
fn has_vowel_byte(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|&b| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'v'))
}

fn combo_match_forbidden_next(input: &str, word_pinyin: &str) -> Option<u32> {
    if !combo_prefilter(input, word_pinyin) {
        return None;
    }
    if word_pinyin.len() > input.len() * 6 {
        return None;
    }
    if input.len() == 1 {
        if !pinyin::is_valid_syllable(word_pinyin) {
            return None;
        }
        let ib = input.as_bytes();
        let wb = word_pinyin.as_bytes();
        if ib.len() < wb.len() && has_vowel_byte(ib) && wb[ib.len()].is_ascii_lowercase() {
            return Some(1u32 << (wb[ib.len()] - b'a'));
        }
        return Some(0);
    }
    let mut buf = [""; 16];
    if let Some(n) = pinyin::split_syllables_into(word_pinyin, &mut buf) {
        return if n > 0 {
            combo_rec_forbidden(input.as_bytes(), &buf[..n], 0)
        } else {
            None
        };
    }
    if word_pinyin.len() <= 16 {
        return None;
    }
    match pinyin::split_syllables_slices(word_pinyin) {
        Some(syls) if !syls.is_empty() => combo_rec_forbidden(input.as_bytes(), &syls, 0),
        _ => None,
    }
}

fn combo_rec_forbidden(input: &[u8], syls: &[&str], idx: usize) -> Option<u32> {
    if input.is_empty() {
        return (idx == syls.len()).then_some(0);
    }
    let rem_syls = syls.len() - idx;
    if rem_syls == 0 || input.len() < rem_syls {
        return None;
    }
    let sb = syls[idx].as_bytes();
    if rem_syls == 1 {
        if input.len() > sb.len() || !sb.starts_with(input) {
            return None;
        }
        if input.len() == sb.len() || !has_vowel_byte(input) {
            return Some(0);
        }
        let next_b = sb[input.len()];
        let mask = if next_b.is_ascii_lowercase() {
            1u32 << (next_b - b'a')
        } else {
            0
        };
        return Some(mask);
    }
    let max_match = sb.len().min(input.len() - (rem_syls - 1));
    let mut lcp = 0usize;
    while lcp < max_match && input[lcp] == sb[lcp] {
        lcp += 1;
    }
    let mut combined: Option<u32> = None;
    for i in (1..=lcp).rev() {
        if let Some(m) = combo_rec_forbidden(&input[i..], syls, idx + 1) {
            combined = Some(match combined {
                None => m,
                Some(prev) => prev & m,
            });
            if combined == Some(0) {
                return Some(0);
            }
        }
    }
    combined
}

fn combo_seg_ranges(seg: &str) -> Vec<(String, String)> {
    let mut prefix = String::new();
    let mut rest = seg;
    loop {
        match pinyin::split_first_syllable(rest) {
            Some((syl, r)) if syl.len() >= 2 => {
                prefix.push_str(syl);
                rest = r;
            }
            _ => break,
        }
    }
    let mut out = Vec::new();
    if rest.is_empty() {
        if let Some(r) = char_next_range(&prefix) {
            out.push(r);
        }
        return out;
    }
    let g = if rest.starts_with("zh") || rest.starts_with("ch") || rest.starts_with("sh") {
        &rest[..2]
    } else {
        &rest[..1]
    };
    let tail = &rest[g.len()..];
    if matches!(tail.as_bytes().first(), Some(b'i' | b'u' | b'v')) {
        return out;
    }
    let tail_bytes = tail.as_bytes();
    let tail_prefix_len = if tail_bytes.is_empty() {
        0
    } else {
        let mut len = 1usize;
        while len < tail_bytes.len() && matches!(tail_bytes[len], b'i' | b'u' | b'v') {
            len += 1;
        }
        len
    };
    let tail_prefix = &tail[..tail_prefix_len];

    for &syl in pinyin::VALID_SYLLABLES {
        if !syl.starts_with(g) {
            continue;
        }
        let mut base = String::with_capacity(prefix.len() + syl.len() + tail_prefix.len() + 1);
        base.push_str(&prefix);
        base.push_str(syl);
        if tail_prefix == "o" {
            let mut joined = String::with_capacity(syl.len() + 1);
            joined.push_str(syl);
            joined.push('o');
            if pinyin::is_valid_syllable(&joined) {
                base.push_str("ou");
            } else {
                base.push('o');
            }
        } else {
            base.push_str(tail_prefix);
        }
        if let Some(r) = char_next_range(&base) {
            out.push(r);
        }
    }
    if out.len() > 1 {
        out.sort_unstable();
        let mut merged: Vec<(String, String)> = Vec::with_capacity(out.len());
        for (start, end) in out {
            if let Some(last) = merged.last_mut()
                && start.as_str() <= last.1.as_str()
            {
                if end > last.1 {
                    last.1 = end;
                }
            } else {
                merged.push((start, end));
            }
        }
        return merged;
    }
    out
}

#[inline]
fn is_consonant_initials(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b"bpmfdtnlgkhjqxzcsrwy".contains(&b))
}

fn char_next_range(s: &str) -> Option<(String, String)> {
    let mut upper = s.to_string();
    let last = upper.pop()?;
    let next = char::from_u32(last as u32 + 1)?;
    upper.push(next);
    Some((s.to_string(), upper))
}

#[inline]
fn first_char_range(s: &str) -> Option<(String, String)> {
    let first = s.chars().next()?;
    char_next_range(&s[..first.len_utf8()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockLexicon, MockMemory};
    use alloc::vec;

    fn build_fixture() -> (MockLexicon, MockMemory) {
        let mut lex = MockLexicon::new().with_full_dict_ready();
        lex.add_sys("ni", "你", 3800);
        lex.add_sys("ni", "泥", 800);
        lex.add_sys("hao", "好", 3700);
        lex.add_sys("nihao", "你好", 3600);
        lex.add_sys("nihaoma", "你好吗", 2400);
        lex.add_sys("lian", "连", 2200);
        lex.add_sys("lianxi", "联系", 3100);
        lex.add_sys("liang", "两", 3300);
        lex.add_sys("xi", "西", 2900);
        lex.add_sys("an", "安", 2800);
        lex.add_sys("xian", "先", 3500);
        lex.add_sys("xian", "西安", 2600);
        lex.add_sys("shuru", "输入", 2900);
        lex.add_sys("shurufa", "输入法", 3200);
        lex.add_sys("zhongguo", "中国", 3900);
        lex.add_sys("xianzai", "现在", 3400);
        lex.add_sys("shijie", "世界", 3300);

        lex.add_common("nihao", "你好", 5);
        lex.add_common("lianxi", "联系", 20);
        lex.add_common("zhongguo", "中国", 3);
        lex.add_common("shurufa", "输入法", 15);
        lex.add_common("xianzai", "现在", 12);
        lex.add_common("xi", "西", 40);
        lex.add_common("an", "安", 41);

        let dom_it = lex.add_domain("computer");
        lex.add_domain_word(dom_it, "bianyiqi", "编译器", 2200);
        lex.add_domain_word(dom_it, "nihao", "拟豪", 900);

        lex.add_trad("zhongguo", "中國", 3000);
        lex.add_trad("zhongguoren", "中國人", 2000);

        let mut mem = MockMemory::new();
        mem.add_user_word("nihao", "你好呀", 8, 1_700_000_000);
        (lex, mem)
    }

    #[test]
    fn fixed_point_math_helpers_are_monotonic_and_overflow_safe() {
        assert_eq!(scale_ratio_i64(100, 1, 2), 50);
        assert_eq!(scale_ratio_i64(-100, 1, 2), -50);
        assert_eq!(scale_ratio_i64(i64::MAX / 2, 1, 2), i64::MAX / 4 + 1);
        assert_eq!(scale_ratio_i64(10, 3, 0), 0);

        let e0 = exp_decay_bonus_q20(0, 300, 2 * Q_ONE);
        let e100 = exp_decay_bonus_q20(100, 300, 2 * Q_ONE);
        let e900 = exp_decay_bonus_q20(900, 300, 2 * Q_ONE);
        assert_eq!(e0, 2 * Q_ONE);
        assert!(e0 > e100 && e100 > e900 && e900 >= 0);

        assert!(sys_uni_q20(3650) > sys_uni_q20(1000));
        assert!(sys_uni_q20(1000) > sys_uni_q20(0));
    }

    #[test]
    fn domain_context_bonus_zero_baseline_and_capped_sum() {
        let (lex, mut mem) = build_fixture();
        // 零配置基线下恒为 0
        assert_eq!(domain_context_bonus_q20(&lex, &mem, "编译器"), 0);
        // 单字恒为 0
        mem.active_domain_heat = true;
        mem.domain_heats.insert(0, 10);
        assert_eq!(domain_context_bonus_q20(&lex, &mem, "你"), 0);
        let heat_only = domain_context_bonus_q20(&lex, &mem, "编译器");
        assert!(heat_only > 0 && heat_only <= DOMAIN_HEAT_BONUS_CAP_Q20);

        // 叠加前台应用加权并严格受 1.5 Q20 上限约束
        mem.app_domain_bonuses_q20
            .insert("computer".to_string(), 734_003);
        let combined = domain_context_bonus_q20(&lex, &mem, "编译器");
        assert!(combined >= heat_only && combined <= DOMAIN_HEAT_BONUS_CAP_Q20);
    }

    #[test]
    fn query_with_split_meta_layers_and_exact_boundary() {
        let (lex, mem) = build_fixture();
        let (entries, exact_len) = query_with_split_meta(&lex, &mem, 1_700_000_100, "nihao");
        assert!(exact_len >= 2);
        let exact_words: Vec<&str> = entries[..exact_len]
            .iter()
            .map(|e| e.word.as_str())
            .collect();
        // 用户词（layer 0）优先于常用/系统词，前缀扩展词落入 exact_len 之后
        assert_eq!(exact_words[0], "你好呀");
        assert!(exact_words.contains(&"你好"));
        let prefix_words: Vec<&str> = entries[exact_len..]
            .iter()
            .map(|e| e.word.as_str())
            .collect();
        assert!(prefix_words.contains(&"你好吗"));
    }

    #[test]
    fn query_trad_meta_splits_exact_and_prefix() {
        let (lex, _) = build_fixture();
        let entries = query_trad_meta(&lex, "zhongguo");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].word, "中國");
        assert!(entries[0].pinyin.is_some());
        assert_eq!(entries[1].word, "中國人");
        assert!(entries[1].pinyin.is_none());
    }

    #[test]
    fn batch_word_facts_populates_user_common_and_exact_freq() {
        let (lex, mem) = build_fixture();
        let facts = batch_word_facts(
            &lex,
            &mem,
            1_700_000_100,
            "nihao",
            &[
                ("你好呀", Some("nihao")),
                ("你好", Some("nihao")),
                ("泥", None),
            ],
        );
        assert_eq!(facts.len(), 3);
        assert!(facts[0].is_user && facts[0].user_active && facts[0].user_freq == 8);
        assert!(facts[1].is_common && facts[1].exact_freq == Some(3600));
        assert!(facts[1].in_prefix_common);
        assert!(facts[2].exact_freq.is_none());
    }

    #[test]
    fn completion_candidates_only_takes_one_extra_syllable() {
        let (lex, mem) = build_fixture();
        let comps = completion_candidates_meta(&lex, &mem, "lian", 5);
        let words: Vec<&str> = comps.iter().map(|e| e.word.as_str()).collect();
        assert!(
            words.contains(&"联系"),
            "lian 应补全 lianxi → 联系: {words:?}"
        );
        assert!(
            !words.contains(&"两"),
            "liang 非音节边界，不得作为补全: {words:?}"
        );
        // 非完整拼音不触发补全
        assert!(completion_candidates_meta(&lex, &mem, "lia", 5).is_empty());
    }

    #[test]
    fn short_abbrev_and_mixed_meta_recall_channels() {
        let (lex, mem) = build_fixture();
        let short_res = query_short_meta(&lex, &mem, 1_700_000_100, "zg");
        assert!(
            short_res
                .iter()
                .any(|e| e.word == "中国" && e.is_common_for_key)
        );

        let abbrev_res = query_abbrev_full_meta(&lex, &mem, "xzai");
        assert!(abbrev_res.iter().any(|e| e.word == "现在"));

        let mixed_res = query_mixed_meta(&lex, &mem, "shurf");
        assert!(mixed_res.iter().any(|e| e.word == "输入法"));
    }

    #[test]
    fn word_matches_syllable_prefix_enforces_apostrophe_boundary() {
        let (lex, _) = build_fixture();
        let syls = vec!["xi".to_string(), "an".to_string()];
        let mask = words_match_syllable_prefix(&lex, &["西安", "先", "西"], &syls, false);
        assert_eq!(mask, vec![true, false, false]);
    }

    #[test]
    fn span_candidates_and_leading_common_word_work_deterministically() {
        let (lex, mut mem) = build_fixture();
        // 合法 2 字新造用户词应进入整句格子；3 字错位别名「你好呀」应被 user_word_matches_span_key 拦截
        mem.add_user_word("nihao", "泥好", 5, 1_700_000_000);
        let spans = span_candidates(&lex, &mem, "nihao", 8);
        assert!(spans.iter().any(|(w, _, _)| w == "你好"));
        assert!(spans.iter().any(|(w, _, _)| w == "泥好"));
        assert!(!spans.iter().any(|(w, _, _)| w == "你好呀"));

        let pure_init = pure_initial_span_candidates(&lex, &mem, "zg", 8);
        assert!(pure_init.iter().any(|(w, _, _)| w == "中国"));

        let abbrev = abbrev_span_candidates_with_mask(&lex, &mem, "shurf", 8);
        assert!(abbrev.iter().any(|(w, _, _, _)| w == "输入法"));

        assert_eq!(
            leading_common_word(&lex, &mem, "nihao", 2).as_deref(),
            Some("泥好")
        );
        assert_eq!(
            leading_common_word(&lex, &mem, "zhongguo", 2).as_deref(),
            Some("中国")
        );
    }

    /// A1 不变量：同频词条以不同顺序注册进词库，`query_with_split_meta` 输出完全一致。
    /// 覆盖 exact 层（:277 直接迭代）与 prefix 层（:364 直接迭代）对索引顺序的依赖——
    /// 索引顺序由构建期全序排序唯一确定，故召回结果对词条集合排列不变。
    #[test]
    fn query_with_split_meta_is_insertion_order_invariant() {
        let words = ["你", "泥", "尼", "妮", "宜"];
        let mut baseline: Option<Vec<(String, u32, u8)>> = None;
        for order in 0..words.len() {
            let mut lex = MockLexicon::new().with_full_dict_ready();
            for i in 0..words.len() {
                let w = words[(i + order) % words.len()];
                lex.add_sys("ni", w, 1000);
            }
            lex.add_sys("ni", "逆", 500);
            let mem = MockMemory::new();
            let (entries, _) = query_with_split_meta(&lex, &mem, 1_700_000_100, "ni");
            let sig: Vec<(String, u32, u8)> = entries
                .iter()
                .map(|e| (e.word.clone(), e.freq, e.layer))
                .collect();
            match &baseline {
                None => baseline = Some(sig),
                Some(b) => assert_eq!(
                    &sig, b,
                    "order {order}: 召回输出必须与词条注册顺序无关"
                ),
            }
        }
    }

    /// A1 不变量：同频词条不同注册顺序下，`query_short_meta` 输出完全一致。
    #[test]
    fn query_short_meta_is_insertion_order_invariant() {
        let words = ["中国", "中和", "中贺"];
        let mut baseline: Option<Vec<(String, u32)>> = None;
        for order in 0..words.len() {
            let mut lex = MockLexicon::new().with_full_dict_ready();
            for i in 0..words.len() {
                let w = words[(i + order) % words.len()];
                lex.add_sys("zhongguo", w, 1000);
            }
            let mem = MockMemory::new();
            let entries = query_short_meta(&lex, &mem, 1_700_000_100, "zg");
            let sig: Vec<(String, u32)> =
                entries.iter().map(|e| (e.word.clone(), e.freq)).collect();
            match &baseline {
                None => baseline = Some(sig),
                Some(b) => assert_eq!(
                    &sig, b,
                    "order {order}: 简拼召回输出必须与词条注册顺序无关"
                ),
            }
        }
    }
}
