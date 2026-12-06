//! gemmlowp / TFLite 范式定点重定量、Q16.16 定点格式与零浮点 IEEE-754 位解码。
//!
//! ## 设计约束（N5 / `ARCHITECTURE-OMNIPLATFORM.md §3.7`）
//! - 全模块在非测试构建中**零浮点运算**（由 `#![cfg_attr(not(test), deny(clippy::float_arithmetic))]` 强制保证）；
//! - 仅在加载期把容器中的 `f32`/`f16` 字节流按 IEEE-754 位级整数操作解码为 `Q16.16` 或 `QuantizedMultiplier`；
//! - 运行时推理全程 `i8`/`i16`/`i32`/`i64`/`u64`/`i128` 整数运算，跨 x86_64 / aarch64 / 标量与跨 OS 逐位一致。
//!
//! ## 定点格式与特殊值约定
//! - 激活与偏置统一采用 **`Q16.16`（`i32`）**：真实值 `= raw / 65536`，范围 `[-32768.0, +32767.99998]`，步长 `1.526e-5`；
//! - 最终对数概率输出为 **`protocol::LogProb = i32`（`Q22.10`，`1/1024 nat`）**；
//! - 定点无 `NaN`/`Inf`：加载期遇到 `NaN` 或 `-Inf` 一律映射为 `i32::MIN`（与 `RankKey::score_to_log_prob` 一致），
//!   `+Inf` 映射为 `i32::MAX`；非正/非有限 scale 映射为 `QuantizedMultiplier::ZERO`；
//! - 激活残差加、偏置加与输出截断采用饱和语义（`sat_i32`），内层 `i8 × i8 → i32` 点积全程不饱和（由长度上界保证永不溢出）。

use protocol::LogProb;

/// Q16.16 小数位数。
pub const Q_FRAC: u32 = 16;
/// Q16.16 单位 1.0（`65536`）。
pub const Q_ONE: i32 = 1 << Q_FRAC;
/// 分组对称量化步长（与 AVX2 / NEON 寄存器宽度及 TSNL0001 `GROUP_SIZE_G32` 对齐）。
pub const GROUP_SIZE: usize = 32;
/// `Q16.16`（`1/65536`）转 `LogProb`（`1/1024`）的右移位数：`16 - 10 = 6`。
pub const Q16_TO_LOGPROB_SHIFT: u32 = 6;
/// 本定点算子规范版本号（与黄金向量 JSON 及 `FIXED-POINT-SPEC.md` 绑定）。
pub const FIXED_POINT_SPEC_VERSION: u32 = 1;

/// gemmlowp / TFLite 范式定点乘子：`real_scale = (mult / 2^31) * 2^shift`。
///
/// - `mult == 0 && shift == 0` 表示零缩放；
/// - 非零时满足 `mult ∈ [2^30, 2^31 - 1]`（即归一化定点尾数 `[0.5, 1.0)`），`shift ∈ [-126, 127]`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct QuantizedMultiplier {
    pub mult: i32,
    pub shift: i8,
}

impl QuantizedMultiplier {
    /// 零乘子（任何输入乘以它均返回 0）。
    pub const ZERO: Self = Self { mult: 0, shift: 0 };

    /// 恒等乘子 `1.0 = (2^30 / 2^31) * 2^1`。
    pub const ONE: Self = Self {
        mult: 1 << 30,
        shift: 1,
    };
}

/// 仅加载期调用：将正有限 `f32` 缩放系数编码为 gemmlowp [`QuantizedMultiplier`]。
///
/// 内部委托纯整数位解码 [`quantize_multiplier_from_bits`]，**不产生任何浮点指令**。
/// 负数、0、NaN、Inf 均安全返回 [`QuantizedMultiplier::ZERO`]。
#[inline]
pub const fn quantize_multiplier(f32_scale: f32) -> QuantizedMultiplier {
    quantize_multiplier_from_bits(f32_scale.to_bits())
}

/// 纯整数位级解码 IEEE-754 `f32` 比特为 [`QuantizedMultiplier`]（无浮点运算，可用于 `const`）。
///
/// 对常规正数 `bits`（`exp ∈ [1, 254]`）：
/// `val = (1 + mant / 2^23) * 2^(exp - 127) = ((0x0080_0000 | mant) << 7) / 2^31 * 2^(exp - 126)`，
/// 24 位尾数无损映射至 `mult ∈ [2^30, 2^31 - 1]`。
#[inline]
pub const fn quantize_multiplier_from_bits(bits: u32) -> QuantizedMultiplier {
    let sign = (bits >> 31) != 0;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;

    if sign || exp == 255 || (exp == 0 && mant == 0) {
        return QuantizedMultiplier::ZERO;
    }

    if exp > 0 {
        let mult = ((0x0080_0000u32 | mant) << 7) as i32;
        let shift = exp - 126;
        if shift < -126 {
            return QuantizedMultiplier::ZERO;
        }
        let clamped_shift = if shift > 127 { 127 } else { shift };
        QuantizedMultiplier {
            mult,
            shift: clamped_shift as i8,
        }
    } else {
        // 次正规数：val = mant * 2^-149，将其最高 1 移至 bit 30
        let lz = mant.leading_zeros();
        let shift_left = lz - 1;
        let mult = (mant << shift_left) as i32;
        let shift = 31 - (shift_left as i32) - 149;
        if shift < -126 {
            QuantizedMultiplier::ZERO
        } else {
            QuantizedMultiplier {
                mult,
                shift: shift as i8,
            }
        }
    }
}

