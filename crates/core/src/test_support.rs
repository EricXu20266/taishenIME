//! `#![no_std] + alloc` 确定性测试桩（[`MockLexicon`] 与 [`MockMemory`]）。
//!
//! 供 `recall`、`sentence`、`pipeline` 与 `step` 分阶段单测共用：
//! 严守零 `std`、零 `HashMap`/`HashSet`、零浮点与零墙钟。

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use std::sync::Mutex;

use dict::{
    LexiconEntry, LexiconSnapshot, PolyphoneEntry, RangeAction, SuffixLexiconEntry, WordEntry,
};
use protocol::{Hash128, LogProb};

use crate::memory::{
    DecodeOptions, MemoryFullEntry, MemoryView, MemoryWordEntry, StepMetadata, genesis_memory_hash,
};
use crate::pinyin;

/// 内存只读知识库测试桩：自动维护 full/prefix/short/short_full/suffix 索引与常用/领域/Bigram/LM/神经重排表。
#[derive(Default, Clone)]
pub(crate) struct MockLexicon {
    pub full: BTreeMap<String, Vec<LexiconEntry>>,
    pub prefix: BTreeMap<String, Vec<LexiconEntry>>,
    pub short: BTreeMap<String, Vec<LexiconEntry>>,
    pub short_full: BTreeMap<String, Vec<LexiconEntry>>,
    pub suffix: BTreeMap<String, Vec<SuffixLexiconEntry>>,
    pub trad_full: BTreeMap<String, Vec<LexiconEntry>>,
    pub common_full: BTreeMap<String, Vec<LexiconEntry>>,
    pub common_prefix: BTreeMap<String, Vec<LexiconEntry>>,
    pub common_short: BTreeMap<String, Vec<LexiconEntry>>,
    pub common_short_full: BTreeMap<String, Vec<LexiconEntry>>,
    pub common_ranks: BTreeMap<String, u32>,
    pub domain_names: Vec<String>,
    pub word_domains: BTreeMap<String, usize>,
    pub domain_full: BTreeMap<String, Vec<LexiconEntry>>,
    pub domain_prefix: BTreeMap<String, Vec<LexiconEntry>>,
    pub domain_short: BTreeMap<String, Vec<LexiconEntry>>,
    pub domain_exact_short: BTreeMap<String, Vec<LexiconEntry>>,
    pub bigrams: BTreeMap<(String, String), u32>,
    pub polyphones: BTreeMap<String, Vec<(String, String, u32)>>,
    pub english: Vec<(String, u32)>,
    pub lm_unigrams_log10_q20: BTreeMap<String, i32>,
    pub lm_bigrams_lift_q20: BTreeMap<(String, String), i32>,
    pub neural_enabled: bool,
    pub neural_circuit_break: bool,
    pub neural_scores: BTreeMap<String, LogProb>,
    pub radicals: BTreeMap<String, Vec<String>>,
    pub fake_full_key_count: Option<usize>,
}

impl MockLexicon {
    pub fn new() -> Self {
        Self::default()
    }

    /// 模拟大词库就绪门槛（`full_key_count >= 1000`）。
    pub fn with_full_dict_ready(mut self) -> Self {
        self.fake_full_key_count = Some(2000);
        self
    }

    /// 注册系统词条，自动填充 full / prefix / short / short_full / suffix 索引。
    pub fn add_sys(&mut self, py: &str, word: &str, freq: u32) {
        let key = pinyin::normalize_v(&py.to_lowercase());
        let entry = LexiconEntry {
            word: word.to_string(),
            freq,
            pinyin_len: key.len(),
        };
        insert_sorted_desc(self.full.entry(key.clone()).or_default(), entry.clone());
        for i in 1..=key.len() {
            insert_sorted_desc(
                self.prefix.entry(key[..i].to_string()).or_default(),
                entry.clone(),
            );
        }
        let syls = split_syls(&key);
        if !syls.is_empty() {
            let compact: String = syls.iter().filter_map(|s| s.chars().next()).collect();
            let full_ini: String = syls.iter().map(|s| extract_initial(s)).collect();
            for i in 1..=compact.len() {
                insert_sorted_desc(
                    self.short.entry(compact[..i].to_string()).or_default(),
                    entry.clone(),
                );
            }
            for i in 1..=full_ini.len() {
                insert_sorted_desc(
                    self.short_full
                        .entry(full_ini[..i].to_string())
                        .or_default(),
                    entry.clone(),
                );
            }
            if syls.len() >= 2 {
                for split in 1..syls.len() {
                    let pref_ini: String =
                        syls[..split].iter().map(|s| extract_initial(s)).collect();
                    let suf: String = syls[split..].concat();
                    self.suffix
                        .entry(suf)
                        .or_default()
                        .push(SuffixLexiconEntry {
                            prefix_initials: pref_ini,
                            word: word.to_string(),
                            freq,
                        });
                }
            }
        }
    }

