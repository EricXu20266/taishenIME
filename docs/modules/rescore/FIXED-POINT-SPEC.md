# `rescore` 全链路零浮点定点推理规格书（Spec v1）

> **依据**：`docs/ARCHITECTURE-OMNIPLATFORM.md` v1.4.1（A1、§3.7、§6.3 N5）、`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md`（S1-2）
> **规范版本**：`FIXED_POINT_SPEC_VERSION = 1`（定义于 `crates/rescore/src/fixed.rs`）
> **实现落点**：`crates/rescore`（`#![no_std]` + `alloc`，仅依赖 `protocol`）、`engine/src/neural_lm.rs`（默认路径）、`tools/lm_train/sim_fixed_point.py`（Python 离线参考真源）
> **目标**：为全平台神经 LM 重排提供严格零浮点、无平台差异、跨 `x86_64 AVX2` / `aarch64 NEON` / `Scalar`（含 `i686`）逐位一致的定点推理契约。未来任何 kernel 优化或算子调整，均以本文档与黄金向量作为唯一一致性裁决依据。

---

## 一、架构约束与零浮点边界（A1 / N5）

1. **运行时零浮点铁律**：
   - `crates/rescore` 在非测试构建中启用 `#![cfg_attr(not(test), deny(clippy::float_arithmetic))]`；
   - 推理热路径仅使用 `i8` / `i16` / `i32` / `i64` / `u32` / `u64` / `u128` 整数运算，禁止任何 x87 / SSE / AVX / FMA / F16C / AArch64 FP 算术、比较与类型转换指令，禁止链接任何 `libm` 浮点超越函数（`expf` / `logf` / `sqrtf` / `erff` / `tanhf` 等）；
   - 由 `tools/check_rescore_no_float.py` 在 CI 中对 `x86_64`、`i686`、`aarch64` 的 release 汇编（`cargo rustc --release -p rescore -- --emit=asm`）与 `.rlib` 符号表执行自动化零浮点门禁。
2. **加载期零浮点位解码**：
   - 磁盘容器 `TSNL0001` 中以 IEEE-754 `f32`/`f16` 字节存储的 scale、偏置、LayerNorm 权重、`pos_emb` 与 `ln_eps`，在加载期均通过纯整数位操作（`quantize_multiplier_div127_from_bits`、`f32_bits_to_q16`、`f16_bits_to_q16`、`f32_bits_to_q32_u32`）一次性解码为整数定点表；
   - 唯一接受 `f32` 参数的便捷包装 `quantize_multiplier(f32_scale: f32)` 仅调用 `f32::to_bits()` 后转发至位解码，不产生任何浮点运算指令。
3. **跨架构逐位一致（N5）**：
   - 给定同一份 `TSNL0001` 模型权重、`input_ids` 与 `offset`，`SimdKernel::Scalar`、`SimdKernel::Avx2`、`SimdKernel::Neon` 产出的每一层 `Q16.16` 激活张量、每步 `log_Z` / `target_logit` / `step_logprob` 与最终整句 `protocol::LogProb` 必须**逐位相等（0 ULP / 0 bit diff）**；
   - 禁用一切非结合浮点累加、禁用 `_mm256_maddubs_epi16`（u8×i8 偏置法）、禁用饱和点积指令（`_mm256_adds_*` / `vqaddq_*`）。

---

## 二、每层定点格式（Q 格式）、取值范围与溢出证明

### 2.1 全网张量与中间量 Q 格式总表

