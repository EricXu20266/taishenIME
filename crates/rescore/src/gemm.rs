//! 三套跨架构逐位一致的纯整数 `INT8 × INT8 → i32` 点积与 W8A8 批量矩阵乘微核（N5）。
//!
//! ## 溢出上界证明（全程不饱和，零浮点）
//! 对任意长度 `len` 的 `a, b: &[i8]`：
//! - 单元素绝对值上界 `max |a[i]| <= 128`，`max |b[i]| <= 128`（对称量化权重/激活为 `<= 127`）；
//! - 单项乘积 `a[i] * b[i] ∈ [-16256, +16384]`，因此 `|a[i] * b[i]| <= 16384 = 2^14`；
//! - 累加和绝对值上界 `|sum| <= 16384 * len`；
//! - 当 `len <= 131_071`（`2^17 - 1`）时：`16384 * 131_071 = 2_147_467_264 < i32::MAX (2_147_483_647)`，
//!   **即使输入全为 `-128` 亦绝不溢出 `i32`**；
//! - 在 `i16` 成对乘加指令中：
//!   - AVX2：`_mm256_cvtepi8_epi16` 扩展到 `i16` 后调 `_mm256_madd_epi16`（先做 `i32` 乘积再两两相加写入 `i32`，
//!     最大单对和 `(-128)*(-128) + (-128)*(-128) = +32768` 直接落入 `i32`，无溢出；禁用 `_mm256_maddubs_epi16`）；
//!   - NEON：`vmull_s8`（`i8 × i8 → i16`，最大 `+16384 <= i16::MAX (32767)` 无溢出）+
//!     `vpadalq_s16`（先宽化至 `i32` 成对相加再累加到 `i32` 累加器，非饱和无溢出）；
//! - 由于无溢出 `i32` 加法严格满足交换律与结合律，**标量 / AVX2 / NEON 三套 kernel 对任意合法输入逐位相等**。

use protocol::LogProb;

use crate::fixed::{GROUP_SIZE, Q_ONE, QuantizedMultiplier, apply_multiplier_i64, sat_i32};

/// 保证 `i8 × i8 → i32` 累加在最坏全 `-128` 输入下永不溢出的最大向量长度：
/// `floor(i32::MAX / (128 * 128)) = 131_071`。
pub const MAX_SAFE_DOT_LEN: usize = (i32::MAX as usize) / (128 * 128);

/// 纯整数点积与 GEMM 算子后端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimdKernel {
    /// 纯标量参考实现（全平台可用，N5 逐位一致真源基线）。
    Scalar,
    /// `x86_64` AVX2 纯整数实现（仅需 `avx2`，不依赖 FMA/F16C）。
    Avx2,
    /// `aarch64` NEON 纯整数实现（`vmull_s8` + `vpadalq_s16`）。
    Neon,
}

impl SimdKernel {
    /// 运行期探测当前 CPU 支持的最优整数后端。
    pub fn detect() -> Self {
        #[cfg(target_arch = "aarch64")]
        {
            if Self::is_neon_available() {
                return Self::Neon;
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            if Self::is_avx2_available() {
                return Self::Avx2;
            }
        }
        Self::Scalar
    }

    /// 解析请求的后端；若当前 CPU 不支持则安全回退到 [`SimdKernel::Scalar`]。
    pub fn resolve(requested: Self) -> Self {
        match requested {
            Self::Avx2 if Self::is_avx2_available() => Self::Avx2,
            Self::Neon if Self::is_neon_available() => Self::Neon,
            _ => Self::Scalar,
        }
    }

    /// 当前运行环境是否支持 `x86_64` AVX2（纯 `#![no_std]` CPUID + XGETBV 探测）。
    pub fn is_avx2_available() -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            x86_cpuid_has_avx2()
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            false
        }
    }

    /// 当前运行环境是否支持 `aarch64` NEON（AArch64 ABI 基线必选）。
    pub fn is_neon_available() -> bool {
        #[cfg(target_arch = "aarch64")]
        {
            true
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            false
        }
    }
}

/// 纯 `#![no_std]` 的 x86_64 AVX2 探测（带无锁 `AtomicU8` 缓存，避免热路径重复执行串行化 CPUID）。
#[cfg(target_arch = "x86_64")]
#[inline]
fn x86_cpuid_has_avx2() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering};
    // 0 = 未探测, 1 = 不支持, 2 = 支持
    static CACHE: AtomicU8 = AtomicU8::new(0);
    let cached = CACHE.load(Ordering::Relaxed);
    if cached != 0 {
        return cached == 2;
    }
    let supported = x86_cpuid_has_avx2_slow();
    CACHE.store(if supported { 2 } else { 1 }, Ordering::Relaxed);
    supported
}

#[cfg(target_arch = "x86_64")]
#[cold]
#[inline(never)]
fn x86_cpuid_has_avx2_slow() -> bool {
    use core::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};
    // SAFETY: x86_64 必支持 CPUID；仅在确认 OSXSAVE 置位后调用 _xgetbv(0)。
    unsafe {
        let leaf0 = __cpuid(0);
        if leaf0.eax < 7 {
            return false;
        }
        let leaf1 = __cpuid(1);
        let osxsave = (leaf1.ecx & (1 << 27)) != 0;
        let avx = (leaf1.ecx & (1 << 28)) != 0;
        if !(osxsave && avx) {
            return false;
        }
        let xcr0 = _xgetbv(0);
        // bit 1 (XMM) 与 bit 2 (YMM) 均须由 OS 开启保存/恢复
        if (xcr0 & 0b110) != 0b110 {
            return false;
        }
        let leaf7 = __cpuid_count(7, 0);
        (leaf7.ebx & (1 << 5)) != 0
    }
}

// ============================================================================
// 1. 向量点积：Scalar / AVX2 / NEON（三套逐位一致）
// ============================================================================

/// `INT8 × INT8 → i32` 累加的标量参考实现（N5 逐位一致基线）。
///
/// 溢出证明：最坏情况 `max|a| = 128, max|b| = 128`，当 `len <= 131_071`（[`MAX_SAFE_DOT_LEN`]）时
/// `128 * 128 * len <= 2_147_467_264 < i32::MAX`，全程不饱和且永不溢出。
#[inline]
pub fn dot_i8_scalar(a: &[i8], b: &[i8]) -> LogProb {
    debug_assert_eq!(a.len(), b.len());
    debug_assert!(
        (a.len() as u64) * 128 * 128 <= i32::MAX as u64,
        "dot_i8_scalar 长度 {} 超出 i32 无溢出上界 {}",
        a.len(),
        MAX_SAFE_DOT_LEN
    );
    let len = a.len();
    let mut acc: i32 = 0;
    let mut i = 0;
    while i < len {
        acc = acc.wrapping_add(i32::from(a[i]) * i32::from(b[i]));
        i += 1;
    }
    acc
}

/// `x86_64` AVX2 纯整数 `INT8 × INT8 → i32` 点积（`_mm256_cvtepi8_epi16` + `_mm256_madd_epi16`）。
///
/// 禁用 `_mm256_maddubs_epi16` 与任何饱和指令，输出与 [`dot_i8_scalar`] 逐位相等。
///
/// # Safety
/// 调用方必须已确认当前 CPU 支持 `avx2` 特性。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub unsafe fn dot_i8_avx2(a: &[i8], b: &[i8]) -> LogProb {
    use core::arch::x86_64::*;

    debug_assert_eq!(a.len(), b.len());
    debug_assert!(
        (a.len() as u64) * 128 * 128 <= i32::MAX as u64,
        "dot_i8_avx2 长度 {} 超出 i32 无溢出上界 {}",
        a.len(),
        MAX_SAFE_DOT_LEN
    );

    let len = a.len();
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    let mut i = 0usize;
    let mut acc0 = _mm256_setzero_si256();
    let mut acc1 = _mm256_setzero_si256();

    // SAFETY: 每次循环在 i + 32 <= len 范围内进行非对齐 16B 加载，绝不越界。
    unsafe {
        while i + 32 <= len {
            let va0 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pa.add(i) as *const __m128i));
            let vb0 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pb.add(i) as *const __m128i));
            acc0 = _mm256_add_epi32(acc0, _mm256_madd_epi16(va0, vb0));

            let va1 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pa.add(i + 16) as *const __m128i));
            let vb1 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pb.add(i + 16) as *const __m128i));
            acc1 = _mm256_add_epi32(acc1, _mm256_madd_epi16(va1, vb1));
            i += 32;
        }
        while i + 16 <= len {
            let va0 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pa.add(i) as *const __m128i));
            let vb0 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pb.add(i) as *const __m128i));
            acc0 = _mm256_add_epi32(acc0, _mm256_madd_epi16(va0, vb0));
            i += 16;
        }
        let mut total = hsum256_epi32(_mm256_add_epi32(acc0, acc1));
        while i < len {
            total = total.wrapping_add(i32::from(*pa.add(i)) * i32::from(*pb.add(i)));
            i += 1;
        }
        total
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn hsum256_epi32(v: core::arch::x86_64::__m256i) -> i32 {
    use core::arch::x86_64::*;
    let lo = _mm256_castsi256_si128(v);
    let hi = _mm256_extracti128_si256::<1>(v);
    let s128 = _mm_add_epi32(lo, hi);
    let shuf1 = _mm_shuffle_epi32::<0b01_00_11_10>(s128);
    let s64 = _mm_add_epi32(s128, shuf1);
    let shuf2 = _mm_shuffle_epi32::<0b10_11_00_01>(s64);
    _mm_cvtsi128_si32(_mm_add_epi32(s64, shuf2))
}

