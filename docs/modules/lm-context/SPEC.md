# `lm-context` — 神经 LM 上下文层增强 SPEC

> 状态：草案 v1（2026-12-08）
> 目标：把神经 LM 从「末端重排器」推进为「可调的先验层」，并用数据决定上下文长度、召回池、输入门槛的最优档位。
> 非目标：不改模型训练目标、不做开放式文本生成、不跨标点。

---

## 一、现状事实（已核对代码）

| 项 | 现状 | 位置 |

|---|---|---|
| 模型 | 字级自回归 Transformer，封闭汉字词表 V≈7396，d=256 / L=2，W8A8 定点 ≈3.9MB | `crates/runtime/src/neural_lm.rs:60`、`crates/rescore` |
| 序列构造 | `BOS + 上文 + 候选前缀`，自回归算 `P(候选 \| 上文)` | `neural_lm.rs:1849-1852` |
| 上文来源 | `EditState.rolling_cjk`（容量 32 字），经 `sanitize_neural_context` 截到 16 字，遇非汉字立即断开 | `crates/core/src/pipeline.rs:782-810`、`crates/core/src/sentence.rs:87-105` |
| 参与位置 | 整句解码**完成后**，对 top16 候选加权（权重 1.2）重排 | `crates/core/src/sentence.rs:348-357`、`674-726` |
| 触发门槛 | 纯声母/全拼 ≥4 字母；混拼 ≥5 字母；且输入全为 ascii 小写 | `crates/core/src/sentence.rs:280-290` |
| 重排池 | `pool_limit = limit.max(16)`，池外候选不可救 | `sentence.rs:309-313` |
| 实测耗时 | 冷 trie 7.7ms / p99 13.3ms；增量 LRU 0.95ms / p99 3.4ms；单键峰值 7.3ms | `docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` S1-2 |
| 参数外置 | `tuning.json` → `Tuning` → `DecodeOptions`（`#![no_std]`，参与确定性哈希） → `SentenceTuning` | `crates/runtime/src/tuning.rs`、`crates/core/src/memory.rs:66-68,152-154`、`pipeline.rs:162` |
| exam 现状 | 只逐键 `process_key`，不注入任何上文 | `crates/runtime/examples/exam.rs:424-456` |

结论：LM 已经在用上下文，但只用在最末端、最长 16 字、且短输入完全不参与。

---

## 二、三个缺口

1. **短输入不进 LM**——`hao` / `shi` / `you` / `zai`（3 字母）被门槛 4 挡住，这些恰是上下文最该起作用的高频词。
2. **重排池只有 16 条**——正确候选不在池内时，LM 精度再高也无解。
3. **上下文只进末端**——召回、切分、边权计算全在 LM 之前完成，前文对「生成阶段」零影响。

缺口 1、2 是参数问题；缺口 3 是结构问题，需要新增前置打分通道。

---

## 三、目标与非目标

**目标**

- 上下文长度、输入门槛、重排池、beam 全部变成可调参数，改档不重编。
- 建立上下文敏感评测语料，能量化「有上下文 vs 无上下文」的差异。
- 用统一口径（命中率 / 延迟 / 不退化）扫出最优档位。
- 在参数调优触及天花板时，提供先验前置通道（D4），由数据决定是否启用。

**非目标**

- 不做跨标点上下文。训练语料按非汉字切块采样（`tools/lm_train/prepare_corpus.py:187`），模型从未见过句间条件。
- 不做词级词表与重训。词表扩容会带动 `log_Z` 成本与黄金向量重跑，属于独立立项。
- 不做开放式生成。输入法输出必须确定性可复现（N5 逐位一致），正确答案在用户脑子里。

---

## 四、设计

### 4.1 D1：上下文长度参数化

**现状**：`MAX_NEURAL_CONTEXT_CHARS = 16` 在 `sentence.rs:84` 与 `neural_lm.rs:63` 各写一份，`sanitize` 有两份等价实现（`sentence.rs:87` / `neural_lm.rs:105`）。

**方案**

- 新增参数 `neural_context_chars`，默认 16，钳制 `0..=32`（`ROLLING_CJK_CAPACITY = 32`，`protocol/src/generated_protocol.rs:11`）。
- 上限由序列预算二次约束：`1 + ctx + 候选长 ≤ max_seq_len(64)`，运行期取 `min(param, 63 - cand_len)`，不足时按需收缩，不触发左截断。
- `sanitize` 收敛为单一实现（`crates/core/src/sentence.rs`），`neural_lm::sanitize_context` 改为转发，消除双份常量。
- 新增字段必须写入 `DecodeOptions::hash`（`memory.rs:152-154`），否则缓存失效判断错误、确定性哈希漂移。

**为什么封顶 32 而不更大**：`rolling_cjk` 只有 32 槽；再大需要改 `protocol` 常量与 IPC 契约，收益未证明前不动。

### 4.2 D2：输入门槛参数化

**现状**：`sentence.rs:280-284` 硬编码 `min_len = 4`（纯声母/全拼）或 `5`（混拼）。

**方案**

