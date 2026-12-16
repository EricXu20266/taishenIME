# `lm-eval` — 召回漏斗与上下文评测 SPEC

> 状态：v1（2026-12-08）
> 定位：`lm-context` 与 `lm-routes` 两份方案的**共同前置**。先把「错在召回还是错在排序」「上文到底有没有用」测清楚，再决定投入方向。
> 取代：`lm-context` §4.3 D3 / §6 M1（手写 160 条上下文用例 → 改为语料自动生成）；修正 `lm-routes` §2.3 的数据引用。

---

## 一、背景与事实修正

### 1.1 `lm-routes` §2.3 引用错误

`ENGINE_ROADMAP_2026-11-28.md` 中 63.2% / 74.3% / 98.3% 是 **Top-1 命中率**，不是召回率。且该数据是 2026-11-28 旧引擎、未启用神经 LM 的基线，已过时。

### 1.2 现网真实漏斗（S1-7 定点内核实测，`sentence-blind-500`）

`sentence-blind-500` 整句（450 全拼 + 50 混拼），取前 20 候选（与 `corpus_invert` 同口径）：

| 名次 | 条数 | 占比 |
|---|---:|---:|
| rank 1 | 389 | 77.8% |
| rank 2 | 45 | 9.0% |
| rank 3 | 5 | 1.0% |
| rank 4–9 | 13 | 2.6% |
| rank 10–20 | 1 | 0.2% |
| 未进前 20（miss） | 47 | 9.4% |

> 注：`tools/baseline/2026-12/corpus_invert.json` 存留的是 S1-2 零浮点定点化前的浮点快照（390 / 44 / 6 / 1 / miss 59）；S1-6/S1-7 现行定点内核实测为上表（`Oracle@20 = 453/500 = 90.6%`，`1-CER = 96.14%`）。

结论：22.2% 的失败里，**12.8pp 是池内排序问题（其中 9.0pp 集中在第 2 名）**，9.4pp 是召回/截断问题。两者量级相当，不存在「召回封顶 63.2%」。

### 1.3 S1-6 迁移后的评测断层

S1-6（`9820c0d`）退役旧 `engine/` 时删除了 `sentence_blind_eval`、`dump_disc_pool`、`bench_neural_lm`、`corpus_eval` 等评测工具。新 runtime 只剩 `exam`（断言式）与 `corpus_invert`（CI 门禁）。当前**没有**能做以下事情的工具：

- 按分域输出 Top-1/3/5/Oracle 与 1-CER；
- 注入上文后评测；
- 同一进程内做「有上文 vs 无上文」配对显著性检验。

---

## 二、目标与非目标

**目标**

1. E0：在新 runtime 上恢复整句评测器 `sentence_eval`，输出分域漏斗，并支持通过 `TAISHEN_TUNING` 放大 beam / 重排池来拆分 miss 的成因。
2. E1：从语料自动生成上下文评测集（千条级），按目标长度分「短（1–2 音节）」「长（≥3 音节）」两档。
3. E2：同进程配对评测「有上文 / 无上文」，输出 McNemar `b/c` 与精确 p 值。

**非目标**

- 不改任何引擎行为、不改默认 `tuning`、不改公共头文件或 `core` 公共 API。
- 不触碰封板集 `blind-2000`（G3 只允许单次封板评测）。
- 评测数据（`dev_records.jsonl` 派生物）不入库，只入库生成脚本。

---

## 三、设计

### 3.1 E0：`crates/runtime/examples/sentence_eval.rs`

**输入格式**（兼容 `sentence-blind-500.tsv` / `dev-2000.tsv`）：

```
id<TAB>category<TAB>pinyin<TAB>expected[<TAB>ctx]
```

第 5 列可选，缺省 = 无上文。`#` 开头为注释。

**单条评测流程**（与 `exam` / `corpus_invert` 同路径）：

1. `create_session` → 配置与 `exam` 一致（`FUZZY_ALL_FLAGS`、补全开）。
2. 预热 `process_key('a')` + `reset`。
3. 若有上文：`step_event(SurroundingSync { before: ctx, after: "" })`。
4. 逐键 `process_key`，取 `session_all_candidates` 前 `--top N`（默认 20）。

**输出指标**（按 category + 全拼 / 简拼子集 + TOTAL）：

| 列 | 含义 |
|---|---|
| T1 / T3 / T5 | 期望文本位于前 1 / 3 / 5 |
| Oracle@N | 期望文本位于前 N（召回） |
| T1\|Oracle | T1 / Oracle（池内排序准确率） |
| 1-CER | 首候选字符级准确率 |
| p50 / p99 | 单条逐键总耗时 |