/// 4 个 `__m256i`（各含 8 个 `i32`）一次性水平求和返回 `__m128i`（4×`i32`，零浮点、非饱和、零栈落地）。
///
/// 使用 `unpack + add` 转置归约替代高延迟 `vphaddd`，降低 Port 5 瓶颈；
/// 各项绝对值 `<= 2^16`，任意部分和 `<= 2^19 << i32::MAX`，逐位等价标量加法。
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn hsum4_256_epi32_xmm(
    v0: core::arch::x86_64::__m256i,
    v1: core::arch::x86_64::__m256i,
    v2: core::arch::x86_64::__m256i,
    v3: core::arch::x86_64::__m256i,
) -> core::arch::x86_64::__m128i {
    use core::arch::x86_64::*;
    let t0 = _mm256_unpacklo_epi32(v0, v1);
    let t1 = _mm256_unpackhi_epi32(v0, v1);
    let t2 = _mm256_unpacklo_epi32(v2, v3);
    let t3 = _mm256_unpackhi_epi32(v2, v3);
    let s01 = _mm256_add_epi32(t0, t1);
    let s23 = _mm256_add_epi32(t2, t3);
    let u0 = _mm256_unpacklo_epi64(s01, s23);
    let u1 = _mm256_unpackhi_epi64(s01, s23);
    let sum256 = _mm256_add_epi32(u0, u1);
    let lo = _mm256_castsi256_si128(sum256);
    let hi = _mm256_extracti128_si256::<1>(sum256);
    _mm_add_epi32(lo, hi)
}

/// 罕见边界回退（`qm.mult <= 0` 或 `shift ∉ [-32, -2]`），独立冷函数避免污染热循环栈帧与内联决策。
#[cfg(target_arch = "x86_64")]
#[cold]
#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn mul_acc4_same_qm_cold(
    acc: core::arch::x86_64::__m256i,
    dots: core::arch::x86_64::__m128i,
    xm_u64: core::arch::x86_64::__m256i,
    qm: QuantizedMultiplier,
) -> core::arch::x86_64::__m256i {
    use core::arch::x86_64::*;
    if qm.mult <= 0 {
        return acc;
    }
    let mut d_arr = [0i32; 4];
    let mut xm_arr = [0u64; 4];
    let mut a_arr = [0i64; 4];
    // SAFETY: 栈数组尺寸精确匹配 16B / 32B 写入与读取。
    unsafe {
        _mm_storeu_si128(d_arr.as_mut_ptr() as *mut __m128i, dots);
        _mm256_storeu_si256(xm_arr.as_mut_ptr() as *mut __m256i, xm_u64);
        _mm256_storeu_si256(a_arr.as_mut_ptr() as *mut __m256i, acc);
        for i in 0..4 {
            a_arr[i] = a_arr[i].saturating_add(apply_multiplier_i64(
                (d_arr[i] as i64) * (xm_arr[i] as i64),
                qm,
            ));
        }
        _mm256_loadu_si256(a_arr.as_ptr() as *const __m256i)
    }
}

/// 罕见边界回退（4 路独立 `QuantizedMultiplier` 存在非快路径项）。
#[cfg(target_arch = "x86_64")]
#[cold]
#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn mul_acc4_diff_qm_cold(
    acc: core::arch::x86_64::__m256i,
    dots: core::arch::x86_64::__m128i,
    xm_u64: core::arch::x86_64::__m256i,
    qms: [QuantizedMultiplier; 4],
) -> core::arch::x86_64::__m256i {
    use core::arch::x86_64::*;
    let mut d_arr = [0i32; 4];
    let mut xm_arr = [0u64; 4];
    let mut a_arr = [0i64; 4];
    // SAFETY: 栈数组尺寸精确匹配 16B / 32B 写入与读取。
    unsafe {
        _mm_storeu_si128(d_arr.as_mut_ptr() as *mut __m128i, dots);
        _mm256_storeu_si256(xm_arr.as_mut_ptr() as *mut __m256i, xm_u64);
        _mm256_storeu_si256(a_arr.as_mut_ptr() as *mut __m256i, acc);
        for i in 0..4 {
            a_arr[i] = a_arr[i].saturating_add(apply_multiplier_i64(
                (d_arr[i] as i64) * (xm_arr[i] as i64),
                qms[i],
            ));
        }
        _mm256_loadu_si256(a_arr.as_ptr() as *const __m256i)
    }
}

/// 4 路共享同一 `QuantizedMultiplier` 的精确 AVX2 96 位定点重定量并累加至 4×`i64`（逐位等价 `apply_multiplier_i64`）。
///
/// 数学证明：`|dots[i]| <= 2^19`, `xm[i] < 2^32` ⇒ `mag = |dots[i]| * xm[i] < 2^51`；
/// `mult < 2^31` ⇒ `p_lo = (mag & 0xFFFF_FFFF) * mult < 2^63`, `p_hi = (mag >> 32) * mult < 2^50`；
/// `q32 = p_hi + (p_lo >> 32) = floor(prod / 2^32) < 2^51`。
/// 当 `shift ∈ [-32, -2]`（即 `rshift = 31 - shift ∈ [33, 63]`, `rs2 = rshift - 32 ∈ [1, 31]`）时，
/// `floor((prod + 2^(rshift - 1)) / 2^rshift) == (q32 + 2^(rs2 - 1)) >> rs2 < 2^50`。
/// 当 `ng <= 32` 时，总累加幅度 `< 32 * 2^50 + 2^31 < 2^56 << i64::MAX`，绝不溢出或饱和，
/// `_mm256_add_epi64` 与 `saturating_add` 严格逐位一致。
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn mul_acc4_same_qm_avx2(
    acc: core::arch::x86_64::__m256i,
    dots: core::arch::x86_64::__m128i,
    xm_u64: core::arch::x86_64::__m256i,
    qm: QuantizedMultiplier,
) -> core::arch::x86_64::__m256i {
    use core::arch::x86_64::*;

    if qm.mult > 0 && qm.shift <= -2 && qm.shift >= -32 {
        let sign_mask = _mm256_cvtepi32_epi64(_mm_srai_epi32::<31>(dots));
        let abs_d = _mm256_cvtepu32_epi64(_mm_abs_epi32(dots));
        let mag = _mm256_mul_epu32(abs_d, xm_u64);
        let mag_hi = _mm256_srli_epi64::<32>(mag);
        let v_mult = _mm256_cvtepu32_epi64(_mm_set1_epi32(qm.mult));
        let p_lo = _mm256_mul_epu32(mag, v_mult);
        let p_hi = _mm256_mul_epu32(mag_hi, v_mult);
        let q32 = _mm256_add_epi64(p_hi, _mm256_srli_epi64::<32>(p_lo));
        let rs2 = (-1i32) - (qm.shift as i32); // 31 - shift - 32 = -1 - shift in [1, 31]
        let v_half = _mm256_set1_epi64x(1i64 << (rs2 - 1));
        let v_rs2 = _mm_cvtsi32_si128(rs2);
        let res = _mm256_srl_epi64(_mm256_add_epi64(q32, v_half), v_rs2);
        let signed = _mm256_sub_epi64(_mm256_xor_si256(res, sign_mask), sign_mask);
        return _mm256_add_epi64(acc, signed);
    }

    // SAFETY: 仅在极罕见边界调用冷回退函数。
    unsafe { mul_acc4_same_qm_cold(acc, dots, xm_u64, qm) }
}

