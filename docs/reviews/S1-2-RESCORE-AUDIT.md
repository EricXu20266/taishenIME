# S1-2 `rescore` 整数化 — 阶段 0 后端与量化路径盘点报告

> **工作包**：S1-2（`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` §四 S1，`docs/ARCHITECTURE-OMNIPLATFORM.md` §3.7 & N5）
> **分支 / 基线**：`feature/omniplatform-p0-s0-s05`（HEAD `2167d26`）
> **审计范围**：`engine/src/neural_lm.rs`（4,901 行）、`engine/src/neural_lm/aarch64.rs`（91 行）、`crates/rescore/src/lib.rs`（15 行）、`crates/rescore/clippy.toml`（10 行）、`tools/lm_train/export_tsnl.py`（1,000 行）、生产模型 `resources/lm/neural_lm.bin`（5,734,080 B）及 CI 合成夹具 `engine/tests/fixtures/neural_lm/*`（**阶段 0 只盘点，不改任何代码**）
> **日期**：2026-12-06

---

## 一、核心结论（触发诚实要求 #3：先报告再决策）

> [!CAUTION]
> **重大盘点发现（直接触发「诚实要求 #3」）**：
> **现有 `neural_lm.rs`（AVX2）与 `neural_lm/aarch64.rs`（NEON）中的全部线性层与非矩阵算子，目前全部依赖浮点（`f32` FMA / `f64`）参与累加，代码中不存在任何 `INT8 × INT8 → i32` 纯整数算子。**
>
> 这意味着「把神经 LM 整数化以实现 N5 跨 kernel 逐位一致」的**真实改造范围远大于计划书 S1-2 原先描述的「把 FP16 路径改为 INT8 × INT8 → i32」**，必须先由负责人/主会话拍板改造口径后再进入编码阶段。

### 关键事实摘要

1. **现有 INT8 仅是 Weight-Only（W8A32），并非 W8A8 纯整数**：
   - `I8G32Sym`（骨干 8 个 2D 权重）与 `I8PerRowSym` 仅将**权重**存为 `i8` + `f32` scale，**全部激活张量**（`x`、`norm`、`qkv`、`attn_out`、`proj_out`、`mlp_mid`、`mlp_out`、`h_norm`、`miss_kv`、`logits_tile`）均为 `f32`。
   - **AVX2**（`neural_lm.rs:3000,3036,3512,3964`）将 `i8` 权重即时转成 `f32`（`_mm256_cvtepi8_epi32` → `_mm256_cvtepi32_ps`），乘以 `f32` scale 后走 `_mm256_fmadd_ps`（`f32` FMA）累加，再用 `hsum256_ps` 树形归约。
   - **NEON**（`neural_lm/aarch64.rs:54-89`）将 `i8` 权重即时转成 `f32`（`vmovl_s8` → `vmovl_s16` → `vcvtq_f32_s32`），乘以 `f32` scale 后走双累加器 `vfmaq_f32`（`f32` FMA），再用 `vaddvq_f32` 归约。
   - **Scalar**（`neural_lm.rs:2519-2563,2602-2684`）将 `i8` 和激活均提升至 **`f64`** 顺序累加，最后截断为 `f32`。
   - 因此，哪怕把生产模型的 `emb.weight` 从 `F16` 重定量为 `I8G32Sym`，现有三套后端依然走三套不同的浮点累加树，**无法逐位一致**（历史实测 `avx2_vs_scalar` 偏差 `1.43e-6 ~ 7.63e-6`，测试断言为 `< 1e-5` / `< 2e-5` 而非 `==`）。
2. **缓存冷/热路径在同一后端内也不逐位一致**：
   - `linear_batch`（冷路径）与 `dot_weight_row`（LRU 命中后单目标字补算，`neural_lm.rs:1797`）计算顺序不同：在 AVX2 上 `linear_batch_i8g32_avx2` 先算 `w * sc` 再 FMA，而 `dot_row_i8g32_avx2` 先组内 FMA 再乘 `sc`；在 NEON 上 `dot_weight_row` 根本没有 NEON 实现，直接回退 Scalar `f64`。单测 `neural_lm.rs:4648` 显式容忍 `< 1e-5` 的冷热漂移。
