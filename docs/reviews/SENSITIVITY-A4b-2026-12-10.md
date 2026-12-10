# A4b · 权重敏感度扫描（typo 组）

- 日期：2026-12-10
- 基线：`db74911`（A3 否决 1300 之后）
- 目的：A2b 发现 15 个可注入 tunable 字段里只有 `neural_lm_weight_milli` 在 100 条全拼子集上有梯度。本次回答两件事——错拼组是否同样只有 1 个有梯度；A4a 的坐标下降该搜哪几个字段。
- 结论：**typo 组有 4 个字段有梯度，且 `neural_lm_weight_milli` 的方向与全拼组完全相反**。

## 方法

新增两个能力（`tools/weight_opt`）：

1. `EvalMode { FullPinyin, TypoInjected }` + `load_cases_with_mode`：错拼模式按 `raw.lines().enumerate()` 的**原始行号**作种子调用 `eval::inject_typo`，与 `eval::run_full_corpus` 的 `typo_injected` 同口径（单测 `typo_mode_uses_raw_line_index_as_seed` 锁定）。
2. `CorpusEvaluator::with_mode` + `evaluate_metrics`（返回 acc / kspc / objective 三项）+ 新 bin `sensitivity`：对每个「tunable 且可经 `DecodeOptions` 注入」的字段做 ±1 step 扰动，报三项 delta。

跳过 `UNMAPPED_TUNABLE_FIELDS` 的 11 个死旋钮（无 `DecodeOptions` 承载，扰动不改评测结果）。

语料：`tools/eval/sentence-blind-500.tsv` 前 100 条，typo 组基线 78.38%（全量 500 条同期为 74.60%，子集偏乐观约 3.8pp）。

### 工具自检（全拼组 3 字段）

| 字段 | ±1 step | Δacc | Δscore_q20 |
|---|---|---:|---:|
| `neural_lm_weight_milli` | ±100 | +0.09 / −0.10 | +944 / −1049 |
| `edit_cost_q20` | ±524288 | 0 / 0 | 0 / 0 |
| `two_char_strong_score_q20` | ±524288 | 0 / 0 | 0 / 0 |

与 A2b 的坐标下降结论逐项一致（1300 得 +944），工具口径可信。

## typo 组结果（15 字段 × 2 方向，32 次评测，12.8 分钟）

### 有梯度（4 个）

| 字段 | Δstep | acc | Δacc | Δscore_q20 |
|---|---:|---:|---:|---:|
| `neural_lm_weight_milli` | +100 | 75.39% | **−2.99** | −31353 |
| `neural_lm_weight_milli` | −100 | 79.15% | **+0.77** | +8074 |
| `neural_sentence_lm_floor_q20` | +524288 | 75.29% | **−3.09** | −32401 |
| `neural_sentence_lm_floor_q20` | −524288 | 79.15% | **+0.77** | +8074 |
| `edit_cost_q20` | +524288 | 77.61% | **−0.77** | −8074 |
| `edit_cost_q20` | −524288 | 78.47% | **+0.09** | +944 |
| `abbrev_penalty_q20` | +262144 | 78.28% | **−0.10** | −1049 |
| `abbrev_penalty_q20` | −262144 | 78.38% | 0.00 | 0 |

### 零梯度（11 个）

`bigram_min_count`、`context_builtin_weight`、`context_weight_cap`、`credible_exact_freq`、`low_freq_cutoff`、`low_freq_penalty_q20`、`sentence_abbrev_delta_limit_q20`、`sentence_delta_limit_q20`、`sentence_lm_floor_q20`、`two_char_margin_score_q20`、`two_char_strong_score_q20`。

## 三个关键发现

### 一、`neural_lm_weight_milli` 的方向在两组之间反转

| 组 | +100 | −100 |
|---|---:|---:|
| full_pinyin 100 条 | +0.09pp | −0.10pp |
| typo_injected 100 条 | **−2.99pp** | **+0.77pp** |

A2b 把权重从 1200 提到 1300；A3 在全量 500 条上测到 typo 组 −2.46pp。本次在 100 条子集上独立复现出同一方向，幅度更大（−2.99），说明 A3 的否决不是噪声。

机制解释（与 A3 一致）：LM 重排在错拼输入上更容易被误导——错拼串的候选池本身偏离正确词，提高 LM 权重会把「语言上更像但字面更远」的候选顶上去。全拼场景刚好相反，LM 权重提升有帮助。

### 二、`neural_sentence_lm_floor_q20` 与 LM 权重同效

`neural_sentence_lm_floor_q20` 降一档（−524288）与 `neural_lm_weight_milli` 降一档（−100）产出**完全相同**的 acc（79.15%）与 score（492831）。两者作用于同一条神经重排路径，优化时应视为一个自由度的两种表达，避免重复搜索。

### 三、kspc 在 100 条子集上恒为 3.215

32 次扰动里 kspc 无一变化，即使 acc 波动 3pp。原因是排名变化都发生在前 9 位以内（`rank_1..rank_9` 都是 `key_count + 1`），只有跌到第 10 位及以后或 miss 才会增加键击。