/// 8 路（2×4 路）共享同一 `QuantizedMultiplier` 的精确 AVX2 重定量，公用单次分支、广播与移位常量。
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn mul_acc8_same_qm_avx2(
    acc_a: core::arch::x86_64::__m256i,
    acc_b: core::arch::x86_64::__m256i,
    dots_a: core::arch::x86_64::__m128i,
    dots_b: core::arch::x86_64::__m128i,
    xm_a: core::arch::x86_64::__m256i,
    xm_b: core::arch::x86_64::__m256i,
    qm: QuantizedMultiplier,
) -> (core::arch::x86_64::__m256i, core::arch::x86_64::__m256i) {
    use core::arch::x86_64::*;

    if qm.mult > 0 && qm.shift <= -2 && qm.shift >= -32 {
        let v_mult = _mm256_cvtepu32_epi64(_mm_set1_epi32(qm.mult));
        let rs2 = (-1i32) - (qm.shift as i32);
        let v_half = _mm256_set1_epi64x(1i64 << (rs2 - 1));
        let v_rs2 = _mm_cvtsi32_si128(rs2);

        let sign_a = _mm256_cvtepi32_epi64(_mm_srai_epi32::<31>(dots_a));
        let abs_a = _mm256_cvtepu32_epi64(_mm_abs_epi32(dots_a));
        let sign_b = _mm256_cvtepi32_epi64(_mm_srai_epi32::<31>(dots_b));
        let abs_b = _mm256_cvtepu32_epi64(_mm_abs_epi32(dots_b));

        let mag_a = _mm256_mul_epu32(abs_a, xm_a);
        let mag_b = _mm256_mul_epu32(abs_b, xm_b);
        let mag_a_hi = _mm256_srli_epi64::<32>(mag_a);
        let mag_b_hi = _mm256_srli_epi64::<32>(mag_b);

        let pa_lo = _mm256_mul_epu32(mag_a, v_mult);
        let pb_lo = _mm256_mul_epu32(mag_b, v_mult);
        let pa_hi = _mm256_mul_epu32(mag_a_hi, v_mult);
        let pb_hi = _mm256_mul_epu32(mag_b_hi, v_mult);

        let q32_a = _mm256_add_epi64(pa_hi, _mm256_srli_epi64::<32>(pa_lo));
        let q32_b = _mm256_add_epi64(pb_hi, _mm256_srli_epi64::<32>(pb_lo));

        let res_a = _mm256_srl_epi64(_mm256_add_epi64(q32_a, v_half), v_rs2);
        let res_b = _mm256_srl_epi64(_mm256_add_epi64(q32_b, v_half), v_rs2);

        let signed_a = _mm256_sub_epi64(_mm256_xor_si256(res_a, sign_a), sign_a);
        let signed_b = _mm256_sub_epi64(_mm256_xor_si256(res_b, sign_b), sign_b);

        return (
            _mm256_add_epi64(acc_a, signed_a),
            _mm256_add_epi64(acc_b, signed_b),
        );
    }

    // SAFETY: 仅在极罕见边界调用冷回退函数。
    unsafe {
        (
            mul_acc4_same_qm_cold(acc_a, dots_a, xm_a, qm),
            mul_acc4_same_qm_cold(acc_b, dots_b, xm_b, qm),
        )
    }
}

/// 4 路各自携带独立 `QuantizedMultiplier` 的精确 AVX2 定点重定量并累加（使用 `_mm256_srlv_epi64`）。
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn mul_acc4_diff_qm_avx2(
    acc: core::arch::x86_64::__m256i,
    dots: core::arch::x86_64::__m128i,
    xm_u64: core::arch::x86_64::__m256i,
    qms: [QuantizedMultiplier; 4],
) -> core::arch::x86_64::__m256i {
    use core::arch::x86_64::*;

    let m_ok = ((qms[0].mult.wrapping_sub(1) | qms[0].mult)
        | (qms[1].mult.wrapping_sub(1) | qms[1].mult)
        | (qms[2].mult.wrapping_sub(1) | qms[2].mult)
        | (qms[3].mult.wrapping_sub(1) | qms[3].mult))
        >= 0;
    let fast = m_ok
        && qms[0].shift.wrapping_add(32) as u8 <= 30
        && qms[1].shift.wrapping_add(32) as u8 <= 30
        && qms[2].shift.wrapping_add(32) as u8 <= 30
        && qms[3].shift.wrapping_add(32) as u8 <= 30;
    if fast {
        let sign_mask = _mm256_cvtepi32_epi64(_mm_srai_epi32::<31>(dots));
        let abs_d = _mm256_cvtepu32_epi64(_mm_abs_epi32(dots));
        let mag = _mm256_mul_epu32(abs_d, xm_u64);
        let mag_hi = _mm256_srli_epi64::<32>(mag);
        let v_mult = _mm256_cvtepu32_epi64(_mm_set_epi32(
            qms[3].mult,
            qms[2].mult,
            qms[1].mult,
            qms[0].mult,
        ));
        let p_lo = _mm256_mul_epu32(mag, v_mult);
        let p_hi = _mm256_mul_epu32(mag_hi, v_mult);
        let q32 = _mm256_add_epi64(p_hi, _mm256_srli_epi64::<32>(p_lo));
        let v_rs = _mm256_cvtepu32_epi64(_mm_set_epi32(
            (-1i32) - (qms[3].shift as i32),
            (-1i32) - (qms[2].shift as i32),
            (-1i32) - (qms[1].shift as i32),
            (-1i32) - (qms[0].shift as i32),
        ));
        let v_one = _mm256_set1_epi64x(1);
        let v_half = _mm256_sllv_epi64(v_one, _mm256_sub_epi64(v_rs, v_one));
        let res = _mm256_srlv_epi64(_mm256_add_epi64(q32, v_half), v_rs);
        let signed = _mm256_sub_epi64(_mm256_xor_si256(res, sign_mask), sign_mask);
        return _mm256_add_epi64(acc, signed);
    }

    // SAFETY: 仅在极罕见边界调用冷回退函数。
    unsafe { mul_acc4_diff_qm_cold(acc, dots, xm_u64, qms) }
}

/// `aarch64` NEON 纯整数 `INT8 × INT8 → i32` 点积（`vmull_s8` + `vpadalq_s16`）。
///
/// 禁用任何饱和指令（`vqaddq_*`），输出与 [`dot_i8_scalar`] 逐位相等。
///
/// # Safety
/// 调用方必须已确认当前 CPU 支持 `neon` 特性（AArch64 基线必选）。
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub unsafe fn dot_i8_neon(a: &[i8], b: &[i8]) -> LogProb {
    use core::arch::aarch64::*;

    debug_assert_eq!(a.len(), b.len());
    debug_assert!(
        (a.len() as u64) * 128 * 128 <= i32::MAX as u64,
        "dot_i8_neon 长度 {} 超出 i32 无溢出上界 {}",
        a.len(),
        MAX_SAFE_DOT_LEN
    );

    let len = a.len();
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    let mut i = 0usize;

    // SAFETY: 循环条件保证 32B / 16B / 8B 读取均在切片边界内。
    unsafe {
        let mut acc0 = vdupq_n_s32(0);
        let mut acc1 = vdupq_n_s32(0);
        while i + 32 <= len {
            let va0 = vld1q_s8(pa.add(i));
            let vb0 = vld1q_s8(pb.add(i));
            acc0 = vpadalq_s16(acc0, vmull_s8(vget_low_s8(va0), vget_low_s8(vb0)));
            acc0 = vpadalq_s16(acc0, vmull_s8(vget_high_s8(va0), vget_high_s8(vb0)));

            let va1 = vld1q_s8(pa.add(i + 16));
            let vb1 = vld1q_s8(pb.add(i + 16));
            acc1 = vpadalq_s16(acc1, vmull_s8(vget_low_s8(va1), vget_low_s8(vb1)));
            acc1 = vpadalq_s16(acc1, vmull_s8(vget_high_s8(va1), vget_high_s8(vb1)));
            i += 32;
        }
        while i + 16 <= len {
            let va0 = vld1q_s8(pa.add(i));
            let vb0 = vld1q_s8(pb.add(i));
            acc0 = vpadalq_s16(acc0, vmull_s8(vget_low_s8(va0), vget_low_s8(vb0)));
            acc0 = vpadalq_s16(acc0, vmull_s8(vget_high_s8(va0), vget_high_s8(vb0)));
            i += 16;
        }
        while i + 8 <= len {
            let va0 = vld1_s8(pa.add(i));
            let vb0 = vld1_s8(pb.add(i));
            acc0 = vpadalq_s16(acc0, vmull_s8(va0, vb0));
            i += 8;
        }
        let mut total = vaddvq_s32(vaddq_s32(acc0, acc1));
        while i < len {
            total = total.wrapping_add(i32::from(*pa.add(i)) * i32::from(*pb.add(i)));
            i += 1;
        }
        total
    }
}

