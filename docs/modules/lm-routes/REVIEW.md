# `lm-context` 与 `lm-routes` 联合代码核查与实证评审

> 状态：评审定稿 v1（2026-12-08）
> 评审对象：
> 1. [`docs/modules/lm-context/SPEC.md`](../lm-context/SPEC.md)（神经 LM 参数化、上下文评测与先验前置方案）
> 2. [`docs/modules/lm-routes/SPEC.md`](SPEC.md)（A 自回归 LM / B 判别式意图模型 / C 召回扩张 / D 混合四路线数学与工程评审）
> 配套实测：[`docs/modules/lm-eval/SPEC.md`](../lm-eval/SPEC.md) · [`docs/modules/lm-eval/reports/20261208-baseline.md`](../lm-eval/reports/20261208-baseline.md)
> 证据标注：`【代码实证】` 源码逐行核对 · `【实测】` 本轮 `sentence_eval` / `corpus_invert` / `exam` 真机输出 · `【历史台账】` [`LM-DELIVERY-TRACKER.md`](../../engine/LM-DELIVERY-TRACKER.md) 已封板记录

---

## 零、总判定（一句话结论）

**两份方案照原样均不应直接执行。**

- `lm-routes` 推崇的「判别式训练目标与命中率同构 + 召回与排序乘积推进」大方向正确，但**把旧引擎的 Top-1 命中率（63.2%）误当成召回率上界**，且路线 B 依赖的「真实用户上屏日志」在隐私、冷启动与展示位置偏差（Position Bias）三重约束下不可行；同时两份文档均忽略了现网 `neural_lm.bin`（P2/P3 `P3_D1`）**已经**用引擎模拟候选池做过 Listwise 判别式微调与 `Qwen3-8B-Base` 软标签蒸馏。
- `lm-context` 的工程纪律（评测先行、默认档逐字节一致、参数写入确定性哈希、阶段决策门）应完整保留，但其核心抓手 **D2（降字母门槛）被 `MIN_SYLLABLES = 3` 拦死，对 1–2 音节短输入 100% 无效**；A2/A3（扩束宽与重排池至 64）经本轮实测仅 `+0.4pp` 而延迟翻倍；A1 扫 `ctx = 24 / 32` 在不跨标点前提下命中率为 `0%`；D4 作用于「最后一列」语义错位。
- **真正被两份方案漏掉的最大金矿**：1–2 音节词条输入占日常打字大头，`Oracle@20` 高达 **99.7%**，却因完全绕过神经 LM 且现网未部署 `context_prior.db`，上文配对增益仅 `+0.67pp`（对比 ≥3 音节长片段已达 **`+6.61pp`，$p = 3.10 \times 10^{-21}$**），池内留有 **19.4pp** 纯排序空间；同时最终候选顺序受 `RankKey` 13 级字典序分层墙支配，跨层竞争完全看不到 LM 分数。

---

## 一、两份方案共同遗漏的三项底层事实

### 1.1 最终排序由 13 级字典序 `RankKey` 裁决，神经 LM 不参与跨源竞争【代码实证】

[`crates/core/src/ranking.rs`](../../../crates/core/src/ranking.rs) 第 519–533 行与第 840–855 行定义了最终排序键 `RankKey`（逐级比较，前一级分出高下后，后续维度全部短路）：

| 级序 | 字段 | 说明 |
|---:|---|---|
| 0–2 | `explicit_rank` / `demoted` / `rare_rank` | 置顶、降权、生僻字降级 |
| **3** | **`effective_match_tier`** | **核心分层墙**（0..=9，见 `ranking.rs:689-824`） |
| 4–5 | `pref_rank` / `extent_rank` | 排序偏好模式、输入消耗完整度 |
| 6–7 | `user_tier` / `user_freq_rank` | 用户词分层与频次 |
| 8 | `segment_count` | 拼装段数 |
| **9** | **`context_rank`** | `255 - context_lift`（仅消费 `MemoryView::context_prior` 与 `user_bigram`） |
| 10–12 | `common_order` / `freq_rank` / `form_rank` | 常用词序、频次分、字形 |

核对 [`crates/core/src/pipeline.rs`](../../../crates/core/src/pipeline.rs) 第 2471–2699 行与第 3227–3233 行可得完整传导链：