/// 纯整数位级解码 `f32(bits) / 127.0` 为 [`QuantizedMultiplier`]。
///
/// 用于加载期将权重分组 scale `s_w` 预先折入 `/ 127`，使运行时 `dot_g * max_abs_g` 直接映射至 Q16.16，
/// 彻底消除运行时除法与浮点运算。
#[inline]
pub const fn quantize_multiplier_div127_from_bits(bits: u32) -> QuantizedMultiplier {
    let raw = quantize_multiplier_from_bits(bits);
    if raw.mult == 0 {
        return QuantizedMultiplier::ZERO;
    }
    // raw.mult in [2^30, 2^31 - 1]
    // raw.mult / 127 = ((raw.mult * 128) / 127) * 2^-7
    let q = (((raw.mult as u64) << 7) + 63) / 127;
    let (mult, shift) = if q >= (1u64 << 31) {
        (((q + 1) >> 1) as i32, raw.shift as i32 - 6)
    } else {
        (q as i32, raw.shift as i32 - 7)
    };
    if shift < -126 {
        QuantizedMultiplier::ZERO
    } else {
        QuantizedMultiplier {
            mult,
            shift: shift as i8,
        }
    }
}

/// 对称 half-away-from-zero 右移（纯整数，与 Python 模拟器逐位一致）。
#[inline]
pub const fn round_shift_right_i64(x: i64, shift: u32) -> i64 {
    if shift == 0 {
        return x;
    }
    if shift >= 63 {
        return 0;
    }
    let neg = x < 0;
    let mag = x.unsigned_abs();
    let res = (mag + (1u64 << (shift - 1))) >> shift;
    if neg { -(res as i64) } else { res as i64 }
}

/// 将 `i64` 饱和截断至 `i32`（`[i32::MIN, i32::MAX]`）。
#[inline]
pub const fn sat_i32(x: i64) -> i32 {
    if x > i32::MAX as i64 {
        i32::MAX
    } else if x < i32::MIN as i64 {
        i32::MIN
    } else {
        x as i32
    }
}

/// 运行时纯整数 gemmlowp 定点乘（`i64` 输入 → `i64` 输出，精确 `i128` 舍入右移）。
///
/// 计算 `round_half_away(x * (qm.mult / 2^31) * 2^qm.shift)`。
/// 约束：`|x| <= 2^62`，`qm.mult ∈ [0, 2^31 - 1]`，中间乘积 `<= 2^93 << 2^127`，永不溢出 `u128`。
#[inline]
pub const fn apply_multiplier_i64(x: i64, qm: QuantizedMultiplier) -> i64 {
    if x == 0 || qm.mult <= 0 {
        return 0;
    }
    let neg = x < 0;
    let mag_u64 = x.unsigned_abs();
    let rshift = 31i32 - (qm.shift as i32);

    // 高频快速路径（覆盖几乎全部权重分组 scale）：rs ∈ [33, 63] 且 mag < 2^52 时，
    // prod = mag * mult < 2^83，floor((prod + 2^(rs-1)) / 2^rs) 与
    // ((prod >> 32) + 2^(rs-33)) >> (rs - 32) 在整数域严格逐位相等（免 128 位可变移位）。
    if rshift >= 33 && rshift <= 63 && mag_u64 < (1u64 << 52) {
        let prod = (mag_u64 as u128) * (qm.mult as u128);
        let q32 = (prod >> 32) as u64;
        let rs2 = (rshift - 32) as u32;
        let res = (q32 + (1u64 << (rs2 - 1))) >> rs2;
        return if neg { -(res as i64) } else { res as i64 };
    }

    let mag = mag_u64 as u128;
    let prod = mag * (qm.mult as u128);

    let res: u128 = if rshift > 0 {
        let rs = rshift as u32;
        if rs >= 127 {
            0
        } else {
            (prod + (1u128 << (rs - 1))) >> rs
        }
    } else if rshift < 0 {
        let ls = (-rshift) as u32;
        if ls >= 63 || prod > ((i64::MAX as u128) >> ls) {
            (i64::MAX as u128) + 1
        } else {
            prod << ls
        }
    } else {
        prod
    };

    if neg {
        if res > (i64::MAX as u128) {
            i64::MIN
        } else {
            -(res as i64)
        }
    } else if res >= i64::MAX as u128 {
        i64::MAX
    } else {
        res as i64
    }
}