| 层 / 张量 | 载体类型 | 定点格式 | 表示范围与步长 | 生产模型实测范围 / 上界 | 溢出余量 / 安全性 |
|---|---|---|---|---|---|
| 2D 权重 `q_w`（含 `emb.weight`） | `i8` | 对称量化 `[-127, 127]`，组 `G=32` | 每 32 维配 1 个 `QuantizedMultiplier(s_w/127)` | `[-127, +127]`（`-128` 保留兼容） | 永不溢出 |
| `pos_emb` / `ln*_w` / `ln*_b` / `*.bias` / `out_bias` | `i32` | `Q16.16`（`raw / 2^16`） | `[-32768.0, +32767.99998]`，步长 `1.526e-5` | `|val| < 16.0` | `> 2000×` |
| `ln_eps` | `u32` | `Q0.32`（`raw / 2^32`） | `[0, 1 - 2^-32]` | 默认 `1e-5 → 42_950` | 无符号定宽 |
| 全网激活流（`x` / `norm` / `qkv` / `attn_out` / `proj_out` / `mlp_mid` / `mlp_out` / `h_norm` / `logits` / `log_z`） | `i32` | `Q16.16` | `[-32768.0, +32767.99998]` | 20 条黄金句实测 `[-101.04, +134.50]` | **`> 240×` 溢出余量** |
| 动态量化激活 `q_x` | `i8` | 对称量化 `[-127, 127]`，组 `G=32` | `q = sign(x) * min((|x|*127 + m/2)/m, 127)` | `[-127, +127]` | `max_abs = 0` 时全 0 |
| 动态激活组幅值 `x_max_abs` | `u32` | `Q16.16` 非负幅值 | `[0, 2^31]`（`i32::unsigned_abs`） | 实测 `≤ 8.85e6`（`~135.0`） | 永不溢出 `u32` |
| 向量点积 `dot_i8(a, b)` | `i32` | 精确整数和 | `[-2^31, 2^31 - 1]` | 组 32 维 `|dot_g| ≤ 524_288` | 见 §2.2 溢出证明 |
| 组缩放中间积 `scaled = dot_g * x_max_abs` | `i64` | `Q16.16 × 127` | `|scaled| < 2^51` | `524_288 × 2^31 < 2^51` | `< 2^51 << 2^63` |
| 线性层累加器 `acc` | `i64` | `Q16.16` 宽累加 | `[-2^63, 2^63 - 1]` | `ng ≤ 32` 时 `< 2^56` | 末步 `sat_i32` |
| `LayerNorm` 方差和 `var_sum` | `u128` | `Q32.32` 平方和 | `[0, 2^128 - 1]` | `d × (2^32)^2 = d × 2^64` | `d ≤ 2^63` 零溢出 |
| `LayerNorm` 标准差 `std_q24` | `u64` / `u128` | `Q24`（`isqrt((var_q32 + eps_q32) << 16)`） | `≥ 1`（零方差钳位为 1） | 实测 `~10^7` | `denom << 16 < 2^81` |
| `LayerNorm` 归一化值 `norm_q24` | `i64` | `Q24`（`round_div(diff << 32, std_q24)`） | 乘 `w_q16` 后右移 24 位回 `Q16.16` | `|norm| < 16.0` | `i64` 零溢出 |
| `Attention` 点积 `Q·K` | `i64` | `Q32.32`（`Q16.16 × Q16.16`） | 乘 `attn_scale_qm(head_dim)` 回 `Q16.16` | `head_dim ≤ 256`、`≤ 2^58` | 饱和 `i64` 零回绕 |
| `Attention` 权重 `w_q30` | `i64` | `Q0.30`（`raw / 2^30`） | `[0, 2^30]`，`sum ≈ 2^30` | `[0, 1_073_741_824]` | 非负有界 |
| `Attention` 加权 V 累加 `acc_q46` | `i64` | `Q16.46`（`Q30 × Q16.16`） | 右移 30 位回 `Q16.16` | `sum(w_q30) ≈ 2^30`，`≤ 2^46 × max|v|` | `max|v| < 2^16` 零溢出 |
| `LogSumExp` 指数和 `sum_exp_q30` | `u64` | `Q30` 累加 | `[2^30, V × 2^30]` | `V = 7396 → ≤ 7.94e12 < 2^43` | `V ≤ 2^34` 零溢出 |
| 最终输出 `protocol::LogProb` | `i32` | `Q22.10`（`1/1024 nat`） | `[-2_097_152, +2_097_151.999] nat` | `round_shift_right_i64(sum_q16, 6)` | 饱和 `sat_i32` |

### 2.2 关键溢出证明

#### 证明 1：`INT8 × INT8 → i32` 向量点积全程不饱和无溢出
- 对任意长度 `len` 的 `a, b: &[i8]`：单项 `a[i], b[i] ∈ [-128, 127]`，故 `a[i] * b[i] ∈ [-16_256, +16_384]`，`|a[i] * b[i]| ≤ 16_384 = 2^14`。
- 当 `len ≤ MAX_SAFE_DOT_LEN = floor(i32::MAX / 16_384) = 131_071`（`2^17 - 1`）时：
  $$|\sum_{i=0}^{\text{len}-1} a_i b_i| \le 16384 \times 131071 = 2147467264 < 2^{31} - 1 = 2147483647$$
  即使全 `-128` 输入亦永不溢出 `i32`。三套 kernel 均在入口执行 `debug_assert!((len as u64) * 128 * 128 <= i32::MAX as u64)`。