1. **整句内部**：`Source::Sentence` 将含神经 LM 加权后的 `sentence_score_q20` 映射进 `score_freq`（落入第 11 级 `freq_rank`），并固定 `user_tier = 3, segment_count = 2`。因此**同属主整句（`tier = 4`）的若干整句候选之间**保留了神经 LM 相对顺序。
2. **整句出口截断**：`pipeline.rs:2471-2478` 传给 `decode_meta_with_context` 的 `decode_limit` 仅为 `3`（`GEN_SENTENCE_LIMIT`）或 `10`（长句 `GEN_LONG_SENTENCE_LIMIT`），且第 2645–2662 行按 `delta_q20` 二次剪枝；重排池以外及被剪枝的候选无法进入最终列表（这也是 `blind-500` 中 `T3 = 87.8%` 与 `T5 = 87.8%` 完全持平的原因）。
3. **整句与词条跨源竞争**：主整句在 `effective_match_tier` 固定处于 **`tier = 4`**（次优整句处于 `tier = 5/6`），而精确匹配词条候选分别占据 `tier = 0`（常用词 / 用户提权 / `context_lift >= 2`）、`tier = 1`（可信多字词）、`tier = 2`（高频单字）、`tier = 3`（常用词补全）。神经 LM 分数再高也跨不过 `tier 0..3` 的分层墙。
4. **词条候选内部**：所有 `Source::Dictionary` 候选**完全不调用神经 LM**；其唯一的上下文信号 `context_lift`（`pipeline.rs:2978-2990`）仅查 `memory.context_prior(prev)` 与 `memory.user_bigram(prev)`。而核对 [`platform/windows/src/taishen_server.cpp`](../../../platform/windows/src/taishen_server.cpp) 第 260–264 行与 `resources/` 目录可知：**现网并未产出或部署 `context_prior.db`**，`bigram.db` 也不注入 `context_prior`。因此在无个人历史的新会话中，词条候选之间对前文完全「失明」。

### 1.2 短输入（1–2 音节）在三道门外被彻底拦截【代码实证】【实测】

1. `crates/core/src/sentence.rs:280-285`：字母长度门槛 `min_len = 4`（纯声母/全拼）或 `5`（混拼）。
2. **`crates/core/src/sentence.rs:24, 293-305`**：**`pub const MIN_SYLLABLES: usize = 3`**——只要切分干净且最短音节数 `< 3`，`decode_meta_with_context` 直接返回空集！
3. `crates/core/src/pipeline.rs:2493-2501` 与 `sentence.rs:729`：2 音节未登录拼装回退到 `decode_two_syllables`，该函数只查 2 字二元 n-gram（`prev_word` 最多取前文末 2 字），**根本不接收 `neural_ctx` 参数**。

本轮在 1,800 条 1–2 音节真实语料样本（`ctx_short`，平均前文 `6.0` 字）上做配对实测：
- `Oracle@20 = 99.7% (1794/1800)`，`T1` 有上文 `80.3%` vs 无上文 `79.6%`（仅 `decode_two_syllables` 救回 12 条，`+0.67pp`），`的/地/得` 180 条与 `在/再` 150 条各有 **20pp+ 池内误差**，但上文分别只改变 **1 条**。
- 对比 1,800 条 3–12 音节长片段（`ctx_long`，走神经 LM）：有上文 `72.1%` vs 无上文 `65.4%`，**净增 `+6.61pp`（`b=145, c=26`，$p = 3.10 \times 10^{-21}$）**，其中 `homophone_de` 单域暴涨 **`+13.89pp`**！

这直接证明：**现有神经 LM 已经具备极强的上下文消歧能力，只是被架构门控挡在了最高频的 1–2 音节词条路径之外。**

### 1.3 现网 `neural_lm.bin` 已完成模拟池 Listwise 判别微调与大模型蒸馏【历史台账】【代码实证】

两份 SPEC 均把现网神经 LM 当成「纯极大似然（MLE）训练的自回归生成模型」，忽略了 [`LM-DELIVERY-TRACKER.md`](../../engine/LM-DELIVERY-TRACKER.md) 二期（P2，`v0.1.98`）与三期（P3，`v0.2.0`）以及 [`tools/lm_train/train_disc.py`](../../../tools/lm_train/train_disc.py) 已交付的事实：

