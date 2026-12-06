//! 全整数定点非线性与注意力算子（`LayerNorm` / `GELU` / `Softmax` / `LogSumExp` / `isqrt`）。
//!
//! 所有算子严格零浮点、跨架构逐位一致，并与 `tools/lm_train/sim_fixed_point.py` 逐位对拍。

use crate::fixed::{
    QuantizedMultiplier, apply_multiplier_i64, quantize_ratio_u64_pow2, round_shift_right_i64,
    sat_i32,
};
use crate::luts::{
    EXP_LUT_BITS, EXP_MIN_X_Q16, EXP2_NEG_LUT_Q30, GELU_DOMAIN_MAX_Q16, GELU_PHI_ERF_LUT_Q30,
    GELU_PHI_TANH_LUT_Q30, GELU_STEP_SHIFT, INV_LN2_Q32, LN_LUT_BITS, LN1P_LUT_Q30, LN2_Q30,
};

/// 精确无符号 128 位整数平方根：`floor(sqrt(n))`（纯 bit-by-bit 算法，零浮点、永不溢出）。
#[inline]
pub const fn isqrt_u128(n: u128) -> u64 {
    if n == 0 {
        return 0;
    }
    let shift = (127 - n.leading_zeros()) & !1;
    let mut bit: u128 = 1u128 << shift;
    let mut rem = n;
    let mut res: u128 = 0;
    while bit != 0 {
        let trial = res + bit;
        if rem >= trial {
            rem -= trial;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    res as u64
}

/// 纯整数计算注意力缩放乘子 `1 / (sqrt(head_dim) * 2^16)`（零浮点，31 位尾数精度）。
///
/// 因为 `Q·K` 处于 `Q16.16 × Q16.16 = Q32.32`，乘以此乘子后直接输出 `Q16.16` 注意力分数。
pub const fn attn_scale_qm(head_dim: usize) -> QuantizedMultiplier {
    if head_dim == 0 {
        return QuantizedMultiplier::ZERO;
    }
    // sqrt(head_dim) * 2^32，精度达 32 位小数
    let sqrt_q32 = isqrt_u128((head_dim as u128) << 64);
    // 真实值 = (1 / sqrt(head_dim)) * 2^-16 = (1 / (sqrt_q32 * 2^-32)) * 2^-16 = (1 / sqrt_q32) * 2^16
    quantize_ratio_u64_pow2(1, sqrt_q32, 16)
}

/// 饱和 `Q16.16` 向量就地相加（残差连接）。
#[inline]
pub fn add_inplace_q16(dst: &mut [i32], src: &[i32]) {
    debug_assert_eq!(dst.len(), src.len());
    for (a, &b) in dst.iter_mut().zip(src.iter()) {
        *a = a.saturating_add(b);
    }
}

/// 纯整数定点 `LayerNorm`（`Q16.16 → Q16.16`）。
///
/// 算法步骤（每行长度 `d`）：
/// 1. `mean = round_div(sum(x), d)`（`i64` 累加，对称四舍五入）；
/// 2. `diff = x - mean`；
/// 3. `var_q32 = round_div(sum(diff^2), d)`（`u128` 累加，零溢出）；
/// 4. `std_q24 = max(isqrt_u128((var_q32 + eps_q32) << 16), 1)`（24 位小数精度）；
/// 5. `norm_q24 = round_div(diff << 32, std_q24)`；
/// 6. `y = sat_i32(round_shift_right(norm_q24 * w_q16, 24) + b_q16)`。
pub fn layernorm_q16(
    inp: &[i32],
    out: &mut [i32],
    w_q16: &[i32],
    b_q16: &[i32],
    bsz: usize,
    d: usize,
    eps_q32: u32,
) {
    debug_assert_eq!(inp.len(), bsz * d);
    debug_assert_eq!(out.len(), bsz * d);
    debug_assert_eq!(w_q16.len(), d);
    debug_assert_eq!(b_q16.len(), d);
    if bsz == 0 || d == 0 {
        return;
    }

    let d_i64 = d as i64;
    let half_d_i64 = (d >> 1) as i64;
    let d_u128 = d as u128;
    let half_d_u128 = d_u128 >> 1;

    for row in 0..bsz {
        let base = row * d;
        let x = &inp[base..base + d];
        let y = &mut out[base..base + d];

        let mut sum: i64 = 0;
        for &v in x {
            sum += v as i64;
        }
        let mean = if sum >= 0 {
            (sum + half_d_i64) / d_i64
        } else {
            -((-sum + half_d_i64) / d_i64)
        };

        let mut var_sum: u128 = 0;
        for &v in x {
            let ad = ((v as i64) - mean).unsigned_abs() as u128;
            var_sum += ad * ad;
        }
        let var_q32 = (var_sum + half_d_u128) / d_u128;
        let denom_q32 = var_q32 + (eps_q32 as u128);
        let std_q24_u64 = isqrt_u128(denom_q32 << 16);
        let std_q24 = if std_q24_u64 == 0 {
            1u128
        } else {
            std_q24_u64 as u128
        };
        let half_std = std_q24 >> 1;

        let std_u64_ok = std_q24 <= (u64::MAX as u128);
        let std_u64 = std_q24 as u64;
        let half_std_u64 = half_std as u64;

        for i in 0..d {
            let diff = (x[i] as i64) - mean;
            let ad_u64 = diff.unsigned_abs();
            // 绝大多数真实激活满足 |diff| < 2^31，(ad << 32) + half_std 严格落入 u64，
            // 走硬件 64 位整除而非软件 128 位 __udivti3，数学逐位等价。
            let norm_mag: u64 = if std_u64_ok && ad_u64 < (1u64 << 31) {
                let num = (ad_u64 << 32).checked_add(half_std_u64);
                match num {
                    Some(n) => n / std_u64,
                    None => ((((ad_u64 as u128) << 32) + half_std) / std_q24) as u64,
                }
            } else {
                ((((ad_u64 as u128) << 32) + half_std) / std_q24) as u64
            };
            let norm_q24: i64 = if diff < 0 {
                -(norm_mag as i64)
            } else {
                norm_mag as i64
            };
            let prod = norm_q24 * (w_q16[i] as i64);
            y[i] = sat_i32(round_shift_right_i64(prod, 24).saturating_add(b_q16[i] as i64));
        }
    }
}

/// 纯整数定点 `GELU` 就地激活（`Q16.16 → Q16.16`）。
///
/// - `use_tanh == false`：精确 `erf` GELU（对齐 `TSNL0001 flags=0`），1025 项 Q30 CDF LUT + 线性插值，
///   全区间最大误差 `< 1e-5`；
/// - `use_tanh == true`：`tanh` 近似 GELU（对齐 `TSNL0001 flags=1`）。
pub fn gelu_inplace_q16(x: &mut [i32], use_tanh: bool) {
    let lut = if use_tanh {
        &GELU_PHI_TANH_LUT_Q30
    } else {
        &GELU_PHI_ERF_LUT_Q30
    };
    const HALF_STEP: i64 = 1i64 << (GELU_STEP_SHIFT - 1);
    const FRAC_MASK: u32 = (1u32 << GELU_STEP_SHIFT) - 1;
    const Q30_ONE: i64 = 1i64 << 30;

    for v in x.iter_mut() {
        let xv = *v;
        let neg = xv < 0;
        let ax = xv.unsigned_abs();
        let phi_pos: i64 = if ax >= GELU_DOMAIN_MAX_Q16 {
            Q30_ONE
        } else {
            let idx = (ax >> GELU_STEP_SHIFT) as usize;
            let frac = (ax & FRAC_MASK) as i64;
            let y0 = lut[idx] as i64;
            let y1 = lut[idx + 1] as i64;
            y0 + (((y1 - y0) * frac + HALF_STEP) >> GELU_STEP_SHIFT)
        };
        let phi = if neg { Q30_ONE - phi_pos } else { phi_pos };
        let prod = (xv as i64) * phi;
        *v = sat_i32(round_shift_right_i64(prod, 30));
    }
}

/// 纯整数定点指数 `exp(dx)`：输入 `dx_q16 <= 0`（`Q16.16`），输出 `Q30`（`u32 ∈ [0, 2^30]`）。
///
/// 算法：`-dx / ln(2) = k + f` 范围约简 + 513 项 `2^(-f)` Q30 LUT 线性插值 + 舍入右移 `k`。
/// 精度界：全局绝对误差 `< 3e-7`（实测 `2.27e-7`）。
#[inline]
pub const fn exp_neg_q16_to_q30(dx_q16: i32) -> u32 {
    if dx_q16 >= 0 {
        return 1u32 << 30;
    }
    if dx_q16 <= EXP_MIN_X_Q16 {
        return 0;
    }
    let u = dx_q16.unsigned_abs() as u64; // Q16.16 > 0
    let t_q32 = (u * INV_LN2_Q32) >> 16; // -x / ln(2) in Q32.32
    let k = (t_q32 >> 32) as u32;
    if k >= 31 {
        return 0;
    }
    let frac_q32 = t_q32 & 0xFFFF_FFFF;
    let rem_bits = 32 - EXP_LUT_BITS; // 23
    let idx = (frac_q32 >> rem_bits) as usize;
    let rem = frac_q32 & ((1u64 << rem_bits) - 1);

    let y0 = EXP2_NEG_LUT_Q30[idx] as u64;
    let y1 = EXP2_NEG_LUT_Q30[idx + 1] as u64;
    let diff = y0 - y1; // 单调递减，y0 >= y1
    let interp = y0 - ((diff * rem + (1u64 << (rem_bits - 1))) >> rem_bits);

    if k == 0 {
        interp as u32
    } else {
        ((interp + (1u64 << (k - 1))) >> k) as u32
    }
}

/// 纯整数定点对数 `ln(s_q30 / 2^30)`：输入 `s_q30 >= 2^30`，输出 `Q16.16`（`i32`）。
///
/// 算法：`s_q30 / 2^30 = 2^e * (1 + u)`（`u ∈ [0, 1)`）+ 513 项 `ln(1 + u)` Q30 LUT 线性插值。
/// 精度界：在 `[1, 65536]` 上最大绝对误差 `< 1e-5`（实测 `7.91e-6`）。
#[inline]
pub const fn ln_sum_q30_to_q16(s_q30: u64) -> i32 {
    if s_q30 <= (1u64 << 30) {
        return 0;
    }
    let lz = s_q30.leading_zeros();
    let msb = 63 - lz;
    let e = (msb - 30) as i64;
    let s_norm = s_q30 << lz; // bit 63 == 1, Q1.63 in [1.0, 2.0)
    let u_q63 = s_norm - (1u64 << 63);

    let shift_idx = 63 - LN_LUT_BITS; // 54
    let idx = (u_q63 >> shift_idx) as usize;
    let rem24 = ((u_q63 >> (shift_idx - 24)) & ((1u64 << 24) - 1)) as i64;

    let y0 = LN1P_LUT_Q30[idx] as i64;
    let y1 = LN1P_LUT_Q30[idx + 1] as i64;
    let ln_m_q30 = y0 + (((y1 - y0) * rem24 + (1i64 << 23)) >> 24);
    let ln_total_q30 = e * LN2_Q30 + ln_m_q30;
    sat_i32((ln_total_q30 + (1i64 << 13)) >> 14)
}

/// 纯整数定点注意力点积 `(q_h · k_h) / sqrt(head_dim)`（`Q16.16 → Q16.16`）。
///
/// 溢出证明：`|q|, |k| <= 2^25`（约 512.0），单积 `<= 2^50`，`head_dim <= 256` 累加 `<= 2^58 < i64::MAX`。
#[inline]
pub fn attn_dot_q16(q_h: &[i32], k_h: &[i32], scale_qm: QuantizedMultiplier) -> i32 {
    debug_assert_eq!(q_h.len(), k_h.len());
    let mut dot: i64 = 0;
    for (&q, &k) in q_h.iter().zip(k_h.iter()) {
        dot = dot.saturating_add((q as i64) * (k as i64));
    }
    sat_i32(apply_multiplier_i64(dot, scale_qm))
}

/// 纯整数定点 `Softmax`：`scores_q16`（`Q16.16`）→ `out_w_q30`（`Q30` 归一化概率，`sum ≈ 2^30`）。
pub fn softmax_q16_to_q30(scores_q16: &[i32], out_w_q30: &mut [i64]) {
    let n = scores_q16.len();
    debug_assert_eq!(out_w_q30.len(), n);
    if n == 0 {
        return;
    }

    let mut max_s = i32::MIN;
    for &s in scores_q16 {
        if s > max_s {
            max_s = s;
        }
    }

    let mut sum_e: u64 = 0;
    for i in 0..n {
        let dx = scores_q16[i].saturating_sub(max_s);
        let e = exp_neg_q16_to_q30(dx) as u64;
        out_w_q30[i] = e as i64;
        sum_e += e;
    }
    if sum_e == 0 {
        out_w_q30.fill(0);
        return;
    }
    let half_u64 = sum_e >> 1;
    // 注意力序列长度 n <= 1024 时 sum_e <= 2^40，(e << 30) + half_u64 <= 2^60 + 2^39 < u64::MAX，
    // 走硬件 64 位除法（免软件 __udivti3），数学严格逐位等价。
    if sum_e <= (u64::MAX - (1u64 << 60)) {
        for w in out_w_q30.iter_mut() {
            let e = *w as u64;
            *w = (((e << 30) + half_u64) / sum_e) as i64;
        }
    } else {
        let sum_u128 = sum_e as u128;
        let half = sum_u128 >> 1;
        for w in out_w_q30.iter_mut() {
            let e = *w as u128;
            *w = (((e << 30) + half) / sum_u128) as i64;
        }
    }
}

/// 注意力加权和累加：`acc_q46[i] += w_q30 * v_h[i]`（`Q30 × Q16.16 = Q46`）。
#[inline]
pub fn attn_acc_weighted_v_q46(acc_q46: &mut [i64], w_q30: i64, v_h: &[i32]) {
    debug_assert_eq!(acc_q46.len(), v_h.len());
    for (a, &v) in acc_q46.iter_mut().zip(v_h.iter()) {
        *a = a.saturating_add(w_q30 * (v as i64));
    }
}

/// 将注意力 `Q46` 累加器舍入右移 30 位回 `Q16.16` 输出。
#[inline]
pub fn attn_finalize_q46_to_q16(acc_q46: &[i64], out_q16: &mut [i32]) {
    debug_assert_eq!(acc_q46.len(), out_q16.len());
    for (dst, &a) in out_q16.iter_mut().zip(acc_q46.iter()) {
        *dst = sat_i32(round_shift_right_i64(a, 30));
    }
}

/// 计算单块 `logits_q16` 的 `(max_z, sum_exp_q30)`（供词表分块流式 `log_Z` 使用）。
#[inline]
pub fn logsumexp_block_q16(logits_q16: &[i32]) -> (i32, u64) {
    if logits_q16.is_empty() {
        return (i32::MIN, 0);
    }
    let mut max_z = i32::MIN;
    for &z in logits_q16 {
        if z > max_z {
            max_z = z;
        }
    }
    let mut sum: u64 = 0;
    for &z in logits_q16 {
        sum += exp_neg_q16_to_q30(z.saturating_sub(max_z)) as u64;
    }
    (max_z, sum)
}

/// 纯整数在线归并两块 `(max_z, sum_exp_q30)`（误差 `< 2^-30` / 块，零浮点、跨后端逐位一致）。
#[inline]
pub const fn logsumexp_merge_q16(
    acc_max: i32,
    acc_sum_q30: u64,
    blk_max: i32,
    blk_sum_q30: u64,
) -> (i32, u64) {
    if acc_sum_q30 == 0 {
        return (blk_max, blk_sum_q30);
    }
    if blk_sum_q30 == 0 {
        return (acc_max, acc_sum_q30);
    }
    if blk_max > acc_max {
        let scale = exp_neg_q16_to_q30(acc_max.saturating_sub(blk_max)) as u128;
        let scaled = (((acc_sum_q30 as u128) * scale) + (1u128 << 29)) >> 30;
        (blk_max, (scaled as u64).saturating_add(blk_sum_q30))
    } else {
        let scale = exp_neg_q16_to_q30(blk_max.saturating_sub(acc_max)) as u128;
        let scaled = (((blk_sum_q30 as u128) * scale) + (1u128 << 29)) >> 30;
        (acc_max, acc_sum_q30.saturating_add(scaled as u64))
    }
}

/// 从 `(max_z, sum_exp_q30)` 收口为最终 `log_Z`（`Q16.16`）。
#[inline]
pub const fn logsumexp_finalize_q16(max_z: i32, sum_q30: u64) -> i32 {
    if sum_q30 == 0 {
        return i32::MIN;
    }
    max_z.saturating_add(ln_sum_q30_to_q16(sum_q30))
}

/// 整行纯整数 `LogSumExp`（`Q16.16 → Q16.16`）。
#[inline]
pub fn logsumexp_q16(logits_q16: &[i32]) -> i32 {
    let (max_z, sum) = logsumexp_block_q16(logits_q16);
    logsumexp_finalize_q16(max_z, sum)
}

/// 固定分块大小（如 `V_BLK = 256`）的流式纯整数 `LogSumExp`，保证 `eval_sequence` 与
/// `compute_tiled_log_z` 的输出逐位一致（`0 LSB` 偏差）。
pub fn logsumexp_tiled_q16(logits_q16: &[i32], tile_size: usize) -> i32 {
    if logits_q16.is_empty() {
        return i32::MIN;
    }
    let step = if tile_size == 0 {
        logits_q16.len()
    } else {
        tile_size
    };
    let mut acc_max = i32::MIN;
    let mut acc_sum: u64 = 0;
    let mut off = 0usize;
    while off < logits_q16.len() {
        let end = (off + step).min(logits_q16.len());
        let (bm, bs) = logsumexp_block_q16(&logits_q16[off..end]);
        (acc_max, acc_sum) = logsumexp_merge_q16(acc_max, acc_sum, bm, bs);
        off = end;
    }
    logsumexp_finalize_q16(acc_max, acc_sum)
}