- 新增 `neural_min_input_len`（默认 4，钳制 `2..=8`）与 `neural_min_input_len_mixed`（默认 5，钳制 `2..=8`）。
- 门槛降低会放大整句解码次数，必须同时观察 `lat_probe` 的 P99，超预算即回收。

**风险**：门槛降到 2 会让 `wo` / `ni` 这类输入走整句路径，候选池膨胀、噪声放大。允许开档，但默认值保持 4/5。

### 4.3 D3：评测语料扩展（前置，最高优先级）

**为什么必须先做**：现有 `tools/eval/exam-cases.tsv` 461 条全部是「拼音 → 期望词」，无上下文。没有上下文语料，D1/D2/D4 的收益无法验证，任何结论都是猜的。

**格式扩展**（向后兼容，新增可选第 5 列）

```
拼音<TAB>断言<TAB>范围<TAB>备注<TAB>ctx=前文文本
```

- 第 5 列缺失 → 行为不变（现有 461 条零改动）。
- 解析在 `exam.rs::load_cases`（`221-270`）增加一列，`Case` 增加 `ctx: String`。

**注入方式**（与真实宿主同路径）

```rust
host.step_event(sid, InputEvent::SurroundingSync {
    before: case.ctx.clone(),
    after: String::new(),
});
```

`step.rs:212-223` 会经 `sync_rolling_cjk_from_surrounding` 写入 `state.rolling_cjk`，后续 `process_key` 即带上下文。

**新分组**：`L6-context`，`level_of` 按首段取 `L6` 独立统计（`exam.rs:503-508` 已支持）。

**语料规模与覆盖**

| 类别 | 目标条数 | 说明 |
|---|---|---|
| 同音异词（前文决定） | 60 | 如 `他的/其它/它的`、`在/再`、`的/地/得` |
| 前文决定切分 | 40 | 同拼音串两种切分，前文只支持其一 |
| 标点后首词 | 20 | 验证「标点截断」的实际影响 |
| 负样本（应不受影响） | 40 | 防止先验过强误伤 |

断言沿用现有 DSL，不新增语法。

### 4.4 D4：先验前置（结构改动，v1 只做最后一列）

**动机**：末端重排只能在既定集合里选。前置打分能改变集合本身。

**接口**

```rust
// crates/dict/src/snapshot.rs，NeuralScorer 新增方法
fn score_next_chars(
    &self,
    context: &str,
    chars: &[char],
) -> Option<Vec<LogProb>>;
```

- 语义：给定上文，返回每个候选字作为「下一个字」的对数概率（`1/1024 nat`）。
- 实现：`GlobalNeuralScorer` → `NeuralLmSession`，复用现有 LRU（key = `PrefixKey(context)`），只让最后一个位置 `needs_output = true`。
- 成本：单位置前向，`V × d ≈ 1.9M` INT8 MAC，预期亚毫秒到 1ms 量级（待 M3 实测确认）。

**消费点（v1 范围）**

- 仅对「最后一列」的字候选加权：`char_graph`（`sentence.rs:1110`）构建该列节点时，按 `score += α · w · logprob` 调整边权。
- `α` 为新参数 `neural_prior_alpha`（毫分表示，默认 0 = 关闭），钳制 `0..=1000`。
- `w` 复用 `neural_lm_weight_milli`，避免新增第二个权重语义。

**门控（三条，缺一不注入）**

1. `α > 0` 且 `neural_lm_weight_milli > 0`；
2. 上文非空且长度 ≥ 2 字；
3. 分布熵低于阈值 `neural_prior_entropy_max`（默认 4.0 nat）——高熵说明模型没把握，注入只会加噪。

**双重计分规避（必须）**

先验与后验来自同一模型，同时全额加分等于算两遍。规则：

- `α > 0` 时，单音节候选只走先验，不走末端重排；
- 多音节整句仍走后验重排，不叠加先验。

### 4.5 参数与档位表

| 参数 | 键名 | 默认 | 钳制 | 新增 |
|---|---|---|---|---|
| 上下文长度 | `neural_context_chars` | 16 | 0..=32 | 是 |
| 输入门槛（全拼） | `neural_min_input_len` | 4 | 2..=8 | 是 |
| 输入门槛（混拼） | `neural_min_input_len_mixed` | 5 | 2..=8 | 是 |
| 先验强度 | `neural_prior_alpha` | 0 | 0..=1000 | 是 |
| 先验熵门 | `neural_prior_entropy_max` | 4.0 | 0.0..=12.0 | 是 |
| 重排池 | `neural_rerank_top_n` | 16 | 1..=64 | 否（已有） |
| beam | `neural_beam_width` | 12 | 4..=64 | 否（已有） |
| LM 权重 | `neural_lm_weight` | 1.2 | 0.0..=4.0 | 否（已有） |

**扫档阶段**

| 阶段 | 变量 | 档位 | 前置条件 |
|---|---|---|---|
| A1 | 上下文长度 | 0 / 8 / 16 / 24 / 32 | D1 完成 |
| A2 | 重排池 | 16 / 32 / 64 | 无 |
| A3 | beam | 12 / 24 / 48 | 无 |
| A4 | 门槛 | 4·5 / 3·4 / 2·3 | D2 完成 |
| A5 | 先验强度 | 0 / 300 / 600 / 1000 | D4 完成 |