- 现网部署的 `P3_D1_debiased_lr2e5`（`TSNL0001` 混合定点容器，`5.468 MB`）是在 350M 字预训练底座 `E5_d256` 上，用引擎真实粗排 Top-16 难负例池（`284,062` 组 / `449.8 万`候选）加 `Qwen/Qwen3-8B-Base` 软标签，联合优化 **`L_disc`（候选集内 Listwise 判别损失）+ `L_KL`（软标签蒸馏）+ `L_CE`（交叉熵锚定正则）** 训出的模型。
- 这使得 `sentence-blind-500` 的整句 Top-1 从纯 n-gram `B2_multi` 的 `59.4%`、纯 MLE `E5` 的 `72.2%`，一路提升到了现网的 **`77.8%–78.0%`**。
- 换言之，`lm-routes` 想要的「候选集内归一化判别训练目标」，**在整句解码器内部已经用语料模拟候选池实现并验证成功了**，完全不需要冒隐私风险去采用户上屏日志。

---

## 二、`docs/modules/lm-routes/SPEC.md` 逐项评审

| 编号 | 评审项 | 严重度 | 核查结论与依据 |
|---|---|---|---|
| R-1 | **§2.3 核心基线数据引用错误（把 Top-1 当成 Recall）** | **高（阻断论证）** | 文中引用的 `ENGINE_ROADMAP_2026-11-28.md` `63.2% / 74.3% / 98.3%` 是 **2026-11-28 旧引擎（未启用神经 LM）的 Top-1 首候选命中率**，并非召回率 `Recall(p)`。把 `Acc` 代入 `Acc ≤ Recall` 推出「整句 RankAcc 物理上限 63.2%」属于循环论证。本轮 `sentence_eval` 实测现网真实 `Oracle@20`（前 20 召回）为：**`ctx_short` 99.7%、`sentence-blind-500` 90.6%（`T1 = 77.8%`）、`dev-2000` 全拼 68.8%（`T1 = 56.8%`）、`dev-2000` 混拼 22.0%（`T1 = 16.0%`）**。排序与召回的真实短板因输入形态截然不同，详见 §四。 |
| R-2 | **§5.3 路线 B 依赖真实用户上屏日志，缺乏可行数据源且忽略展示偏差** | **高** | 1) 项目无大规模线上日志回传，且本地输入法采集 `(ctx, pinyin, commit)` 触碰隐私高压线（`event_recorder` 仅是确定性测试录制器）；<br>2) 即便有本地日志，用户只能点选**旧排序器排在前面**的候选，存在严重的展示位置偏差（Position Bias / Selection Bias），直接做 Bradley-Terry MLE 并非无偏一致估计，需倾向得分加权（IPS）或随机探索，客户端输入法无法承受随机打乱首候选的体验代价；<br>3) P2/P3 已证明**语料反演 + 引擎粗排池模拟 + 大模型软标签**能零隐私风险地提供百万级无偏难负例对。 |
| R-3 | **§4.3 对路线 A 的数学批判过重，遗漏噪声信道分解** | **中** | 按经典贝叶斯噪声信道：$P(c \mid ctx, p) \propto P(c \mid ctx) \cdot P(p \mid c)$。当全拼无误且候选集 $C(p)$ 为精确还原集合时，$P(p \mid c)$ 为常数，$\arg\max_{c \in C(p)} P(c \mid ctx)$ **在真实分布下与贝叶斯最优决策完全等价**。路线 A 真正缺失的是非精确输入（简拼/混拼/模糊音/纠错）下的信道项 $\log P(p \mid c)$、词频/分段结构特征及用户记忆先验 $m$——这些只需一个轻量线性特征融合层即可补齐，无需推翻自回归特征编码器。 |
| R-4 | **§5.4「输出维度 7396→1 所以更快」算力账不成立** | **中** | 若路线 B 采用交叉编码器（Cross-Encoder）联合编码 `(ctx, p, c)`，则每个候选都要跑一次前向，复杂度为 $O(\lvert C \rvert \cdot L_{seq})$；而现有自回归 LM 通过前缀 Trie + 512 槽跨按键 LRU（`neural_lm.rs:60, 1483`），上文只算一次、共享前缀只算一次，连续打字实测 `p50 = 0.39 ms / p99 = 1.23 ms`。至于全词表 `log_Z` 开销，完全可在训练期加自归一化正则（Self-Normalization，$\mathcal{L}_{sn} = (\log Z(h))^2$）消除，不必为此重起炉灶。 |
| R-5 | **§一 / §四 / §十三 的 L1–L3 定理分级前后自相矛盾** | **低** | §四认定路线 A「有 L3 基础（MLE/KL 一致估计）」，§十三结论却改口称「A 的核心增益只有 L1 支撑」。定理等级不能替代实测漏斗归因，后续决策应统一以「召回上界 + 池内排序差距 + McNemar 配对 $p$ 值」为准。 |