3. **非矩阵算子也存在跨后端浮点分歧与跨 OS `libm` 风险**：
   - AVX2 独有 4 个非矩阵浮点微核：`gelu_erf_inplace_avx2`（`f32` 多项式 + `exp_f32x8` 近似）、`logsumexp_pair_avx2`（`exp_f32x8` + `f32` 求和）、`dot_f32_avx2`（2×8 路 `f32` FMA + `hsum256_ps`）、`axpy_f32_avx2`（`f32` FMA），而 NEON 与 Scalar 均走标量路径（`f64::exp` / 非融合 `f32`），四者均与标量**不逐位一致**。
   - 此外 `layernorm_batch`（`f64::sqrt`）、注意力 softmax（`f32::exp`）、分块 `log_Z` 在线归并（`f64::exp`/`f64::ln`）依赖平台 `libm`，跨 Windows MSVC / macOS libSystem / Linux glibc 亦不保证末位（1 ULP）逐位相同。
4. **若接入 `INT8 × INT8 → i32`（`crates/rescore`），激活也必须量化（W8A8）且需明确 scale 整数化口径**：
   - 纯整数 `i8 × i8 → i32` 要求激活向量 `x` 也做动态对称 INT8 量化（per-token 或 per-group-32），这意味着所有 9 个 2D 线性投影（8 个骨干矩阵 + `emb.weight` 输出头）均需改造，而不只是 `F16` 分支。
   - 同时 `TSNL0001` 容器内的 group-32 scale 是 `f32`；要在 `crates/rescore` 中「不引入任何浮点」实现分组 32 维反量化点积，必须约定整数定点 scale 表达（例如加载期把 `f32` scale 转为 `(mult: i32, shift: u8)` 或 `Q`-format 定点整数，或由 `rescore` 只输出各组精确 `i32` 累加值）。
5. **与提示词前提的三处现状核对修正**：
   - `engine/src/neural_lm.rs` 当前实际 **4,901 行**（非 4,542 行）；另有 `engine/src/neural_lm/aarch64.rs`（91 行）。
   - `tools/lm_train/export_tsnl.py` 第 383 行的容器解析函数实际名为 **`read_tsnl`**（非 `_parse_tsnl`），返回 `(meta, vocab, state_dict)`（FP32 反量化张量）。
   - **本机未入库 `tmp/` 目录中实际仍保留有生产模型同源 checkpoint 与评测池**：`tmp/lm_p3/runs/P3_D1_debiased_lr2e5/neural_lm_p3_d1_hybrid.bin` 与 `resources/lm/neural_lm.bin` 的 SHA-256 完全一致（`b8663507...0c3302`），同目录有 `best.pt`（含 `vocab.json` 与 `b500_b2_tech` / `dev2000_b2_tech` 的 `blind_nbest.jsonl`）。因此阶段 2 既可支持容器 `requantize` 路径，也可直接对照原 FP32 checkpoint，避免二次量化误差混入评估。
   - **本机 ARM64 实跑条件核实**：当前 Windows 宿主机仅安装 `x86_64-pc-windows-msvc` / `i686-pc-windows-msvc` 两个 Rust target，无 `qemu-aarch64`，`wsl` 未安装任何 Linux 发行版。因此本机无法直接实跑 ARM64 NEON 二进制，NEON 真执行门禁必须依赖 Linux CI（`.github/workflows/engine-arm64.yml` 增加 `qemu-user-static` 后在 runner 上实跑）。

---

## 二、生产模型 `resources/lm/neural_lm.bin` 与 CI 夹具实测核验

### 2.1 生产模型头部与 `emb.weight` 确切规格

| 字段 | 实测值 | 说明 |
|---|---|---|
| 文件路径 / 字节数 | `resources/lm/neural_lm.bin` / **`5,734,080 B`**（5.468 MB） | 64B 对齐 `TSNL0001` v1 |
| SHA-256 | `b8663507b6af71e4d5fbd4bff5c6c784a4ef4ef1296095d6798ed665da0c3302` | 与本地 P3-D1 导出产物逐字节一致 |
| 段布局 | `Sec 40 [META]` off=128 len=128 · `Sec 41 [VOCAB]` off=256 len=51,792 · `Sec 42 [WEIGHTS]` off=52,096 len=5,681,984 | 3 段全 64B 对齐 |
| 模型结构 | `arch=1 (Transformer)` · `d_model=256` · `n_layers=2` · `n_heads=8` (`head_dim=32`) · `max_seq_len=64` · `vocab_size=7,396` | `flags=0`（精确 erf GELU）、`default_w_nn=1.2`、`ln_eps=1e-5` |
| **`quant_scheme`** | **`2`（`QUANT_HYBRID_FP16_I8G32`）** | `tensor_count = 29` |
| **`emb.weight`** | `dtype = DTYPE_F16 (2)` · **shape = `[7396, 256]`** · **`data = 3,786,752 B`**（`7396 × 256 × 2`）· `scale = 0 B` | 占总文件 **66.04%**；权重共享（输入查表 + 输出头投影） |
| 骨干 8 个 2D 权重 | `dtype = DTYPE_I8_G32_SYM (3)` · `data = 1,572,864 B` + `scale = 196,608 B` = **`1,769,472 B`** | 占总文件 30.86%，每行按 32 维分组（`ng = cols / 32`）存 `f32` scale |
| 其余 20 个张量 | `dtype = DTYPE_F32 (0)` · **`123,792 B`** | `pos_emb.weight [64,256]`（65,536 B）、`out_bias [7396]`（29,584 B）、`ln*` / `*.bias`（28,672 B） |

