//! 组合不可变只读知识快照（[`ReadOnlyLexicon`]），实现 [`LexiconSnapshot`]。
//!
//! 所有方法均仅接受 `&self`（严格 H2 只读，无任何写方法或可变运行态）。

use std::collections::BTreeSet;
use std::ops::Bound;
use std::sync::{Arc, OnceLock};

use protocol::{Hash128, LogProb};

use crate::bigram::BigramLexicon;
use crate::common::CommonLexicon;
use crate::domain::DomainLexicon;
use crate::english;
use crate::hash::combine_lexicon_provenance;
use crate::lm::NgramLm;
use crate::mapped::MappedIndex;
use crate::polyphone::PolyphoneMisreadTable;
use crate::snapshot::{
    LexiconEntry, LexiconSnapshot, LmContextKey, LmEdgeQ20, LmWordKey, NeuralScorer,
    PolyphoneEntry, RadicalLookup, RangeAction, SuffixLexiconEntry, WordEntry,
};
use crate::system::{FullMapRef, SystemLexicon};

/// 进程级不可变只读词库快照（聚合系统 / 常用 / 领域 / Bigram / 多音字误读 / 可选只读 LM 与神经重排钩子）。
#[derive(Clone)]
pub struct ReadOnlyLexicon {
    system: Arc<SystemLexicon>,
    common: Arc<CommonLexicon>,
    domain: Arc<DomainLexicon>,
    bigram: Arc<BigramLexicon>,
    polyphone: Arc<PolyphoneMisreadTable>,
    lm: Option<Arc<NgramLm>>,
    neural: Option<Arc<dyn NeuralScorer>>,
    radical: Option<Arc<dyn RadicalLookup>>,
    hash: OnceLock<Hash128>,
}

impl std::fmt::Debug for ReadOnlyLexicon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadOnlyLexicon")
            .field("system_full_entries", &self.system.full_entry_count())
            .field("common_entries", &self.common.entry_count())
            .field("domain_count", &self.domain.domain_names_slice().len())
            .field("bigram_available", &self.bigram.is_available())
            .field("polyphone_non_empty", &!self.polyphone.is_empty())
            .field("lm_loaded", &self.lm.is_some())
            .field("neural_loaded", &self.neural.is_some())
            .finish()
    }
}

impl Default for ReadOnlyLexicon {
    fn default() -> Self {
        Self::empty()
    }
}

impl ReadOnlyLexicon {
    /// 构造空只读快照。
    pub fn empty() -> Self {
        Self::new(
            Arc::new(SystemLexicon::empty()),
            Arc::new(CommonLexicon::empty()),
            Arc::new(DomainLexicon::empty()),
            Arc::new(BigramLexicon::empty()),
            Arc::new(PolyphoneMisreadTable::empty()),
        )
    }

    /// 组合五个只读子快照为不可变进程级快照。
    pub fn new(
        system: Arc<SystemLexicon>,
        common: Arc<CommonLexicon>,
        domain: Arc<DomainLexicon>,
        bigram: Arc<BigramLexicon>,
        polyphone: Arc<PolyphoneMisreadTable>,
    ) -> Self {
        Self {
            system,
            common,
            domain,
            bigram,
            polyphone,
            lm: None,
            neural: None,
            radical: None,
            hash: OnceLock::new(),
        }
    }

    /// 挂载只读 n-gram 语言模型快照（值语义消耗构造，严格遵守 H2 零 `&mut self`）。
    pub fn with_lm(mut self, lm: Option<Arc<NgramLm>>) -> Self {
        self.lm = lm;
        self
    }

    /// 挂载只读神经语言模型打分钩子（值语义消耗构造，严格遵守 H2 零 `&mut self`）。
    pub fn with_neural_scorer(mut self, neural: Option<Arc<dyn NeuralScorer>>) -> Self {
        self.neural = neural;
        self
    }

    /// 挂载只读拆字反查钩子（值语义消耗构造，严格遵守 H2 零 `&mut self`）。
    pub fn with_radical_lookup(mut self, radical: Option<Arc<dyn RadicalLookup>>) -> Self {
        self.radical = radical;
        self
    }

    #[inline]
    pub fn lm(&self) -> Option<&Arc<NgramLm>> {
        self.lm.as_ref()
    }

    #[inline]
    pub fn has_neural_scorer(&self) -> bool {
        self.neural.as_ref().is_some_and(|n| n.is_available())
    }

    #[inline]
    pub fn system(&self) -> &SystemLexicon {
        &self.system
    }