**`lm-routes` 中应予保留的核心资产**：
1. $\text{Acc} = \text{Recall}(p) \times \text{RankAcc}(C \mid \dots)$ 全概率分解与「候选集外元素任何排序器均不可救」的正交边界；
2. §十 定点量化保序充分条件 $s_{(1)} - s_{(2)} > 2\varepsilon$ 及基于黄金向量翻转率的 N5 验收法；
3. §9.1–9.4 投入前先测上下文增益与排序熵 $H_{rank}$（主动挖掘高犹豫度样本）的方法论。

---

## 三、`docs/modules/lm-context/SPEC.md` 逐项评审

| 编号 | 评审项 | 严重度 | 核查结论与依据 |
|---|---|---|---|
| C-1 | **§4.2 D2（降低字母长度门槛）治不了缺口 1（短输入不进 LM）** | **高（方案失效）** | 如 §1.2 代码实证，即使把 `neural_min_input_len` 从 `4` 降到 `2`，`sentence.rs:295` 紧接着就检查 `MIN_SYLLABLES = 3`，`wo` / `hao` / `shi` / `tade` 等 1–2 音节干净切分直接返回空集；2 音节兜底也不带 `neural_ctx`。同时门槛降到 2 会让非干净切分的 2–3 字母碎片误入整句图导致噪声膨胀。**正确解法不是把短词塞进整句图解码，而是给 1–2 音节词条候选列表新增一条轻量神经重排通路**（直接复用现有 `score_neural_candidates`，无需改模型）。 |
| C-2 | **§4.5 A2/A3（扩 `rerank_top_n` 16→64、`beam` 12→48）已触天花板** | **高（已被实测证伪）** | 本轮 `sentence_eval` 在 `sentence-blind-500` 上直测钳制上限 `wide` 档（`beam=64, top_n=64`）：`Oracle@20` 仅从 `90.6% (453)` 微升至 `91.0% (455)`（**`+0.4pp` / +2 句**），`T1` 仅从 `77.8% (389)` 微升至 `78.2% (391)`，而整句逐键耗时从 `p50 207ms / p99 401ms` 恶化至 **`p50 396ms / p99 813ms`（翻倍）**。与 G1-1 历史结论一致，无需再花里程碑扫 A2/A3。 |
| C-3 | **§4.4 D4（先验前置只加在 `char_graph` 最后一列）位置语义颠倒** | **高** | `score_next_chars(context, chars)` 计算的是 $\log P(c_1 \mid \text{context})$，即紧接已上屏前文之后的**首字（第 1 列，从起点 `col = 0` 出发的边）**条件概率，而不是整句拼音串的**最后一列**！把前文条件概率加在句末最后一列属于位置错位。且「单音节走先验、多音节走后验」的双轨规则引入额外分支复杂度；若按 C-1 直接对 1–2 音节词条候选调 `score_neural_candidates(ctx, cands)`，单字词与双字词天然统一（单字候选在 Trie 中本就是 1 步前向），无需新增 `score_next_chars` trait 接口。 |
| C-4 | **§4.3 D3 手写 160 条用例统计检定力不足，且易自出题自考** | **中** | $N = 160$ 时，`+5pp` 仅对应 8 条样本翻转；即便配对不谐对数 $b + c = 25$，标准误也约 $\pm 3.1\text{pp}$，难以支撑多档超参扫档，且手写用例极易向作者已知的模型强项偏斜。本轮已落地 `tools/eval/build_context_cases.py`，从 `dev-2000` 确定性生成 **3,600 条**（短 1,800 + 长 1,800）零盲测泄露配对集；手写 160 条应定位为冒烟回归标尺（类似 `exam-cases.tsv`），而非扫档优化集。 |
| C-5 | **§4.1 A1 扫 `ctx = 24 / 32` 档在不跨标点约束下无有效样本** | **中** | 训练语料按非汉字切块（`prepare_corpus.py`），运行期 `sanitize_neural_context` 遇标点/非汉字即截断。统计 `context-dev` 3,600 条真实句内前文长度分布：**`min = 2, p50 = 5, p90 = 10, p95 = 11, p99 = 13, max = 14`，`> 16` 字占比为 `0.0%`（0/3600）**；`c4_mined` 30,848 条纯汉字单句 `> 16` 字同样为 `0.0%`。因此不跨标点时 `ctx = 16` 已覆盖几乎 100% 句内前文，A1 真正有信息量的扫档区间是 **`0 / 4 / 8 / 12 / 16`**（检验近期局部上下文是否比全句前缀更抗噪）。 |
| C-6 | **§一 与 §七 延迟基线口径不一致** | **低** | §一引用 `lat_probe` 冷 Trie `p99 = 13.3 ms`、增量 LRU `p99 = 3.4 ms`、单键峰值 `7.3 ms`，§七验收表却写「单键 P99 ≤ 8.9 ms（基线 8.9 ms × 1.1 上限内）」（8.9 已乘过一次系数或混用了其他机器快照）。验收门禁应锁定同机同二进制实测的冷 Trie / 增量 LRU 双口径基线。 |

