//! 泰深输入法全链路零浮点定点神经重排引擎（`#![no_std]`，N5 跨 kernel 逐位一致）。
//!
//! - 生产路径严格零浮点运算（由 `deny(clippy::float_arithmetic)` 编译期强制约束）；
//! - 提供 gemmlowp 定点重定量、标量 / AVX2 / NEON 三套逐位一致的 `INT8 × INT8 → i32` GEMM、
//!   全整数非线性算子（LayerNorm / GELU / Softmax / LogSumExp）与完整定点 `CharTransformer` 前向，
//!   直接输出 `protocol::LogProb`（`1/1024 nat`）。

#![no_std]
#![cfg_attr(not(test), deny(clippy::float_arithmetic))]

extern crate alloc;

pub mod fixed;
pub mod gemm;
pub mod luts;
pub mod ops;
pub mod transformer;

pub use fixed::{
    FIXED_POINT_SPEC_VERSION, GROUP_SIZE, Q_FRAC, Q_ONE, Q16_TO_LOGPROB_SHIFT, QuantizedMultiplier,
    apply_multiplier, apply_multiplier_i64, f16_bits_to_q16, f32_bits_to_q16, f32_bits_to_q32_u32,
    q16_sum_to_log_prob, quantize_multiplier, quantize_multiplier_div127_from_bits,
    quantize_multiplier_from_bits, quantize_q16_row_to_w8g32, quantize_ratio_u64_pow2,
    round_shift_right_i64, sat_i32,
};
pub use gemm::{
    MAX_SAFE_DOT_LEN, SimdKernel, dot_i8, dot_i8_g32_groups, dot_i8_g32_scaled, dot_i8_scalar,
    emb_lookup_add_pos_q16, linear_w8a8_g32_batch, matvec_row_i8_g32, quantize_act_g32_q16,
};
pub use ops::{
    add_inplace_q16, attn_acc_weighted_v_q46, attn_dot_q16, attn_finalize_q46_to_q16,
    attn_scale_qm, exp_neg_q16_to_q30, gelu_inplace_q16, isqrt_u128, layernorm_q16,
    ln_sum_q30_to_q16, logsumexp_block_q16, logsumexp_finalize_q16, logsumexp_merge_q16,
    logsumexp_q16, logsumexp_tiled_q16, softmax_q16_to_q30,
};
pub use transformer::{
    FixedBlockView, FixedSequenceTrace, FixedTransformerView, FixedWeight2DView, LOGZ_TILE_V_BLK,
    eval_sequence_fixed_trace,
};

#[cfg(target_arch = "x86_64")]
pub use gemm::dot_i8_avx2;

#[cfg(target_arch = "aarch64")]
pub use gemm::dot_i8_neon;