> 若将 `emb.weight` 改为 `DTYPE_I8_G32_SYM`（`quant_scheme = 3`）：`data = 1,893,376 B` + `scale = 236,672 B`（`7396 × 8 × 4`）= `2,130,048 B`，容器体积预计从 **5.47 MB** 降至 **~3.89 MB**（节省 ~1.58 MB）。

### 2.2 生产模型 29 张量清单

| # | 张量名 | 存储 dtype | Shape | data (B) | scale (B) | 运行时用途 |
|---:|---|---|---|---:|---:|---|
| 00, 12 | `blocks.{0,1}.attn.proj.bias` | `F32` | `[256, 1]` | 1,024 × 2 | 0 | 投影偏置（加载至堆 `Vec<f32>`） |
| 01, 13 | `blocks.{0,1}.attn.proj.weight` | `I8_G32_SYM` | `[256, 256]` | 65,536 × 2 | 8,192 × 2 | 注意力输出投影 `linear_batch` |
| 02, 14 | `blocks.{0,1}.attn.qkv.bias` | `F32` | `[768, 1]` | 3,072 × 2 | 0 | QKV 偏置（加载至堆 `Vec<f32>`） |
| 03, 15 | `blocks.{0,1}.attn.qkv.weight` | `I8_G32_SYM` | `[768, 256]` | 196,608 × 2 | 24,576 × 2 | QKV 投影 `linear_batch` |
| 04, 16 | `blocks.{0,1}.fc_in.bias` | `F32` | `[1024, 1]` | 4,096 × 2 | 0 | MLP 输入偏置 |
| 05, 17 | `blocks.{0,1}.fc_in.weight` | `I8_G32_SYM` | `[1024, 256]` | 262,144 × 2 | 32,768 × 2 | MLP 升维投影 `linear_batch` |
| 06, 18 | `blocks.{0,1}.fc_out.bias` | `F32` | `[256, 1]` | 1,024 × 2 | 0 | MLP 输出偏置 |
| 07, 19 | `blocks.{0,1}.fc_out.weight` | `I8_G32_SYM` | `[256, 1024]` | 262,144 × 2 | 32,768 × 2 | MLP 降维投影 `linear_batch` |
| 08-11, 20-23 | `blocks.{0,1}.ln{1,2}.{weight,bias}` | `F32` | `[256, 1]` | 1,024 × 8 | 0 | `layernorm_batch` |
| **24** | **`emb.weight`** | **`F16`** | **`[7396, 256]`** | **3,786,752** | **0** | **输入 `emb_lookup_add_pos` + 输出 `linear_batch` / `dot_weight_row`** |
| 25, 26 | `ln_f.{bias,weight}` | `F32` | `[256, 1]` | 1,024 × 2 | 0 | 最终 `layernorm_batch` |
| 27 | `out_bias` | `F32` | `[7396, 1]` | 29,584 | 0 | 输出头偏置 |
| 28 | `pos_emb.weight` | `F32` | `[64, 256]` | 65,536 | 0 | 位置编码（`emb_lookup_add_pos`） |

### 2.3 CI 合成夹具（`engine/tests/fixtures/neural_lm/`）

- `tiny_tf_fp32.tsnl`（131,840 B）：`d=32, L=2, H=4, max_len=32, V=170, quant_scheme=0`，全部 29 张量为 `F32`（`emb.weight` `[170, 32]` = 21,760 B）。
- `tiny_tf_hybrid.tsnl`（50,304 B）：同结构 `quant_scheme=2`，20× `F32` + 8× `I8_G32_SYM` + 1× `F16`（`emb.weight` `[170, 32]` = 10,880 B）。
- 注意：`export_tiny_ci_fixture`（`tools/lm_train/export_tsnl.py:674-760`）目前仅生成 `fp32` 与 `hybrid`，尚未生成 `int8_g32` 合成夹具。

---