**`lm-context` 中应予保留的核心资产**：
1. `sanitize_neural_context` 消除 `core::sentence` 与 `runtime::neural_lm` 双份重复实现；
2. 任何进入解码行为的 `Tuning` 新字段**必须同步纳入 `DecodeOptions::hash`（`crates/core/src/memory.rs`）**并用单测锁死，防止确定性哈希漂移；
3. 默认参数档与现状**逐字节一致**、所有新通路支持一键归零回退、先过探针再进主干的里程碑纪律。

---

## 四、基于实测漏斗的全局瓶颈地图（取代拍脑袋选路线）

本轮通过 [`sentence_eval.rs`](../../../crates/runtime/examples/sentence_eval.rs) 在现网 `v0.2.4` 定点内核上完成了四组基准实测（完整报表见 [`20261208-baseline.md`](../lm-eval/reports/20261208-baseline.md)），各场景的真实「召回 vs 排序」拆解如下：

| 场景与数据集 | 样本数 | Top-1 (`Acc`) | Top-3 | `Oracle@20`（前 20 召回） | 池内排序损失 (`Oracle - T1`) | 池外召回损失 (`1 - Oracle`) | 上文配对增益 (`ctx - no_ctx`) | 主导瓶颈 |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| **短输入逐词**（`ctx_short`，1–2 音节全拼） | 1,800 | **80.3%** | 93.8% | **99.7%** | **19.4pp**（占错误 98.3%） | **0.3pp** | `+0.67pp`（未进神经 LM） | **100% 在排序（缺神经上下文）** |
| **中短标准整句**（`sentence-blind-500`） | 500 | **77.8%** | 87.8% | **90.6%** | **12.8pp**（第 2 名占 9.0pp） | **9.4pp**（`wide` 仅救 0.4pp） | —（独立单句） | **排序（12.8pp）与词表召回（9.0pp）并重** |
| **长片段续写**（`ctx_long`，3–12 音节全拼） | 1,800 | **72.1%** | 78.7% | **83.9%** | **11.8pp** | **16.1pp** | **`+6.61pp`**（$p=3.1\times 10^{-21}$） | **上文已强生效；剩余为召回 + 池内排序** |
| **开放域长句全拼**（`dev-2000` `full_pinyin`） | 1,800 | **56.8%** | 65.2% | **68.8%** | **12.0pp** | **31.2pp** | —（独立单句） | **词块/专名召回为主（31.2pp），排序次之** |
| **长句简混拼**（`dev-2000` `abbrev_mixed`） | 200 | **16.0%** | 20.5% | **22.0%** | **6.0pp** | **78.0pp** | —（独立单句） | **压倒性在混拼切分与缩写召回（78.0pp）** |