**miss 成因拆分**（不改代码，只换 tuning）：

| 档 | `neural_beam_width` | `neural_rerank_top_n` | 解释 |
|---|---:|---:|---|
| base | 12 | 16 | 现网 |
| wide | 64 | 64 | 钳制上限 |

wide 档 Oracle 的增量 = 被 beam / 池截断的召回损失；wide 档仍 miss 的部分 = 词库缺词或切分不可达（路线 C 的靶点）。

**参数**：`--file`、`--top N`、`--category`、`--no-ctx`（忽略第 5 列）、`--paired`（见 3.3）、`--dump-cases <tsv>`。

### 3.2 E1：`tools/eval/build_context_cases.py`

**来源**：`tmp/lm_g3_eval/dev_records.jsonl`（dev-2000 的带词边界注音记录，`segments` 字段形如 `我(wo) | 的(de) | 可以(ke'yi)`）。只取 `abbrev_kind == "full"`，不碰 blind 集。

**切分规则**：在词边界 `k` 处取 `上文 = segs[:k]`（长度 ≥ 2 字，满足 LM 门控要求）：

- 短目标（`ctx_short:<原分域>`）：取词边界 `k` 后的单个 1–2 音节标准词块 `segs[k]`（涵盖句中高频同音虚词与双字实词，模拟逐词输入，避免仅取句末语气词造成的分布偏斜）；
- 长目标（`ctx_long:<原分域>`）：取词边界 `k` 后的 3–12 音节剩余片段 `segs[k:]`（模拟已上屏前文后续写整句/从句）；
- 目标拼音 = 目标各段拼音去 `'` 后拼接；
- 每句至多取 1 个短目标 + 1 个长目标，切点分别由 `blake2b(case_id + ":short")` / `blake2b(case_id + ":long")` 确定性选择，重复运行逐字节可复现。

**输出**：`tmp/lm_context_eval/context-dev.tsv`（5 列格式），附 `context-dev.manifest.json`（源文件相对路径与 SHA256、总条数、音节直方图、分域计数、输出 SHA256）。

### 3.3 E2：配对评测

`--paired` 时对每条用例跑两次（有上文 / 无上文），统计：

- `b` = 有上文对、无上文错；`c` = 有上文错、无上文对；
- McNemar 精确二项检验双侧 p 值；
- 分档（短 / 长）与分域分别输出。

这是判断「上下文值不值得投入」的直接依据，对应 `lm-routes` §9.1 的 `I(c*; ctx)`，但用可复现的离线语料代替用户日志。

---

## 四、里程碑与验收

| 里程碑 | 产出 | 判据 |
|---|---|---|
| E0 | `sentence_eval.rs` | 跑 `sentence-blind-500` 的 T1 / `1-CER` 与 S1-7 `corpus_invert` 实测精确一致（77.8%，389/500；`1-CER = 96.14%`；`Oracle@20 = 90.6%`，453/500） |
| E1 | `build_context_cases.py` + 生成集 | ≥ 1500 条；短 / 长两档各 ≥ 500；同一输入两次生成逐字节一致 |
| E2 | `--paired` 报告 | 输出 b/c/p；**任何结论以 p < 0.05 为准** |
| R | `docs/modules/lm-eval/reports/20261208-baseline.md` | 含 blind-500 base/wide 漏斗、dev-2000 漏斗、上下文配对结果 |

**护栏**：本 SPEC 只新增 example 与脚本，`cargo test --workspace` 与 `exam` 结果不得变化。

---

## 五、结果将如何决定后续路线

| 观测 | 含义 | 下一步 |
|---|---|---|
| wide 档 Oracle 显著上升 | beam / 池截断在丢召回 | 先调 beam / 池（`lm-context` A2/A3），零模型成本 |
| wide 档仍大量 miss | 词库缺词 / 切分不可达 | 路线 C（`taishen-dict` 词库扩充） |
| rank 2 占比高 | 前两名判别不足 | 判别式排序 / LM 微调（`lm-routes` 路线 B 的轻量形态） |
| 长目标 ctx 配对显著为正 | 上文对整句有效 | `lm-context` A1 扫上下文长度 |
| 短目标 ctx 配对 ≈ 0 | 短输入没吃到 LM | 新增「短输入词条候选 LM 重排」路径（`MIN_SYLLABLES=3` 与 2 音节兜底均不带 `neural_ctx`） |