    /// 注册常用词（`rank` 越小越靠前）。
    pub fn add_common(&mut self, py: &str, word: &str, rank: u32) {
        let key = pinyin::normalize_v(&py.to_lowercase());
        let entry = LexiconEntry {
            word: word.to_string(),
            freq: rank,
            pinyin_len: key.len(),
        };
        self.common_ranks
            .entry(word.to_string())
            .and_modify(|r| *r = (*r).min(rank))
            .or_insert(rank);
        insert_sorted_asc(
            self.common_full.entry(key.clone()).or_default(),
            entry.clone(),
        );
        for i in 1..=key.len() {
            insert_sorted_asc(
                self.common_prefix.entry(key[..i].to_string()).or_default(),
                entry.clone(),
            );
        }
        let syls = split_syls(&key);
        if !syls.is_empty() {
            let compact: String = syls.iter().filter_map(|s| s.chars().next()).collect();
            let full_ini: String = syls.iter().map(|s| extract_initial(s)).collect();
            for i in 1..=compact.len() {
                insert_sorted_asc(
                    self.common_short
                        .entry(compact[..i].to_string())
                        .or_default(),
                    entry.clone(),
                );
            }
            for i in 1..=full_ini.len() {
                insert_sorted_asc(
                    self.common_short_full
                        .entry(full_ini[..i].to_string())
                        .or_default(),
                    entry.clone(),
                );
            }
        }
    }

    /// 注册领域名并返回其 domain_id。
    pub fn add_domain(&mut self, name: &str) -> usize {
        if let Some(pos) = self.domain_names.iter().position(|n| n == name) {
            return pos;
        }
        let id = self.domain_names.len();
        self.domain_names.push(name.to_string());
        id
    }

    /// 注册领域词条。
    pub fn add_domain_word(&mut self, domain_id: usize, py: &str, word: &str, freq: u32) {
        let key = pinyin::normalize_v(&py.to_lowercase());
        self.word_domains.insert(word.to_string(), domain_id);
        let entry = LexiconEntry {
            word: word.to_string(),
            freq,
            pinyin_len: key.len(),
        };
        insert_sorted_desc(
            self.domain_full.entry(key.clone()).or_default(),
            entry.clone(),
        );
        for i in 1..=key.len() {
            insert_sorted_desc(
                self.domain_prefix.entry(key[..i].to_string()).or_default(),
                entry.clone(),
            );
        }
        let syls = split_syls(&key);
        if !syls.is_empty() {
            let compact: String = syls.iter().filter_map(|s| s.chars().next()).collect();
            insert_sorted_desc(
                self.domain_exact_short.entry(compact.clone()).or_default(),
                entry.clone(),
            );
            for i in 1..=compact.len() {
                insert_sorted_desc(
                    self.domain_short
                        .entry(compact[..i].to_string())
                        .or_default(),
                    entry.clone(),
                );
            }
        }
    }

    pub fn add_trad(&mut self, py: &str, word: &str, freq: u32) {
        let key = pinyin::normalize_v(&py.to_lowercase());
        insert_sorted_desc(
            self.trad_full.entry(key.clone()).or_default(),
            LexiconEntry {
                word: word.to_string(),
                freq,
                pinyin_len: key.len(),
            },
        );
    }

    pub fn add_bigram(&mut self, prev: &str, next: &str, count: u32) {
        self.bigrams
            .insert((prev.to_string(), next.to_string()), count);
    }