- **AVX2 中间位宽**：`_mm256_cvtepi8_epi16` 将 16 个 `i8` 符号扩展为 `i16`；`_mm256_madd_epi16` 对每对 `i16` 先做 `i32` 乘法再两两相加写入 `i32`，单对最大值为 `(-128)*(-128) + (-128)*(-128) = +32_768`，直接落入 `i32`，无任何 `i16` 溢出。
- **NEON 中间位宽**：`vmull_s8` 执行 `i8 × i8 → i16`，单项最大 `+16_384 ≤ i16::MAX (32_767)` 无溢出；`vpaddlq_s16` / `vpadalq_s16` 先将成对 `i16` 宽化至 `i32` 相加再累加到 `int32x4_t`，全程非饱和无溢出。
- 因为无溢出 `i32` 加法严格满足交换律与结合律，**Scalar / AVX2 / NEON 的 `dot_i8` 对一切 `len ≤ 131_071` 的输入逐位一致**。

#### 证明 2：组 32 维重定量 96 位快路径与 `u128` 精确实现严格逐位等价
- 对单组 32 维：`mag = |dot_g| * x_max_abs[g]`，其中 `|dot_g| ≤ 524_288 = 2^19`、`x_max_abs[g] ≤ 2^31`，因此 `mag ≤ 2^50 < 2^52`。
- 令 `prod = mag * qm.mult`（`qm.mult ∈ [1, 2^31 - 1]`），则 `prod < 2^83`，总右移量 `rshift = 31 - qm.shift`。
- 当 `qm.shift ∈ [-32, -2]`（即 `rshift ∈ [33, 63]`，实测生产模型 108,320 / 108,320 组全落在 `[-17, -11]`）时，令 `rs2 = rshift - 32 = -1 - qm.shift ∈ [1, 31]`，把 `prod` 写为 `prod = q32 * 2^32 + rem32`（`0 ≤ rem32 < 2^32`）：
  $$\left\lfloor \frac{\text{prod} + 2^{\text{rshift}-1}}{2^{\text{rshift}}} \right\rfloor = \left\lfloor \frac{(q_{32} + 2^{\text{rs}_2 - 1}) \cdot 2^{32} + \text{rem}_{32}}{2^{\text{rs}_2} \cdot 2^{32}} \right\rfloor = \left\lfloor \frac{q_{32} + 2^{\text{rs}_2 - 1}}{2^{\text{rs}_2}} \right\rfloor$$
  因为 `0 ≤ rem32 < 2^32` 绝不会向 `2^32` 位产生进位，上式在整数域**严格恒等（0 位误差）**！
- 在 AVX2 4×64 位向量实现（`mul_acc4_same_qm_avx2` / `mul_acc8_same_qm_avx2` / `mul_acc4_diff_qm_avx2`）中：
  - `p_lo = (mag & 0xFFFF_FFFF) * mult < 2^63`（无符号 64 位无溢出）；
  - `p_hi = (mag >> 32) * mult < 2^50`；
  - `q32 = p_hi + (p_lo >> 32) < 2^51`；
  - `res = (q32 + 2^(rs2 - 1)) >> rs2 < 2^50`；
  - 当 `ng ≤ 32` 时，总累加绝对值 `< 32 × 2^50 + 2^31 < 2^56 << i64::MAX (2^63 - 1)`，故 `_mm256_add_epi64` 永不溢出，与标量 `saturating_add(apply_multiplier_i64(...))` **逐位相等**。
- 当 `qm.mult <= 0` 或 `qm.shift ∉ [-32, -2]` 时，AVX2 跳转至独立冷函数 `mul_acc4_*_cold`，逐路调用 `apply_multiplier_i64` 的完整 `u128` 路径，保证全值域 100% 逐位一致。

---

## 三、`QuantizedMultiplier` 编码算法与边界

### 3.1 结构定义（gemmlowp / TFLite 范式）

```rust
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuantizedMultiplier {
    pub mult: i32,  // 0 或 [2^30, 2^31 - 1]
    pub shift: i8,  // [-126, 127]
}
```

