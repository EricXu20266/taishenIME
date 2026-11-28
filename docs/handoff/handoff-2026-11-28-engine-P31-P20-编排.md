# 编排表 · 引擎 P3.1 + P2.0（2026-11-28）

> 上游文档：[ENGINE_ROADMAP_2026-11-28.md](../engine/ENGINE_ROADMAP_2026-11-28.md)（P3 门禁已于同日修订）
> 基线：[docs/baseline/v0.1.96-corpus/baseline.md](../baseline/v0.1.96-corpus/baseline.md)
> 编排会话：本会话。只做分配 / 状态确认 / 集成验证，不读工作会话 diff。

## 一、为什么这样拆

路线图 P3（输入模型连续化）与 P2（特征出口）在**文件层面**不重叠，但**共享同一工作区**：

- E31 改 `sentence.rs` 会立刻影响 E20 的编译结果；
- E20 若跑 `corpus_eval` 比对基线，数字会被 E31 的未完成改动污染。

因此第一轮只派 2 批，且把 P2 切成**零行为变化、不碰 `engine/src/`**的第一段（P2.0）：

| 批次 | 目标 | 只允许修改 | 为什么安全 |
|---|---|---|---|
| E31 | P3.1 缩写按音节计费 | `engine/src/sentence.rs`、`engine/src/tuning.rs` | 唯一改行为的批次 |
| E20 | P2.0 `exam --explain` 骨架 | `engine/examples/exam.rs` | 纯新增 CLI，用**已有**字段，不改排序、不改库代码 |

交叉污染检查：

| 检查项 | 结论 |
|---|---|
| 文件交集 | 空 |
| E20 是否跑 corpus_eval 比基线 | 否（只验 `--explain` 输出格式与 exam 290/290） |
| E31 是否改 examples/ | 禁止 |
| E20 是否改 engine/src/ | 禁止 |

## 二、判据（量化优先）

| 批次 | 主指标（目标） | 硬门禁（退化即返工） |
|---|---|---|
| E31 | **任一目标组 Top-1 有提升（>0）**：`sentence/abbrev_mixed`（基线 64.0%）/ `word/mixed`（86.4%）/ `word/initial`（44.8%）三取一。**零提升即 discard 回退** | `exam` ≥ 290/290；T1-OOV ≤ 7.0%；正例总 Top-1 ≥ 71.4% |
| E20 | `exam --explain nihao` 输出逐候选一行，字段可 PowerShell 解析 | `exam` = 290/290（输出格式改动不得影响判分） |

**E31 必须先做单点探针**：先改 1 处计费点 + 跑一次 `corpus_eval --only positive`，确认三个目标组读数有变化，再铺开到全部 5 处。探针无反应 → 直接写 blocked（「计费不是瓶颈」），不铺开。

**E31 已知前提疑点**：P5.0 归因显示 `word/initial` 96.3% 是 2 字母输入、89% 是 `Combo:T1` 内部竞争——固定罚分可能不是那里的主因。若探针无反应，该疑点即被证实，属于有价值的负面结果。

E31 的基线读数（改动前必跑一次留档）：

- 正例总计 Top-1 71.4% / Top-3 88.4% / Top-5 93.3%
- `sentence/abbrev_mixed` 64.0%，`word/mixed` 86.4%，`word/initial` 44.8%
- 负例 T1-OOV 7.0%

## 三、接口

两批无共享接口（E20 不消费 E31 的产物，E31 不依赖 E20 的输出）。第二轮 P2.1（真正的 features 向量）才需要 E20 的 CLI 格式作为契约。

## 四、派发

- 方式：`scheduler` once 任务，各一条，`at = 当前时间戳 + 5000`，不传 `bindSession`
- `workspaceFolder`：`E:\AllinDeepSeek\taishenIME`
- 哨兵：`tmp/sentinel-engine-p31-p20.ps1`，`-Batches E31,E20`
- 回执：`docs/handoff/status/E31.done.json` / `E20.done.json`
- 台账：`docs/handoff/status/ledger.tsv`