## 三、4 种量化格式 × 各张量的后端路径矩阵

> 注：`export_tsnl.py:60-72`（`tensor_target_dtype`）在导出期将 4 种 `quant_scheme` 映射到每个张量的 `dtype`；运行时 `neural_lm.rs` 按张量自身 `TensorDtype` 分发，而非按 `meta.quant_scheme` 分支。`require_f32_vec`（`neural_lm.rs:1107-1131`）对全部 1D 张量与 `pos_emb.weight` 强制要求 `F32`。

### 3.1 4 种量化格式 → 各张量存储 dtype 映射（`tools/lm_train/export_tsnl.py:60-72`）

| 量化格式（`quant_scheme`） | `emb.weight` `[V, d]` | 骨干 8 个 2D 权重（`qkv/proj/fc_in/fc_out`） | `pos_emb.weight` `[max_len, d]` | 1D 权重/偏置（`ln*`/`*.bias`/`out_bias`） |
|---|---|---|---|---|
| `0`: `QUANT_FP32` | `F32` | `F32` | `F32` | `F32` |
| `1`: `QUANT_INT8_PER_ROW_SYM` | `I8_PER_ROW_SYM` | `I8_PER_ROW_SYM` | `F32` | `F32` |
| `2`: `QUANT_HYBRID_FP16_I8G32`（**当前生产**） | **`F16`** | `I8_G32_SYM`（若 `cols % 32 == 0`，否则 `I8_PER_ROW_SYM`） | `F32` | `F32` |
| `3`: `QUANT_INT8_G32_SYM` | **`I8_G32_SYM`**（若 `cols % 32 == 0`） | `I8_G32_SYM`（若 `cols % 32 == 0`） | `F32` | `F32` |

### 3.2 张量 dtype × 调用入口 × 三后端实际执行路径（含精确 `文件:行号`）