表达的实数缩放因子为：
$$S = \frac{\text{mult}}{2^{31}} \cdot 2^{\text{shift}}$$
其中非零时 `mult / 2^31 ∈ [0.5, 1.0)`。特殊常量：`ZERO = { mult: 0, shift: 0 }`，`ONE = { mult: 1 << 30, shift: 1 }`。

### 3.2 纯整数编码入口与边界规则

1. **`quantize_multiplier_from_bits(bits: u32)`**（解码正有限 IEEE-754 `f32`）：
   - `sign == 1`、`exp == 255`（`Inf`/`NaN`）、或 `exp == 0 && mant == 0`（`±0`）→ 返回 `QuantizedMultiplier::ZERO`。
   - 常规数（`exp ∈ [1, 254]`）：`mult = ((0x0080_0000 | mant) << 7) as i32`（24 位尾数无损映射至 `[2^30, 2^31 - 1]`），`shift = exp - 126`；若 `shift < -126` 下溢为 `ZERO`，若 `shift > 127` 钳位至 `127`。
   - 次正规数（`exp == 0, mant != 0`）：以 `lz = mant.leading_zeros()` 左移 `lz - 1` 位对齐至 bit 30，`shift = 31 - (lz - 1) - 149`；`< -126` 下溢为 `ZERO`。
2. **`quantize_multiplier_div127_from_bits(bits: u32)`**（加载期预折入 `/ 127.0`）：
   - 先求 `raw = quantize_multiplier_from_bits(bits)`；若 `raw.mult == 0` 返回 `ZERO`。
   - 纯整数计算 `q = ((raw.mult as u64 << 7) + 63) / 127`：
     - 若 `q >= 2^31`：`mult = ((q + 1) >> 1) as i32`, `shift = raw.shift - 6`；
     - 否则：`mult = q as i32`, `shift = raw.shift - 7`。
   - 若 `shift < -126` 返回 `ZERO`。
   - **复用约定**：`emb.weight` 的同一组 `w_qms` 同时服务于输出头投影与 `emb_lookup_add_pos_q16`（查表时乘常数 `127 * 65536` 还原 `s_w * 2^16`），加载期零额外乘子表。
3. **`quantize_ratio_u64_pow2(num: u64, den: u64, exp2: i32)`**（精确 31 位有理数编码）：
   - 用于 `attn_scale_qm(head_dim)`（`1 / (sqrt(head_dim) * 2^16)`）与旧容器兼容量化 `quantize_q16_row_to_w8g32`（`max_abs / (127 * 127 * 2^16)`）。
   - 若 `num == 0 || den == 0` 返回 `ZERO`；通过 128 位移位将 `num / den` 归一化至 `[0.5, 1.0)`，四舍五入取 `q = ((n128 << 31) + (d128 >> 1)) / d128`，处理 `q == 2^31` 进位并钳位 `shift ∈ [-126, 127]`。

### 3.3 `apply_multiplier_i64(x: i64, qm: QuantizedMultiplier) -> i64` 语义

计算 $\text{round\_half\_away}(x \cdot \frac{\text{mult}}{2^{31}} \cdot 2^{\text{shift}})$：
- `x == 0 || qm.mult <= 0` → `0`；
- 令 `neg = x < 0`, `mag = x.unsigned_abs()`, `rshift = 31 - qm.shift as i32`, `prod = (mag as u128) * (qm.mult as u128)`：
  - `rshift > 0`：若 `rshift >= 127` → `res = 0`（下溢归零）；否则 `res = (prod + (1u128 << (rshift - 1))) >> rshift`；
  - `rshift == 0`：`res = prod`；
  - `rshift < 0`：令 `ls = (-rshift) as u32`；若 `ls >= 63 || prod > (i64::MAX as u128 >> ls)` → 饱和至 `i64::MIN`（负）或 `i64::MAX`（非负）；否则 `res = prod << ls`；
- 恢复符号并在 `i64::MIN` / `i64::MAX` 饱和。

---

## 四、非线性算子算法、LUT 规格与精度上界

所有静态 LUT 存放于 `crates/rescore/src/luts.rs`（由 `tools/lm_train/sim_fixed_point.py` 确定性生成，驻留 `.rodata`，总计 **12,304 B ≈ 12.0 KB**，零堆分配）。

### 4.1 算子总览表

