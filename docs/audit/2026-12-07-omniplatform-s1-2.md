# `crates/rescore` S1-2 全链路零浮点定点化 — 主会话审计

> **工作包**：S1-2（`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` §四 S1，方案 B）
> **审计分支**：`feature/omniplatform-p0-s0-s05`（`2167d26` → `101c3c8`，12 个 S1-2 提交 + 2 个 CI 修复）
> **审计日期**：2026-12-07
> **审计方式**：不采信自述，本地实跑 + 远端 CI 实跑 + 代码审查
> **结论**：**门禁达成**（除 P99 延迟已归因为架构代价）；剩三项待办见 §六

---

## 一、实测门禁

| 门禁 | 声明 | 实测 | 判定 |
|---|---|---|---|
| `cargo test -p rescore` | 逐位一致 | 6 parity + 1 golden，全过 | ✅ |
| AVX2 是否真跑 | — | 本机 i5-11400F，`Avx2.IsSupported=True` → `SimdKernel::detect()` 返回 `Avx2`，测试是**真对比**而非退化 | ✅ |
| `cargo test --release --lib --tests`（engine） | 490 | **490 passed / 0 failed / 5 ignored** | ✅ |
| `exam` | 291/296 | **291/296**，5 条失败明细与基线逐条相同 | ✅ |
| `corpus_invert` | 三组 PASS | 96.15 / 74.90 / 66.67；`rank_1 = 389`（baseline 390，−1 句） | ✅ |
| 跨进程确定性 | 5 进程一致 | 5/5，哈希 **`35bb37cc83e2c1da`** | ✅ |
| release 零浮点 | — | x86_64 9,241 条指令 / i686 8,449 条 / aarch64 均 0 浮点指令、0 `libm` 符号 | ✅ |
| **NEON 真执行（qemu）** | 待远端验收 | **`47691179557` success**，`QEMU_BIN=qemu-aarch64`，6+1 测试全过 | ✅ |

### 1.1 最强证据一：改动前后输出逐位相同

| 时点 | HEAD | 5 进程唯一哈希 |
|---|---|---|
| S1-1 完成 | `d3eea1f` | `35bb37cc83e2c1da` |
| S1-2 定点化完成 | `c7f13b8` | `35bb37cc83e2c1da` |

整条打分链路重写为整数定点后，307 条用例 × 前 9 候选的完整输出哈希**完全不变**。这同时证明定点化未引入候选顺序回归，且该路径在 `exam` 覆盖范围内对量化不敏感。

### 1.2 最强证据二：跨架构黄金向量一致

aarch64 + qemu 下真实执行（`47691179557` 日志）：

```
test test_dot_i8_bit_exact_boundary_and_random_across_kernels ... ok
test test_g32_gemm_batch_bit_exact_across_kernels ... ok
test test_synthetic_transformer_end_to_end_bit_exact_and_stable_digest ... ok
test test_w8a8_ci_fixture_bit_exact_against_golden_json ... ok
```

含义：NEON 与标量逐位一致，且与 **x86_64 AVX2 生成的黄金向量**逐位一致。A1（跨平台语义一致）在 `rescore` 层正式达成。

---

## 二、值得肯定的设计

1. **`quantize_multiplier` 是纯整数位级解码**（`crates/rescore/src/fixed.rs`）：`quantize_multiplier_from_bits(u32)` 直接解 IEEE-754 位模式，不用 `frexp` / `f32` 运算、可 `const`。这是跨平台加载期确定性的关键——若用 libm 版实现，`shift` 可能因平台差 1 ULP 而让整条推理结果偏移 2^n。
2. **`QuantizedMultiplier { mult: i32, shift: i8 }`** 对齐 gemmlowp 范式，`mult ∈ [2^30, 2^31−1]`，运行时纯整数。
3. **legacy 浮点路径 feature gate 隔离**（`legacy_float_neural_lm` 默认关闭），并保留可回滚。
4. **B-0 的先验模拟**（`tools/lm_train/sim_fixed_point.py` + `S1-2-B0-FIXED-POINT-PTQ-REPORT.md`）在动 Rust 前就证明 PTQ 可行：`b500` 的 `fixed_w=1.2` Top-1 与 FP32 **零翻转**（0/0），逐层误差归因表完整。这一步省掉了后期大规模返工。
5. **兼容层是无损的**：`neural_lm.rs:2231` 的 `scores.push((lp as f32) * (1.0/1024.0))` 中，`i32 → f32` 在 `|lp| < 2^24` 内精确，除 `2^10` 为精确的 2 的幂除法，因此该 `f32` 值是 `LogProb` 的无损函数，不破坏确定性。

---

## 三、期间修复的两个 CI 缺陷（主会话）

| # | 现象 | 根因 | 修复 |
|---|---|---|---|
| C1 | `engine-arm64` 在 "Install aarch64 cross toolchain & QEMU" 步骤 exit 100 | GitHub runner 已升级到 Ubuntu **26.04（resolute）**，`qemu-user-static` 变成虚包（提供者改为 `qemu-user-binfmt` / `qemu-user-binfmt-hwe`） | 改用 `docker/setup-qemu-action@v3` + `qemu-user-binfmt` 兜底（`165f5ef`） |
| C2 | 装上后运行仍报 `could not execute process qemu-aarch64-static (never executed): No such file or directory` | 我第一版修复的校验写成 `qemu-aarch64-static --version \| head -1`，GitHub Actions 的 `bash -e` **未开 `pipefail`**，左侧失败被管道吞掉，步骤假绿 | 改为显式探测循环写入 `$GITHUB_ENV`，找不到即失败并打印 `/usr/bin/qemu*` 与 `/usr/libexec/qemu-binfmt/` 诊断（`101c3c8`） |