| 张量组 | 调用入口（`neural_lm.rs`） | 存储 dtype | `Avx2FmaF16c`（`x86_64`） | `Neon`（`aarch64` LE） | `Scalar`（参考/回退） | 累加数据类型（AVX2 / NEON / Scalar） |
|---|---|---|---|---|---|---|
| `emb.weight`（输入查表） | `emb_lookup_add_pos` (`:1968` → `:2422`) | `F32` | 标量循环 (`:2435-2439`) | 标量循环 (`:2435-2439`) | 标量循环 (`:2435-2439`) | `f32` / `f32` / `f32`（同路径） |
| `emb.weight`（输入查表） | `emb_lookup_add_pos` (`:1968` → `:2422`) | **`F16`** | `avx2::emb_f16_add_pos_avx2` (`:2918`) | 标量循环 + `f16_to_f32_scalar` (`:2452`, `:2245`) | 标量循环 + `f16_to_f32_scalar` (`:2452`, `:2245`) | `f32` / `f32` / `f32`（逐位一致） |
| `emb.weight`（输入查表） | `emb_lookup_add_pos` (`:1968` → `:2422`) | `I8PerRowSym` | 标量循环 (`:2456-2463`) | 标量循环 (`:2456-2463`) | 标量循环 (`:2456-2463`) | `f32` / `f32` / `f32`（同路径） |
| `emb.weight`（输入查表） | `emb_lookup_add_pos` (`:1968` → `:2422`) | `I8G32Sym` | 标量循环 (`:2464-2477`) | 标量循环 (`:2464-2477`) | 标量循环 (`:2464-2477`) | `f32` / `f32` / `f32`（同路径） |
| `emb.weight`（缓存命中单字补算） | `dot_weight_row` (`:1797` → `:2481`) | `F32` | `avx2::dot_row_f32_avx2` (`:2970`) | **回退 Scalar** (`:2520`) | `dot_weight_row` F32 (`:2520`) | **`f32` FMA** / `f64` / `f64` |
| `emb.weight`（缓存命中单字补算） | `dot_weight_row` (`:1797` → `:2481`) | **`F16`** | `avx2::dot_row_f16_avx2` (`:2940`) | **回退 Scalar** (`:2528`) | `dot_weight_row` F16 (`:2528`) | **`f32` FMA** / `f64` / `f64` |
| `emb.weight`（缓存命中单字补算） | `dot_weight_row` (`:1797` → `:2481`) | `I8PerRowSym` | `avx2::dot_row_i8_unscaled_avx2` (`:3000`) | **回退 Scalar** (`:2536`) | `dot_weight_row` I8Row (`:2536`) | **`f32` FMA** / `f64` / `f64` |
| `emb.weight`（缓存命中单字补算） | `dot_weight_row` (`:1797` → `:2481`) | `I8G32Sym` | `avx2::dot_row_i8g32_avx2` (`:3036`) | **回退 Scalar** (`:2546`) | `dot_weight_row` I8G32 (`:2546`) | **`f32` FMA** / `f64` / `f64` |
| `emb.weight`（输出头分块投影）与骨干 8 个 2D 权重（`qkv/proj/fc_in/fc_out`） | `linear_batch` (`:1903,:1995,:2077,:2101,:2115,:2193` → `:2567`) | `F32` | `avx2::linear_batch_f32_avx2` (`:4119`) | **回退 Scalar** (`:2615`) | `linear_batch_scalar` F32 (`:2615`) | **`f32` FMA** / `f64` / `f64` |
| 同上（9 个 2D 矩阵） | `linear_batch` (`:2567`) | **`F16`** | `avx2::linear_batch_f16_avx2` (`:3097`) | `aarch64::linear_batch::<false>` (`aarch64.rs:6,33`，仅 `cols%8==0`，否则 Scalar) | `linear_batch_scalar` F16 (`:2629`) | **`f32` FMA (8w)** / **`f32` FMA (2×4w)** / **`f64`** |
| 同上（9 个 2D 矩阵） | `linear_batch` (`:2567`) | `I8PerRowSym` | `avx2::linear_batch_i8row_avx2` (`:3964`) | **回退 Scalar** (`:2644`) | `linear_batch_scalar` I8Row (`:2644`) | **`f32` FMA** / `f64` / `f64` |
| 同上（9 个 2D 矩阵） | `linear_batch` (`:2567`) | **`I8G32Sym`** | `avx2::linear_batch_i8g32_avx2` (`:3512`) | `aarch64::linear_batch::<true>` (`aarch64.rs:6,33`) | `linear_batch_scalar` I8G32 (`:2660`) | **`f32` FMA (8w)** / **`f32` FMA (2×4w)** / **`f64`** |
| `ln1/ln2/ln_f` (`F32`) | `layernorm_batch` (`:1984,:2092,:2131` → `:2296`) | `F32` | 标量 (`:2296`) | 标量 (`:2296`) | 标量 (`:2296`) | `f64` + `f64::sqrt` → `f32`（受 OS `libm` 影响） |
| 残差连接（激活） | `add_inplace` (`:2086,:2124` → `:2290`) | `F32` | 标量 (`:2290`) | 标量 (`:2290`) | 标量 (`:2290`) | `f32` |
| 注意力 Q·K（激活） | `dot_f32` (`:2046` → `:2392`) | `F32` | `avx2::dot_f32_avx2` (`:2864`) | 标量 (`:2399`) | 标量 (`:2399`) | **`f32` FMA (2×8w)** / 非融合 `f32` / 非融合 `f32` |
| 注意力 Softmax（激活） | 内联 (`:2053-2063`) | `F32` | 标量 (`:2053`) | 标量 (`:2053`) | 标量 (`:2053`) | `f32::exp`（受 OS `libm` 影响） |
| 注意力加权和 V（激活） | `axpy_f32` (`:2071` → `:2407`) | `F32` | `avx2::axpy_f32_avx2` (`:2897`) | 标量 (`:2417`) | 标量 (`:2417`) | **`f32` FMA** / 非融合 `f32` / 非融合 `f32` |
| MLP 激活（`flags=0`） | `gelu_inplace` (`:2110` → `:2328`) | `F32` | `avx2::gelu_erf_inplace_avx2` (`:2818`) | 标量 + `erf_f32_scalar` (`:2339,:2278`) | 标量 + `erf_f32_scalar` (`:2339,:2278`) | **`f32` poly + `exp_f32x8`** / **`f64` poly + `f64::exp`** |
| 输出 `log_Z` 分块归并 | `logsumexp_pair` (`:2206,:2355` → `:2360`) | `F32` | `avx2::logsumexp_pair_avx2` (`:2767`) | `logsumexp_pair_scalar` (`:2377`) | `logsumexp_pair_scalar` (`:2377`) | **`exp_f32x8` + `f32` 求和** / **`f64::exp` + `f64` 求和** |

---

## 四、全部 SIMD 函数清单与对应标量 Fallback

### 4.1 `engine/src/neural_lm.rs` — `mod avx2`（共 18 个函数，`:2694-4277`）

