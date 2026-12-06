#![no_std]

use protocol::LogProb;

/// INT8 x INT8 -> i32 累加的标量参考实现（N5 逐位一致基线）
pub fn dot_i8_scalar(a: &[i8], b: &[i8]) -> LogProb {
    debug_assert_eq!(a.len(), b.len());
    let mut acc: i32 = 0;
    let mut i = 0;
    while i < a.len() {
        acc = acc.wrapping_add((a[i] as i32) * (b[i] as i32));
        i += 1;
    }
    acc
}