/// 按指定 [`SimdKernel`] 分发 `INT8 × INT8 → i32` 向量点积（若硬件不支持则自动回退标量）。
#[inline]
pub fn dot_i8(a: &[i8], b: &[i8], kernel: SimdKernel) -> LogProb {
    #[cfg(target_arch = "x86_64")]
    if kernel == SimdKernel::Avx2 && SimdKernel::is_avx2_available() {
        // SAFETY: 已确认 CPU 支持 AVX2。
        return unsafe { dot_i8_avx2(a, b) };
    }
    #[cfg(target_arch = "aarch64")]
    if kernel == SimdKernel::Neon && SimdKernel::is_neon_available() {
        // SAFETY: AArch64 NEON 必选。
        return unsafe { dot_i8_neon(a, b) };
    }
    let _ = kernel;
    dot_i8_scalar(a, b)
}

// ============================================================================
// 2. 分组 32 维动态激活量化、分组反量化点积与单行/批量矩阵乘
// ============================================================================

/// 纯整数动态分组 32 维对称 INT8 激活量化（`Q16.16 → i8 + max_abs_q16`）。
///
/// 对每组 32 维计算 `max_abs = max |x_q16|`，以精确整数四舍五入除法：
/// `q[j] = sign(x[j]) * min((|x[j]| * 127 + (max_abs >> 1)) / max_abs, 127)`
/// 量化至 `[-127, +127]`。全程零浮点、零校准集。
pub fn quantize_act_g32_q16(x_q16: &[i32], q_out: &mut [i8], max_abs_out: &mut [u32]) {
    let k = x_q16.len();
    debug_assert_eq!(q_out.len(), k);
    debug_assert_eq!(k % GROUP_SIZE, 0);
    let ng = k / GROUP_SIZE;
    debug_assert_eq!(max_abs_out.len(), ng);

    for (g, max_slot) in max_abs_out.iter_mut().enumerate().take(ng) {
        let gb = g * GROUP_SIZE;
        let src = &x_q16[gb..gb + GROUP_SIZE];
        let dst = &mut q_out[gb..gb + GROUP_SIZE];

        let mut max_abs: u32 = 0;
        let mut j = 0;
        while j < GROUP_SIZE {
            let a = src[j].unsigned_abs();
            if a > max_abs {
                max_abs = a;
            }
            j += 1;
        }
        *max_slot = max_abs;

        if max_abs == 0 {
            dst.fill(0);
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
    }
}

/// 纯整数 Embedding 查表并叠加 `pos_emb`（均输出 `Q16.16`）。
///
/// 复用 `emb.weight` 的单一 `QuantizedMultiplier(s_w / 127)`：
/// `emb_q16[j] = apply_multiplier_i64(q_w[j] * (127 * 65536), w_qm_g)`。
pub fn emb_lookup_add_pos_q16(
    q_row: &[i8],
    w_qms: &[QuantizedMultiplier],
    pos_q16: &[i32],
    dst_q16: &mut [i32],
) {
    let d = q_row.len();
    debug_assert_eq!(pos_q16.len(), d);
    debug_assert_eq!(dst_q16.len(), d);
    debug_assert_eq!(d % GROUP_SIZE, 0);
    let ng = d / GROUP_SIZE;
    debug_assert_eq!(w_qms.len(), ng);

    const SCALE_FACTOR: i64 = 127 * (Q_ONE as i64);
    for (g, &qm) in w_qms.iter().enumerate().take(ng) {
        let gb = g * GROUP_SIZE;
        let mut j = 0;
        while j < GROUP_SIZE {
            let val = apply_multiplier_i64((q_row[gb + j] as i64) * SCALE_FACTOR, qm);
            dst_q16[gb + j] = sat_i32(val.saturating_add(pos_q16[gb + j] as i64));
            j += 1;
        }
    }
}

/// 分组 32 维精确 `i8 × i8 → i32` 点积（输出每组 32 维的原始 `i32` 内积，零浮点）。
pub fn dot_i8_g32_groups(w_row: &[i8], x_row: &[i8], out_dots: &mut [i32], kernel: SimdKernel) {
    let k = w_row.len();
    debug_assert_eq!(x_row.len(), k);
    debug_assert_eq!(k % GROUP_SIZE, 0);
    let ng = k / GROUP_SIZE;
    debug_assert_eq!(out_dots.len(), ng);

    for (g, slot) in out_dots.iter_mut().enumerate().take(ng) {
        let gb = g * GROUP_SIZE;
        *slot = dot_i8(
            &w_row[gb..gb + GROUP_SIZE],
            &x_row[gb..gb + GROUP_SIZE],
            kernel,
        );
    }
}

/// 分组 32 维反量化后点积（纯整数 `i8 × i8 → i32` + gemmlowp 定点归约，输出未饱和 `Q16.16` `i64`）。
///
/// 对每组 `g ∈ 0..ng`：
/// 1. `dot_g = dot_i8(w_g, x_g)`（`|dot_g| <= 128 * 128 * 32 = 524_288`，20 位无溢出）；
/// 2. `scaled = (dot_g as i64) * (x_max_abs[g] as i64)`（`|scaled| < 2^51`，无溢出）；
/// 3. `acc += apply_multiplier_i64(scaled, w_qms[g])`。
#[inline]
pub fn dot_i8_g32_scaled(
    w_row: &[i8],
    w_qms: &[QuantizedMultiplier],
    x_row: &[i8],
    x_max_abs: &[u32],
    kernel: SimdKernel,
) -> i64 {
    let k = w_row.len();
    debug_assert_eq!(x_row.len(), k);
    debug_assert_eq!(k % GROUP_SIZE, 0);
    let ng = k / GROUP_SIZE;
    debug_assert_eq!(w_qms.len(), ng);
    debug_assert_eq!(x_max_abs.len(), ng);

    #[cfg(target_arch = "x86_64")]
    if kernel == SimdKernel::Avx2 && SimdKernel::is_avx2_available() {
        // SAFETY: 已确认 CPU 支持 AVX2。
        return unsafe { dot_i8_g32_scaled_avx2(w_row, w_qms, x_row, x_max_abs) };
    }
    #[cfg(target_arch = "aarch64")]
    if kernel == SimdKernel::Neon && SimdKernel::is_neon_available() {
        // SAFETY: AArch64 NEON 必选。
        return unsafe { dot_i8_g32_scaled_neon(w_row, w_qms, x_row, x_max_abs) };
    }

    let _ = kernel;
    let mut acc: i64 = 0;
    for g in 0..ng {
        let gb = g * GROUP_SIZE;
        let dot_g = dot_i8_scalar(&w_row[gb..gb + GROUP_SIZE], &x_row[gb..gb + GROUP_SIZE]);
        let scaled = (dot_g as i64) * (x_max_abs[g] as i64);
        acc = acc.saturating_add(apply_multiplier_i64(scaled, w_qms[g]));
    }
    acc
}

/// 矩阵乘一行（供 `emb` 缓存命中单字补算与线性投影复用，输出饱和 `Q16.16` `i32`）。
#[inline]
pub fn matvec_row_i8_g32(
    w_row: &[i8],
    w_qms: &[QuantizedMultiplier],
    x_row: &[i8],
    x_max_abs: &[u32],
    bias_q16: i32,
    kernel: SimdKernel,
) -> i32 {
    let acc = dot_i8_g32_scaled(w_row, w_qms, x_row, x_max_abs, kernel);
    sat_i32(acc.saturating_add(bias_q16 as i64))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_i8_g32_scaled_avx2(
    w_row: &[i8],
    w_qms: &[QuantizedMultiplier],
    x_row: &[i8],
    x_max_abs: &[u32],
) -> i64 {
    use core::arch::x86_64::*;

    let ng = w_qms.len();
    let pw = w_row.as_ptr();
    let px = x_row.as_ptr();
    let mut acc: i64 = 0;

    // SAFETY: ng * 32 == w_row.len() == x_row.len()，每次恰好读 32 字节。
    unsafe {
        for g in 0..ng {
            let gb = g * GROUP_SIZE;
            let w0 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pw.add(gb) as *const __m128i));
            let x0 = _mm256_cvtepi8_epi16(_mm_loadu_si128(px.add(gb) as *const __m128i));
            let p0 = _mm256_madd_epi16(w0, x0);

            let w1 = _mm256_cvtepi8_epi16(_mm_loadu_si128(pw.add(gb + 16) as *const __m128i));
            let x1 = _mm256_cvtepi8_epi16(_mm_loadu_si128(px.add(gb + 16) as *const __m128i));
            let p1 = _mm256_madd_epi16(w1, x1);

            let dot_g = hsum256_epi32(_mm256_add_epi32(p0, p1));
            let scaled = (dot_g as i64) * (x_max_abs[g] as i64);
            acc = acc.saturating_add(apply_multiplier_i64(scaled, w_qms[g]));
        }
    }
    acc
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn dot_i8_g32_scaled_neon(
    w_row: &[i8],
    w_qms: &[QuantizedMultiplier],
    x_row: &[i8],
    x_max_abs: &[u32],
) -> i64 {
    use core::arch::aarch64::*;

    let ng = w_qms.len();
    let pw = w_row.as_ptr();
    let px = x_row.as_ptr();
    let mut acc: i64 = 0;

    // SAFETY: ng * 32 == w_row.len() == x_row.len()，每次恰好读 32 字节。
    unsafe {
        for g in 0..ng {
            let gb = g * GROUP_SIZE;
            let vw0 = vld1q_s8(pw.add(gb));
            let vx0 = vld1q_s8(px.add(gb));
            let mut vsum = vpaddlq_s16(vmull_s8(vget_low_s8(vw0), vget_low_s8(vx0)));
            vsum = vpadalq_s16(vsum, vmull_s8(vget_high_s8(vw0), vget_high_s8(vx0)));

            let vw1 = vld1q_s8(pw.add(gb + 16));
            let vx1 = vld1q_s8(px.add(gb + 16));
            vsum = vpadalq_s16(vsum, vmull_s8(vget_low_s8(vw1), vget_low_s8(vx1)));
            vsum = vpadalq_s16(vsum, vmull_s8(vget_high_s8(vw1), vget_high_s8(vx1)));

            let dot_g = vaddvq_s32(vsum);
            let scaled = (dot_g as i64) * (x_max_abs[g] as i64);
            acc = acc.saturating_add(apply_multiplier_i64(scaled, w_qms[g]));
        }
    }
    acc
}

/// 批量 W8A8 分组 32 维线性投影：`Y[bsz, n] = X_q[bsz, k] @ W_q[n, k]^T + bias[n]`（输出 `Q16.16`）。
///
/// - `q_x` 为长度 `bsz * k` 的已量化 `i8` 激活，`x_max_abs` 为长度 `bsz * (k / 32)` 的组幅值；
/// - `w_q` 为长度 `n * k` 的 `i8` 权重，`w_qms` 为长度 `n * (k / 32)` 的 `QuantizedMultiplier`；
/// - 三套后端（Scalar / AVX2 寄存器分块微核 / NEON 分块微核）输出**逐位相等**。
#[allow(clippy::too_many_arguments)]
pub fn linear_w8a8_g32_batch(
    w_q: &[i8],
    w_qms: &[QuantizedMultiplier],
    n: usize,
    k: usize,
    bias_q16: Option<&[i32]>,
    q_x: &[i8],
    x_max_abs: &[u32],
    y_q16: &mut [i32],
    bsz: usize,
    kernel: SimdKernel,
) {
    assert_eq!(k % GROUP_SIZE, 0);
    let ng = k / GROUP_SIZE;
    assert_eq!(w_q.len(), n * k);
    assert_eq!(w_qms.len(), n * ng);
    assert_eq!(q_x.len(), bsz * k);
    assert_eq!(x_max_abs.len(), bsz * ng);
    assert_eq!(y_q16.len(), bsz * n);
    if let Some(b) = bias_q16 {
        assert_eq!(b.len(), n);
    }
    if bsz == 0 || n == 0 {
        return;
    }

    #[cfg(target_arch = "x86_64")]
    if kernel == SimdKernel::Avx2 && SimdKernel::is_avx2_available() {
        // SAFETY: 已确认 CPU 支持 AVX2，且上述 assert_eq! 保证全部切片边界合法。
        unsafe {
            linear_w8a8_g32_batch_avx2(w_q, w_qms, n, k, bias_q16, q_x, x_max_abs, y_q16, bsz);
        }
        return;
    }

    #[cfg(target_arch = "aarch64")]
    if kernel == SimdKernel::Neon && SimdKernel::is_neon_available() {
        // SAFETY: AArch64 NEON 必选，且上述 assert_eq! 保证全部切片边界合法。
        unsafe {
            linear_w8a8_g32_batch_neon(w_q, w_qms, n, k, bias_q16, q_x, x_max_abs, y_q16, bsz);
        }
        return;
    }

    let _ = kernel;
    linear_w8a8_g32_batch_scalar(w_q, w_qms, n, k, bias_q16, q_x, x_max_abs, y_q16, bsz);
}

#[allow(clippy::too_many_arguments)]
fn linear_w8a8_g32_batch_scalar(
    w_q: &[i8],
    w_qms: &[QuantizedMultiplier],
    n: usize,
    k: usize,
    bias_q16: Option<&[i32]>,
    q_x: &[i8],
    x_max_abs: &[u32],
    y_q16: &mut [i32],
    bsz: usize,
) {
    let ng = k / GROUP_SIZE;
    for row in 0..n {
        let b_val = bias_q16.map_or(0, |b| b[row]);
        let wr = &w_q[row * k..(row + 1) * k];
        let wqm = &w_qms[row * ng..(row + 1) * ng];
        for m in 0..bsz {
            let xr = &q_x[m * k..(m + 1) * k];
            let xm = &x_max_abs[m * ng..(m + 1) * ng];
            y_q16[m * n + row] = matvec_row_i8_g32(wr, wqm, xr, xm, b_val, SimdKernel::Scalar);
        }
    }
}

/// `x86_64` AVX2 高性能纯整数 W8A8 分块微核（零清零 `MaybeUninit` 预宽化 `i16` 激活 +
/// `M=8/4/2/1` 寄存器分块 + 8/4 路并行内联 AVX2 96 位零浮点重定量，与标量参考逐位相等）。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn linear_w8a8_g32_batch_avx2(
    w_q: &[i8],
    w_qms: &[QuantizedMultiplier],
    n: usize,
    k: usize,
    bias_q16: Option<&[i32]>,
    q_x: &[i8],
    x_max_abs: &[u32],
    y_q16: &mut [i32],
    bsz: usize,
) {
    use core::arch::x86_64::*;
    use core::mem::MaybeUninit;

    const MAX_PRE_NG: usize = 32; // 覆盖 k <= 1024（含 d=256 与 4*d=1024）
    let ng = k / GROUP_SIZE;
    let pw = w_q.as_ptr();
    let pqm = w_qms.as_ptr();
    let px = q_x.as_ptr();
    let pxm = x_max_abs.as_ptr();
    let py = y_q16.as_mut_ptr();
    let pb = bias_q16.map_or(core::ptr::null(), |b| b.as_ptr());

    // SAFETY: 调用方已通过 assert_eq! 严格校验所有切片长度匹配 n/k/ng/bsz，
    // 循环索引满足 row < n, m < bsz, g < ng <= MAX_PRE_NG；MaybeUninit 槽位在读前均已初始化 0..ng。
    unsafe {
        if ng <= MAX_PRE_NG {
            let mut m = 0usize;

            // ------------------------------------------------------------
            // M = 8 快路径：覆盖 m_rem >= 5（5..=7 零填充单遍完成，免掉 4+2+1 多次遍历）
            // ------------------------------------------------------------
            if bsz - m >= 5 {
                let mut x_lo = MaybeUninit::<[[__m256i; 8]; MAX_PRE_NG]>::uninit();
                let mut x_hi = MaybeUninit::<[[__m256i; 8]; MAX_PRE_NG]>::uninit();
                let mut xm_a = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let mut xm_b = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let x_lo_ptr = x_lo.as_mut_ptr() as *mut [__m256i; 8];
                let x_hi_ptr = x_hi.as_mut_ptr() as *mut [__m256i; 8];
                let xm_a_ptr = xm_a.as_mut_ptr() as *mut __m256i;
                let xm_b_ptr = xm_b.as_mut_ptr() as *mut __m256i;
                let zero = _mm256_setzero_si256();

                while bsz - m >= 5 {
                    let chunk = (bsz - m).min(8);
                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let xl_dst = (*x_lo_ptr.add(g)).as_mut_ptr();
                        let xh_dst = (*x_hi_ptr.add(g)).as_mut_ptr();
                        let mut xms = [0i64; 8];
                        for (dm, xm_slot) in xms.iter_mut().enumerate().take(chunk) {
                            let xp = px.add((m + dm) * k + gb);
                            *xl_dst.add(dm) =
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(xp as *const __m128i));
                            *xh_dst.add(dm) =
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(xp.add(16) as *const __m128i));
                            *xm_slot = *pxm.add((m + dm) * ng + g) as i64;
                        }
                        for dm in chunk..8 {
                            *xl_dst.add(dm) = zero;
                            *xh_dst.add(dm) = zero;
                        }
                        *xm_a_ptr.add(g) = _mm256_set_epi64x(xms[3], xms[2], xms[1], xms[0]);
                        *xm_b_ptr.add(g) = _mm256_set_epi64x(xms[7], xms[6], xms[5], xms[4]);
                    }

                    for row in 0..n {
                        let wp = pw.add(row * k);
                        let wqm_p = pqm.add(row * ng);
                        let b_val = if pb.is_null() {
                            0i64
                        } else {
                            *pb.add(row) as i64
                        };
                        let b_vec = _mm256_set1_epi64x(b_val);
                        let mut acc_a = b_vec;
                        let mut acc_b = b_vec;

                        for g in 0..ng {
                            let gb = g * GROUP_SIZE;
                            let w_lo =
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(wp.add(gb) as *const __m128i));
                            let w_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                wp.add(gb + 16) as *const __m128i
                            ));
                            let xlg = (*x_lo_ptr.add(g)).as_ptr();
                            let xhg = (*x_hi_ptr.add(g)).as_ptr();

                            let d0 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg),
                                _mm256_madd_epi16(w_hi, *xhg),
                            );
                            let d1 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(1)),
                                _mm256_madd_epi16(w_hi, *xhg.add(1)),
                            );
                            let d2 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(2)),
                                _mm256_madd_epi16(w_hi, *xhg.add(2)),
                            );
                            let d3 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(3)),
                                _mm256_madd_epi16(w_hi, *xhg.add(3)),
                            );
                            let dots_a = hsum4_256_epi32_xmm(d0, d1, d2, d3);

                            let d4 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(4)),
                                _mm256_madd_epi16(w_hi, *xhg.add(4)),
                            );
                            let d5 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(5)),
                                _mm256_madd_epi16(w_hi, *xhg.add(5)),
                            );
                            let d6 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(6)),
                                _mm256_madd_epi16(w_hi, *xhg.add(6)),
                            );
                            let d7 = _mm256_add_epi32(
                                _mm256_madd_epi16(w_lo, *xlg.add(7)),
                                _mm256_madd_epi16(w_hi, *xhg.add(7)),
                            );
                            let dots_b = hsum4_256_epi32_xmm(d4, d5, d6, d7);

                            let qm = *wqm_p.add(g);
                            let (na, nb) = mul_acc8_same_qm_avx2(
                                acc_a,
                                acc_b,
                                dots_a,
                                dots_b,
                                *xm_a_ptr.add(g),
                                *xm_b_ptr.add(g),
                                qm,
                            );
                            acc_a = na;
                            acc_b = nb;
                        }

                        let mut out = [0i64; 8];
                        _mm256_storeu_si256(out.as_mut_ptr() as *mut __m256i, acc_a);
                        _mm256_storeu_si256(out.as_mut_ptr().add(4) as *mut __m256i, acc_b);
                        for (dm, &val) in out.iter().enumerate().take(5) {
                            *py.add((m + dm) * n + row) = sat_i32(val);
                        }
                        for (dm, &val) in out.iter().enumerate().take(chunk).skip(5) {
                            *py.add((m + dm) * n + row) = sat_i32(val);
                        }
                    }
                    m += chunk;
                }
            }

            // ------------------------------------------------------------
            // M = 4 快路径（覆盖 m_rem = 3 或 4，m_rem=3 零填充单遍完成）
            // ------------------------------------------------------------
            if bsz - m >= 3 {
                let chunk = (bsz - m).min(4);
                let mut x_lo = MaybeUninit::<[[__m256i; 4]; MAX_PRE_NG]>::uninit();
                let mut x_hi = MaybeUninit::<[[__m256i; 4]; MAX_PRE_NG]>::uninit();
                let mut xm_a = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let x_lo_ptr = x_lo.as_mut_ptr() as *mut [__m256i; 4];
                let x_hi_ptr = x_hi.as_mut_ptr() as *mut [__m256i; 4];
                let xm_a_ptr = xm_a.as_mut_ptr() as *mut __m256i;
                let zero = _mm256_setzero_si256();

                for g in 0..ng {
                    let gb = g * GROUP_SIZE;
                    let xl_dst = (*x_lo_ptr.add(g)).as_mut_ptr();
                    let xh_dst = (*x_hi_ptr.add(g)).as_mut_ptr();
                    let mut xms = [0i64; 4];
                    for (dm, xm_slot) in xms.iter_mut().enumerate().take(chunk) {
                        let xp = px.add((m + dm) * k + gb);
                        *xl_dst.add(dm) =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(xp as *const __m128i));
                        *xh_dst.add(dm) =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(xp.add(16) as *const __m128i));
                        *xm_slot = *pxm.add((m + dm) * ng + g) as i64;
                    }
                    for dm in chunk..4 {
                        *xl_dst.add(dm) = zero;
                        *xh_dst.add(dm) = zero;
                    }
                    *xm_a_ptr.add(g) = _mm256_set_epi64x(xms[3], xms[2], xms[1], xms[0]);
                }

                let y0 = py.add(m * n);
                let y1 = py.add((m + 1) * n);
                let y2 = py.add((m + 2) * n);
                let y3 = if chunk == 4 { py.add((m + 3) * n) } else { y2 };

                for row in 0..n {
                    let wp = pw.add(row * k);
                    let wqm_p = pqm.add(row * ng);
                    let b_val = if pb.is_null() {
                        0i64
                    } else {
                        *pb.add(row) as i64
                    };
                    let mut acc = _mm256_set1_epi64x(b_val);

                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let w_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(wp.add(gb) as *const __m128i));
                        let w_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            wp.add(gb + 16) as *const __m128i
                        ));
                        let xlg = (*x_lo_ptr.add(g)).as_ptr();
                        let xhg = (*x_hi_ptr.add(g)).as_ptr();

                        let d0 = _mm256_add_epi32(
                            _mm256_madd_epi16(w_lo, *xlg),
                            _mm256_madd_epi16(w_hi, *xhg),
                        );
                        let d1 = _mm256_add_epi32(
                            _mm256_madd_epi16(w_lo, *xlg.add(1)),
                            _mm256_madd_epi16(w_hi, *xhg.add(1)),
                        );
                        let d2 = _mm256_add_epi32(
                            _mm256_madd_epi16(w_lo, *xlg.add(2)),
                            _mm256_madd_epi16(w_hi, *xhg.add(2)),
                        );
                        let d3 = _mm256_add_epi32(
                            _mm256_madd_epi16(w_lo, *xlg.add(3)),
                            _mm256_madd_epi16(w_hi, *xhg.add(3)),
                        );
                        let dots = hsum4_256_epi32_xmm(d0, d1, d2, d3);
                        acc = mul_acc4_same_qm_avx2(acc, dots, *xm_a_ptr.add(g), *wqm_p.add(g));
                    }

                    let mut out = [0i64; 4];
                    _mm256_storeu_si256(out.as_mut_ptr() as *mut __m256i, acc);
                    *y0.add(row) = sat_i32(out[0]);
                    *y1.add(row) = sat_i32(out[1]);
                    *y2.add(row) = sat_i32(out[2]);
                    if chunk == 4 {
                        *y3.add(row) = sat_i32(out[3]);
                    }
                }
                m += chunk;
            }

            // ------------------------------------------------------------
            // M = 2（2×2 分块，向量化 _mm256_srlv_epi64）
            // ------------------------------------------------------------
            if m + 2 <= bsz {
                let mut x_lo = MaybeUninit::<[[__m256i; 2]; MAX_PRE_NG]>::uninit();
                let mut x_hi = MaybeUninit::<[[__m256i; 2]; MAX_PRE_NG]>::uninit();
                let mut xm_v = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let x_lo_ptr = x_lo.as_mut_ptr() as *mut [__m256i; 2];
                let x_hi_ptr = x_hi.as_mut_ptr() as *mut [__m256i; 2];
                let xm_v_ptr = xm_v.as_mut_ptr() as *mut __m256i;
                let xm0_p = pxm.add(m * ng);
                let xm1_p = pxm.add((m + 1) * ng);

                for g in 0..ng {
                    let gb = g * GROUP_SIZE;
                    let xp0 = px.add(m * k + gb);
                    let xp1 = px.add((m + 1) * k + gb);
                    let xl = (*x_lo_ptr.add(g)).as_mut_ptr();
                    let xh = (*x_hi_ptr.add(g)).as_mut_ptr();
                    *xl = _mm256_cvtepi8_epi16(_mm_loadu_si128(xp0 as *const __m128i));
                    *xh = _mm256_cvtepi8_epi16(_mm_loadu_si128(xp0.add(16) as *const __m128i));
                    *xl.add(1) = _mm256_cvtepi8_epi16(_mm_loadu_si128(xp1 as *const __m128i));
                    *xh.add(1) =
                        _mm256_cvtepi8_epi16(_mm_loadu_si128(xp1.add(16) as *const __m128i));
                    let v0 = *xm0_p.add(g) as i64;
                    let v1 = *xm1_p.add(g) as i64;
                    *xm_v_ptr.add(g) = _mm256_set_epi64x(v1, v0, v1, v0);
                }

                let y0 = py.add(m * n);
                let y1 = py.add((m + 1) * n);
                let mut row = 0usize;
                while row + 2 <= n {
                    let w0p = pw.add(row * k);
                    let w1p = pw.add((row + 1) * k);
                    let wqm0_p = pqm.add(row * ng);
                    let wqm1_p = pqm.add((row + 1) * ng);
                    let b0 = if pb.is_null() {
                        0i64
                    } else {
                        *pb.add(row) as i64
                    };
                    let b1 = if pb.is_null() {
                        0i64
                    } else {
                        *pb.add(row + 1) as i64
                    };
                    let mut acc = _mm256_set_epi64x(b1, b1, b0, b0);

                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let w0_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(w0p.add(gb) as *const __m128i));
                        let w0_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            w0p.add(gb + 16) as *const __m128i
                        ));
                        let w1_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(w1p.add(gb) as *const __m128i));
                        let w1_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            w1p.add(gb + 16) as *const __m128i
                        ));
                        let xl = (*x_lo_ptr.add(g)).as_ptr();
                        let xh = (*x_hi_ptr.add(g)).as_ptr();
                        let xl0 = *xl;
                        let xh0 = *xh;
                        let xl1 = *xl.add(1);
                        let xh1 = *xh.add(1);

                        let d00 = _mm256_add_epi32(
                            _mm256_madd_epi16(w0_lo, xl0),
                            _mm256_madd_epi16(w0_hi, xh0),
                        );
                        let d10 = _mm256_add_epi32(
                            _mm256_madd_epi16(w0_lo, xl1),
                            _mm256_madd_epi16(w0_hi, xh1),
                        );
                        let d01 = _mm256_add_epi32(
                            _mm256_madd_epi16(w1_lo, xl0),
                            _mm256_madd_epi16(w1_hi, xh0),
                        );
                        let d11 = _mm256_add_epi32(
                            _mm256_madd_epi16(w1_lo, xl1),
                            _mm256_madd_epi16(w1_hi, xh1),
                        );
                        let dots = hsum4_256_epi32_xmm(d00, d10, d01, d11);
                        let qm0 = *wqm0_p.add(g);
                        let qm1 = *wqm1_p.add(g);
                        acc = mul_acc4_diff_qm_avx2(
                            acc,
                            dots,
                            *xm_v_ptr.add(g),
                            [qm0, qm0, qm1, qm1],
                        );
                    }

                    let mut out = [0i64; 4];
                    _mm256_storeu_si256(out.as_mut_ptr() as *mut __m256i, acc);
                    *y0.add(row) = sat_i32(out[0]);
                    *y1.add(row) = sat_i32(out[1]);
                    *y0.add(row + 1) = sat_i32(out[2]);
                    *y1.add(row + 1) = sat_i32(out[3]);
                    row += 2;
                }
                while row < n {
                    let b0 = if pb.is_null() {
                        0i64
                    } else {
                        *pb.add(row) as i64
                    };
                    let wr = &w_q[row * k..(row + 1) * k];
                    let wqm = &w_qms[row * ng..(row + 1) * ng];
                    let xm0 = &x_max_abs[m * ng..(m + 1) * ng];
                    let xm1 = &x_max_abs[(m + 1) * ng..(m + 2) * ng];
                    let s0 = dot_i8_g32_scaled_avx2(wr, wqm, &q_x[m * k..(m + 1) * k], xm0);
                    let s1 = dot_i8_g32_scaled_avx2(wr, wqm, &q_x[(m + 1) * k..(m + 2) * k], xm1);
                    *y0.add(row) = sat_i32(s0.saturating_add(b0));
                    *y1.add(row) = sat_i32(s1.saturating_add(b0));
                    row += 1;
                }
                m += 2;
            }

            // ------------------------------------------------------------
            // M = 1（1×4 增量打字热路径，向量化 _mm256_srlv_epi64）
            // ------------------------------------------------------------
            if m < bsz {
                let mut x_lo = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let mut x_hi = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let mut xm_v = MaybeUninit::<[__m256i; MAX_PRE_NG]>::uninit();
                let x_lo_ptr = x_lo.as_mut_ptr() as *mut __m256i;
                let x_hi_ptr = x_hi.as_mut_ptr() as *mut __m256i;
                let xm_v_ptr = xm_v.as_mut_ptr() as *mut __m256i;
                let xm0_p = pxm.add(m * ng);

                for g in 0..ng {
                    let gb = g * GROUP_SIZE;
                    let xp0 = px.add(m * k + gb);
                    *x_lo_ptr.add(g) = _mm256_cvtepi8_epi16(_mm_loadu_si128(xp0 as *const __m128i));
                    *x_hi_ptr.add(g) =
                        _mm256_cvtepi8_epi16(_mm_loadu_si128(xp0.add(16) as *const __m128i));
                    *xm_v_ptr.add(g) = _mm256_set1_epi64x(*xm0_p.add(g) as i64);
                }

                let y0 = py.add(m * n);
                let mut row = 0usize;
                while row + 4 <= n {
                    let w0p = pw.add(row * k);
                    let w1p = pw.add((row + 1) * k);
                    let w2p = pw.add((row + 2) * k);
                    let w3p = pw.add((row + 3) * k);
                    let wqm0_p = pqm.add(row * ng);
                    let wqm1_p = pqm.add((row + 1) * ng);
                    let wqm2_p = pqm.add((row + 2) * ng);
                    let wqm3_p = pqm.add((row + 3) * ng);
                    let mut acc = if pb.is_null() {
                        _mm256_setzero_si256()
                    } else {
                        _mm256_set_epi64x(
                            *pb.add(row + 3) as i64,
                            *pb.add(row + 2) as i64,
                            *pb.add(row + 1) as i64,
                            *pb.add(row) as i64,
                        )
                    };

                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let vx_lo = *x_lo_ptr.add(g);
                        let vx_hi = *x_hi_ptr.add(g);

                        let d0 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(
                                    _mm_loadu_si128(w0p.add(gb) as *const __m128i),
                                ),
                                vx_lo,
                            ),
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    w0p.add(gb + 16) as *const __m128i
                                )),
                                vx_hi,
                            ),
                        );
                        let d1 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(
                                    _mm_loadu_si128(w1p.add(gb) as *const __m128i),
                                ),
                                vx_lo,
                            ),
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    w1p.add(gb + 16) as *const __m128i
                                )),
                                vx_hi,
                            ),
                        );
                        let d2 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(
                                    _mm_loadu_si128(w2p.add(gb) as *const __m128i),
                                ),
                                vx_lo,
                            ),
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    w2p.add(gb + 16) as *const __m128i
                                )),
                                vx_hi,
                            ),
                        );
                        let d3 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(
                                    _mm_loadu_si128(w3p.add(gb) as *const __m128i),
                                ),
                                vx_lo,
                            ),
                            _mm256_madd_epi16(
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    w3p.add(gb + 16) as *const __m128i
                                )),
                                vx_hi,
                            ),
                        );

                        let dots = hsum4_256_epi32_xmm(d0, d1, d2, d3);
                        acc = mul_acc4_diff_qm_avx2(
                            acc,
                            dots,
                            *xm_v_ptr.add(g),
                            [
                                *wqm0_p.add(g),
                                *wqm1_p.add(g),
                                *wqm2_p.add(g),
                                *wqm3_p.add(g),
                            ],
                        );
                    }

                    let mut out = [0i64; 4];
                    _mm256_storeu_si256(out.as_mut_ptr() as *mut __m256i, acc);
                    *y0.add(row) = sat_i32(out[0]);
                    *y0.add(row + 1) = sat_i32(out[1]);
                    *y0.add(row + 2) = sat_i32(out[2]);
                    *y0.add(row + 3) = sat_i32(out[3]);
                    row += 4;
                }
                while row < n {
                    let b0 = if pb.is_null() {
                        0i64
                    } else {
                        *pb.add(row) as i64
                    };
                    let wr = &w_q[row * k..(row + 1) * k];
                    let wqm = &w_qms[row * ng..(row + 1) * ng];
                    let xm0 = &x_max_abs[m * ng..(m + 1) * ng];
                    let s0 = dot_i8_g32_scaled_avx2(wr, wqm, &q_x[m * k..(m + 1) * k], xm0);
                    *y0.add(row) = sat_i32(s0.saturating_add(b0));
                    row += 1;
                }
            }
            return;
        }

        // 通用大 K（ng > 32）回退路径：直接调用 dot_i8_g32_scaled_avx2
        for row in 0..n {
            let b0 = if pb.is_null() {
                0i64
            } else {
                *pb.add(row) as i64
            };
            let wr = &w_q[row * k..(row + 1) * k];
            let wqm = &w_qms[row * ng..(row + 1) * ng];
            for m in 0..bsz {
                let s0 = dot_i8_g32_scaled_avx2(
                    wr,
                    wqm,
                    &q_x[m * k..(m + 1) * k],
                    &x_max_abs[m * ng..(m + 1) * ng],
                );
                *py.add(m * n + row) = sat_i32(s0.saturating_add(b0));
            }
        }
    }
}