/// 运行时纯整数 gemmlowp 定点乘（`i32` 输入 → 饱和 `i32` 输出）。
#[inline]
pub const fn apply_multiplier(x: i32, qm: QuantizedMultiplier) -> i32 {
    sat_i32(apply_multiplier_i64(x as i64, qm))
}

/// 纯整数位级将 IEEE-754 `f32` 比特解码为饱和 `Q16.16`（`i32`，对称 half-away-from-zero）。
///
/// 特殊值约定（对齐 `RankKey`）：`NaN` / `-Inf` → `i32::MIN`，`+Inf` → `i32::MAX`。
#[inline]
pub const fn f32_bits_to_q16(bits: u32) -> i32 {
    let sign = (bits >> 31) != 0;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;

    if exp == 255 {
        if mant != 0 || sign {
            return i32::MIN;
        }
        return i32::MAX;
    }
    if exp == 0 {
        // 0 或次正规数（|val| < 2^-126 << 2^-17），在 Q16.16 中恒舍入为 0
        return 0;
    }

    // val * 2^16 = (0x0080_0000 | mant) * 2^(exp - 127 - 23 + 16) = sig * 2^(exp - 134)
    let sig = (0x0080_0000u64) | (mant as u64);
    let e = exp - 134;
    let mag: u64 = if e >= 8 {
        0x8000_0000u64
    } else if e >= 0 {
        sig << (e as u32)
    } else if e >= -24 {
        let rs = (-e) as u32;
        (sig + (1u64 << (rs - 1))) >> rs
    } else {
        0
    };

    if sign {
        if mag >= 0x8000_0000u64 {
            i32::MIN
        } else {
            -(mag as i32)
        }
    } else if mag >= 0x7FFF_FFFFu64 {
        i32::MAX
    } else {
        mag as i32
    }
}

/// 纯整数位级将 IEEE-754 `f16` 比特解码为饱和 `Q16.16`（`i32`，对称 half-away-from-zero）。
///
/// 供加载旧版 `QUANT_HYBRID_FP16_I8G32` 容器的 `emb.weight` 时零浮点转换为定点权重。
#[inline]
pub const fn f16_bits_to_q16(bits: u16) -> i32 {
    let sign = (bits & 0x8000) != 0;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let mant = (bits & 0x03FF) as u64;

    if exp == 31 {
        if mant != 0 || sign {
            return i32::MIN;
        }
        return i32::MAX;
    }

    let mag: u64 = if exp == 0 {
        if mant == 0 {
            0
        } else {
            // 次正规 f16: mant * 2^-24, 乘 2^16 得 mant * 2^-8
            (mant + 128) >> 8
        }
    } else {
        // 常规 f16: (1024 | mant) * 2^(exp - 25), 乘 2^16 得 sig * 2^(exp - 9)
        let sig = 1024u64 | mant;
        let e = exp - 9;
        if e >= 21 {
            0x8000_0000u64
        } else if e >= 0 {
            sig << (e as u32)
        } else if e >= -11 {
            let rs = (-e) as u32;
            (sig + (1u64 << (rs - 1))) >> rs
        } else {
            0
        }
    };

    if sign {
        if mag >= 0x8000_0000u64 {
            i32::MIN
        } else {
            -(mag as i32)
        }
    } else if mag >= 0x7FFF_FFFFu64 {
        i32::MAX
    } else {
        mag as i32
    }
}

/// 纯整数位级将 IEEE-754 `f32`（如 `ln_eps = 1e-5`）解码为无符号 `Q0.32`（`u32`）。
#[inline]
pub const fn f32_bits_to_q32_u32(bits: u32) -> u32 {
    let sign = (bits >> 31) != 0;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if sign || exp == 255 || exp == 0 {
        return 0;
    }
    // val * 2^32 = sig * 2^(exp - 127 - 23 + 32) = sig * 2^(exp - 118)
    let sig = (0x0080_0000u64) | (mant as u64);
    let e = exp - 118;
    let mag: u64 = if e >= 9 {
        u32::MAX as u64
    } else if e >= 0 {
        sig << (e as u32)
    } else if e >= -24 {
        let rs = (-e) as u32;
        (sig + (1u64 << (rs - 1))) >> rs
    } else {
        0
    };
    if mag > u32::MAX as u64 {
        u32::MAX
    } else {
        mag as u32
    }
}