    #[inline]
    pub fn common(&self) -> &CommonLexicon {
        &self.common
    }

    #[inline]
    pub fn domain(&self) -> &DomainLexicon {
        &self.domain
    }

    #[inline]
    pub fn bigram(&self) -> &BigramLexicon {
        &self.bigram
    }

    #[inline]
    pub fn polyphone(&self) -> &PolyphoneMisreadTable {
        &self.polyphone
    }

    /// 繁体字库只读查询（输入 `norm_key` 须已完成小写与 `v` 规范化；系统繁体优先，再叠加领域繁体）。
    pub fn query_trad_norm(&self, norm_key: &str) -> Vec<String> {
        let mut result: Vec<String> = Vec::new();
        for idx in [self.system.trad_index(), self.domain.trad_index()] {
            if let Some(entries) = idx.get(norm_key) {
                for e in entries.iter() {
                    if !result.iter().any(|x| x == e.word) {
                        result.push(e.word.to_string());
                    }
                }
            }
        }
        result
    }

    /// 繁体字库只读带元数据查询（精确匹配优先于前缀扩展，去重；`freq` 统一置 0 不透传原生计数）。
    pub fn query_trad_meta_norm(&self, norm_key: &str) -> Vec<WordEntry> {
        if norm_key.is_empty() {
            return Vec::new();
        }
        let key_len = norm_key.len();
        let key_arc: Arc<str> = Arc::from(norm_key);
        let mut result: Vec<WordEntry> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let sources = [
            (self.system.trad_index(), 3u8),
            (self.domain.trad_index(), 4u8),
        ];
        for (idx, layer) in sources {
            if let Some(entries) = idx.get(norm_key) {
                for e in entries.iter_with_pinyin_len(key_len).take(60) {
                    if !seen.contains(e.word) {
                        let w = e.word.to_string();
                        seen.insert(w.clone());
                        result.push(WordEntry {
                            word: w,
                            pinyin: Some(Arc::clone(&key_arc)),
                            pinyin_len: e.pinyin_len,
                            freq: 0,
                            layer,
                        });
                    }
                }
            }
        }
        for (idx, layer) in sources {
            if let Some(entries) = idx.get(norm_key) {
                for e in entries.iter_without_pinyin_len(key_len).take(60) {
                    if !seen.contains(e.word) {
                        let w = e.word.to_string();
                        seen.insert(w.clone());
                        result.push(WordEntry {
                            word: w,
                            pinyin: None,
                            pinyin_len: e.pinyin_len,
                            freq: 0,
                            layer,
                        });
                    }
                }
            }
        }
        result
    }

    /// 整句词图多音字误读查询（带正确读音词频回查）。
    pub fn lookup_polyphone_misread_with_freq(
        &self,
        key: &str,
        limit: usize,
    ) -> Vec<(String, String, u32)> {
        self.polyphone
            .lookup_with_freq(key, limit, Some(&self.system), Some(&self.common))
    }

    fn is_primary_reading_inner(
        &self,
        key: &str,
        is_complete: bool,
        word: &str,
        freq: u32,
        common_for_key: Option<&Vec<(String, u32)>>,
        full_for_key: Option<crate::mapped::EntriesView<'_>>,
    ) -> bool {
        if !is_complete {
            return true;
        }
        let char_len = word.chars().count();
        if char_len >= 2 {
            let in_common_here = common_for_key.is_some_and(|es| es.iter().any(|(w, _)| w == word));
            if !in_common_here
                && freq > 0
                && freq < 200
                && full_for_key
                    .is_some_and(|es| es.iter().any(|e| e.word != word && e.freq >= 1500))
            {
                return false;
            }
            return true;
        }
        if char_len != 1 {
            return true;
        }
        if key == "de" && word == "地" {
            return true;
        }
        if let Some(best_rank) = self.common.common_rank(word)
            && best_rank < 150
        {
            let rank_here =
                common_for_key.and_then(|es| es.iter().find(|(w, _)| w == word).map(|(_, r)| *r));
            if rank_here.is_none_or(|r| r >= 600)
                && freq < 3600
                && full_for_key
                    .is_some_and(|es| es.iter().any(|e| e.word != word && e.freq > freq + 150))
            {
                return false;
            }
        }
        true
    }
}

fn push_mapped_entries(idx: &MappedIndex, key: &str, out: &mut Vec<LexiconEntry>) {
    if let Some(entries) = idx.get(key) {
        out.extend(entries.iter().map(|e| LexiconEntry {
            word: e.word.to_string(),
            freq: e.freq,
            pinyin_len: e.pinyin_len,
        }));
    }
}

