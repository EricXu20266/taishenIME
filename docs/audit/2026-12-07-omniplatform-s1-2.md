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

> 注：最初审计时仅复现到 `Cold open`，后续补跑 `bench_neural_lm --nbest tmp/lm_p3/eval/dev2000_b2_tech/blind_nbest.jsonl --top-n 16 --weight 1.2 --limit 500` 与 `b500_b2_tech` 全量已完成独立复现：
> - `w8a8`（`quant=4`）：`dev2000[:500]` Cold Trie `avg=8.255ms / p99=14.453ms`、增量 `avg=1.009ms / p99=3.732ms`、`Cold open avg=1.492–2.116ms`、`lm_heap=0.98MB`；
> - `hybrid`（`quant=2` 加载期转定点）：`dev2000[:500]` Cold Trie `avg=8.276ms / p99=14.370ms`、增量 `avg=0.992ms / p99=3.687ms`、`Cold open avg=26.229ms`、`lm_heap=2.79MB`。
> 两者运行时延一致，原生 `w8a8` 额外节省约 15× 冷打开耗时与 1.81 MB 堆常驻。

---

## 五、代码审查要点

- `crates/rescore` 结构：`fixed.rs`(457) / `gemm.rs`(1485) / `luts.rs`(3108) / `ops.rs`(400) / `transformer.rs`(361) / `lib.rs`(56)，测试 `fixed_point_parity.rs`(657) + `golden_w8a8.rs`(306)。
- 定点算子覆盖：LayerNorm（`u128` 方差 + 精确整数 `isqrt`）、GELU（1025 项 Q30 erf LUT）、Softmax（513 项 `2^-f` LUT）、LogSumExp（513 项 `ln(1+u)` LUT）、`LogProb` Q22.10 输出。
- 特殊值：定点无 NaN/Inf，`score_to_log_prob` 的 `NaN / -∞ → i32::MIN` 语义与 `RankKey` 保持一致。
- `tools/check_rescore_no_float.py` 会先做源码级 `deny(clippy::float_arithmetic)` 守卫，再扫 release 反汇编与 rlib 符号。

---

## 六、遗留待办（三项）

1. **`284/500` 口径已澄清（✅ 已解决，非退化）**
   经实跑复现，`284/500 (56.80%)` **并非 `b500` 退化**，而是 `bench_neural_lm` 在 `dev2000_b2_tech` 前 500 条（400 `daily_chat` + 100 `work_office`，粗排基线 `236/500 = 47.20%`）上的 `--limit 500` 离线重排结果。复现命令：
   ```powershell
   cargo run --release --example bench_neural_lm --manifest-path engine/Cargo.toml -- `
     --model resources/lm/neural_lm.bin `
     --nbest tmp/lm_p3/eval/dev2000_b2_tech/blind_nbest.jsonl `
     --top-n 16 --weight 1.2 --limit 500
   ```
   全口径同池对照（均 `top_n=16, w=1.2`）：

   | 评测池 / 口径 | 粗排基线 | FP32 (`best.pt`) | `quant=2` (`neural_lm.bin` 转定点) | `quant=4` (`w8a8` 原生) |
   |---|---:|---:|---:|---:|
   | `dev2000_b2_tech` 前 500 句（`--limit 500`） | `236/500 (47.20%)` | **`284/500 (56.80%)`** | **`284/500 (56.80%, 0.00pp)`** | `283/500 (56.60%, -0.20pp)` |
   | `dev2000_b2_tech` 全量 2,000 句 | `853/2000 (42.65%)` | `1054/2000 (52.70%)` | `1052/2000 (52.60%, -0.10pp)` | `1051/2000 (52.55%, -0.15pp)` |
   | `b500_b2_tech` 离线重排 500 句 | `330/500 (66.00%)` | `390/500 (78.00%)` | `389/500 (77.80%, -0.20pp)` | **`390/500 (78.00%, 0.00pp)`** |
   | `sentence_blind_eval` / `corpus_invert` 端到端 500 句 | — | `390/500 (78.00%)` | `389/500 (77.80%)`, `1-CER 96.2%` | `390/500 (78.00%)`, `char_acc 96.22%` |

   结论：`dev2000[:500]` 与 FP32 精确持平（`284/500`, 0.00pp），`dev2000` 全量与 `b500` 全量均与 B-0 模拟结论严密吻合，**不存在隐性退化**。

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

- 第 1 项（284 口径）**已澄清闭环**（为 `dev2000[:500]` 口径，与 FP32 `284/500` 持平，零退化），可正式进入 S1-3；
- 第 2 项（生产模型替换）可与 S1-3 并行决策，不阻塞；
- 第 3 项（engine 零浮点校验）建议在 S1-6 宿主接入前补齐，因为届时 engine 的推理路径会真正进入生产二进制。
