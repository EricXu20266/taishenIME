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

/// 纯 `#![no_std]` 的 x86_64 AVX2 探测（检查 OSXSAVE、XCR0[2:1] 操作系统 YMM 支持以及 leaf 7 AVX2 位）。
#[cfg(target_arch = "x86_64")]
fn x86_cpuid_has_avx2() -> bool {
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

/// 4 个 `__m256i`（各含 8 个 `i32`）一次性水平求和返回 `[i32; 4]`（零浮点、非饱和）。
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn hsum4_256_epi32(
    v0: core::arch::x86_64::__m256i,
    v1: core::arch::x86_64::__m256i,
    v2: core::arch::x86_64::__m256i,
    v3: core::arch::x86_64::__m256i,
) -> [i32; 4] {
    use core::arch::x86_64::*;
    let h01 = _mm256_hadd_epi32(v0, v1);
    let h23 = _mm256_hadd_epi32(v2, v3);
    let h0123 = _mm256_hadd_epi32(h01, h23);
    let lo = _mm256_castsi256_si128(h0123);
    let hi = _mm256_extracti128_si256::<1>(h0123);
    let sum = _mm_add_epi32(lo, hi);
    let mut out = [0i32; 4];
    // SAFETY: out 为 16 字节栈数组，非对齐写入合法。
    unsafe {
        _mm_storeu_si128(out.as_mut_ptr() as *mut __m128i, sum);
    }
    out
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
    let mut acc0 = vdupq_n_s32(0);
    let mut acc1 = vdupq_n_s32(0);

    // SAFETY: 循环条件保证 32B / 16B / 8B 读取均在切片边界内。
    unsafe {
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
    debug_assert_eq!(k % GROUP_SIZE, 0);
    let ng = k / GROUP_SIZE;
    debug_assert_eq!(w_q.len(), n * k);
    debug_assert_eq!(w_qms.len(), n * ng);
    debug_assert_eq!(q_x.len(), bsz * k);
    debug_assert_eq!(x_max_abs.len(), bsz * ng);
    debug_assert_eq!(y_q16.len(), bsz * n);
    if let Some(b) = bias_q16 {
        debug_assert_eq!(b.len(), n);
    }
    if bsz == 0 || n == 0 {
        return;
    }

    #[cfg(target_arch = "x86_64")]
    if kernel == SimdKernel::Avx2 && SimdKernel::is_avx2_available() {
        // SAFETY: 已确认 CPU 支持 AVX2。
        unsafe {
            linear_w8a8_g32_batch_avx2(w_q, w_qms, n, k, bias_q16, q_x, x_max_abs, y_q16, bsz);
        }
        return;
    }

    #[cfg(target_arch = "aarch64")]
    if kernel == SimdKernel::Neon && SimdKernel::is_neon_available() {
        // SAFETY: AArch64 NEON 必选。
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

/// `x86_64` AVX2 高性能纯整数 W8A8 分块微核（`M` 按 4/2/1 切批，每次权重加载复用于多条激活，
/// 并用 `hsum4_256_epi32` 并行归约 4 路组内点积，保证与标量逐位相等）。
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

    let ng = k / GROUP_SIZE;
    let pw = w_q.as_ptr();
    let px = q_x.as_ptr();
    const N_BLK: usize = 128;

    // SAFETY: 所有指针偏移均由 (row < n, m < bsz, g < ng) 与长度断言严格界定。
    unsafe {
        let mut row0 = 0usize;
        while row0 < n {
            let row_end = (row0 + N_BLK).min(n);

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

                for row in row0..row_end {
                    let wp = pw.add(row * k);
                    let wqm = &w_qms[row * ng..(row + 1) * ng];
                    let b_val = bias_q16.map_or(0i64, |b| b[row] as i64);
                    let mut a0 = b_val;
                    let mut a1 = b_val;
                    let mut a2 = b_val;
                    let mut a3 = b_val;

                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let w_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(wp.add(gb) as *const __m128i));
                        let w_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            wp.add(gb + 16) as *const __m128i
                        ));

                        let d0 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                w_lo,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(x0.add(gb) as *const __m128i)),
                            ),
                            _mm256_madd_epi16(
                                w_hi,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    x0.add(gb + 16) as *const __m128i
                                )),
                            ),
                        );
                        let d1 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                w_lo,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(x1.add(gb) as *const __m128i)),
                            ),
                            _mm256_madd_epi16(
                                w_hi,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    x1.add(gb + 16) as *const __m128i
                                )),
                            ),
                        );
                        let d2 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                w_lo,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(x2.add(gb) as *const __m128i)),
                            ),
                            _mm256_madd_epi16(
                                w_hi,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    x2.add(gb + 16) as *const __m128i
                                )),
                            ),
                        );
                        let d3 = _mm256_add_epi32(
                            _mm256_madd_epi16(
                                w_lo,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(x3.add(gb) as *const __m128i)),
                            ),
                            _mm256_madd_epi16(
                                w_hi,
                                _mm256_cvtepi8_epi16(_mm_loadu_si128(
                                    x3.add(gb + 16) as *const __m128i
                                )),
                            ),
                        );

                        let dots = hsum4_256_epi32(d0, d1, d2, d3);
                        let qm = wqm[g];
                        a0 = a0.saturating_add(apply_multiplier_i64(
                            (dots[0] as i64) * (xm0[g] as i64),
                            qm,
                        ));
                        a1 = a1.saturating_add(apply_multiplier_i64(
                            (dots[1] as i64) * (xm1[g] as i64),
                            qm,
                        ));
                        a2 = a2.saturating_add(apply_multiplier_i64(
                            (dots[2] as i64) * (xm2[g] as i64),
                            qm,
                        ));
                        a3 = a3.saturating_add(apply_multiplier_i64(
                            (dots[3] as i64) * (xm3[g] as i64),
                            qm,
                        ));
                    }

                    y_q16[m * n + row] = sat_i32(a0);
                    y_q16[(m + 1) * n + row] = sat_i32(a1);
                    y_q16[(m + 2) * n + row] = sat_i32(a2);
                    y_q16[(m + 3) * n + row] = sat_i32(a3);
                }
                m += 4;
            }

            if m + 2 <= bsz {
                let x0 = px.add(m * k);
                let x1 = px.add((m + 1) * k);
                let xm0 = &x_max_abs[m * ng..(m + 1) * ng];
                let xm1 = &x_max_abs[(m + 1) * ng..(m + 2) * ng];

                let mut row = row0;
                while row + 2 <= row_end {
                    let w0p = pw.add(row * k);
                    let w1p = pw.add((row + 1) * k);
                    let wqm0 = &w_qms[row * ng..(row + 1) * ng];
                    let wqm1 = &w_qms[(row + 1) * ng..(row + 2) * ng];
                    let b0 = bias_q16.map_or(0i64, |b| b[row] as i64);
                    let b1 = bias_q16.map_or(0i64, |b| b[row + 1] as i64);
                    let mut a00 = b0;
                    let mut a10 = b0;
                    let mut a01 = b1;
                    let mut a11 = b1;

                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let vx0_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(x0.add(gb) as *const __m128i));
                        let vx0_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            x0.add(gb + 16) as *const __m128i
                        ));
                        let vx1_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(x1.add(gb) as *const __m128i));
                        let vx1_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            x1.add(gb + 16) as *const __m128i
                        ));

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

                        let d00 = _mm256_add_epi32(
                            _mm256_madd_epi16(w0_lo, vx0_lo),
                            _mm256_madd_epi16(w0_hi, vx0_hi),
                        );
                        let d10 = _mm256_add_epi32(
                            _mm256_madd_epi16(w0_lo, vx1_lo),
                            _mm256_madd_epi16(w0_hi, vx1_hi),
                        );
                        let d01 = _mm256_add_epi32(
                            _mm256_madd_epi16(w1_lo, vx0_lo),
                            _mm256_madd_epi16(w1_hi, vx0_hi),
                        );
                        let d11 = _mm256_add_epi32(
                            _mm256_madd_epi16(w1_lo, vx1_lo),
                            _mm256_madd_epi16(w1_hi, vx1_hi),
                        );

                        let dots = hsum4_256_epi32(d00, d10, d01, d11);
                        let qm0 = wqm0[g];
                        let qm1 = wqm1[g];
                        a00 = a00.saturating_add(apply_multiplier_i64(
                            (dots[0] as i64) * (xm0[g] as i64),
                            qm0,
                        ));
                        a10 = a10.saturating_add(apply_multiplier_i64(
                            (dots[1] as i64) * (xm1[g] as i64),
                            qm0,
                        ));
                        a01 = a01.saturating_add(apply_multiplier_i64(
                            (dots[2] as i64) * (xm0[g] as i64),
                            qm1,
                        ));
                        a11 = a11.saturating_add(apply_multiplier_i64(
                            (dots[3] as i64) * (xm1[g] as i64),
                            qm1,
                        ));
                    }

                    y_q16[m * n + row] = sat_i32(a00);
                    y_q16[(m + 1) * n + row] = sat_i32(a10);
                    y_q16[m * n + row + 1] = sat_i32(a01);
                    y_q16[(m + 1) * n + row + 1] = sat_i32(a11);
                    row += 2;
                }
                while row < row_end {
                    let b0 = bias_q16.map_or(0, |b| b[row]);
                    let wr = &w_q[row * k..(row + 1) * k];
                    let wqm = &w_qms[row * ng..(row + 1) * ng];
                    let s0 = dot_i8_g32_scaled_avx2(wr, wqm, &q_x[m * k..(m + 1) * k], xm0);
                    let s1 = dot_i8_g32_scaled_avx2(wr, wqm, &q_x[(m + 1) * k..(m + 2) * k], xm1);
                    y_q16[m * n + row] = sat_i32(s0.saturating_add(b0 as i64));
                    y_q16[(m + 1) * n + row] = sat_i32(s1.saturating_add(b0 as i64));
                    row += 1;
                }
                m += 2;
            }

            if m < bsz {
                let x0 = px.add(m * k);
                let xm0 = &x_max_abs[m * ng..(m + 1) * ng];
                let mut row = row0;
                while row + 4 <= row_end {
                    let w0p = pw.add(row * k);
                    let w1p = pw.add((row + 1) * k);
                    let w2p = pw.add((row + 2) * k);
                    let w3p = pw.add((row + 3) * k);
                    let wqm0 = &w_qms[row * ng..(row + 1) * ng];
                    let wqm1 = &w_qms[(row + 1) * ng..(row + 2) * ng];
                    let wqm2 = &w_qms[(row + 2) * ng..(row + 3) * ng];
                    let wqm3 = &w_qms[(row + 3) * ng..(row + 4) * ng];
                    let mut a0 = bias_q16.map_or(0i64, |b| b[row] as i64);
                    let mut a1 = bias_q16.map_or(0i64, |b| b[row + 1] as i64);
                    let mut a2 = bias_q16.map_or(0i64, |b| b[row + 2] as i64);
                    let mut a3 = bias_q16.map_or(0i64, |b| b[row + 3] as i64);

                    for g in 0..ng {
                        let gb = g * GROUP_SIZE;
                        let vx_lo =
                            _mm256_cvtepi8_epi16(_mm_loadu_si128(x0.add(gb) as *const __m128i));
                        let vx_hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(
                            x0.add(gb + 16) as *const __m128i
                        ));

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

                        let dots = hsum4_256_epi32(d0, d1, d2, d3);
                        let xmg = xm0[g] as i64;
                        a0 = a0
                            .saturating_add(apply_multiplier_i64((dots[0] as i64) * xmg, wqm0[g]));
                        a1 = a1
                            .saturating_add(apply_multiplier_i64((dots[1] as i64) * xmg, wqm1[g]));
                        a2 = a2
                            .saturating_add(apply_multiplier_i64((dots[2] as i64) * xmg, wqm2[g]));
                        a3 = a3
                            .saturating_add(apply_multiplier_i64((dots[3] as i64) * xmg, wqm3[g]));
                    }

                    y_q16[m * n + row] = sat_i32(a0);
                    y_q16[m * n + row + 1] = sat_i32(a1);
                    y_q16[m * n + row + 2] = sat_i32(a2);
                    y_q16[m * n + row + 3] = sat_i32(a3);
                    row += 4;
                }
                while row < row_end {
                    let b0 = bias_q16.map_or(0, |b| b[row]);
                    let wr = &w_q[row * k..(row + 1) * k];
                    let wqm = &w_qms[row * ng..(row + 1) * ng];
                    let s0 = dot_i8_g32_scaled_avx2(wr, wqm, &q_x[m * k..(m + 1) * k], xm0);
                    y_q16[m * n + row] = sat_i32(s0.saturating_add(b0 as i64));
                    row += 1;
                }
            }

            row0 = row_end;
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
                    let accs = [&mut a0, &mut a1, &mut a2, &mut a3];
                    for idx in 0..4 {
                        let vx0 = vld1q_s8(x_ptrs[idx].add(gb));
                        let vx1 = vld1q_s8(x_ptrs[idx].add(gb + 16));
                        let mut vsum = vpaddlq_s16(vmull_s8(w0_lo, vget_low_s8(vx0)));
                        vsum = vpadalq_s16(vsum, vmull_s8(w0_hi, vget_high_s8(vx0)));
                        vsum = vpadalq_s16(vsum, vmull_s8(w1_lo, vget_low_s8(vx1)));
                        vsum = vpadalq_s16(vsum, vmull_s8(w1_hi, vget_high_s8(vx1)));
                        let dot_g = vaddvq_s32(vsum);
                        *accs[idx] = accs[idx].saturating_add(apply_multiplier_i64(
                            (dot_g as i64) * (x_ms[idx] as i64),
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