## 五、工作会话纪律（写入起始信息）

- 只改自己范围的**显式文件清单**；`git commit <清单>`，**禁止 `-a`**
- 禁止 `git reset --hard`；回退只允许 `git restore <自己的文件>`
- 失败尝试不留分支：不过就 `git restore` 掉，写台账行（discard/crash）
- 同一路径失败 ≥2 次 → 记 blocked，停手
- 三件事缺一不可：回执 json / 台账行 / 回复摘要

## 六、已知风险

| 风险 | 应对 |
|---|---|
| 两会话同时 `cargo build` 争 target 锁 | 等待即可，不视为失败；起始信息注明 |
| E31 改 4 处计费点，可能只顾一处 | 起始信息列出 5 个门牌号（172/837/1111-1137/1165） |
| E31 正例提升但 exam 退化 | 硬门禁，退化即 `git restore` 回退并记 discard |
| E31 探针无反应（证伪计费假设） | 写 blocked，不铺开；这是有价值的负面结果，回写路线图 |
| E31 `corpus_eval` 与 E20 竞争 CPU，单次可能 200s+ | E31 预算放宽到 50 分钟 |
| E20 顺手改了 lib.rs | 明文禁止；越界即返工 |

## 七、执行记录

| 批次 | 状态 | 产出 | 备注 |
|---|---|---|---|
| E20 | ✅ done | commit `935b954`；`--explain` 9 列 TSV；exam 290/290 | `interface` 已明确「P2.1 在末尾追加 features 列，不改前 9 列」 |
| E31 | ❌ blocked / discard | 无 commit（代码已回退，工作区干净）；回执含三次探针完整读数 | 计费不是瓶颈：0–2.0 nats 区间零影响，5.0 nats 才 -2.0pp。归因指向 Sentence 内部切分选择 |

台账：`docs/handoff/status/ledger.tsv`（E20 done / E31 discard 各一行，已实查）
回执：`docs/handoff/status/E20.done.json` / `E31.blocked.json`（**未归档**，留给第二轮 P2.1 读 E20 的 interface）

### 收口结论

第一轮两批：1 个正向交付（P2.0 CLI 骨架）、1 个有价值的负面结果（P3.1 证伪 + 切分归因）。
路线图已回写：P3 定位改为「切分质量」，P3.1 出局，P3.2 需先探针。

**下一轮建议**：P2.1（features 向量，改 `lib.rs` / `ranking.rs`），前置条件已满足——E31 已回退、工作区干净、E20 的列契约已固定。

## 八、第二轮（P2.1）

| 批次 | 目标 | 只允许改 | 判据 | 状态 |
|---|---|---|---|---|
| P21 | 候选特征出口：`candidate_features()` + `--explain` 末尾追加 features 列 | `engine/src/lib.rs`、`engine/src/ranking.rs`、`engine/examples/exam.rs` | **零行为变化**：exam 290/290、corpus_eval 四指标与基线逐项一致（71.4/88.4/93.3、T1-OOV 7.0）；`--explain` 输出 ≥6 个真值特征 | ✅ done `e1e9b87` |

**结果**：`--explain` 27 列（前 9 列不变 + 18 特征列），15 列真值 / 2 列占位（`abbrev_syllables`、`edit_distance`）/ 1 列仅整句有值（`lm_score`）。编排会话独立复跑：exam 290/290、corpus_eval 四指标与基线完全一致 ✅

**占位原因（重要，决定下一批）**：缩写音节数与编辑距离在 `sentence.rs` 归约时只留下布尔判定（`edit_distance_le_one`、`is_trailing_initial_trunc`），归约层未保留数值。按本批约束未改 `sentence.rs`，要这两列真值需**在归约层留快照**。