    pub fn add_polyphone(&mut self, misread: &str, word: &str, correct_py: &str, freq: u32) {
        self.polyphones
            .entry(misread.to_string())
            .or_default()
            .push((word.to_string(), correct_py.to_string(), freq));
    }

    pub fn add_english(&mut self, word: &str, rank: u32) {
        self.english.push((word.to_string(), rank));
        self.english.sort_by_key(|(_, r)| *r);
    }

    #[allow(dead_code)]
    pub fn add_lm_unigram_log10_q20(&mut self, word: &str, log10_q20: i32) {
        self.lm_unigrams_log10_q20
            .insert(word.to_string(), log10_q20);
    }

    #[allow(dead_code)]
    pub fn add_lm_bigram_lift_q20(&mut self, prev: &str, curr: &str, lift_q20: i32) {
        self.lm_bigrams_lift_q20
            .insert((prev.to_string(), curr.to_string()), lift_q20);
    }
}

fn split_syls(key: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = key;
    while !rest.is_empty() {
        if let Some((s, r)) = pinyin::split_first_syllable(rest) {
            out.push(s);
            rest = r;
        } else {
            break;
        }
    }
    out
}

fn extract_initial(syl: &str) -> &str {
    if syl.starts_with("zh") || syl.starts_with("ch") || syl.starts_with("sh") {
        &syl[..2]
    } else {
        &syl[..1]
    }
}

fn insert_sorted_desc(vec: &mut Vec<LexiconEntry>, entry: LexiconEntry) {
    if let Some(pos) = vec.iter().position(|e| e.word == entry.word) {
        if entry.freq > vec[pos].freq {
            vec[pos] = entry;
        }
    } else {
        vec.push(entry);
    }
    vec.sort_by(|a, b| {
        a.pinyin_len
            .cmp(&b.pinyin_len)
            .then_with(|| b.freq.cmp(&a.freq))
            .then_with(|| a.word.cmp(&b.word))
    });
}

fn insert_sorted_asc(vec: &mut Vec<LexiconEntry>, entry: LexiconEntry) {
    if let Some(pos) = vec.iter().position(|e| e.word == entry.word) {
        if entry.freq < vec[pos].freq {
            vec[pos] = entry;
        }
    } else {
        vec.push(entry);
    }
    vec.sort_by(|a, b| {
        a.pinyin_len
            .cmp(&b.pinyin_len)
            .then_with(|| a.freq.cmp(&b.freq))
            .then_with(|| a.word.cmp(&b.word))
    });
}

impl LexiconSnapshot for MockLexicon {
    fn entry_count(&self) -> usize {
        self.full.values().map(Vec::len).sum()
    }

    fn content_hash128(&self) -> Hash128 {
        [0xAB; 16]
    }

    fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.prefix.get(prefix) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.full.get(pinyin) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.short.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.short_full.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_suffix(&self, suffix: &str, out: &mut Vec<SuffixLexiconEntry>) {
        out.clear();
        if let Some(v) = self.suffix.get(suffix) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_trad(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        for (k, v) in self.trad_full.range(prefix.to_string()..) {
            if !k.starts_with(prefix) {
                break;
            }
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_trad_meta(&self, key: &str, out: &mut Vec<WordEntry>) {
        out.clear();
        let mut seen = BTreeSet::new();
        if let Some(exact) = self.trad_full.get(key) {
            let py_arc: Arc<str> = Arc::from(key);
            for e in exact {
                if seen.insert(e.word.clone()) {
                    out.push(WordEntry {
                        word: e.word.clone(),
                        pinyin: Some(Arc::clone(&py_arc)),
                        pinyin_len: e.pinyin_len,
                        freq: 0,
                        layer: 3,
                    });
                }
            }
        }
        for (k, v) in self.trad_full.range(key.to_string()..) {
            if !k.starts_with(key) {
                break;
            }
            if k == key {
                continue;
            }
            for e in v {
                if seen.insert(e.word.clone()) {
                    out.push(WordEntry {
                        word: e.word.clone(),
                        pinyin: None,
                        pinyin_len: e.pinyin_len,
                        freq: 0,
                        layer: 3,
                    });
                }
            }
        }
    }

    fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.full
            .get(pinyin)
            .and_then(|v| v.iter().find(|e| e.word == word).map(|e| e.freq))
    }

    fn is_common_word(&self, word: &str) -> bool {
        self.common_ranks.contains_key(word)
    }

    fn common_rank(&self, word: &str) -> Option<u32> {
        self.common_ranks.get(word).copied()
    }

    fn common_rank_for_pinyin(&self, pinyin: &str, is_complete: bool, word: &str) -> Option<u32> {
        if is_complete {
            if let Some(rank) = self.common_full_rank(pinyin, word) {
                return Some(rank);
            }
            if word.chars().count() == 1 {
                return None;
            }
        }
        self.common_rank(word)
    }

    fn lookup_common_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.common_prefix.get(prefix) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_common_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.common_short.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_common_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.common_short_full.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_common_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.common_full.get(pinyin) {
            out.extend(v.iter().cloned());
        }
    }

    fn word_domain(&self, word: &str) -> Option<usize> {
        self.word_domains.get(word).copied()
    }

    fn domain_name(&self, id: usize) -> Option<&str> {
        self.domain_names.get(id).map(String::as_str)
    }

    fn domain_count(&self) -> usize {
        self.domain_names.len()
    }

    fn lookup_domain_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.domain_prefix.get(prefix) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_domain_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.domain_full.get(pinyin) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_domain_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.domain_short.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn lookup_domain_exact_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        out.clear();
        if let Some(v) = self.domain_exact_short.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn bigram_available(&self) -> bool {
        !self.bigrams.is_empty()
    }

    fn bigram_score(&self, prev: &str, next: &str) -> u32 {
        self.bigrams
            .get(&(prev.to_string(), next.to_string()))
            .copied()
            .unwrap_or(0)
    }

    fn has_polyphone_misread(&self) -> bool {
        !self.polyphones.is_empty()
    }

    fn lookup_polyphone_misread(&self, key: &str, limit: usize) -> Vec<PolyphoneEntry> {
        self.polyphones
            .get(key)
            .map(|v| {
                v.iter()
                    .take(limit)
                    .map(|(w, cp, _)| PolyphoneEntry {
                        word: w.clone(),
                        correct_pinyin: Some(cp.clone()),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn lookup_polyphone_misread_with_freq(
        &self,
        key: &str,
        limit: usize,
    ) -> Vec<(String, String, u32)> {
        self.polyphones
            .get(key)
            .map(|v| v.iter().take(limit).cloned().collect())
            .unwrap_or_default()
    }

    fn is_primary_reading(&self, key: &str, is_complete: bool, word: &str, freq: u32) -> bool {
        if !is_complete {
            return true;
        }
        let chars = word.chars().count();
        if chars == 1
            && let Some(best) = self.common_rank(word)
            && best < 150
        {
            let here = self.common_full_rank(key, word);
            if here.is_none_or(|r| r >= 600)
                && freq < 3600
                && self
                    .full
                    .get(key)
                    .is_some_and(|v| v.iter().any(|e| e.word != word && e.freq > freq + 150))
            {
                return false;
            }
        }
        true
    }

    fn word_hints(
        &self,
        key: &str,
        is_complete: bool,
        word: &str,
        freq: u32,
    ) -> (bool, Option<u32>) {
        let primary = self.is_primary_reading(key, is_complete, word, freq);
        let rank = if primary {
            self.common_rank_for_pinyin(key, is_complete, word)
        } else {
            None
        };
        (primary, rank)
    }

    fn canonical_pinyin_for_word(&self, word: &str) -> Option<String> {
        for (k, v) in &self.common_full {
            if v.iter().any(|e| e.word == word) {
                return Some(k.clone());
            }
        }
        for (k, v) in &self.full {
            if v.iter().any(|e| e.word == word) {
                return Some(k.clone());
            }
        }
        None
    }

    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        for (k, v) in &self.full {
            for e in v {
                if !f(k, &e.word, e.freq) {
                    return;
                }
            }
        }
    }

    fn for_each_bigram_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        for ((p, n), &c) in &self.bigrams {
            if !f(p, n, c) {
                return;
            }
        }
    }

    fn full_key_count(&self) -> usize {
        self.fake_full_key_count.unwrap_or(self.full.len())
    }

    fn prefix_word_freq(&self, prefix: &str, word: &str) -> Option<u32> {
        self.prefix
            .get(prefix)
            .and_then(|v| v.iter().find(|e| e.word == word).map(|e| e.freq))
    }

    fn short_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        self.short
            .get(initials)
            .and_then(|v| v.iter().find(|e| e.word == word).map(|e| e.freq))
    }

    fn short_full_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        self.short_full
            .get(initials)
            .and_then(|v| v.iter().find(|e| e.word == word).map(|e| e.freq))
    }

    fn domain_full_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.domain_full
            .get(pinyin)
            .and_then(|v| v.iter().find(|e| e.word == word).map(|e| e.freq))
    }

    fn common_full_rank(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.common_full
            .get(pinyin)
            .and_then(|v| v.iter().find(|e| e.word == word).map(|e| e.freq))
    }

    fn common_prefix_has_word(&self, prefix: &str, word: &str) -> bool {
        self.common_prefix
            .get(prefix)
            .is_some_and(|v| v.iter().any(|e| e.word == word))
    }

    fn scan_common_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        for (k, v) in self.common_full.range(from.to_string()..) {
            match filter(k) {
                RangeAction::Stop => break,
                RangeAction::Skip => continue,
                RangeAction::Visit => {
                    for e in v {
                        if !on_entry(k, &e.word, e.freq) {
                            return;
                        }
                    }
                }
            }
        }
    }