/// 将 `Q16.16` 对数似然累加和（`i64`）转换为 `protocol::LogProb`（`Q22.10`，`1/1024 nat`）。
#[inline]
pub const fn q16_sum_to_log_prob(sum_q16: i64) -> LogProb {
    sat_i32(round_shift_right_i64(sum_q16, Q16_TO_LOGPROB_SHIFT))
}

/// 纯整数将一段 Q16.16 权重行量化为 group-32 对称 INT8 + `QuantizedMultiplier(s_w / 127)`。
///
/// 供兼容加载旧版 `F32` / `F16` / `I8PerRowSym` 容器时在加载期零浮点转换至 W8G32 定点权重。
/// 数学关系：
/// - 每组 32 维：`max_abs = max |w_q16|`, `q_w[j] = clamp(round(w_q16[j] * 127 / max_abs), -127, 127)`；
/// - 对应真实 `s_w = (max_abs / 2^16) / 127`，故 `s_w / 127 = max_abs / (127 * 127 * 2^16)`，
///   纯整数直接编码为 `QuantizedMultiplier`（零浮点）。
pub fn quantize_q16_row_to_w8g32(
    row_q16: &[i32],
    out_q: &mut [i8],
    out_qm: &mut [QuantizedMultiplier],
) {
    let k = row_q16.len();
    debug_assert_eq!(out_q.len(), k);
    debug_assert_eq!(k % GROUP_SIZE, 0);
    let ng = k / GROUP_SIZE;
    debug_assert_eq!(out_qm.len(), ng);

    for (g, qm_slot) in out_qm.iter_mut().enumerate().take(ng) {
        let gb = g * GROUP_SIZE;
        let src = &row_q16[gb..gb + GROUP_SIZE];
        let dst = &mut out_q[gb..gb + GROUP_SIZE];

        let mut max_abs: u32 = 0;
        let mut j = 0;
        while j < GROUP_SIZE {
            let a = src[j].unsigned_abs();
            if a > max_abs {
                max_abs = a;
            }
            j += 1;
        }

        if max_abs == 0 {
            dst.fill(0);
            *qm_slot = QuantizedMultiplier::ZERO;
            continue;
        }

        let denom = max_abs as u64;
        let half = denom >> 1;
        let mut idx = 0;
        while idx < GROUP_SIZE {
            let v = src[idx];
            let a = v.unsigned_abs() as u64;
            let mut q = (a * 127 + half) / denom;
            if q > 127 {
                q = 127;
            }
            dst[idx] = if v < 0 { -(q as i8) } else { q as i8 };
            idx += 1;
        }

        // 编码 real_scale = max_abs / (127 * 127 * 2^16) = (max_abs / 16129) * 2^-16
        *qm_slot = quantize_ratio_u64_pow2(max_abs as u64, 127 * 127, -16);
    }
}

/// 纯整数将有理数 `(num / den) * 2^exp2` 归一化编码为 [`QuantizedMultiplier`]。
///
/// 满足 `((mult / 2^31) * 2^shift) ≈ (num / den) * 2^exp2`，精度 31 位尾数。
pub const fn quantize_ratio_u64_pow2(num: u64, den: u64, exp2: i32) -> QuantizedMultiplier {
    if num == 0 || den == 0 {
        return QuantizedMultiplier::ZERO;
    }
    // 将 num / den 调整至 [0.5, 1.0)：找 k 使 0.5 <= (num / den) * 2^-k < 1.0
    // 即 den <= (num * 2^(1 - k)) < 2 * den
    let num_bits = 64 - num.leading_zeros() as i32;
    let den_bits = 64 - den.leading_zeros() as i32;
    let mut k = num_bits - den_bits;
    // 比较 num 与 den * 2^k：调整使 num < den * 2^k 且 2 * num >= den * 2^k
    let mut n128 = num as u128;
    let mut d128 = den as u128;
    if k > 0 {
        d128 <<= k as u32;
    } else if k < 0 {
        n128 <<= (-k) as u32;
    }
    while n128 >= d128 {
        d128 <<= 1;
        k += 1;
    }
    while (n128 << 1) < d128 {
        n128 <<= 1;
        k -= 1;
    }
    // 此时 0.5 <= n128 / d128 < 1.0，且原始比值 = (n128 / d128) * 2^k
    let q = ((n128 << 31) + (d128 >> 1)) / d128;
    let (mult, shift) = if q >= (1u128 << 31) {
        (((q + 1) >> 1) as i32, exp2 + k + 1)
    } else {
        (q as i32, exp2 + k)
    };
    if shift < -126 {
        QuantizedMultiplier::ZERO
    } else {
        let clamped = if shift > 127 { 127 } else { shift };
        QuantizedMultiplier {
            mult,
            shift: clamped as i8,
        }
    }
}