| # | SIMD 函数名（位置） | 启用特性 | 核心指令 / 累加方式 | 对应标量 Fallback（位置） | 与标量是否逐位一致 |
|---:|---|---|---|---|---|
| 1 | `avx2::hsum256_ps` (`:2703`) | `avx2` | `__m256` 8 路树形水平相加（`f32`） | —（内部辅助） | 否（改变浮点结合序） |
| 2 | `avx2::hmax256_ps` (`:2715`) | `avx2` | `__m256` 8 路水平最大值（`f32`） | —（内部辅助） | 有限数一致（NaN 行为不同） |
| 3 | `avx2::exp_f32x8` (`:2729`) | `avx2,fma` | Cody-Waite + 6 阶多项式 `f32` 近似 `exp`（相对误差 `< 2e-7`） | `f64::exp`（`:2285,:2386`） | **否**（`f32` 近似 vs `f64` `libm`） |
| 4 | `avx2::logsumexp_pair_avx2` (`:2767`) | `avx2,fma` | `exp_f32x8` + `acc0/acc1` `f32` 累加 + `hsum256_ps` | `logsumexp_pair_scalar` (`:2377`，`f64::exp` + `f64` 累加) | **否** |
| 5 | `avx2::logsumexp_avx2` (`:2810`) | `avx2,fma` | 调 `logsumexp_pair_avx2` + `sum.ln()`（仅单测 `:4852` 调用） | `logsumexp_scalar` (`:2371`) | **否** |
| 6 | `avx2::gelu_erf_inplace_avx2` (`:2818`) | `avx2,fma` | `f32` A&S 7.1.26 多项式 + `exp_f32x8` | `gelu_inplace` + `erf_f32_scalar` (`:2339,:2278`，`f64`) | **否** |
| 7 | `avx2::dot_f32_avx2` (`:2864`) | `avx2,fma` | 2×8 路 `_mm256_fmadd_ps` + `hsum256_ps` | `dot_f32` 标量循环 (`:2399`，顺序非 FMA `f32`) | **否** |
| 8 | `avx2::axpy_f32_avx2` (`:2897`) | `avx2,fma` | `_mm256_fmadd_ps(va, s, d)` | `axpy_f32` 标量循环 (`:2417`，`*d += alpha * s`) | **否**（FMA 单次舍入 vs 两次舍入） |
| 9 | `avx2::emb_f16_add_pos_avx2` (`:2918`) | `avx2,f16c` | `_mm256_cvtph_ps` + `_mm256_add_ps` | `emb_lookup_add_pos` F16 + `f16_to_f32_scalar` (`:2452,:2245`) | **是**（逐元素精确转换+加法） |
| 10 | `avx2::dot_row_f16_avx2` (`:2940`) | `avx2,fma,f16c` | `_mm256_cvtph_ps` + 2×8 路 `_mm256_fmadd_ps` | `dot_weight_row` F16 (`:2528`，`f64` 累加) | **否** |
| 11 | `avx2::dot_row_f32_avx2` (`:2970`) | `avx2,fma` | 2×8 路 `_mm256_fmadd_ps` | `dot_weight_row` F32 (`:2520`，`f64` 累加) | **否** |
| 12 | `avx2::dot_row_i8_unscaled_avx2` (`:3000`) | `avx2,fma` | `_mm256_cvtepi8_epi32` → `_mm256_cvtepi32_ps` + `_mm256_fmadd_ps`（**浮点累加**） | `dot_weight_row` I8PerRowSym (`:2536`，`f64` 累加) | **否（非纯整数）** |
| 13 | `avx2::dot_row_i8g32_avx2` (`:3036`) | `avx2,fma` | 同上组内 `f32` FMA，组末 `_mm256_fmadd_ps(gacc, s, acc)`（**浮点累加**） | `dot_weight_row` I8G32Sym (`:2546`，`f64` 累加) | **否（非纯整数）** |
| 14 | `avx2::linear_batch_avx2` (`:3066`) | `avx2,fma,f16c` | 按 `TensorDtype` 分发至 #15–#18 | `linear_batch_scalar` (`:2602`) | **否** |
| 15 | `avx2::linear_batch_f16_avx2` (`:3097`) | `avx2,fma,f16c` | `6×2 / 4×3 / 2×4 / 1×4` 微核，`_mm256_cvtph_ps` + `_mm256_fmadd_ps` | `linear_batch_scalar` F16 (`:2629`，`f64` 累加) | **否** |
| 16 | `avx2::linear_batch_i8g32_avx2` (`:3512`) | `avx2,fma` | `N_BLK=128` 分块，`_mm256_cvtepi8_epi32` → `_mm256_cvtepi32_ps` → `* sc` → `_mm256_fmadd_ps`（**浮点累加**） | `linear_batch_scalar` I8G32Sym (`:2660`，`f64` 累加) | **否（非纯整数）** |
| 17 | `avx2::linear_batch_i8row_avx2` (`:3964`) | `avx2,fma` | `6×2` 微核，`_mm256_cvtepi8_epi32` → `_mm256_cvtepi32_ps` → `_mm256_fmadd_ps`（**浮点累加**） | `linear_batch_scalar` I8PerRowSym (`:2644`，`f64` 累加) | **否（非纯整数）** |
| 18 | `avx2::linear_batch_f32_avx2` (`:4119`) | `avx2,fma` | `6×2` 微核，`_mm256_fmadd_ps` | `linear_batch_scalar` F32 (`:2615`，`f64` 累加) | **否** |

