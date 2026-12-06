#![no_std]
#![forbid(unsafe_code)]

//! 只读知识层（L1 Knowledge）。
//! H2 硬约束：不得出现 EditState，不得包含写方法。

pub trait LexiconSnapshot {
    fn entry_count(&self) -> usize;
}