    fn scan_system_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        for (k, v) in self.full.range(from.to_string()..) {
            match filter(k) {
                RangeAction::Stop => break,
                RangeAction::Skip => continue,
                RangeAction::Visit => {
                    for e in v {
                        if !on_entry(k, &e.word, e.freq) {
                            return;
                        }
                    }
                }
            }
        }
    }

    fn scan_domain_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        for (k, v) in self.domain_full.range(from.to_string()..) {
            match filter(k) {
                RangeAction::Stop => break,
                RangeAction::Skip => continue,
                RangeAction::Visit => {
                    for e in v {
                        if !on_entry(k, &e.word, e.freq) {
                            return;
                        }
                    }
                }
            }
        }
    }

    fn lookup_english(&self, prefix: &str) -> Vec<String> {
        let lower = prefix.to_ascii_lowercase();
        let mut exact = Vec::new();
        let mut rest = Vec::new();
        for (w, _) in &self.english {
            let wl = w.to_ascii_lowercase();
            if wl == lower {
                exact.push(w.clone());
            } else if wl.starts_with(&lower) {
                rest.push(w.clone());
            }
        }
        exact.extend(rest);
        exact.truncate(8);
        exact
    }

    fn is_strong_english_prefix(
        &self,
        input: &str,
        min_num: usize,
        min_den: usize,
        max_rank: u32,
    ) -> bool {
        let lower = input.to_ascii_lowercase();
        self.english.iter().any(|(w, r)| {
            *r <= max_rank
                && w.to_ascii_lowercase().starts_with(&lower)
                && lower.len().saturating_mul(min_den) >= w.len().saturating_mul(min_num)
        })
    }

    fn lm_available(&self) -> bool {
        !self.lm_unigrams_log10_q20.is_empty() || !self.lm_bigrams_lift_q20.is_empty()
    }

    fn lm_unigram_log10_q20(&self, word: &str) -> Option<i32> {
        self.lm_unigrams_log10_q20.get(word).copied()
    }

    fn lm_unigram_nats_q20(&self, word: &str) -> Option<i32> {
        self.lm_unigrams_log10_q20
            .get(word)
            .map(|&v| ((i64::from(v) * 2_414_427) >> 20) as i32)
    }

    fn lm_direct_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        let p = prev?;
        self.lm_bigrams_lift_q20
            .get(&(p.to_string(), curr.to_string()))
            .copied()
    }

    fn lm_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        self.lm_direct_bigram_lift_nats_q20(prev, curr)
    }

    fn neural_lm_available(&self) -> bool {
        self.neural_enabled
    }

    fn score_neural_candidates(
        &self,
        _context: &str,
        candidates: &[&str],
        _max_trie_nodes: usize,
    ) -> Option<Vec<LogProb>> {
        if !self.neural_enabled || self.neural_circuit_break {
            return None;
        }
        Some(
            candidates
                .iter()
                .map(|&c| self.neural_scores.get(c).copied().unwrap_or(-2048))
                .collect(),
        )
    }

    fn lookup_radical(&self, key: &str, out: &mut Vec<String>) {
        if let Some(words) = self.radicals.get(key) {
            out.extend(words.iter().cloned());
        }
    }
}