| 算子 | 输入 / 输出格式 | LUT 规格与大小 | 插值 / 约简方法 | 理论/实测最大绝对误差 | B-0 单层隔离 Top-1 影响 |
|---|---|---|---|---:|---:|
| `isqrt_u128(n)` | `u128 → u64` | 无 LUT | 精确 bit-by-bit `floor(sqrt(n))` | `0`（精确整数） | — |
| `layernorm_q16` | `Q16.16 → Q16.16` | 无 LUT | `i64` 均值 → `u128` 方差 → `isqrt_u128` 得 `std_q24` → `round_div` | 黄金句 RMSE `2.2e-4` | `0.00pp` |
| `gelu_inplace_q16` (`erf` / `tanh`) | `Q16.16 → Q16.16` | 各 1,025 项 `u32` Q30（各 4,100 B） | 区间 `[0, 8.0]`，步长 `1/128`（`2^9` in Q16.16），线性插值 + 对称 `phi(-x) = 2^30 - phi(x)` | `< 1e-5`（实测 `9.34e-6`） | `0.00pp` |
| `exp_neg_q16_to_q30` | `Q16.16 (≤ 0) → Q30 u32` | 513 项 `u32` Q30 `2^(-f)`（2,052 B） | `-dx / ln(2) = k + f`（`INV_LN2_Q32 = 6_196_328_019`）+ 23 位小数线性插值 + 舍入右移 `k` | `< 3e-7`（实测 `2.27e-7`） | `0.00pp` |
| `softmax_q16_to_q30` | `Q16.16 → Q30 i64` | 复用 `EXP2_NEG_LUT_Q30` | 减 `max_s` → `exp_neg_q16_to_q30` → `round_div(e << 30, sum_e)` | 黄金句 RMSE `1.5e-4` | `0.00pp` |
| `ln_sum_q30_to_q16` & `logsumexp_*` | `Q30 u64 (≥ 2^30) → Q16.16` | 513 项 `u32` Q30 `ln(1+u)`（2,052 B） | `leading_zeros` 分解 `2^e * (1+u)` + `LN2_Q30 = 744_261_118` + 24 位小数线性插值 | `< 1e-5`（实测 `7.91e-6`） | `0.00pp` |

### 4.2 关键算法细节

1. **LayerNorm（`layernorm_q16`）**：
   - `mean = sign(sum) * ((|sum| + d/2) / d)`（`i64`）；
   - `var_q32 = (sum(|x[i] - mean|^2) + d/2) / d`（`u128`）；
   - `std_q24 = max(isqrt_u128((var_q32 + eps_q32) << 16), 1)`；
   - `norm_mag = ((|diff| << 32) + (std_q24 >> 1)) / std_q24`：当 `std_q24 <= u64::MAX` 且 `|diff| < 2^31` 时使用硬件 64 位除法（与 `u128` 除法严格逐位等价），否则回退 `u128`；
   - `y[i] = sat_i32(round_shift_right_i64(norm_q24 * w_q16[i], 24) + b_q16[i])`。
2. **GELU（`gelu_inplace_q16`）**：
   - 依据容器 `flags & 1` 选择 `GELU_PHI_ERF_LUT_Q30`（`flags=0`，生产默认）或 `GELU_PHI_TANH_LUT_Q30`（`flags=1`）；
   - `ax = xv.unsigned_abs()`：若 `ax >= GELU_DOMAIN_MAX_Q16 (524_288 = 8.0)`，则 `phi_pos = 2^30`；否则 `idx = ax >> 9`, `frac = ax & 511`, `phi_pos = y0 + (((y1 - y0) * frac + 256) >> 9)`；
   - `phi = if xv < 0 { 2^30 - phi_pos } else { phi_pos }`；`out = sat_i32(round_shift_right_i64((xv as i64) * phi, 30))`。