这张表把四条路线的分工彻底算清了：
- 在**日常最高频的 1–2 音节输入**上，召回已经是 **99.7%**，词库扩充（路线 C）在这里边际收益趋近于 0，**19.4pp 全是排序与上下文消歧**；
- 在**开放域长句与简混拼**上，池外损失高达 **31.2pp / 78.0pp**，且把束宽与重排池拉满到 64 也只救回 0.4pp，证明**必须靠词库补口语/行业词块（路线 C）+ 混拼切分召回改进**；
- 在**所有场景的池内区间**，始终稳定存在 **11.8pp–19.4pp** 的「候选已在前 20（尤其第 2–3 名），但未排第 1」空间——这是判别排序层（轻量路线 B）的确定性收益盘。

---

## 五、推荐的新路线与分步实施方案

综合以上代码与实测证据，最佳路线不是原版 A，也不是依赖用户日志的原版 B，而是 **「已完成评测基建（Step 0–1） → 短输入词条接入神经 LM（Step 2） → 语料模拟线性判别融合层替代 `RankKey` 尾部手写级序（Step 3） → 并行持续词库与混拼召回扩充（Step 4）」**：

```mermaid
flowchart LR
  S0["Step 0-1 已完成<br/>sentence_eval + 3600 条配对集<br/>漏斗与 p 值基线已锁定"] --> S2["Step 2 最高性价比<br/>1-2 音节词条候选接入神经 LM<br/>靶向 19.4pp 池内空间"]
  S0 --> S3["Step 3 轻量判别融合<br/>模拟池训练定点线性打分器<br/>替代 RankKey 尾部手写字典序"]
  S0 --> S4["Step 4 独立并行<br/>taishen-dict 口语/专名词块扩充<br/>+ 混拼缩写切分召回治理"]
  S2 --> S3
```

### Step 0 & Step 1：召回漏斗探针与自动生成上下文评测集（✅ 本轮已落地）

- 已交付 [`crates/runtime/examples/sentence_eval.rs`](../../../crates/runtime/examples/sentence_eval.rs)、[`tools/eval/build_context_cases.py`](../../../tools/eval/build_context_cases.py)、[`docs/modules/lm-eval/SPEC.md`](../lm-eval/SPEC.md) 与基线报告 [`20261208-baseline.md`](../lm-eval/reports/20261208-baseline.md)。
- 后续所有 LM / 排序改动统一用 `--paired` 的 McNemar 精确检验（$p < 0.05$）加 `exam` / `corpus_invert` / `lat_probe` 联合把关。

### Step 2：短输入（1–2 音节）词条候选神经上下文重排（🔥 第一优先级，收益最高、改动最小）

**为什么最先做**：零重训成本、零新模型体积、直接命中 `ctx_short` **99.7% 召回下的 19.4pp 池内空白**，且 `ctx_long` 已证明现网 `P3_D1` 模型在同音词（如 `的/地/得` `+13.89pp`）上判别力极强。

**落地要点（替代原 `lm-context` 的 D2 + D4）**：
1. **不动 `MIN_SYLLABLES = 3`**（不把 1–2 音节塞进 `char_graph` 整句拼装，彻底规避短输入拼装垃圾膨胀风险）。
2. **触发条件**：当 `neural_ctx` 非空（前文 ≥ 2 个汉字）、输入为 1–2 音节干净拼音（或首屏存在 ≥ 2 个同 `effective_match_tier` 的精确匹配词条候选）时，收集前 $K$（如 $K \in [8, 16]$，默认由 `Tuning` 控制，默认 0 关闭以便灰度对拍）个 `Match::Exact` 词条候选，调用现成的 `dict.score_neural_candidates(nn_ctx, &cands, DEFAULT_MAX_TRIE_NODES)`。
3. **与 `RankKey` 的衔接方式（关键）**：
   - 不破坏置顶（`explicit_rank`）、降权（`demoted`）、生僻字（`rare`）与用户高频自造词（`user_boosted`）；
   - 在同一精确匹配层内（或将常用同音词集合纳入同一竞争组），用定点融合分 $\text{score}_{\text{lex}} = \alpha \cdot \log P_{\text{unigram}}(c) + w_{\text{nn}} \cdot \log P_{\text{nn}}(c \mid ctx)$ 决定相对名次，打通「神经 LM → 词条候选排序」最后一公里。
4. **延迟预算**：1–2 字候选的前缀 Trie 仅 1–2 层深，且同一上文的前缀 KV/隐藏态 100% 命中 `NeuralLmSession` 的 512 槽 LRU，单次打分预期 `< 0.5 ms`，用 `lat_probe` 实测把关。
5. **顺手完成 `lm-context` D1 的健康收敛**：合并双份 `sanitize_neural_context`，暴露 `neural_context_chars`（扫 `0 / 4 / 8 / 12 / 16` 五档即可，无需扫 24/32），并严格写入 `DecodeOptions::hash`。