/// 内存只读用户记忆测试桩：覆盖短语/置顶/降权/编码级作用域/上下文/用户词/领域热度与前台应用加权。
#[derive(Default, Clone)]
pub(crate) struct MockMemory {
    pub epoch: u64,
    pub phrases: BTreeMap<String, (String, bool)>,
    pub pins: BTreeSet<String>,
    pub demotes: BTreeSet<String>,
    pub scoped_pins: BTreeSet<(String, String)>,
    pub scoped_demotes: BTreeSet<(String, String)>,
    pub learned_ctx: BTreeMap<String, Vec<(String, u32)>>,
    pub prior_ctx: BTreeMap<String, Vec<(String, u32)>>,
    pub user_words: BTreeSet<String>,
    pub user_full: BTreeMap<String, Vec<MemoryFullEntry>>,
    pub user_prefix: BTreeMap<String, Vec<MemoryWordEntry>>,
    pub user_short: BTreeMap<String, Vec<MemoryWordEntry>>,
    pub user_short_full: BTreeMap<String, Vec<MemoryWordEntry>>,
    pub user_readings: BTreeMap<String, Vec<(String, u32, i64)>>,
    pub domain_heats: BTreeMap<usize, i64>,
    pub active_domain_heat: bool,
    pub app_domain_bonuses_q20: BTreeMap<String, i64>,
    pub decode_opts: DecodeOptions,
    pub capture_meta: bool,
    pub last_meta: Arc<Mutex<Option<StepMetadata>>>,
}

impl MockMemory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_phrase(&mut self, code: &str, text: &str, is_user: bool) {
        self.phrases
            .insert(code.to_lowercase(), (text.to_string(), is_user));
    }

    pub fn add_user_word(&mut self, py: &str, word: &str, freq: u32, last_used: i64) {
        let key = pinyin::normalize_v(&py.to_lowercase());
        self.user_words.insert(word.to_string());
        self.user_full
            .entry(key.clone())
            .or_default()
            .push((word.to_string(), freq));
        self.user_readings
            .entry(word.to_string())
            .or_default()
            .push((key.clone(), freq, last_used));
        let entry = MemoryWordEntry {
            word: word.to_string(),
            freq,
            last_used,
            pinyin_len: key.len(),
        };
        for i in 1..=key.len() {
            self.user_prefix
                .entry(key[..i].to_string())
                .or_default()
                .push(entry.clone());
        }
        let syls = split_syls(&key);
        if !syls.is_empty() {
            let compact: String = syls.iter().filter_map(|s| s.chars().next()).collect();
            let full_ini: String = syls.iter().map(|s| extract_initial(s)).collect();
            for i in 1..=compact.len() {
                self.user_short
                    .entry(compact[..i].to_string())
                    .or_default()
                    .push(entry.clone());
            }
            for i in 1..=full_ini.len() {
                self.user_short_full
                    .entry(full_ini[..i].to_string())
                    .or_default()
                    .push(entry.clone());
            }
        }
    }
}

impl MemoryView for MockMemory {
    fn epoch(&self) -> u64 {
        self.epoch
    }

    fn content_hash128(&self) -> Hash128 {
        genesis_memory_hash()
    }

    fn lookup_phrase(&self, code: &str) -> Option<&str> {
        self.phrases.get(code).map(|(t, _)| t.as_str())
    }

    fn is_user_phrase(&self, code: &str) -> bool {
        self.phrases.get(code).is_some_and(|(_, u)| *u)
    }

    fn context_prior(&self, prev: &str) -> &[(String, u32)] {
        self.prior_ctx.get(prev).map(Vec::as_slice).unwrap_or(&[])
    }

