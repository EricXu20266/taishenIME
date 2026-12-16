#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(not(feature = "std"), forbid(unsafe_code))]
#![cfg_attr(feature = "std", deny(unsafe_code))]

//! 只读知识层（L1 Knowledge）。
//!
//! 架构约束：
//! - **H2**：本 crate 严禁出现会话瞬时态类型，严禁包含任何写盘、SQLite 写入或状态变更方法；
//! - **N3 / S1-7**：关闭 `std` feature（`default-features = false`）时纯 `#![no_std] + alloc`，
//!   可供 `#![no_std]` 的 `core` 直接消费 [`LexiconSnapshot`] 契约；
//! - **N12**：零网络依赖（无网络标准库与 socket / HTTP crate）。

extern crate alloc;

pub mod decode_graph_lexicon;
mod generated_syllables;
pub mod hash;
pub mod pinyin;
pub mod snapshot;
pub mod trad;

#[cfg(feature = "std")]
pub mod bigram;
#[cfg(feature = "std")]
pub mod common;
#[cfg(feature = "std")]
pub mod domain;
#[cfg(feature = "std")]
pub mod english;
#[cfg(feature = "std")]
pub mod hybrid_lexicon;
#[cfg(feature = "std")]
pub mod lexicon;
#[cfg(feature = "std")]
pub mod lm;
#[cfg(feature = "std")]
pub mod mapped;
#[cfg(feature = "std")]
pub mod polyphone;
#[cfg(feature = "std")]
pub mod system;

pub use decode_graph_lexicon::{LoadError, StaticGraphLexicon};
pub use hash::{Sha256, combine_lexicon_provenance, sha256_trunc128};
pub use snapshot::{
    ComboMetaEntry, EmptyLexicon, LM_Q_ONE, LM_Q_SHIFT, LexiconEntry, LexiconSnapshot,
    LmContextKey, LmEdgeQ20, LmSmallIds, LmWordKey, NeuralScorer, PolyphoneEntry, RadicalLookup,
    RangeAction, SuffixLexiconEntry, WordEntry, is_hot_domain,
};

#[cfg(feature = "std")]
pub use bigram::BigramLexicon;
#[cfg(feature = "std")]
pub use common::CommonLexicon;
#[cfg(feature = "std")]
pub use domain::DomainLexicon;
#[cfg(feature = "std")]
pub use hybrid_lexicon::HybridLexicon;
#[cfg(feature = "std")]
pub use lexicon::ReadOnlyLexicon;
#[cfg(feature = "std")]
pub use lm::NgramLm;
#[cfg(feature = "std")]
pub use polyphone::PolyphoneMisreadTable;
#[cfg(feature = "std")]
pub use system::{
    BuiltinEntry, FullEntries, FullEntriesIter, FullMapRef, FullRangeIter, MAX_PREFIX_ENTRIES,
    SystemLexicon,
};