**新增契约**：`Engine::candidate_features(index) -> Option<CandidateFeatures>`（Copy 快照，`values() -> &[f32; 18]`）；列名常量 `CANDIDATE_FEATURE_NAMES`（**只可追加不可重排**）；缺测占位 `CANDIDATE_FEATURE_MISSING = -1.0`。`freq_log` 对 Sentence 候选是 `sentence_score` 映射的伪频，看整句分要读 `lm_score`。

**单批派发（N=1）**，不与任何批次并行：P2.1 的「零行为变化」判据要求独占基线——任何并行的行为改动都会污染它。

特征分两档：必做（Attestation 已有，直接导出 freq_log / segment_count / extent_rank / context_lift / char_count / match_level / source one-hot / 三个布尔位）；尽力（lm_score / abbrev_syllables / edit_distance，采集点已丢弃则标占位，**不许为了凑数去改 sentence.rs**）。

停止条件（路线图原文）：特征算不出来时不硬在展示层反推，写 blocked 说明「需在归约层留快照」，由编排会话决定是否单开一批。

派发：任务 `b386cc82`（11:50:27），哨兵 `monitor-1795837792113-v2nz`，回执 `docs/handoff/status/P21.done.json`。

## 九、第三轮：P5.2 探针（P52A）

**为什么先探针，不直接做 LLM 判词对**

诊断报告里的 18 条失败样本**就是测试集**。直接补这些词对，`abbrev_mixed` 必然提升——但那是过拟合，不是改进。

所以先只验证一件事：**补 `context_prior` 能不能影响整句解码**。链路不通（如 P3.0 那样根本不走那条路径），后面做多少 LLM 判定都是白费。

| 批次 | 目标 | 只允许改 | 判据 | 状态 |
|---|---|---|---|---|
| P52A | 搭配表补充链路探针 | `engine/examples/corpus_eval.rs` | `abbrev_mixed` Top-1 出现变动（升/降均可）即链路通；零变化 → blocked；exam 290/290 | pending |

方法：复制 `bigram.db`（24.5MB）到 `tmp/bigram-probe.db`，插入 4 条测试记录（3 条正确 + 1 条错误对照，验证"补错也会生效"），用 `TAISHEN_BIGRAM` 指向副本跑 `corpus_eval --only positive`。**不碰正式词库。**

**探针通过后才有第四轮**：从测试集**之外**的来源挖搭配（语料统计 / LLM 生成通用搭配），再做规模化 A/B。探针词对不提交、不入库。

派发：任务 `06d4feb4`（12:06:29），哨兵 `monitor-1795838754012-h6h2`，回执 `docs/handoff/status/P52A.done.json`。

**结果（P52A）：❌ blocked，但探针目的达成——链路判定为"消费侧不通"。**

| 配置 | abbrev_mixed | 总 Top-1 |
|---|---|---|
| 基线 | 64.0% | 71.4% |
| 副本插 6 条（count=100） | 64.0% | 71.4% |
| 副本插 6 条（count=1e7，+18.5 nats） | 64.0% | 71.4% |
| `TS_LM_OFF` 正式库 | **36.0%** | 44.3% |
| `TS_LM_OFF` 探针库 | **36.0%** | 44.3% |

装载与查询链路自检通（385,997 对；`今天→有雨 [1e7]` 可查），输出零变化；正式词库 SHA256 与行数（385,992）均未变。

**根因**：`sentence.rs:1880` `transition_score_legacy` 只在 `primary` 词时进入搭配计分，且先试 `lm::bigram_lift`，**命中即旁路 `dictionary::bigram_score`**。

**副产品**：`TS_LM_OFF` 让 abbrev_mixed 从 64.0% 崩到 36.0% → **LM 主导整句打分**。杠杆在 LM 侧，P5.2 退场。

**产出**：`engine/examples/corpus_eval.rs` 新增 `TAISHEN_BIGRAM` 环境变量（`9752357`），可直接用于任何搭配表 A/B。