    fn learned_context(&self, prev: &str) -> &[(String, u32)] {
        self.learned_ctx.get(prev).map(Vec::as_slice).unwrap_or(&[])
    }

    fn is_pinned(&self, word: &str) -> bool {
        self.pins.contains(word)
    }

    fn is_demoted(&self, word: &str) -> bool {
        self.demotes.contains(word)
    }

    fn is_pinned_for(&self, pinyin: &str, word: &str) -> bool {
        let key = pinyin::normalize_v(&pinyin.to_lowercase());
        if self
            .scoped_demotes
            .contains(&(key.clone(), word.to_string()))
        {
            return false;
        }
        if self.scoped_pins.contains(&(key, word.to_string())) {
            return true;
        }
        !self.demotes.contains(word) && self.pins.contains(word)
    }

    fn is_scoped_pinned(&self, pinyin: &str, word: &str) -> bool {
        let key = pinyin::normalize_v(&pinyin.to_lowercase());
        self.scoped_pins.contains(&(key, word.to_string()))
    }

    fn is_demoted_for(&self, pinyin: &str, word: &str) -> bool {
        let key = pinyin::normalize_v(&pinyin.to_lowercase());
        if self.scoped_pins.contains(&(key.clone(), word.to_string())) {
            return false;
        }
        if self.scoped_demotes.contains(&(key, word.to_string())) {
            return true;
        }
        self.demotes.contains(word)
    }

    fn is_user_word(&self, word: &str) -> bool {
        self.user_words.contains(word)
    }

    fn domain_heat(&self, domain_id: usize) -> i64 {
        self.domain_heats.get(&domain_id).copied().unwrap_or(0)
    }

    fn has_active_domain_heat(&self) -> bool {
        self.active_domain_heat
    }

    fn has_active_app_domain(&self) -> bool {
        !self.app_domain_bonuses_q20.is_empty()
    }

    fn app_domain_bonus_q20(&self, domain_name: &str) -> i64 {
        self.app_domain_bonuses_q20
            .get(domain_name)
            .copied()
            .unwrap_or(0)
    }

    fn user_prefix_entries(&self, prefix: &str, out: &mut Vec<MemoryWordEntry>) {
        if let Some(v) = self.user_prefix.get(prefix) {
            out.extend(v.iter().cloned());
        }
    }

    fn user_short_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        if let Some(v) = self.user_short.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn user_short_full_entries(&self, initials: &str, out: &mut Vec<MemoryWordEntry>) {
        if let Some(v) = self.user_short_full.get(initials) {
            out.extend(v.iter().cloned());
        }
    }

    fn user_full_entries(&self, pinyin: &str, out: &mut Vec<MemoryFullEntry>) {
        if let Some(v) = self.user_full.get(pinyin) {
            out.extend(v.iter().cloned());
        }
    }

    fn user_word_readings(&self, word: &str, out: &mut Vec<(String, u32, i64)>) {
        if let Some(v) = self.user_readings.get(word) {
            out.extend(v.iter().cloned());
        }
    }

    fn has_user_word_readings(&self, word: &str) -> bool {
        self.user_readings.contains_key(word)
    }

    fn for_each_user_full(&self, f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool) {
        for (k, v) in &self.user_full {
            if !f(k, v) {
                return;
            }
        }
    }

    fn for_each_user_full_range(
        &self,
        lo: &str,
        hi: Option<&str>,
        f: &mut dyn FnMut(&str, &[MemoryFullEntry]) -> bool,
    ) {
        for (k, v) in self.user_full.range(lo.to_string()..) {
            if let Some(h) = hi
                && k.as_str() >= h
            {
                break;
            }
            if !f(k, v) {
                return;
            }
        }
    }

    fn decode_options(&self) -> DecodeOptions {
        self.decode_opts
    }

    fn wants_step_metadata(&self) -> bool {
        self.capture_meta
    }

    fn observe_step(&self, meta: &StepMetadata) {
        if self.capture_meta
            && let Ok(mut guard) = self.last_meta.lock()
        {
            *guard = Some(meta.clone());
        }
    }
}