### Step 3：轻量版路线 B —— 基于语料模拟池的定点线性判别排序器（中期结构升级）

**核心思想**：取路线 B 的数学精华（Plackett-Luce / Pairwise Logistic 直接对齐 Top-1 命中率，融合多源异构特征），但**彻底抛弃用户隐私日志**，改用成熟的语料模拟池离线训练。

**落地要点**：
1. **离线样本生成**：在 LCCC + C4 训练语料切片上反演全拼 / 简拼 / 混拼输入，调用 Rust 引擎导出 Top-20 候选及其特征向量 $\phi(c; ctx, p)$（词库频次 `log_freq`、常用词序、n-gram 分、神经 LM 对数概率 $\log P_{\text{nn}}(c \mid ctx)$、音节数、拼装段数 `segment_count`、匹配类型 `Exact/Shape/Abbrev`、编辑代价等），以原句目标词为唯一正例 $c^+$。
2. **模型形态**：8–12 维特征的 **L2 正则化条件 Logit（线性判别打分器）** $s_w(c) = w^\top \phi(c)$（必要时最多加几个明确的特征交叉项）。
   - 凸优化全局最优，几万组样本秒级收敛，不存在长尾过拟合；
   - 导出的权重 $w$ 直接量化为 `i32` 整数毫分/Q20 常量写入 `tuning.json`，`#![no_std]` 内核仅做十几次整数乘加，**零体积膨胀、零额外延迟、100% 满足 N5 跨平台逐位确定性**。
3. **作用边界**：用 $s_w(c)$ 替代 `RankKey` 中 `effective_match_tier` 内部（以及 `tier = 1` 词条与 `tier = 4` 主整句之间）僵硬的手写级序；而无法由公开语料模拟的**用户个人记忆信号**（`explicit_rank`、`user_tier`、`user_freq`）保留在外层优先级或作为固定正偏置叠加。
4. **进阶后备**：若线性融合触顶，再复用 `tools/lm_train/train_disc.py` 现有管线，在**带上文（`BOS + ctx + cand`）**的 1–2 音节 + 整句混合难负例池上做一轮 P4 Listwise 微调（当前 P2/P3 微调样本均无跨词前文 `ctx`，补入带 `ctx` 微调样本还能进一步放大 Step 2 收益）。

### Step 4：路线 C 靶向攻坚 —— 词库词块扩充与混拼召回治理（独立并行）

1. **词库侧（`taishen-dict` 仓库）**：针对 `dev-2000` 全拼 `31.2%` 池外缺失（口语短语、动补搭配、行业术语），按既定词库管线分批扩充并以 `Oracle@20` + 负例 `T1-OOV` 双门禁验收。
2. **切分侧（`crates/core/src/recall.rs` & `sentence.rs`）**：针对 `dev-2000` `abbrev_mixed` 召回仅 `22.0%` 的最大短板，单独专项诊断声母简拼预算（`ABBREV_QUERY_BUDGET_DEFAULT`）与混拼候选跨度召回，不与 LM 调参混绑。

---

## 六、对原两份 SPEC 的处置建议

1. **`docs/modules/lm-routes/SPEC.md`**：状态更新为「**已评审（采纳 D 的分解框架，修正 §2.3 数据口径，路线 B 改为语料模拟池定点线性判别融合，见 `REVIEW.md`）**」。
2. **`docs/modules/lm-context/SPEC.md`**：
   - **已完成/替代**：M1（评测语料）已由 `lm-eval`（`sentence_eval.rs` + `build_context_cases.py` 3,600 条配对集）超额交付；A2/A3（扩束宽与重排池）已被 `wide` 档实测证伪，免做；
   - **保留执行**：D1（`sanitize` 合一 + `neural_context_chars` 参数化与哈希接入，扫档改为 `0/4/8/12/16`）与 M3（单步前向延迟探针）；
   - **重构后再执行**：砍掉原 D2（降整句字母门槛）与原 D4（`char_graph` 末列加分），合并重构为本文 **Step 2（1–2 音节词条候选神经上下文重排 SPEC）**。