## 十、第四轮：TSLM 桶使用率统计（LMU）

**为什么做**：量化诊断发现 `bg_tab` 16 档等距 0.4648，比 unigram（0.0405）粗 11.5 倍。但直接升 8-bit 只有 +4pp 上限、代价 +33% 体积。更划算的是「非均匀码本」（仍 4-bit，把常用区间细分）——**前提是概率分布集中**。

| 批次 | 目标 | 只允许改 | 判据 | 状态 |
|---|---|---|---|---|
| LMU | 统计 `seg_b` 中 16 个 bucket 的实际使用率 | `tmp/*.py`、`docs/engine/LM-BUCKET-USAGE-*.md` | top-4 桶占比 ≥80% → 方案 A 可行；最大桶 <25% 且平坦 → 只能方案 B；中间态如实报数 | pending |

纯只读分析，不改代码、不改 `resources/lm/`。数据格式（PBLM 容器 + `seg_b` 3 字节/边 + 4-bit bucket 位布局）已在起始信息里给全，会话不用摸索。

产出还要包含：加权平均 bigram 对数概率（`sum(count[b] * bg_tab[b]) / total`），用于判断整句的 bigram 分量有多重。

派发：任务 `c76ba2e4`（13:38:29），哨兵 `monitor-1795844273595-w7sg`，回执 `docs/handoff/status/LMU.done.json`。

**结果（LMU）：✅ done，方案 A 被数学否决。**

| 指标 | 实测 |
|---|---|
| 总边数 | 4,583,912 |
| top-4 桶占比 | **57.509%**（判据 <80%） |
| 最大桶 | 15.868%（bucket10） |
| 16 桶最小占比 | > 1.29% |
| top-8 累计 | 83.784% |
| 加权平均 bigram logprob | **-3.0286** |
| **Lloyd-Max 最优 16 档 RMSE** | **0.1342（与现状等距码本完全相同）** |

最后一项是决定性的：**把码本优化到理论最优，RMSE 也不改善**。非均匀码本没有空间。

→ 唯一路是 8-bit：`seg_b` +4.58MB，`lm_data.bin` 16.4→21.0MB。但收益上限仍 +4pp，且需改构建管线 + 重新生成数据 + 改解码器。

**结论：P6 性价比不成立，暂缓。** 报告 `docs/engine/LM-BUCKET-USAGE-2026-11-28.md`（`9a3d081`）。

## 十一、第五轮：常用实词缺口扫描（DGAP）

**背景**：整句根因已反转——LM 判得对（正确词对 9/9 命中，`今天→有雨` HIT −3.951 高于 `今天→由于` MISS −4.417），真因是 `有雨`/`微信` 不在 `system_dict` → 词图无节点 → 只能拆单字 → 单字 unigram 分低 → 输给竞争整词。

| 批次 | 目标 | 只允许改 | 判据 | 状态 |
|---|---|---|---|---|
| DGAP | 多词源交叉找出 `system_dict` 缺的通用实词，产出补词建议 | `tmp/*.py`、`docs/engine/DICT-GAP-SCAN-*.md` | 报告含过滤漏斗 + 五类抽样 + ≤200 条建议清单（每条附出现在哪些源） | pending |

**防过拟合硬约束（写进起始信息）**：**禁止读取 `engine/tests/sentence-blind-500.tsv`**。补词只能来自通用词源，不能从测试集抄。

**词源**：`system_dict`(371,180) / `common`(2,619) / `lm_words`(523,386) / `context_prior`(385,992 条，取 prev+next 两端) / `domains`(176,620)。

**过滤**：单字、>4 字、重复字（啊啊/爱爱）、以 的/地/得/了/着/过/吗/吧/呢 结尾、纯拟声词。

派发：任务 `966af3b5`（14:44:12），哨兵 `monitor-1795848216314-98jl`，回执 `docs/handoff/status/DGAP.done.json`。