推论：**当前 objective（acc 主导 + kspc/10 惩罚）在 100 条子集上等价于纯 acc 目标**，kspc 项没有区分度。A4a 若要 kspc 起作用，语料必须包含退化严重到掉出前 9 的样本，否则这一项只是恒定偏移。

## 对 A4a 的直接影响

1. **搜索空间从 15 收窄到 4**：`neural_lm_weight_milli`、`neural_sentence_lm_floor_q20`（与前者同效，二选一）、`edit_cost_q20`、`abbrev_penalty_q20`。其余 11 个字段在两组都零梯度，继续扰动只是烧预算。
2. **objective 必须双组联合**：只用 full_pinyin 会选出有害方向（A3 已实测）。建议 `0.5 × acc_full + 0.5 × acc_typo`，并保留「任一组不退化超过阈值」的硬门禁。
3. **存在真实的权衡**：降 LM 权重是 typo +0.77pp / full −0.10pp。这不是 bug，是两条路径的固有冲突。要不要接受取决于产品取向——取决于真实用户错拼比例，A4a 必须先给数据再定阈值。
4. **单次评测预算**：full 100 ≈ 21.6s、typo 100 ≈ 24s，双组约 46s。4 字段 × 2 方向 + 双组 ≈ 8 次 × 46s ≈ 6 分钟，一轮可在 10 分钟内跑完。

## 500 条全量复核（A4c）

用同一工具在 500 条全量上复跑 4 个有梯度字段，两组各 9 次评测（typo 1263s / full 1017s）。

### typo 500 条（基线 74.60%，与 A3 逐位一致）

| 字段 | Δstep | Δacc | Δscore_q20 |
|---|---:|---:|---:|
| `neural_lm_weight_milli` | −100 | **+1.29** | +13526 |
| `neural_lm_weight_milli` | +100 | −2.46 | −25795 |
| `neural_sentence_lm_floor_q20` | −524288 | **+1.31** | +13736 |
| `neural_sentence_lm_floor_q20` | +524288 | −1.74 | −18246 |
| `abbrev_penalty_q20` | −262144 | +0.26 | +2726 |
| `abbrev_penalty_q20` | +262144 | 0.00 | 0 |
| `edit_cost_q20` | −524288 | +0.05 | +524 |
| `edit_cost_q20` | +524288 | −0.30 | −3146 |

### full 500 条（基线 96.14%，与 A3 一致）

| 字段 | Δstep | Δacc | Δscore_q20 |
|---|---:|---:|---:|
| `neural_lm_weight_milli` | −100 | **+0.15** | +1573 |
| `neural_lm_weight_milli` | +100 | +0.10 | +1049 |
| `neural_sentence_lm_floor_q20` | −524288 | +0.15 | +1573 |
| `neural_sentence_lm_floor_q20` | +524288 | 0.00 | 0 |
| 其余 3 个字段 | 双向 | 0.00 | 0 |

### 三条修正

1. **100 条子集把 `neural_lm_weight_milli` 的方向判反了**：−100 在 100 条 full 上是 −0.10pp，在 500 条 full 上是 +0.15pp。A2b 的提权决策建立在被噪声掩盖的子集梯度上。
2. **双赢点存在**：降一档在两组同时改善（full +0.15 / typo +1.29）。A4b 报告里的「零和冲突」结论被 500 条数据推翻，该结论仅在小样本上成立。
3. **交叉验证**：`+100` 在 typo 上 −2.46，与 A3 复核 1300 的测量逐位相同。

### 对 A4a 的修正

- objective 仍应双组联合，但门禁可直接用「两组各自不退化」——双赢点存在，不需要为 typo 牺牲 full。
- 字段收窄到 `neural_lm_weight_milli` 一个（与 `neural_sentence_lm_floor_q20` 同效，二选一）。
- 需要扫描多档（−100/−200/−300/−400）找拐点，单步 ±1 只能证明方向。

## 限制

- 只扫 ±1 step，梯度可能存在但被整数量化吃掉（`sentence_delta_limit_q20` 等大 step 字段，±1 可能跨过整段无变化区间）。
- 语料只有 100 条，统计噪声约 ±1pp；`abbrev_penalty_q20` 的 −0.10pp 与 `edit_cost_q20` 的 +0.09pp 都接近噪声下限，需在 500 条上复核才可作结论。
- typo 组的错拼是 `inject_typo` 规则生成（相邻键替换、每串 1 个），不代表真实用户错拼分布。

## 产物

- `tools/weight_opt/src/lib.rs`：`EvalMode`、`load_cases_with_mode`、`CorpusEvaluator::with_mode`、`evaluate_metrics`、3 单测
- `tools/weight_opt/src/bin/sensitivity.rs`：扫描入口
- `tools/weight_opt/Cargo.toml`：`serde_json`
- `tmp/sens-typo-a.json` / `tmp/sens-typo-b.json` / `tmp/sens-full-selftest.json`：原始报告（未入库）
- 门禁：`cargo test -p weight_opt --release` 21 passed；clippy 0 warning；fmt 0 diff