### 4.2 `engine/src/neural_lm/aarch64.rs` — `mod aarch64`（共 2 个函数，`:1-91`）

| # | SIMD 函数名（位置） | 启用特性 | 核心指令 / 累加方式 | 对应标量 Fallback（位置） | 与标量 / AVX2 是否逐位一致 |
|---:|---|---|---|---|---|
| 19 | `aarch64::linear_batch<GROUPED>` (`aarch64.rs:6`) | `neon` | 按 `TILE=6` 切批，分发至 `linear_tile::<GROUPED, 1..=6>` | `linear_batch_scalar` (`neural_lm.rs:2602`) | **否** |
| 20 | `aarch64::linear_tile<GROUPED, BATCH>` (`aarch64.rs:33`) | `neon` | **`GROUPED=true` (`I8G32Sym`)**：`vmovl_s8` → `vmovl_s16` → `vcvtq_f32_s32` → `vmulq_n_f32(scale)` → `vfmaq_f32`（`acc_low`/`acc_high` 双 `f32x4`）→ `vaddvq_f32`（**浮点累加**）<br/>**`GROUPED=false` (`F16`)**：内联汇编 `fcvtl`/`fcvtl2` → `vfmaq_f32` → `vaddvq_f32` | `linear_batch_scalar` (`neural_lm.rs:2629,2660`，`f64` 累加) | **否（既不等 Scalar 也不等 AVX2，且非纯整数）** |

> **关键观察**：`neural_lm.rs` 全文**没有任何** `_mm256_madd_epi16` / `_mm256_maddubs_epi16` / `vmull_s8` / `vpadalq_s16` / `vdotq_s32` 等整数点积指令。

---

## 五、历史量化质量基线与额外风险提示

1. **历史 M8 消融数据（`docs/engine/LM-DELIVERY-TRACKER.md:287-297`）**：
   - 在上一代 `E5_d256_400M` 的 `blind-500`（`b2_multi_beam12`）上，仅做 **Weight-Only** 量化（激活仍是 `f32`）：
     - `FP32`：OOF `73.80%` / Full `73.80%`
     - `hybrid`（`emb_fp16 + blk_i8_g32`）：OOF `74.00% (+0.20pp)`，黄金逐字 RMSE `0.0095`
     - `all_i8_g32`（全量 `I8G32Sym`）：OOF `73.40% (-0.40pp)` / Full `73.80% (+0.00pp)`，黄金逐字 RMSE `0.0187`
   - 若在此基础上**进一步将激活也量化为 INT8（W8A8）**，会叠加第二层激活量化误差；尤其是 Transformer `fc_out` / `h_norm` 的通道离群值（outliers）在无 QAT/校准的情况下，可能对 `Top-1` 产生可观测影响，必须在阶段 2 实测。
2. **当前生产模型 `P3_D1`（`resources/lm/neural_lm.bin`）已有本地 FP32 `best.pt` 与两套 `blind_nbest.jsonl`**：
   - 位于 gitignore 的 `tmp/lm_p3/` 下，可在阶段 2 同时做 `best.pt → int8_g32` 与 `neural_lm.bin → requantize(int8_g32)` 对比，并实跑 `corpus_invert`（基线 `full_pinyin 96.22%`, CI95 下界 `95.37%`）验证端到端质量。

---

## 六、S1-2 范围扩大后的三条推进方案（待决策）

由于盘点证实**现有 AVX2 / NEON 全部为浮点累加（W8A32 + 浮点非线性）**，在动手改代码前，建议在以下三条口径中选定一条：