3. **指数与分块在线 LogSumExp（`exp_neg_q16_to_q30` / `logsumexp_*`）**：
   - `dx >= 0 → 2^30`；`dx <= EXP_MIN_X_Q16 (-1_310_720 = -20.0) → 0`；`t_q32 = (|dx| * INV_LN2_Q32) >> 16`，`k = t_q32 >> 32`（`k >= 31 → 0`），`idx = frac_q32 >> 23`, `rem = frac_q32 & (2^23 - 1)`，单调递减插值 `y0 - (( (y0 - y1) * rem + 2^22 ) >> 23)` 后舍入右移 `k`。
   - **分块在线归并规范**：词表分块大小固定为 **`LOGZ_TILE_V_BLK = 256`**。对每个 256 词分块先求 `(blk_max, blk_sum)`，再顺序调用 `logsumexp_merge_q16`（以 `exp_neg_q16_to_q30(min_max - max_max)` 缩放较小一方的 `sum_q30`，四舍五入右移 30 位后相加），最后调用 `logsumexp_finalize_q16(max_z, sum_q30) = max_z.saturating_add(ln_sum_q30_to_q16(sum_q30))`。
   - **一致性约束**：`eval_sequence`、冷 Trie、暖 LRU Trie 与截断回退**必须**全部按 `V_BLK = 256` 顺序执行相同归并，确保四条路径逐位一致。

---

## 五、特殊值、舍入与饱和约定

| 场景 | 规范行为 | 对齐依据 |
|---|---|---|
| 所有定点右移与除法舍入 | **对称 half-away-from-zero**：`sign(x) * ((|x| + half) >> shift)` / `sign(x) * ((|x| + den/2) / den)` | 与 `sim_fixed_point.py` 逐位一致 |
| 加载期 `f32_bits_to_q16` / `f16_bits_to_q16` 遇到 `NaN` 或 `-Inf` | 映射为 `i32::MIN` | 对齐 `RankKey::score_to_log_prob` 全序约定 |
| 加载期遇到 `+Inf` | 映射为 `i32::MAX` | 全序饱和上界 |
| 加载期非正或非有限权重 scale（`≤ 0`、`NaN`、`Inf`） | 映射为 `QuantizedMultiplier::ZERO` | 零输出，无 UB |
| 极小移位下溢（`rshift >= 127` 或 `shift < -126` 或 `dx <= -20.0`） | 归零 `0` | 无移位溢出 |
| 激活残差相加、偏置相加、最终 `Q16.16` / `LogProb` 截断 | 饱和语义（`saturating_add` / `sat_i32`） | 绝不回绕翻转符号 |
| `INT8 × INT8 → i32` 点积（`dot_i8`） | **非饱和**精确 `i32` 累加（`len ≤ 131_071` 证明零溢出） | 保证跨 kernel 加法结合律 |
| `LayerNorm` 零方差（`var_q32 + eps_q32 == 0`） | `std_q24` 钳位为 `1` | 永不除零 |
| `Softmax` 全下溢（`sum_e == 0`） | 所有权重置 `0` | 永不除零 |
| `ln_sum_q30_to_q16` 输入 `<= 2^30` | 返回 `0` | 保证 `log_Z >= max(logits)` |

---

## 六、`TSNL0001` 容器 `quant_scheme = 4` 与模型血统

1. **`quant_scheme = 4`（`QUANT_W8A8_G32_FIXED`）**：
   - 保持 `TSNL0001` v1 头部与 64 字节段对齐向后兼容；
   - 全部 9 个 2D 权重张量（含 `emb.weight` 与各层 `qkv`/`proj`/`fc_in`/`fc_out`）均以 `DTYPE_I8_G32_SYM`（`i8` 权重 + 每 32 维一个 `f32` scale）零拷贝 `mmap` 存储；
   - `pos_emb`、`ln*_w/b`、`*.bias`、`out_bias` 磁盘沿用 `F32`，加载期经 `f32_bits_to_q16` 纯整数解码为 `Q16.16` 驻留内存；
   - 生产模型体积由 hybrid `5.468 MB` 降至 `3.888 MB`（**-28.9%**），冷加载（mmap + SHA-256 + 乘子预计算）`~1.6 ms`。
2. **旧容器兼容与降级门控**：
   - 完整保留 `quant_scheme = 0/1/2/3`（FP32 / INT8 Per-Row / Hybrid F16+I8G32 / INT8 G32）的加载与 fail-closed 校验；加载 `F32`/`F16` 权重时在加载期纯整数执行 `quantize_q16_row_to_w8g32`，运行时同样 100% 走 `rescore` 零浮点推理；
   - 旧浮点推理代码仅保留于 `engine/Cargo.toml` 的 `legacy_float_neural_lm` feature gate 后（默认关闭，仅用于对照或回滚）。