A1–A4 用单变量法（OAT），每轮只动一个变量，其余保持默认。A5 在 A1–A4 收敛后进行。

---

## 五、数据模型

### 用例文件

`tools/eval/exam-context.tsv`（新建），格式同 `exam-cases.tsv` 加第 5 列。

```
[L6-context-同音异词]
tade	他的	3			ctx=我告诉过
```

### 跑分报告

`docs/modules/lm-context/reports/YYYYMMDD-<阶段>-<档位>.md`

必含字段：

| 字段 | 说明 |
|---|---|
| 档位配置 | 本轮 tuning.json 全量键值 |
| exam 通过 | 非缺陷组通过数 / 总数，与基线差 |
| context 命中 | 首候选命中数 / 总数，与基线差 |
| corpus_invert | 三组掉字率 / KSPC |
| 延迟 | `lat_probe` P50 / P99，单键峰值 |
| 确定性 | 5 进程候选哈希是否一致 |

---

## 六、实施里程碑

### M1 — 评测语料（前置，不可跳过）

- 改动：`tools/eval/exam-context.tsv`（新建）、`crates/runtime/examples/exam.rs`（解析第 5 列 + 注入 `SurroundingSync`）
- 验收：
  ```
  cargo run --release -p runtime --example exam -- --cases tools/eval/exam-context.tsv
  ```
  有 ctx 的用例与无 ctx 的用例结果出现可观测差异（新增或消失的 FAIL 都算差异）。
- 判据：至少 160 条，四类覆盖齐全；同一用例去掉 `ctx=` 后结果应变化，否则用例无效。

### M2 — 参数化

- 改动：`tuning.rs`（4 个新键 + 区间）、`core/src/memory.rs`（`DecodeOptions` 字段 + 哈希）、`core/src/sentence.rs`（消费参数、合并 sanitize）、`pipeline.rs`（转换）
- 验收：
  ```
  cargo test --workspace --release -- --test-threads=1
  ```
- 判据：默认档结果与现状**逐字节一致**（参数默认值不改变任何行为）；改 json 后行为变化可观测。

### M3 — 探针

- 改动：`crates/runtime/examples/lat_probe.rs` 加「单位置前向」一档
- 判据：P99 < 1ms（否则 D4 不上）

### M4 — 扫档

- 改动：无代码，只改 `tuning.json` + 跑分脚本
- 产出：A1–A4 四份报告
- 判据：给出每个变量的最优档与边际增益

### M5 — 先验前置（决策门）

- 进入条件：M4 显示参数调优已触及天花板（context 语料命中率提升 < 2pp）
- 改动：`dict/src/snapshot.rs`（trait 新方法）、`runtime/src/neural_lm.rs`（实现）、`core/src/sentence.rs`（消费）、`tuning.rs`（α 与熵门）
- 判据：相对 M4 最优档，context 命中率再提升 ≥ 3pp，且 P99 不超基线 1.1 倍

---

## 七、验收标准（全部通过才算完成）

| 项 | 判据 |
|---|---|
| 无回归 | `exam-cases.tsv` 非缺陷组 ≥ 279/292（v0.1.90 基线） |
| 有增益 | `exam-context.tsv` 首候选命中率相对默认档 +5pp |
| 召回不退化 | `corpus_invert` 三组掉字率 / KSPC 不劣于现状 |
| 延迟 | `lat_probe` 单键 P99 ≤ 8.9ms（基线 8.9ms × 1.1 上限内） |
| 确定性 | 5 进程候选哈希一致 |
| 零浮点 | `tools/check_rescore_no_float.py` 通过 |
| 结构门禁 | `tools/check_structure.ps1` 通过 |

---

## 八、风险与回退

| 风险 | 表现 | 处置 |
|---|---|---|
| 先验过强 | 低频正确词被压掉，exam 反向下滑 | `α` 默认 0，逐档放开；熵门限制生效面 |
| 双重计分 | 同模型算两遍，候选排序失真 | 4.4 节规则：单音节与整句二选一 |
| 长上下文 OOD | ctx 24/32 训练分布稀疏，效果反降 | 先用 24 试，32 作为对照档 |
| 门槛降低放大噪声 | 短输入候选膨胀 | 默认值不动，档位可回退 |
| 参数改档忘同步哈希 | 缓存命中错误、确定性哈希漂移 | 新增字段必须同时改 `memory.rs::hash`，由单测锁定 |

**回退路径**：所有行为改动都由 `tuning.json` 控制，默认值等价现状。代码回退按里程碑独立 revert，M1/M3 是纯增量，无回退成本。

---

## 九、待决问题

1. `exam-context.tsv` 的期望值由谁定？建议：先用现状 `exam` 输出 + 人工复核，避免把当前行为当标准答案。
2. 上下文长度最优点可能在 8 而非 16（近期信号权重更高）。A1 档位已验证覆盖。
3. D4 的单位置前向是否要缓存到 session 级（同一上文多次按键复用）？M3 探针后按实测决定。