| 方案 | 改造范围 | 能否达成 N5「三套 kernel 逐位一致」 | 能否达成「端到端 `NeuralLm` 跨平台逐位一致」 | 质量与延迟风险 | 建议 |
|---|---|---|---|---|---|
| **方案 A（分步落地 · 推荐先做）** | **S1-2a**：① 在 `crates/rescore` 实现纯整数（零浮点）`INT8 × INT8 → i32` 三套 kernel（标量 / AVX2 / NEON）+ 定点分组归约 + ARM64 QEMU CI 实跑逐位一致门禁；② 在 `neural_lm.rs` 中将全部 2D 线性层（先测 `emb` `int8_g32` + W8A8 动态激活量化，若 `emb` 质量超阈值则降级为骨干 W8A8 + `emb` 保留/per-channel）接入 `rescore`（开关对照）；③ 把 4 个分歧 AVX2 非矩阵微核（`gelu`/`logsumexp`/`dot_f32`/`axpy_f32`）统一为跨架构确定性实现（或登记在 **S1-2b** 做定点化） | ✅ **`crates/rescore` 100% 满足**（纯 `i8×i8→i32`，三套逐位一致） | ⚠️ 若仅改线性层，非矩阵浮点/跨 OS `libm` 仍差 ~1 ULP；若同步统一 4 个分歧非矩阵算子 + 确定性软件 `exp`/`ln`/`sqrt`，可达成端到端逐位一致 | 中（需阶段 2 实测 W8A8 动态激活量化对 `corpus_invert` 与 `exam` 的影响，以及 `bench_neural_lm` P99 延迟） | **推荐**：先完成 S1-2a（`rescore` 核 + CI QEMU + W8A8 质量与延迟实测），再据数据决定是否合入或拆分 S1-2b（非线性定点化） |
| **方案 B（全链路纯整数定点 Transformer，按架构 §3.7 字面一次到位）** | 将整个 `CharTransformer` 迁入 `crates/rescore`（`#![no_std]` 零浮点）：W8A8 线性层 + 整数 `(mult, shift)` 重定量 + 整数 `isqrt` LayerNorm + LUT/多项式定点 Softmax / GELU / LogSumExp，直接输出 `LogProb = i32`（1/1024 nat） | ✅ 100% 满足 | ✅ **100% 跨 CPU/OS 端到端逐位一致** | **高**：未经 QAT 的 `d=256, L=2, V=7396` 全网定点化精度与调优工作量极大，远超单 WP 预期 | 若主会话决定一次彻底清零 `neural_lm` 浮点，可升级为独立多子包（S1-2a/b/c） |
| **方案 C（最小改动 · 仅 `rescore` 核 + `emb` W8A32 降维）** | 只建 `crates/rescore` 三套纯整数 kernel + CI QEMU 门禁；`neural_lm.rs` 仅把 `emb.weight` 换 `I8G32Sym`（仍走现有浮点 W8A32，或仅做标量统一），不引入 W8A8 | ✅ 仅 `crates/rescore` 独立满足 | ❌ `neural_lm.rs` 实际未调用 `rescore` 整数点积（或仅能去掉 SIMD 走标量 `f64`，延迟暴涨） | 低，但**偏离 S1-2 将 `neural_lm` 接入 `rescore` 的核心目标** | 不推荐（会导致 `rescore` 空转或失去 SIMD 性能） |

### 待确认的关键决策点

1. **S1-2 改造口径**：采纳 **方案 A**（S1-2a 先做 `crates/rescore` 纯整数核 + W8A8 动态激活量化接入 + 实测质量/延迟，非矩阵定点化视结果单列 S1-2b）还是直接走 **方案 B**（全链路零浮点定点 Transformer）？
2. **分组 32 维反量化接口形式（阶段 1 `crates/rescore`）**：在「`rescore` 不引入任何浮点」的硬约束下，分组 32 维带缩放点积应采用：
   - **2a**：`scales_q: &[i32]` + `shift: u8`（加载期由调用方将 `f32` scale 转为定点整数，`rescore` 内 `i64` 累加后算术右移回 `i32`），还是
   - **2b**：`rescore` 只输出逐组精确 `i32` 点积（`dot_i8_g32_groups -> out: &mut [i32]`），由外层定点/浮点缩放？
3. **非矩阵 4 个 AVX2 分歧微核（`gelu`/`logsumexp`/`dot_f32`/`axpy_f32`）**：本轮 S1-2 是否同步处理（至少统一 AVX2 与 Scalar/NEON 口径），还是留待 S1-2b？
4. **阶段 2 模型来源**：本地 `tmp/lm_p3/runs/P3_D1_debiased_lr2e5/best.pt` 仍在，是否同时执行 `export_tsnl.py requantize`（从 `neural_lm.bin` 反量化重导出）与 `best.pt` 直接导出对比，以区分「二次量化损耗」和「`int8_g32` 本身损耗」？