3. **模型血统（`Provenance.models: Hash128`）**：
   - `NeuralLm::content_hash128()` 与 `Lm::content_hash128()` 均采用惰性 `OnceLock` 全文件 SHA-256 截断 128 位（零启动回归）；
   - `engine/src/runtime_bridge.rs` 将二者按域分隔标签 `"taishen-models-v1"` 再次 SHA-256 截断填入 `Provenance.models`，任一模型文件更新必触发血统哈希变化。

---

## 七、黄金向量格式与规范版本演进

### 7.1 CI 黄金锚点文件

- 合成模型夹具：`engine/tests/fixtures/neural_lm/tiny_tf_w8a8.tsnl`（`d=32, L=2, H=4, V=170, quant_scheme=4`，由 `python tools/lm_train/export_tsnl.py export-ci-fixture` 确定性生成）；
- 黄金逐层轨迹：`engine/tests/fixtures/neural_lm/rescore_fixed_golden.json`（20 条中文/上下文测试序列，由 `sim_fixed_point.py` 产出）。

```json
{
  "spec_version": 1,
  "quant_scheme": 4,
  "vocab_size": 170,
  "vocab_sha256": "<64-hex>",
  "w8a8_model": "tiny_tf_w8a8.tsnl",
  "sequences": [
    {
      "id": "G01",
      "context": "",
      "text": "今天天气真好",
      "input_ids": [1, 16, 62, 62, 104, 118],
      "target_ids": [16, 62, 62, 104, 118, 64],
      "offset": 0,
      "x0_q16": [/* len = seq_len * d_model */],
      "layer_out_q16": [/* L × (seq_len * d_model) */],
      "h_norm_q16": [/* seq_len * d_model */],
      "step_log_z_q16": [/* len = scored_steps */],
      "step_target_logit_q16": [/* len = scored_steps */],
      "step_logprob_q16": [/* len = scored_steps */],
      "total_logprob": -33053
    }
  ]
}
```

### 7.2 跨架构对拍门禁矩阵

| 校验项 | 覆盖后端 / 目标 | 执行位置 |
|---|---|---|
| `crates/rescore/tests/fixed_point_parity.rs` | `Scalar` vs `AVX2`（含边界/随机/溢出/全链路摘要） | `ci-verify.yml`（Windows x86_64） |
| `crates/rescore/tests/golden_w8a8.rs` | 20/20 序列逐层 `x0`/`layer_out`/`h_norm`/`log_z`/`logit`/`step_lp`/`LogProb` 逐位一致 | `ci-verify.yml`（x86_64）+ `engine-arm64.yml`（aarch64 QEMU NEON） |
| `engine/src/neural_lm.rs` `test_golden_ci_w8a8_bit_exact_dual_backend` | `NeuralLmSession` 端到端 vs 黄金 JSON 20/20 逐位一致 | `ci-verify.yml` |
| `tools/check_rescore_no_float.py` | `x86_64`、`i686`、`aarch64` release 汇编零浮点指令 + `.rlib` 零 `libm` 浮点符号 | `ci-verify.yml` + `engine-arm64.yml` |

### 7.3 规范变更与版本递增规则（维护者必读）

1. **纯实现等价优化（不递增 `FIXED_POINT_SPEC_VERSION`）**：
   - 如调整分块大小、指令排布、新增硬件指令（例如未来支持 AVX-VNNI `vpdpwssd` 或 ARMv8.2 `sdot`），只要与 `Scalar` 参考和 `rescore_fixed_golden.json` 保持 **0 位差异**，无需递增规范版本。
2. **语义变更（必须递增 `FIXED_POINT_SPEC_VERSION`）**：
   - 凡修改任意 Q 位宽、LUT 尺寸/采样点/插值舍入、`QuantizedMultiplier` 舍入方向、`LOGZ_TILE_V_BLK`、激活量化粒度或特殊值映射，均属于破坏性数值语义变更：
     1. 必须同步更新 `crates/rescore/src/fixed.rs` 中的 `FIXED_POINT_SPEC_VERSION`、本文档版本号以及 `tools/lm_train/sim_fixed_point.py`；
     2. 必须重新生成 `rescore_fixed_golden.json` 并在全套 `x86_64` / `aarch64` CI 上重新证明 0 位差异；
     3. 必须重新跑通 `exam`、`corpus_invert`、`bench_neural_lm` 与 5 进程确定性基线门禁。
