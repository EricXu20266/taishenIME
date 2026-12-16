# 目标函数规格（S3-5 · `objective.toml`）

> 唯一配置真源：`crates/schema/objective.toml`
> 消费库：`crates/objective`（`std`，仅依赖 `serde` + `toml`；`examples/report.rs` 作为可执行汇报入口）
> 下游复核与优化：S3-4 反事实门禁（`GatedUpgrade`）与慢脑 v0 坐标下降优化器必须直接复用本规格与 `crates/objective` 类型，禁止私自定义口径或硬编码兜底权重。

---

## 1. 综合目标值语义（统一优化方向）

目标函数定义为**无量纲加权损失（越低越好，lower is better）**，以便 S3-4 优化器直接执行最小化：

- **三项齐全模式（S3-4 跨权重优化）**：

  `total = w_kspc * kspc_norm + w_regret * regret + w_stability * (1.0 - stability)`

- **单次运行缺省 `stability` 模式（S3-5 阶段）**：
  当不存在相邻两次权重配置的对比快照时，`Metrics.stability` 必须为 `None`（**严禁填入 0.0 或 1.0 伪造值**）。计分时剔除 `stability` 项，并将剩余权重按 `active = w_kspc + w_regret` 重新归一：

  `eff_w_kspc = w_kspc / (w_kspc + w_regret)`
  `eff_w_regret = w_regret / (w_kspc + w_regret)`
  `total = eff_w_kspc * kspc_norm + eff_w_regret * regret`

  在 §10.2 默认权重（`0.50 / 0.30 / 0.20`）下，`eff_w_kspc = 0.625`、`eff_w_regret = 0.375`、`eff_w_stability = 0.0`。

- **分解输出（硬要求）**：`Objective::score` 必须返回 `ScoreBreakdown`，包含 `total`、`kspc_term`、`regret_term`、`stability_term: Option<f64>` 以及实际生效权重，避免总分掩盖单项退化。

---

## 2. 三项指标与硬约束的精确口径

### 2.1 `kspc`（每字按键数，默认权重 `0.50`，越低越好）

- **数据来源**：`corpus_invert` 产出的三组指标 `full_pinyin.kspc`、`typo_injected.kspc`、`article_words.kspc`（冻结基线位于 `tools/baseline/2026-12/corpus_invert.json`）。
- **组间聚合**：三组等权算术均值：

  `raw_kspc = (kspc_full_pinyin + kspc_typo_injected + kspc_article_words) / 3.0`

  采用三组等权均值而非样本数加权，避免 `article_words`（69 样本）被 `full_pinyin` + `typo_injected`（共 1,000 样本）稀释至 6.5%。
- **归一化**：除以冻结基线的三组均值（`2026-12` 冻结基线为 `(3.089 + 3.089 + 2.719) / 3 ≈ 2.965667`）：

  `kspc_norm = raw_kspc / baseline_raw_kspc`

  基线自身恒为 `1.000000`；KSPC 降低 5% 对应 `0.95`，升高 5% 对应 `1.05`。
- **贡献项**：`kspc_term = eff_w_kspc * kspc_norm`。

### 2.2 `regret`（遗憾率，默认权重 `0.30`，越低越好）

- **数据来源**：`corpus_invert` 产出三组的 `rank_distribution` 与 `samples`。
- **分桶代价权重**（配置于 `crates/schema/objective.toml` `[metrics]`，拒绝代码中私自硬编码）：
  - `rank_1`：固定 `0.0`（首选直接空格上屏，零遗憾）
  - `rank_2`：`regret_rank2_weight = 1.0`（次选额外顺位代价 1）
  - `rank_3`：`regret_rank3_weight = 2.0`（第三顺位额外代价 2）
  - `rank_4_9`：`regret_rank4_9_weight = 9.0`（合并桶取顺位保守上界 9，避免低估长尾选词代价）
  - `rank_10_plus`：`regret_rank10_plus_weight = 10.0`（第 2 页及以后，严格不低于第 1 页上界 9）
  - `miss`：`regret_miss_weight = 12.0`（未进前 20 候选，严格高于全部命中桶，同时作为归一化上界分母）