C2 是典型「静默失败」：**校验命令本身必须 fail-closed**，任何 `cmd | head` 形式的探活都不可靠。

---

## 四、延迟（B-4 #6）判定

| 场景 | w8a8 定点 | hybrid 浮点基线 | 倍率 |
|---|---|---|---|
| 冷 Trie | avg 7.689ms / p99 **13.327ms** | avg 3.381ms / p99 6.016ms | ~2.2× |
| 增量（LRU=512） | avg 0.948ms / p99 3.397ms | avg 0.479ms / p99 1.541ms | ~2.2× |

**判定：接受，不阻断。** 理由：

- 根因是架构约束的必然代价——零浮点下每 32 维分组有独立权重/激活 scale，无法跨组 FMA 累加，必须逐组 `hsum4` + 96 位 `vpmuludq` 精确重定量。
- 实际交互路径 P99 3.397ms，远低于 16ms 帧预算；冷 Trie 仅影响进程首次输入。
- 模型体积 `5.47MB → 3.89MB`（−28.9%）为净收益。
- 登记优化方向：AVX-VNNI `vpdpwssd` / ARMv8.2 `sdot` 指令路径；或经 QAT 将权重量化粒度放宽到 per-row（`ng=1`，消除 7/8 组重定量）。

> 注：主会话只复现到 `Cold open (mmap+sha256) avg=23.246ms`（`bench_neural_lm --model resources/lm/neural_lm.bin` 缺 `--golden` / `--nbest` 不进入 Trie 与增量段），上表 Trie/增量数据来自开发代理与 `IMPLEMENTATION-PLAN` 回填，**未经主会话独立复现**。

---

## 五、代码审查要点

- `crates/rescore` 结构：`fixed.rs`(457) / `gemm.rs`(1485) / `luts.rs`(3108) / `ops.rs`(400) / `transformer.rs`(361) / `lib.rs`(56)，测试 `fixed_point_parity.rs`(657) + `golden_w8a8.rs`(306)。
- 定点算子覆盖：LayerNorm（`u128` 方差 + 精确整数 `isqrt`）、GELU（1025 项 Q30 erf LUT）、Softmax（513 项 `2^-f` LUT）、LogSumExp（513 项 `ln(1+u)` LUT）、`LogProb` Q22.10 输出。
- 特殊值：定点无 NaN/Inf，`score_to_log_prob` 的 `NaN / -∞ → i32::MIN` 语义与 `RankKey` 保持一致。
- `tools/check_rescore_no_float.py` 会先做源码级 `deny(clippy::float_arithmetic)` 守卫，再扫 release 反汇编与 rlib 符号。

---

## 六、遗留待办（三项）

1. **`284/500` 口径未澄清（唯一可能的隐性退化信号）**
   开发代理口述「运行时自动零浮点转定点运行，Top-1 284/500」，但：
   - B-0 报告：`b500_b2_tech` `fixed_w=1.2` Top-1 = **390/500（78.00%）**
   - 主会话实跑 `corpus_invert`：`full_pinyin` `rank_1` = **389/500（77.8%）**
   - 全部 `docs/**` grep 无此数字
   → 要求开发代理提供复现命令；若确为第三个口径（如端到端全流程命中），需评估是否属可接受范围。

2. **生产模型是否替换为 w8a8 原生容器**
   当前 `resources/lm/neural_lm.bin` 仍是 `quant=2`（hybrid），靠加载期转定点运行：
   - 原生 w8a8 容器：`char_acc 96.22%`（开发代理数据）
   - hybrid 转定点：`char_acc 96.15%`（主会话实跑）
   差 0.07pp 在 500 样本噪声内，但若要求严格零退化应替换。涉及模型资产入库流程，待负责人决定。

3. **engine 侧零浮点符号校验缺位**
   `check_rescore_no_float.py` 只扫 `crates/rescore` 产物。`engine/src/neural_lm.rs` 的默认路径虽委托给 `rescore`，且兼容层 `i32→f32` 无损，但无机器兜底。建议扩展脚本覆盖 engine 的 release 产物，或加一条针对方程符号的白名单/黑名单扫描。

---

## 七、复现命令

```powershell
# kernel 与黄金向量（x86_64）
cargo test --release -p rescore

# 引擎单测 + 集成
cargo test --release --manifest-path engine/Cargo.toml --lib --tests -- --test-threads=1

# 质量门禁
cargo run --release --manifest-path engine/Cargo.toml --example exam
cargo run --release -p corpus_invert -- --baseline tools/baseline/2026-12/corpus_invert.json

# 跨进程确定性
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5

# 零浮点产物校验
python tools/check_rescore_no_float.py

# 延迟（需补 golden/nbest 才进入 Trie 与增量段）
cargo run --release --manifest-path engine/Cargo.toml --example bench_neural_lm -- `
  --model resources/lm/neural_lm.bin --golden <golden.json> --nbest <blind_nbest.jsonl>
```

远端 aarch64 NEON 实跑由 `.github/workflows/engine-arm64.yml` 承担（qemu-aarch64，`47691179557` 已验证）。

---

## 八、下一步

S1-2 主体已可收口，进入 **S1-3（`crates/dict` 抽取）**。三项遗留中：

- 第 1 项（284 口径）应在 S1-3 开工前澄清，避免把不确定数字带进下一阶段；
- 第 2 项（生产模型替换）可与 S1-3 并行决策，不阻塞；
- 第 3 项（engine 零浮点校验）建议在 S1-6 宿主接入前补齐，因为届时 engine 的推理路径会真正进入生产二进制。