/// `aarch64` NEON 纯整数 W8A8 分块微核（`vmull_s8` + `vpadalq_s16` + `vaddvq_s32`）。
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
#[allow(clippy::too_many_arguments)]
unsafe fn linear_w8a8_g32_batch_neon(
    w_q: &[i8],
    w_qms: &[QuantizedMultiplier],
    n: usize,
    k: usize,
    bias_q16: Option<&[i32]>,
    q_x: &[i8],
    x_max_abs: &[u32],
    y_q16: &mut [i32],
    bsz: usize,
) {
    use core::arch::aarch64::*;

    let ng = k / GROUP_SIZE;
    let pw = w_q.as_ptr();
    let px = q_x.as_ptr();

    // SAFETY: 所有指针偏移均在断言校验后的切片范围内。
    unsafe {
        let mut m = 0usize;
        while m + 4 <= bsz {
            let x0 = px.add(m * k);
            let x1 = px.add((m + 1) * k);
            let x2 = px.add((m + 2) * k);
            let x3 = px.add((m + 3) * k);
            let xm0 = &x_max_abs[m * ng..(m + 1) * ng];
            let xm1 = &x_max_abs[(m + 1) * ng..(m + 2) * ng];
            let xm2 = &x_max_abs[(m + 2) * ng..(m + 3) * ng];
            let xm3 = &x_max_abs[(m + 3) * ng..(m + 4) * ng];

            for row in 0..n {
                let wp = pw.add(row * k);
                let wqm = &w_qms[row * ng..(row + 1) * ng];
                let b_val = bias_q16.map_or(0i64, |b| b[row] as i64);
                let mut a0 = b_val;
                let mut a1 = b_val;
                let mut a2 = b_val;
                let mut a3 = b_val;

                for g in 0..ng {
                    let gb = g * GROUP_SIZE;
                    let w0 = vld1q_s8(wp.add(gb));
                    let w1 = vld1q_s8(wp.add(gb + 16));
                    let w0_lo = vget_low_s8(w0);
                    let w0_hi = vget_high_s8(w0);
                    let w1_lo = vget_low_s8(w1);
                    let w1_hi = vget_high_s8(w1);

                    let qm = wqm[g];
                    let x_ptrs = [x0, x1, x2, x3];
                    let x_ms = [xm0[g], xm1[g], xm2[g], xm3[g]];
                    let mut accs = [&mut a0, &mut a1, &mut a2, &mut a3];
                    for ((acc_ref, &x_ptr), &xm_val) in
                        accs.iter_mut().zip(x_ptrs.iter()).zip(x_ms.iter())
                    {
                        let vx0 = vld1q_s8(x_ptr.add(gb));
                        let vx1 = vld1q_s8(x_ptr.add(gb + 16));
                        let mut vsum = vpaddlq_s16(vmull_s8(w0_lo, vget_low_s8(vx0)));
                        vsum = vpadalq_s16(vsum, vmull_s8(w0_hi, vget_high_s8(vx0)));
                        vsum = vpadalq_s16(vsum, vmull_s8(w1_lo, vget_low_s8(vx1)));
                        vsum = vpadalq_s16(vsum, vmull_s8(w1_hi, vget_high_s8(vx1)));
                        let dot_g = vaddvq_s32(vsum);
                        **acc_ref = acc_ref.saturating_add(apply_multiplier_i64(
                            (dot_g as i64) * (xm_val as i64),
                            qm,
                        ));
                    }
                }
                y_q16[m * n + row] = sat_i32(a0);
                y_q16[(m + 1) * n + row] = sat_i32(a1);
                y_q16[(m + 2) * n + row] = sat_i32(a2);
                y_q16[(m + 3) * n + row] = sat_i32(a3);
            }
            m += 4;
        }

        while m < bsz {
            let xr = &q_x[m * k..(m + 1) * k];
            let xm = &x_max_abs[m * ng..(m + 1) * ng];
            for row in 0..n {
                let b0 = bias_q16.map_or(0, |b| b[row]);
                let wr = &w_q[row * k..(row + 1) * k];
                let wqm = &w_qms[row * ng..(row + 1) * ng];
                let s0 = dot_i8_g32_scaled_neon(wr, wqm, xr, xm);
                y_q16[m * n + row] = sat_i32(s0.saturating_add(b0 as i64));
            }
            m += 1;
        }
    }
}