- **单组遗憾率**（无量纲，严格落于 `[0.0, 1.0]`）：

  `regret_g = sum(count[b] * weight[b]) / (samples_g * regret_miss_weight)`

  全部命中 `rank_1` 时为 `0.0`，全部 `miss` 时为 `1.0`。若 `samples_g == 0`、各桶计数之和不等于 `samples_g` 或出现未知桶名，直接报错拒收。
- **组间聚合**：与 `kspc` 同口径，取三组等权算术均值：

  `regret = (regret_full_pinyin + regret_typo_injected + regret_article_words) / 3.0`

- **为何取 `[0, 1]` 绝对遗憾率而非除以基线遗憾率**：遗憾率本身已是无量纲 `[0, 1]` 比例，与 `kspc_norm (~1.0)` 和 `1.0 - stability ∈ [0, 1]` 同处 `O(1)` 量级；既保留绝对可解释性，也避免在完美测试集（基线遗憾率为 0）上发生除零。
- **贡献项**：`regret_term = eff_w_regret * regret`。

### 2.3 `stability`（位置稳定性，默认权重 `0.20`，`1.0` = 完全稳定）

- **数据来源（S3-4 启用）**：同一有序输入集合 `Q = (q_1, ..., q_N)`（`N >= 1`，来自 S3-3 本地 EventLog 回放集合与语料反演输入）在相邻两次权重配置 `(W_{t-1}, W_t)` 下的首选（top-1）候选序列 `prev_top1` 与 `next_top1`。
- **计算公式**：

  `stability(W_{t-1}, W_t) = count(prev_top1[i] == next_top1[i]) / N ∈ [0.0, 1.0]`

  若输入集为空或长度不等，直接返回错误。
- **损失化转换**：因 `stability` 越高越好，而目标函数为损失最小化，计分时转为不稳定度 `1.0 - stability`：

  `stability_term = w_stability * (1.0 - stability)`

  完全稳定（`1.0`）时惩罚为 `0.0`；完全翻转（`0.0`）时惩罚为 `w_stability`。
- **S3-5 边界说明**：S3-5 只有单组权重配置，**无法计算真实的跨权重 `stability`**。本阶段仅完成公式实现与「同配置双次对比 = 1.0」单测/自检验证；真实跨权重对比在 S3-4（引入 `ranking_weights` 慢脑优化后）正式接入。在 S3-5 报告中，必须显式标记 `stability_status=excluded_in_s3_5`，不得填假值。

### 2.4 `exam_hard_constraint`（硬约束，恒为 `true`，不参与加权）

- `crates/schema/objective.toml` 中 `exam_hard_constraint` 必须显式存在且为 `true`；缺失或为 `false` 一律拒绝加载。
- 判定规则与 `tools/baseline/collect_baseline.py` 逐用例门禁保持完全一致：
  1. 解析自洽：`all > 0`、`pass <= all` 且 `all - pass == failed_cases.len()`；
  2. 通过数不低于冻结基线（`2026-12` 为 `291/296`）；
  3. 逐用例零新增失败：`current.failed_cases \ baseline.failed_cases == ∅`。
- 任一条件不满足即判定整体 `FAIL`，不与加权总分做任何折中。

---

## 3. 配置校验不变量（Rust + Python 双端强制）

1. **运行时读取**：禁止 `include_str!` / `include_bytes!`，修改 `crates/schema/objective.toml` 后无需重新编译即生效。
2. **拒绝兜底默认值**：文件缺失直接报错并输出期望路径，不回落内置权重。
3. **严格模式**：根表、`[objective]`、`[metrics]` 均启用 `deny_unknown_fields`，任何拼写错误或多余键直接失败。
4. **数值约束**：`kspc`、`regret`、`stability` 均有限（拒绝 `NaN`/`inf`）、非负且三项之和满足 `|sum - 1.0| <= 1e-6`。
5. **硬约束不可关闭**：`exam_hard_constraint` 必须显式为 `true`。
6. **分桶权重单调性**：`[metrics]` 内 5 个分桶权重均有限且满足 `0.0 <= rank2 <= rank3 <= rank4_9 <= rank10_plus < miss`（且 `miss > 0.0`），4 条 `*_description` 非空。