impl LexiconSnapshot for ReadOnlyLexicon {
    fn entry_count(&self) -> usize {
        self.system.full_entry_count()
    }

    fn content_hash128(&self) -> Hash128 {
        *self.hash.get_or_init(|| {
            combine_lexicon_provenance(
                (!self.system.is_empty()).then(|| self.system.content_hash128()),
                (!self.common.is_empty()).then(|| self.common.content_hash128()),
                (!self.domain.is_empty()).then(|| self.domain.content_hash128()),
                self.bigram
                    .is_available()
                    .then(|| self.bigram.content_hash128()),
                (!self.polyphone.is_empty()).then(|| self.polyphone.content_hash128()),
            )
        })
    }

    fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.system.index(), prefix, out);
    }

    fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.system.full_index(), pinyin, out);
    }

    fn for_each_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        if let Some(entries) = self.system.full_index().get(pinyin) {
            for e in entries.iter() {
                if !f(e.word, e.freq) {
                    break;
                }
            }
        }
    }

    fn lookup_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.system.short_index(), initials, out);
    }

    fn for_each_short(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        if let Some(entries) = self.system.short_index().get(initials) {
            for e in entries.iter() {
                if !f(e.word, e.freq, e.pinyin_len) {
                    break;
                }
            }
        }
    }

    fn lookup_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.system.short_index_full(), initials, out);
    }

    fn for_each_short_full(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        if let Some(entries) = self.system.short_index_full().get(initials) {
            for e in entries.iter() {
                if !f(e.word, e.freq, e.pinyin_len) {
                    break;
                }
            }
        }
    }

    fn lookup_suffix(&self, suffix: &str, out: &mut Vec<SuffixLexiconEntry>) {
        if let Some(entries) = self.system.suffix_index().get(suffix) {
            out.extend(entries.iter().map(|e| SuffixLexiconEntry {
                prefix_initials: e.prefix_initials.to_string(),
                word: e.word.to_string(),
                freq: e.freq,
            }));
        }
    }

    fn for_each_suffix(&self, suffix: &str, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        if let Some(entries) = self.system.suffix_index().get(suffix) {
            for e in entries.iter() {
                if !f(e.prefix_initials, e.word, e.freq) {
                    break;
                }
            }
        }
    }

    fn lookup_trad(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for idx in [self.system.trad_index(), self.domain.trad_index()] {
            if let Some(entries) = idx.get(prefix) {
                for e in entries.iter() {
                    if seen.insert(e.word.to_string()) {
                        out.push(LexiconEntry {
                            word: e.word.to_string(),
                            freq: e.freq,
                            pinyin_len: e.pinyin_len,
                        });
                    }
                }
            }
        }
    }

    fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.system.exact_word_freq(pinyin, word)
    }

    fn exact_word_freqs(&self, pinyin: &str, words: &[&str]) -> Vec<Option<u32>> {
        self.system.exact_word_freqs(pinyin, words)
    }

    fn is_common_word(&self, word: &str) -> bool {
        self.common.is_common_word(word)
    }

    fn common_rank(&self, word: &str) -> Option<u32> {
        self.common.common_rank(word)
    }

    fn common_rank_for_pinyin(&self, pinyin: &str, is_complete: bool, word: &str) -> Option<u32> {
        let common_for_key = if is_complete {
            self.common.full_index().get(pinyin)
        } else {
            None
        };
        self.common
            .common_rank_for_pinyin_norm(is_complete, word, common_for_key)
    }

    fn lookup_common_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        if let Some(entries) = self.common.index().get(prefix) {
            out.extend(entries.iter().map(|(w, rank, py_len)| LexiconEntry {
                word: w.clone(),
                freq: *rank,
                pinyin_len: *py_len,
            }));
        }
    }

    fn lookup_common_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        if let Some(entries) = self.common.short_index().get(initials) {
            out.extend(entries.iter().map(|(w, rank, py_len)| LexiconEntry {
                word: w.clone(),
                freq: *rank,
                pinyin_len: *py_len,
            }));
        }
    }

    fn for_each_common_short(&self, initials: &str, f: &mut dyn FnMut(&str, u32, usize) -> bool) {
        if let Some(entries) = self.common.short_index().get(initials) {
            for (w, rank, py_len) in entries {
                if !f(w.as_str(), *rank, *py_len) {
                    break;
                }
            }
        }
    }

    fn lookup_common_short_full(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        if let Some(entries) = self.common.short_full_index().get(initials) {
            out.extend(entries.iter().map(|(w, rank, py_len)| LexiconEntry {
                word: w.clone(),
                freq: *rank,
                pinyin_len: *py_len,
            }));
        }
    }

    fn for_each_common_short_full(
        &self,
        initials: &str,
        f: &mut dyn FnMut(&str, u32, usize) -> bool,
    ) {
        if let Some(entries) = self.common.short_full_index().get(initials) {
            for (w, rank, py_len) in entries {
                if !f(w.as_str(), *rank, *py_len) {
                    break;
                }
            }
        }
    }

    fn lookup_common_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        if let Some(entries) = self.common.full_index().get(pinyin) {
            let py_len = pinyin.len();
            out.extend(entries.iter().map(|(w, rank)| LexiconEntry {
                word: w.clone(),
                freq: *rank,
                pinyin_len: py_len,
            }));
        }
    }

    fn for_each_common_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        if let Some(entries) = self.common.full_index().get(pinyin) {
            for (w, rank) in entries {
                if !f(w.as_str(), *rank) {
                    break;
                }
            }
        }
    }

    fn word_domain(&self, word: &str) -> Option<usize> {
        self.domain.word_domain(word)
    }

    fn domain_name(&self, id: usize) -> Option<&str> {
        self.domain.domain_name(id)
    }

    fn domain_count(&self) -> usize {
        self.domain.domain_names_slice().len()
    }

    fn lookup_domain_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.domain.index(), prefix, out);
    }

    fn lookup_domain_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.domain.full_index(), pinyin, out);
    }

    fn for_each_domain_full(&self, pinyin: &str, f: &mut dyn FnMut(&str, u32) -> bool) {
        if let Some(entries) = self.domain.full_index().get(pinyin) {
            for e in entries.iter() {
                if !f(e.word, e.freq) {
                    break;
                }
            }
        }
    }

    fn lookup_domain_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.domain.short_index(), initials, out);
    }

    fn lookup_domain_exact_short(&self, initials: &str, out: &mut Vec<LexiconEntry>) {
        push_mapped_entries(self.domain.exact_short_index(), initials, out);
    }

    fn bigram_available(&self) -> bool {
        self.bigram.is_available()
    }

    fn bigram_score(&self, prev: &str, next: &str) -> u32 {
        self.bigram.score(prev, next)
    }

    fn bigram_scores(&self, prev: &str, nexts: &[&str]) -> Vec<u32> {
        self.bigram.scores(prev, nexts)
    }

    fn has_polyphone_misread(&self) -> bool {
        !self.polyphone.is_empty()
    }

    fn lookup_polyphone_misread(&self, key: &str, limit: usize) -> Vec<PolyphoneEntry> {
        self.polyphone.lookup(key, limit)
    }

    fn is_primary_reading(&self, key: &str, is_complete: bool, word: &str, freq: u32) -> bool {
        if !is_complete {
            return true;
        }
        self.is_primary_reading_inner(
            key,
            true,
            word,
            freq,
            self.common.full_index().get(key),
            self.system.full_index().get(key),
        )
    }

    fn word_hints(
        &self,
        key: &str,
        is_complete: bool,
        word: &str,
        freq: u32,
    ) -> (bool, Option<u32>) {
        let common_for_key = if is_complete {
            self.common.full_index().get(key)
        } else {
            None
        };
        let full_for_key = if is_complete && (word.chars().count() == 1 || (freq > 0 && freq < 200))
        {
            self.system.full_index().get(key)
        } else {
            None
        };
        let primary = self.is_primary_reading_inner(
            key,
            is_complete,
            word,
            freq,
            common_for_key,
            full_for_key,
        );
        let rank = if primary {
            self.common
                .common_rank_for_pinyin_norm(is_complete, word, common_for_key)
        } else {
            None
        };
        (primary, rank)
    }

    fn word_hints_batch(
        &self,
        key: &str,
        is_complete: bool,
        items: &[(&str, u32)],
    ) -> Vec<(bool, Option<u32>)> {
        if items.is_empty() {
            return Vec::new();
        }
        if !is_complete {
            return items
                .iter()
                .map(|&(word, _)| (true, self.common.common_rank(word)))
                .collect();
        }
        let common_for_key = self.common.full_index().get(key);
        let full_for_key = self.system.full_index().get(key);
        // O(N) 预计算该拼音下词频最高的两个词（用于 O(1) 判定是否存在其他词频更高的同音词）
        let mut top1: Option<(&str, u32)> = None;
        let mut top2_freq: u32 = 0;
        if let Some(ref entries) = full_for_key {
            for e in entries.iter() {
                if top1.is_none_or(|(_, f)| e.freq > f) {
                    if let Some((_, prev_f)) = top1 {
                        top2_freq = top2_freq.max(prev_f);
                    }
                    top1 = Some((e.word, e.freq));
                } else if top1.is_some_and(|(w, _)| w != e.word) {
                    top2_freq = top2_freq.max(e.freq);
                }
            }
        }
        let max_other_freq = |word: &str| -> u32 {
            match top1 {
                Some((w1, f1)) if w1 != word => f1,
                _ => top2_freq,
            }
        };

        items
            .iter()
            .map(|&(word, freq)| {
                let char_len = word.chars().count();
                let primary = if char_len >= 2 {
                    let in_common_here =
                        common_for_key.is_some_and(|es| es.iter().any(|(w, _)| w == word));
                    !(freq > 0 && freq < 200 && !in_common_here && max_other_freq(word) >= 1500)
                } else if char_len == 1 {
                    if key == "de" && word == "地" {
                        true
                    } else if let Some(best_rank) = self.common.common_rank(word)
                        && best_rank < 150
                    {
                        let rank_here = common_for_key
                            .and_then(|es| es.iter().find(|(w, _)| w == word).map(|(_, r)| *r));
                        !(rank_here.is_none_or(|r| r >= 600)
                            && freq < 3600
                            && max_other_freq(word) > freq + 150)
                    } else {
                        true
                    }
                } else {
                    true
                };
                let rank = if primary {
                    self.common
                        .common_rank_for_pinyin_norm(true, word, common_for_key)
                } else {
                    None
                };
                (primary, rank)
            })
            .collect()
    }

    fn canonical_pinyin_for_word(&self, word: &str) -> Option<String> {
        let layers = [
            FullMapRef::BTree(self.common.full_index()),
            FullMapRef::Mapped(self.domain.full_index()),
            FullMapRef::Mapped(self.system.full_index()),
        ];
        for idx in layers {
            for (pinyin, words) in idx.iter() {
                if words.into_iter().any(|(candidate, _)| candidate == word) {
                    return Some(pinyin.to_string());
                }
            }
        }
        None
    }

    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        self.system.for_each_full_entry(f);
    }

    fn for_each_bigram_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        self.bigram.for_each_pair(f);
    }

    fn full_key_count(&self) -> usize {
        self.system.full_index().len()
    }

    fn prefix_word_freq(&self, prefix: &str, word: &str) -> Option<u32> {
        self.system
            .index()
            .get(prefix)
            .and_then(|es| es.find_word_freq(word))
    }

    fn short_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        self.system
            .short_index()
            .get(initials)
            .and_then(|es| es.find_word_freq(word))
    }

    fn short_full_word_freq(&self, initials: &str, word: &str) -> Option<u32> {
        self.system
            .short_index_full()
            .get(initials)
            .and_then(|es| es.find_word_freq(word))
    }

    fn domain_full_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.domain
            .full_index()
            .get(pinyin)
            .and_then(|es| es.find_word_freq(word))
    }

    fn common_full_rank(&self, pinyin: &str, word: &str) -> Option<u32> {
        self.common
            .full_index()
            .get(pinyin)
            .and_then(|es| es.iter().find(|(w, _)| w == word).map(|(_, r)| *r))
    }

    fn common_prefix_has_word(&self, prefix: &str, word: &str) -> bool {
        self.common
            .index()
            .get(prefix)
            .is_some_and(|es| es.iter().any(|(w, _, _)| w == word))
    }

    fn lookup_trad_meta(&self, key: &str, out: &mut Vec<WordEntry>) {
        out.extend(self.query_trad_meta_norm(key));
    }

    fn lookup_polyphone_misread_with_freq(
        &self,
        key: &str,
        limit: usize,
    ) -> Vec<(String, String, u32)> {
        ReadOnlyLexicon::lookup_polyphone_misread_with_freq(self, key, limit)
    }

    fn scan_common_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        for (py, words) in self
            .common
            .full_index()
            .range::<str, _>((Bound::Included(from), Bound::Unbounded))
        {
            match filter(py.as_str()) {
                RangeAction::Visit => {
                    for (w, rank) in words {
                        if !on_entry(py.as_str(), w.as_str(), *rank) {
                            return;
                        }
                    }
                }
                RangeAction::Skip => {}
                RangeAction::Stop => break,
            }
        }
    }

    fn scan_system_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        for (py, lazy) in self.system.full_index().range_from_lazy(from) {
            match filter(py) {
                RangeAction::Visit => {
                    for e in lazy.entries().iter() {
                        if !on_entry(py, e.word, e.freq) {
                            return;
                        }
                    }
                }
                RangeAction::Skip => {}
                RangeAction::Stop => break,
            }
        }
    }

    fn scan_domain_full_from(
        &self,
        from: &str,
        filter: &mut dyn FnMut(&str) -> RangeAction,
        on_entry: &mut dyn FnMut(&str, &str, u32) -> bool,
    ) {
        for (py, lazy) in self.domain.full_index().range_from_lazy(from) {
            match filter(py) {
                RangeAction::Visit => {
                    for e in lazy.entries().iter() {
                        if !on_entry(py, e.word, e.freq) {
                            return;
                        }
                    }
                }
                RangeAction::Skip => {}
                RangeAction::Stop => break,
            }
        }
    }

    fn lookup_english(&self, prefix: &str) -> Vec<String> {
        english::query(prefix)
    }

    fn is_strong_english_prefix(
        &self,
        input: &str,
        min_num: usize,
        min_den: usize,
        max_rank: u32,
    ) -> bool {
        english::is_strong_prefix_ratio(input, min_num, min_den, max_rank)
    }

    fn lm_available(&self) -> bool {
        self.lm.is_some()
    }

    fn lm_unigram_log10_q20(&self, word: &str) -> Option<i32> {
        self.lm.as_ref()?.unigram_log10_q20(word)
    }

    fn lm_unigram_nats_q20(&self, word: &str) -> Option<i32> {
        self.lm.as_ref()?.unigram_nats_q20(word)
    }

    fn lm_prepare_word(&self, word: &str) -> Option<LmWordKey> {
        Some(self.lm.as_ref()?.prepare_word(word))
    }

    fn lm_prepare_context(&self, prev: &str) -> Option<LmContextKey> {
        Some(self.lm.as_ref()?.prepare_context(prev))
    }

    fn lm_lookup_edge_q20(&self, ctx: &LmContextKey, wk: &LmWordKey) -> Option<LmEdgeQ20> {
        Some(self.lm.as_ref()?.lookup_edge_q20(ctx, wk))
    }

    fn lm_lookup_bos_nats_q20(&self, wk: &LmWordKey) -> Option<i32> {
        self.lm.as_ref()?.lookup_bos_nats_q20(wk)
    }

    fn lm_backoff_bos_nats_q20(&self) -> Option<i32> {
        Some(self.lm.as_ref()?.backoff_bos_nats_q20())
    }

    fn lm_direct_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        self.lm.as_ref()?.direct_bigram_lift_nats_q20(prev, curr)
    }

    fn lm_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        self.lm.as_ref()?.bigram_lift_nats_q20(prev, curr)
    }

    fn neural_lm_available(&self) -> bool {
        self.neural.as_ref().is_some_and(|n| n.is_available())
    }

    fn score_neural_candidates(
        &self,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<Vec<LogProb>> {
        self.neural
            .as_ref()?
            .score_candidates(context, candidates, max_trie_nodes)
    }

    fn lookup_radical(&self, key: &str, out: &mut Vec<String>) {
        if let Some(rad) = self.radical.as_ref() {
            rad.lookup_radical(key, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashMap};

    fn build_sample_lexicon() -> ReadOnlyLexicon {
        let mut index_map = HashMap::new();
        index_map.insert("ni".to_string(), vec![("你".to_string(), 5000, 2)]);
        index_map.insert("nihao".to_string(), vec![("你好".to_string(), 4200, 5)]);
        index_map.insert(
            "de".to_string(),
            vec![("的".to_string(), 9000, 2), ("地".to_string(), 3400, 2)],
        );

        let mut full_map = BTreeMap::new();
        full_map.insert("ni".to_string(), vec![("你".to_string(), 5000)]);
        full_map.insert("nihao".to_string(), vec![("你好".to_string(), 4200)]);
        full_map.insert(
            "de".to_string(),
            vec![("的".to_string(), 9000), ("地".to_string(), 3400)],
        );
        full_map.insert(
            "liao".to_string(),
            vec![("了".to_string(), 500), ("聊".to_string(), 3000)],
        );

        let mut short_map = HashMap::new();
        short_map.insert("nh".to_string(), vec![("你好".to_string(), 4200, 5)]);

        let mut short_full_map = HashMap::new();
        short_full_map.insert("shh".to_string(), vec![("社会".to_string(), 3500, 3)]);

        let mut suffix_map = HashMap::new();
        suffix_map.insert(
            "hao".to_string(),
            vec![("n".to_string(), "你好".to_string(), 4200)],
        );

        let mut trad_map = HashMap::new();
        trad_map.insert("diannao".to_string(), vec![("電腦".to_string(), 100, 7)]);

        let sys = SystemLexicon::from_maps(
            &index_map,
            &full_map,
            &suffix_map,
            &short_map,
            &short_full_map,
            &trad_map,
        )
        .expect("build system");

        let common = CommonLexicon::from_entries(
            &[
                ("le".to_string(), "了".to_string()),
                ("di".to_string(), "地".to_string()),
                ("nihao".to_string(), "你好".to_string()),
            ],
            |py| py.chars().next().map(|c| c.to_string()).unwrap_or_default(),
            |py| py.chars().next().map(|c| c.to_string()).unwrap_or_default(),
        );

        let mut dom_index = HashMap::new();
        dom_index.insert(
            "shenjingwangluo".to_string(),
            vec![("神经网络".to_string(), 0, 15)],
        );
        let mut dom_full = BTreeMap::new();
        dom_full.insert(
            "shenjingwangluo".to_string(),
            vec![("神经网络".to_string(), 0)],
        );
        let dom_short = HashMap::new();
        let dom_exact = HashMap::new();
        let dom_trad = HashMap::new();
        let mut wd = HashMap::new();
        wd.insert("神经网络".to_string(), 0usize);
        let dom = DomainLexicon::from_maps(
            &dom_index,
            &dom_full,
            &dom_short,
            &dom_exact,
            &dom_trad,
            &wd,
            vec!["computer".to_string()],
            vec![1],
        )
        .expect("build domain");

        let mut bg = BTreeMap::new();
        bg.insert("你好".to_string(), vec![("世界".to_string(), 5)]);
        let bigram = BigramLexicon::from_pairs(&bg).expect("build bigram");

        let poly = PolyphoneMisreadTable::parse_str(
            "juese\t角色\tjuese\nchuli\t处理\tchuli\nchuoli\t处理\tchuli\n",
        );

        ReadOnlyLexicon::new(
            Arc::new(sys),
            Arc::new(common),
            Arc::new(dom),
            Arc::new(bigram),
            Arc::new(poly),
        )
    }

    #[test]
    fn lexicon_snapshot_trait_is_object_safe_and_complete() {
        let lex = build_sample_lexicon();
        let snap: &dyn LexiconSnapshot = &lex;

        assert_eq!(snap.entry_count(), 6);
        assert_eq!(snap.exact_word_freq("nihao", "你好"), Some(4200));
        assert_eq!(
            snap.exact_word_freqs("de", &["的", "地", "无"]),
            vec![Some(9000), Some(3400), None]
        );

        let mut out = Vec::new();
        snap.lookup_prefix("nihao", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].word, "你好");

        out.clear();
        snap.lookup_short("nh", &mut out);
        assert_eq!(out[0].word, "你好");

        out.clear();
        snap.lookup_short_full("shh", &mut out);
        assert_eq!(out[0].word, "社会");

        let mut sfx = Vec::new();
        snap.lookup_suffix("hao", &mut sfx);
        assert_eq!(sfx.len(), 1);
        assert_eq!(sfx[0].prefix_initials, "n");
        assert_eq!(sfx[0].word, "你好");

        out.clear();
        snap.lookup_trad("diannao", &mut out);
        assert_eq!(out[0].word, "電腦");

        assert!(snap.is_common_word("了"));
        assert_eq!(snap.common_rank("了"), Some(0));
        // 多音字防护：liao 下的「了」为次要读音；de 下的「地」保留主读音
        assert!(!snap.is_primary_reading("liao", true, "了", 500));
        assert!(snap.is_primary_reading("de", true, "地", 3400));
        assert_eq!(snap.word_hints("liao", true, "了", 500), (false, None));
        assert_eq!(snap.word_hints("de", true, "地", 3400), (true, None));

        assert_eq!(snap.word_domain("神经网络"), Some(0));
        assert_eq!(snap.domain_name(0), Some("computer"));
        assert_eq!(snap.domain_count(), 1);
        assert_eq!(
            snap.canonical_pinyin_for_word("神经网络").as_deref(),
            Some("shenjingwangluo")
        );

        assert!(snap.bigram_available());
        assert_eq!(snap.bigram_score("你好", "世界"), 5);
        assert_eq!(snap.bigram_scores("你好", &["世界", "再见"]), vec![5, 0]);

        assert!(snap.has_polyphone_misread());
        let mis = snap.lookup_polyphone_misread("chuoli", 4);
        assert_eq!(mis.len(), 1);
        assert_eq!(mis[0].word, "处理");
        assert_eq!(mis[0].correct_pinyin.as_deref(), Some("chuli"));

        // V1 WFST 有序遍历验证
        let mut full_seen = Vec::new();
        snap.for_each_full_entry(&mut |py, w, f| {
            full_seen.push((py.to_string(), w.to_string(), f));
            true
        });
        assert_eq!(full_seen.len(), 6);
        assert_eq!(full_seen[0].0, "de");

        let mut bg_seen = Vec::new();
        snap.for_each_bigram_entry(&mut |p, n, c| {
            bg_seen.push((p.to_string(), n.to_string(), c));
            true
        });
        assert_eq!(bg_seen, vec![("你好".to_string(), "世界".to_string(), 5)]);
    }

    #[test]
    fn content_hash_changes_when_any_layer_changes() {
        let base = build_sample_lexicon();
        let h_base = base.content_hash128();
        assert_eq!(h_base, build_sample_lexicon().content_hash128());

        let no_dom = ReadOnlyLexicon::new(
            Arc::clone(&base.system),
            Arc::clone(&base.common),
            Arc::new(DomainLexicon::empty()),
            Arc::clone(&base.bigram),
            Arc::clone(&base.polyphone),
        );
        assert_ne!(h_base, no_dom.content_hash128());

        let no_bg = ReadOnlyLexicon::new(
            Arc::clone(&base.system),
            Arc::clone(&base.common),
            Arc::clone(&base.domain),
            Arc::new(BigramLexicon::empty()),
            Arc::clone(&base.polyphone),
        );
        assert_ne!(h_base, no_bg.content_hash128());

        let no_poly = ReadOnlyLexicon::new(
            Arc::clone(&base.system),
            Arc::clone(&base.common),
            Arc::clone(&base.domain),
            Arc::clone(&base.bigram),
            Arc::new(PolyphoneMisreadTable::empty()),
        );
        assert_ne!(h_base, no_poly.content_hash128());
    }

    #[test]
    fn real_resource_containers_open_and_hash_deterministically() {
        let res_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources");
        let sys_path = res_dir.join("system_dict.db.bin");
        if !sys_path.is_file() {
            return;
        }
        let (sys1, _) = SystemLexicon::open_bin(&sys_path).expect("open real system_dict.db.bin");
        let (sys2, _) = SystemLexicon::open_bin(&sys_path).expect("reopen real system_dict.db.bin");
        assert!(sys1.full_entry_count() > 10_000);
        assert_eq!(sys1.content_hash128(), sys2.content_hash128());
        assert_ne!(sys1.content_hash128(), [0u8; 16]);

        let dom_path = res_dir.join("domain_dict.db.bin");
        let dom = if dom_path.is_file() {
            DomainLexicon::open_bin(&dom_path)
                .expect("open real domain_dict.db.bin")
                .0
        } else {
            DomainLexicon::empty()
        };

        let bg_path = res_dir.join("bigram.db.bin");
        let bg = if bg_path.is_file() {
            BigramLexicon::open_bin(&bg_path).expect("open real bigram.db.bin")
        } else {
            BigramLexicon::empty()
        };

        let poly_path = res_dir.join("polyphone_misread.txt");
        let poly = if poly_path.is_file() {
            PolyphoneMisreadTable::load_file(&poly_path)
                .unwrap_or_else(|_| PolyphoneMisreadTable::empty())
        } else {
            PolyphoneMisreadTable::empty()
        };

        let lex = ReadOnlyLexicon::new(
            Arc::new(sys1),
            Arc::new(CommonLexicon::empty()),
            Arc::new(dom),
            Arc::new(bg),
            Arc::new(poly),
        );
        let snap: &dyn LexiconSnapshot = &lex;
        assert!(snap.exact_word_freq("zhongguo", "中国").is_some());
        assert_ne!(snap.content_hash128(), [0u8; 16]);

        // V1 WFST 有序遍历抽检（前 128 条按拼音非降序）
        let mut prev_py = String::new();
        let mut count = 0usize;
        snap.for_each_full_entry(&mut |py, _w, _f| {
            assert!(
                py >= prev_py.as_str(),
                "full_index not sorted: {py} < {prev_py}"
            );
            prev_py.clear();
            prev_py.push_str(py);
            count += 1;
            count < 128
        });
        assert_eq!(count, 128);
    }
}
