# A4a · LM 权重降档曲线（500 条双组 + 生产路径三组复核）

- 日期：2026-12-11
- 基线：`ce3022e`（sensitivity 多档支持）
- 目标：A4c 已证 `neural_lm_weight_milli` 降档双赢，本批确定最优档位并走生产加载路径验证。
- 结论：最优 800（原 1200，降 33%）。typo +2.73pp、full +0.24pp，article −0.74pp 统计不可区分。**候选已落 `tmp/candidate-lm800.toml`，生产配置未改，待确认。**

## 方法

`tools/weight_opt --bin sensitivity --offsets` 逐档扰动，两组各 500 条；再用 `corpus_invert` +
`TAISHEN_RANKING_WEIGHTS=tmp/candidate-lm800.toml` 走生产的 `tuning::parse_toml` 加载链复核三组全量。

## 完整曲线（500 条）

| 权重 | typo acc | Δtypo | full acc | Δfull |
|---:|---:|---:|---:|---:|
| 1200（基线） | 74.60 | — | 96.14 | — |
| 1100 | 75.89 | +1.29 | 96.29 | +0.15 |
| 1000 | 76.85 | +2.25 | 96.31 | +0.17 |
| 900 | 77.14 | +2.54 | 96.33 | +0.19 |
| **800** | **77.33** | **+2.73** | 96.38 | +0.24 |
| 700 | 77.28 | +2.68 | 96.36 | +0.22 |
| 600 | 77.25 | +2.65 | 96.45 | +0.31 |
| 500 | 77.12 | +2.52 | 96.31 | +0.17 |
| 400 | 76.97 | +2.37 | 96.15 | +0.01 |
| 300 | 76.83 | +2.23 | 95.96 | −0.18 |
| 200 | 76.31 | +1.71 | 95.65 | −0.49 |
| 100 | 75.91 | +1.31 | 95.14 | −1.00 |
| 0 | 74.32 | −0.28 | 94.12 | −2.02 |

三条读出：

1. **typo 峰在 800，full 峰在 600**，两者相差 0.08pp（噪声内）。400–1100 全是双赢区间，曲线平坦段宽，结论不依赖单点。
2. **降到 0 时两组都退化**（typo −0.28、full −2.02）→ 神经 LM 重排本身有正贡献。这排除了「模型无用」的解释，问题是**权重标定过高**，不是模型没价值。
3. 原值 1200 高估约 33%。

## 生产路径三组复核（`corpus_invert`）

| 组 | 样本 | 基线 | 800 | Δ | 基线 CI95 | 判据 |
|---|---:|---:|---:|---:|---|---|
| full_pinyin | 500 | 96.14 | 96.38 | +0.24 | [95.27, 96.92] | PASS |
| typo_injected | 500 | 74.60 | 77.33 | +2.73 | [72.84, 76.44] | PASS（CI 不重叠） |
| article_words | 69 | 72.59 | 71.85 | −0.74 | [61.86, 82.31] | PASS（区间内） |

`corpus_invert` 的 `check_against_baseline` 判据为 `cand >= base.ci95[0]`，三组均通过。

### article 组 −0.74pp 的精确归因

rank 分布对比：

| 桶 | 基线 | 800 |
|---|---:|---:|
| miss | 1 | 0 |
| rank_1 | 45 | 45 |
| rank_2 | 9 | 9 |
| rank_3 | 4 | 5 |
| rank_4_9 | 4 | 4 |
| rank_10_plus | 6 | 6 |

唯一变化：1 个样本从 miss 升到 rank_3。候选出现了，但 top1 的字编辑距离变大，字准确率因此降 0.74pp。

69 个样本下单个样本值 ±1.45pp。准确表述：**单样本级别的负向信号，样本量不足以判定系统性退化**。不能归类为噪声而忽略，也不能据此否决。

## 工具缺陷（需后续修）

`sensitivity` 只支持 `full_pinyin` / `typo_injected` 两种 `EvalMode`，**不覆盖 `article_words`**。本次是事后用 `corpus_invert` 补跑的。若不补，后续任何优化都会漏掉 article 组——这正是 A2b 的失败模式（判据只覆盖部分语料）在同一工具上的复现。

两处应改：
1. `EvalMode` 增加 `ArticleWords`（读 `article-real-2026-11-19.json`），或让 sensitivity 直接接 `eval::run_full_corpus` 的三组口径。
2. 优化器的 objective 与门禁统一为三组联合，避免「A 组过了 B 组退化」。

## 结论与待确认事项

**候选**：`neural_lm_weight_milli` 1200 → 800，其余 18 个字段保持基线。文件 `tmp/candidate-lm800.toml`（962B，可被 `parse_toml` 零告警解析）。

**未做的事情**：`crates/schema/ranking_weights.toml` **未改**。理由：生产权重影响所有用户可感知结果，属方向性变更；article 组只有 69 样本，负向信号虽不显著但存在，证据链不足以单方面落盘。

**待确认**：
1. 是否接受 800 落盘（换取 typo +2.73pp、full +0.24pp，承担 article 可能的小幅退化）。
2. 或先扩 article 语料（69 → 数百词）再复核一轮。
3. 或先补 sensitivity 的 article 模式与三组联合门禁，再重新评估。

## 产物

- `tmp/sens-typo-500-lmcurve.json`、`tmp/sens-typo-500-lmcurve2.json`（typo 曲线原始数据）
- `tmp/sens-full-500-lmcurve.json`、`tmp/sens-full-500-lmcurve2.json`（full 曲线原始数据）
- `tmp/candidate-lm800.toml`（候选）
- `tmp/corpus-lm800.json`（生产路径三组复核结果）
- 代码：`ce3022e`（`--offsets` 多档扫描）
