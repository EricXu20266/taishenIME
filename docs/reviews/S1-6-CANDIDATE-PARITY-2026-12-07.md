# S1-6 前置门禁：`core::step` 与生产 `Engine::step` 候选召回/排序差异归因与方案选型

> **日期**：2026-12-07  
> **分支**：`feature/omniplatform-p0-s0-s05`（基线 commit `c5ad7fc`）  
> **关联探针**：`engine/tests/core_engine_diff.rs`  
> **定位**：阶段 0 全量逐键归因报告 + 阶段 1 方案选型结论（S1-6 拆除旧 `Engine` 前的硬门禁输入）。

---

## 一、基线复现与量化现状

### 1.1 复现命令

```powershell
# 完整探针（默认多线程，复现报告现状）
cargo test --release --manifest-path engine/Cargo.toml --test core_engine_diff -- --ignored --nocapture

# 单测隔离复现（排除 probe_core_step_commit_text_only 并发写全局 UserMemory 干扰）
cargo test --release --manifest-path engine/Cargo.toml --test core_engine_diff probe_core_step_vs_engine_step -- --ignored --nocapture --test-threads=1
cargo test --release --manifest-path engine/Cargo.toml --test core_engine_diff probe_core_step_commit_text_only -- --ignored --nocapture --test-threads=1
```

### 1.2 实测结果总览（`exam-cases.tsv` 前 60 条纯字母用例，303 步 = 243 输入步 + 60 Confirm 步）

| 维度 | 实测现状 | 覆盖范围 | 目标 |
|---|---:|---|---:|
| 候选序列（`probe_core_step_vs_engine_step`） | **60 / 60** 首字符即分叉 | 243 输入步中 **230 步**分歧，涉及 **155** 个唯一前缀 | **0 / 60** |
| 确认上屏文本（`probe_core_step_commit_text_only`） | **25 / 60** 上屏不同 | 只读与顺序 Confirm 两种模式均完全一致为 25 条 | **0 / 60** |
| 扩展摸底（全部 298 条 ASCII 考题只读 Top-1） | **195 / 298** Top-1 不同 | L1-A 20/39、L1-B 6/35、L2-A 40/40、L2-B 9/9、L4-A 11/11、L4-E 20/20、L5-E 29/32 | 全量对齐 |

> **额外发现（测试并发污染隐患）**：在默认多线程下运行 `core_engine_diff`，`probe_core_step_commit_text_only` 的 `engine.step(Confirm)` 会向全局 `UserMemory` 写入学词（推进 epoch），导致并行运行的 `probe_core_step_vs_engine_step` 中 `Engine` 在中途看到 `primary_user_count > 0`（如 `ch=l` 从 `了/来/脸/略/掠/里/理` 跳变为 `了/来/里/两/路/连/类`），而 `core_step` 仍持循环前快照 `view`（epoch 0）。阶段 2 升级为硬门禁时需加进程内互斥序列化（不改变比较范围），且 `core::step` 须实现与 `Engine` 等价的用户词查询与单声母融合排序，确保无论两测谁先执行均 0 差异。

---

## 二、阶段 0：25 条上屏差异逐条证据与成因归类

### 2.1 四大直接成因汇总（25 条上屏分歧）

| 归因类别 | 条数 | 占比 | 对应用例编号与输入 |
|---|---:|---:|---|
| **C1 · 常用词行序 `common_rank` 反转**（`LexiconEntry.freq` 误装行序、`freq_log_bonus` 正向加分） | **19** | 76% | #01 `shi`、#02 `de`（另含内置置顶）、#04 `bu`、#09 `chang`、#15 `chang`、#17 `jia`、#18 `hua`、#19 `zhuang`、#22 `an`、#25 `ou`、#27 `lve`、#28 `ju`、#29 `qu`、#30 `xu`、#31 `lu`、#32 `lu`、#33 `ji`、#34 `wu`、#43 `shijian` |
| **C2 · `ü`/`v` 规范化缺失**（`normalize_v` 未将 `lue→lve`、`nue→nve`） | **2** | 8% | #10 `lue`、#11 `nue` |
| **C3 · 纠错通道缺失 + 非可信领域精确词未让位** | **2** | 8% | #56 `zhonggou`、#59 `nimzai` |
| **C4 · 整句解码（Sentence / 混拼字符图 + TSLM + 整数神经重排）缺失** | **2** | 8% | #58 `zhegewimende`、#60 `heshenm` |

### 2.2 25 条上屏差异逐条追踪证据

下表由临时探针采集，逐条记录 `Engine` 首位（`Source` / `Match` / `tier` / `freq` / `common_rank`）与 `core::step` 首位（命中通道 / 原始 `LexiconEntry.freq` / 计算得分）：

| # | 用例 | 输入 | Engine 上屏与证据 | core 上屏与证据 | 成因分类 |
|---:|---|---|---|---|---|
| 1 | #01 | `shi` | `是`（`Dictionary/L1:Exact/t1, ef=4962, cr=6`） | `什`（`common_full raw=2003 → score=191216 > 是 raw=6 → 182560`） | **C1** |
| 2 | #02 | `de` | `的`（`Dictionary/L1:Exact/t0 PIN, ef=4627, cr=43`） | `得`（`common_full raw=45 → score=185536 > 的 raw=43 → 185472`） | **C1** + 缺内置置顶 `PIN` |
| 3 | #04 | `bu` | `不`（`Dictionary/L1:Exact/t1, ef=4672, cr=12`） | `补`（`common_full raw=578 → score=189348 > 不 raw=12 → 183584`） | **C1** |
| 4 | #09 | `chang` | `常`（`Dictionary/L1:Exact/t1, ef=3460, cr=502`） | `长`（`common_full raw=624 → score=189440 > 常 raw=502 → 189176`） | **C1** |
| 5 | #10 | `lue` | `略`（`Dictionary/L1:Exact/t1, normalize_v→lve, ef=3090, cr=270`） | `鹿儿岛`（`lue` 精确零命中，落入 `sys_prefix("lue")` → `luerdao` `score=65824`） | **C2** |
| 6 | #11 | `nue` | `虐`（`Dictionary/L1:Exact/t1, normalize_v→nve, ef=1834`） | `努尔哈`（`nue` 精确零命中，落入 `sys_prefix("nue")` → `nuerha` `score=66308`） | **C2** |
| 7 | #15 | `chang` | `常`（同 #09） | `长`（同 #09） | **C1** |
| 8 | #17 | `jia` | `家`（`Dictionary/L1:Exact/t1, ef=3878, cr=81`） | `架`（`common_full raw=556 → score=189304 > 家 raw=81 → 186416`） | **C1** |
| 9 | #18 | `hua` | `画`（`Dictionary/L1:Exact/t1, ef=3261, cr=389`） | `化`（`common_full raw=438 → score=188920 > 画 raw=389 → 188724`） | **C1** |
| 10 | #19 | `zhuang` | `装`（`Dictionary/L1:Exact/t1, ef=3228, cr=473`） | `状`（`common_full raw=548 → score=189288 > 装 raw=473 → 189060`） | **C1** |
| 11 | #22 | `an` | `按`（`Dictionary/L1:Exact/t1, ef=3634, cr=436`） | `安`（`common_full raw=524 → score=189240 > 按 raw=436 → 188912`） | **C1** |
| 12 | #25 | `ou` | `欧`（`Dictionary/L1:Exact/t1, ef=2832, cr=206`） | `鸥`（`common_full raw=242 → score=188080 > 欧 raw=206 → 187792`） | **C1** |
| 13 | #27 | `lve` | `略`（`Dictionary/L1:Exact/t1, ef=3090, cr=270`） | `掠`（`common_full raw=271 → score=188252 > 略 raw=270 → 188248`） | **C1** |
| 14 | #28 | `ju` | `具`（`Dictionary/L1:Exact/t1, ef=3190, cr=404`） | `据`（`common_full raw=474 → score=189064 > 具 raw=404 → 188784`） | **C1** |
| 15 | #29 | `qu` | `去`（`Dictionary/L1:Exact/t1, ef=4281, cr=24`） | `取`（`common_full raw=576 → score=189344 > 去 raw=24 → 184608`） | **C1** |
| 16 | #30 | `xu` | `需`（`Dictionary/L1:Exact/t1, ef=3332, cr=355`） | `续`（`common_full raw=469 → score=189044 > 需 raw=355 → 188588`） | **C1** |
| 17 | #31 | `lu` | `路`（`Dictionary/L1:Exact/t1, ef=3734, cr=440`） | `录`（`common_full raw=468 → score=189040 > 路 raw=440 → 188928`） | **C1** |
| 18 | #32 | `lu` | `路`（同 #31） | `录`（同 #31） | **C1** |
| 19 | #33 | `ji` | `及`（`Dictionary/L1:Exact/t1, ef=3951, cr=395`） | `几`（`common_full raw=400 → score=188768 > 及 raw=395 → 188748`） | **C1** |
| 20 | #34 | `wu` | `无`（`Dictionary/L1:Exact/t1, ef=3889, cr=461`） | `误`（`common_full raw=466 → score=189032 > 无 raw=461 → 189012`） | **C1** |
| 21 | #43 | `shijian` | `时间`（`Dictionary/L1:Exact/t1, ef=3802, cr=143`） | `实践`（`common_full raw=1746 → score=190960 > 时间 raw=143 → 187288`） | **C1** |
| 22 | #56 | `zhonggou` | `中国`（`Correction/L5:Infer → tier 0`, 相邻交换 `zhonggou→zhongguo`, `cr=167`） | `中沟`（`dom_full raw=0 → score=135000`, `core` 无纠错通道） | **C3** |
| 23 | #58 | `zhegewimende` | `这个我们的`（`Sentence/L6:Comp`, `char_graph` 编辑 `wi→wo` + TSLM + 神经重排） | `<NONE>`（`core` 无整句解码，候选池为空） | **C4** |
| 24 | #59 | `nimzai` | `你在`（`Correction/L5:Infer`, 删字 `nimzai→nizai`, `ef=2737, cr=2618`；#1 为 `Sentence` `你们在`） | `<NONE>`（`core` 无纠错亦无整句，候选池为空） | **C3** + **C4** |
| 25 | #60 | `heshenm` | `和什么`（`Sentence/L6:Comp`, 混拼伪段 `m` + TSLM + 神经重排；#1 `喝什么`） | `<NONE>`（`core` 无混拼整句，候选池为空） | **C4** |

---

## 三、全维度归因表（覆盖全部 8 项必查维度 + 155 个中间前缀分歧）

在 60 条用例的 243 个输入步中，共 **230 步（155 个唯一前缀）** 候选序列分歧。下表完整覆盖全部 8 个必查维度及补充发现层，标注「Engine 走了哪个阶段 / core 缺了什么 / 实测命中前缀数与样例」：

| 维度 | 涉及前缀/用例 | Engine 走了哪个阶段 | `core::step` 缺了什么 / 错在哪 | 逐条实测样例证据 |
|---|---|---|---|---|
| **1. 补全（Completion）候选** | **28 / 155** 前缀 | `dictionary::completion_candidates_meta`（仅在完整音节边界且 `!exact_saturated` 时，扫描 `*_full_index` 恰好**多 1 个完整音节**的多字词）→ `Source::Completion` → `Match::Extension` → 常用/提权补全落 **`effective_match_tier = 3`**（插在 `freq >= 2500` 高频单字 tier 2 与低频单字 tier 4 之间）→ `apply_first_page_protections` 限首屏最多 1 条且不占第 1 位 | 完全缺失补全通道、`exact_saturated` 判据、`CREDIBLE_SINGLE_CHAR_FREQ(2500)` 分界与首屏补全限额 | `wo`：Engine `#4:我们(Completion)` 插在 `卧(2540)` 与 `斡(2483)` 之间 vs core 无补全输出 `斡/踒/倭`；同见 `ai→#6艾玛`、`da→#6大家`、`de→#4的人`、`fo→#1佛系`、`gei→#1给你`、`hou→#6后面`、`kai→#1开始`、`le→#3了吧`、`ni→#6你们`、`peng→#4朋友`、`qu→#6去重`、`zen→#1怎么`、`zhe→#4这个`、`zhuang→#6状态` |
| **2. 常用词层（common rank）** | **19 / 25** 上屏；**127 / 155** 前缀 | `CommonLexicon` 人工行序 `rank` **升序**排列（越小越常用，写入 `Attestation.common_order`）；通过 `in_prefix_common` + `common_rank_for_pinyin` 按**本读音作用域**隔离多音字（防止跨读音借行序） | ① `ReadOnlyLexicon::lookup_common_*` 把升序 `rank` 写入 `LexiconEntry.freq`，`core::step` 传给单调递增 `freq_log_bonus` 导致整层常用词**完全倒序**；② 无 `in_prefix_common` 作用域隔离，且未用 `common_order` 作为 `RankKey` 独立维 | `shi`：`是(cr=6)` vs `什(cr=2003)`，core 算得 `182560 < 191216`；`shijian`：`时间(cr=143)` vs `实践(cr=1746)`，core 倒置；`chan`：`单(cr=454 属 dan 非 chan)` 在 Engine 中不享 `chan` 的常用词特权 |
| **3. 领域词层（Domain）** | **1 / 25** 上屏；**93 / 155** 前缀 | `query_with_split_meta` 置 `layer = 4`（精确/前缀分别截取并按运行期 `domain_heat` 排序）；`reduce_candidates` 仅对 `is_exact_domain_full` 豁免 OOV 降权，对无系统词频的前缀扩展领域词在 `exact_has_credible` 时落入 `tier 6` 或 `demote_oov` 压入 `Match::Foreign` | `core::step` 对 `dom_full` 固定给 `135_000`、对 `dom_prefix` 给 `52_000 + freq_log_bonus(domain_id)`（注：`domain_dict` 前缀索引里 `freq` 存的是 `domain_id` 而非词频！），且无 `demote_oov` 门控，导致冷门领域词（如 `a→奥术冲击`、`zhonggou→中沟`）直接挤占首屏 | `a`：Engine `#6:安利` vs core `#6:奥术冲击(dom)`；`zhonggou`：Engine 判 `中沟(dom, ef=None)` 非可信，让位于纠错 `中国`；`gongchen`：`拱宸(dom exact)` 位于精确层 |
| **4. Bigram / 上下文先验** | 60 条独立用例 `rolling_cjk` 为空（0/60 触发），但多词连续输入路径存在结构分歧 | `reduce_candidates` 合并三层来源：`context_map`（在线学词）∪ `context_prior`（离线先验）∪ `context::lookup`（内置精选搭配，权重 32）∪ `bigram_scores >= 2`（过滤 98.6% 单次共现噪声），合成 `context_lift: u8`（上限 20）；`context_lift >= 2` 在 `Exact/Shape` 层直接升至 `tier 0` 并作为 `RankKey.9 (255 - context_lift)` 独立压倒词频差 | `core::step` ① 缺失 `context::lookup` 内置精选表；② 未过滤 `bigram_score < 2` 噪声；③ 用线性加分 `w*1536` / `w*1024` / `freq_log_bonus(bg)` 混入总分，无法等价于 Engine 的 `tier 0` 跃升与 `RankKey.9` 词典序决胜 | 代码级比对：`engine/src/lib.rs:5298-5347` vs `crates/core/src/step.rs:1077-1096` |
| **5. 纠错（Correction / Fuzzy）** | **2 / 25** 上屏；**13 / 155** 前缀 | `query_pinyin_core` 在 `!suppress_pinyin_correction` 下顺序执行 6 路纠错：`spelling_variants`、`two_letter_typo`、`deletion_variants`、`correction_variants`（相邻交换+邻键替换+非法边界窗）、`insertion_variants`、`mistake::lookup`、`polyphone_misread`；以及可配置 9 组 `fuzzy_variants_with_flags`（默认 `FUZZY_NONE=0`）。在 `!exact_has_credible && !has_credible_shape && !has_clean_sentence` 时高可信变体升 `tier 0` | `core::step` 完全缺失所有 6 路纠错通道、模糊音变体、`suppress_pinyin_correction`（英文词防误伤）与 `Match::Truncation / Match::Inferred` 晋级逻辑 | `zhonggou` → `中国(Correction)`；`nimzai` → `你在(Correction deletion)`；`nih` → `#1:你能`；`niha` → `#2:你帮`；`fia` → `#0:点赞`、`#2..#6:发/法/罚/乏/伐`；`fiao` → `#1:调`、`#2:条`；`houxua` → `#0:后续`；`zhonggo` → `#0:忠告`、`#1:中国` |
| **6. 句子模型（Sentence）** | **2 / 25** 上屏；**13 / 155** 前缀 | `apply_sentence_candidates`：`3+` 音节全拼 / `4+` 纯声母 / `5+` 混拼走 `sentence::decode_meta_with_context`（字符图 `char_graph` + 编辑/混拼边 + `TSLM0001` 二元概率 + 整数 `rescore` 字级神经 LM 重排）；`2` 音节无精确可信词走 `sentence::decode_two_syllables`；再经 `inject_sentence_entries` 分差与严格地板剪枝，输出 `CandidateKind::Sentence` | `core::step` 完全缺失 2 音节与多音节整句解码，也未接入 `TSLM0001` 与 `rescore` 神经打分，更不会产出 `CandidateKind::Sentence` | `zhegewimende` → `这个我们的(Sentence)` vs core `[]`；`heshenm` → `和什么(Sentence)` vs core `[]`；`wome` → `我么(Sentence)`；`niha` → `你哈(Sentence)`；`houxua` → `#1:后续啊(Sentence)`；`zhegew` → `这个我(Sentence)`；`nimzai` → `#1:你们在(Sentence)` |
| **7. 简拼 / 混拼 / 首字母** | **20 / 155** 单字母；**50 / 155** `L2:Shape`；**3 / 155** `Combo` | ① 单声母（`len==1 && !splits_clean`）：仅**纯单字**归 `Match::Shape`（`common_order` 升序，有用户词时融合 `sys_prior + common_bonus + user_bonus`），多字词归 `Match::Extension`；② 双声母 `zh/sh/ch`：单字前缀扩展 `extent_rank=1` 优先；③ **完整拼音严禁走简拼**（`!is_full_pinyin` 门控）；④ 非完整拼音走 `query_abbrev_full_meta` + `query_short_meta` + `query_mixed_meta` 并受 `short_keep`（键盘连打+长度对齐）约束，命中目标字数 `target_lens` 归 `Match::Shape` | ① 单字母掉进 `lookup_common_prefix` 且不区分单字/多字（`w→玩梗/网红`、`b→b站`、`l→老铁`）；② `zh/sh/ch` 掉进 `lookup_common_short_full` 吐出多字词（`zh→知道了`、`sh→色号`）；③ 对完整拼音也查 `lookup_short`（`ang→阿尼哥`、`fo→菲欧娜`、`lo→林藕初`、`pen→帕尔纳斯`、`zen→抓耳挠腮`）；④ 缺 `abbrev_full`/`mixed` 与 `target_lens` 目标字数约束（`daod→到底是` 压过 `导弹/到底`、`zhongg→中国人民` 压过 `中国`） | `s`：`是/时/使/事/市/十/说` vs `傻/沙/啥/杀/帅/晒/手机`；`zh`：`这/着/之/只/直/知/制` vs `知道了/知乎/支付宝`；`sho`：`生活(Combo)/手机` vs `沙鸥`；`zho`：`知道(Combo)/中国/主要(Combo)` vs `中欧`；`gongc`：`工程/工厂` vs `工程/共产党` |
| **8. 频次归一与 Tier** | 覆盖全部 **155 / 155** 前缀 | 三层架构：`InputShape` → `Match(L1..L7)` + `extent_of`（音节边界扩展 `1..50` vs 非音节字符前缀 `>=100`）→ `Attestation` + `effective_match_tier(0..=9)`（含 `CREDIBLE_SINGLE_CHAR_FREQ=2500`、`LOW_FREQ_EXACT_WORD_THRESHOLD=500` 降权、`calibrate_exact_freq_with_lm` 破平）→ **13 元 `RankKey` 词典全序** + 簇锚定 + 文本字典序决胜 → `apply_first_page_protections` | **`freq_log_bonus` 与 Engine 的 tier 设计完全不等价**：① 单标量相加无法表达 13 维严格字典序（如 `explicit > demoted > rare > effective_match_tier > pref > extent > user_tier > user_freq > segment > context > common_order > freq > form`）；② 缺少低频精确多字词 `< 500` 降至 `tier 6`；③ 缺少音节边界 vs 字符前缀 `extent_rank` 区分；④ 平分用插入序 `entry_id` 而非词文本字典序（如 `e`：`哦/阿` 均 2967） | `wenti`：`温体(401<500)` 在 Engine 降权至 `#6` 让位 `问题是`，core 排 `#2`；`diannao`：Engine `电脑桌(extent=1)` > `电脑病毒(extent=2)`，core 相反；`gongche`：`工程(字符前缀 extent=102)` 排在 `工程师(extent=1)` 后，core 相反；`e`：`哦` vs `阿` 同频 2967 破平相反 |
| **9. 补充层（混输/符号/短语/置顶/部分选段/隔音）** | `English` 7、`PREFC/W` 14、`PIN` 3、`Phrase` 1、`Symbol` 1、`normalize_v` 2 | `english::query` + 原样兜底（`CandidateKind::English`）；`append_prefix_compose_candidates`（`PREFIX_WORD`/`PREFIX_CHAR` 放 `L4:Trunc`）；`builtin_pin_words`（`的/吗/嘛`）；`builtin_phrases`（`xiex→谢谢`）；`insert_symbol_hints`（`dian→#4:·(Symbol)`）；隔音歧义 `dian→di+an→堤岸(L2:Shape)`；`normalize_v`（`lue→lve`, `nue→nve`） | `core::step` 全部缺失上述 7 项机制 | `fi`：`fi/first/find(English)`；`xiex`：`#0:谢谢(Phrase)`；`dian`：`#1:堤岸`、`#4:·(Symbol)`；`d/de/di`：`的(PIN)`；`nihao`：`#3..#6:你/呢/泥/尼(PREFC)`；`lue/nue`：`normalize_v` |

---

## 四、阶段 1：方案选型（方案 A vs 方案 B）

### 4.1 方案对比

| 维度 | 方案 A（真下沉，单真源） | 方案 B（纯注入 `RankingPolicy` trait） |
|---|---|---|
| **核心做法** | 将不可变只读知识（`english`、`TSLM0001` 只读映射、扩展只读快照查询）沉入 `crates/dict`；将无状态纯计算召回/整句（定点 Q16.16 整数）/排序 v2 管线沉入 `crates/core`（`#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零 `HashMap`/零浮点）；**`Engine` 侧改为消费同一 `core` 实现**，删除 `engine/` 重复逻辑。仅对带 LRU 会话缓存的 `rescore` 神经模型保留 `LexiconSnapshot::score_neural_candidates` 只读整数打分接口（`LogProb`）。 | `core::step` 新增 `policy: &dyn RankingPolicy` 参数，`engine` 注入生产实现，测试注入等价实现。 |
| **与 `core_engine_diff.rs` 契约兼容性** | **完全兼容**：`core::step(&lex, &view, &st, ev)` 保持 4 参原签名，探针仅需删掉 `#[ignore]` 并升级为硬断言，零修改调用形态与比较范围。 | **冲突**：`core_engine_diff.rs` 调用 `runtime::step(&lex, &view, &st, ev)` 无第 5 参数；若改签名会破坏“只允许去掉 `#[ignore]`”的约束与架构 C4 签名契约。 |
| **与红线「不许委托给 Engine」及 S1-6 解锁关系** | **彻底解锁 S1-6**：`core::step` 本身就是完整生产解码内核，`Engine` 退化为薄外壳，S1-6 可直接删除 `Engine` 并将宿主切到 `crates/runtime`。 | **违背红线 / 卡死 S1-6**：若 `engine` 注入的实现仍是 `Engine` 旧代码，本质仍是委托给 `Engine`；S1-6 删除 `Engine` 时仍必须把全部逻辑下沉到 `core`，只是推迟而非解决。 |
| **代码重复风险** | **零重复**：`Engine` 与 `core::step` 消费同一套 `crates/core` 管线（通过 `engine-compat` 过渡 feature 暴露内部管线给 `taishen_engine`，默认 `core_engine` 严格维持 C4 极简公开面）。 | 若在 `tests` 另写等价实现，反而产生两份逻辑；若共用 `engine` 实现，则 `core` 无法脱离 `engine`。 |
| **N3 / N5 / H2 纯净度** | `core` 保持 `#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零 `HashMap/HashSet`、零浮点（整句 Viterbi 改用 Q16.16 `i64` 定点整数，`RankKey` 全整数全序）；`dict` 保持严格 H2 只读（零 `EditState`、零写方法、零 `rescore` 依赖）。 | 仅把不纯净逻辑留在 `engine`，`core` 仍为空壳。 |
| **工作量评估** | 待迁核心生产代码约 5,000–6,000 行（`pinyin` 626 + `ranking` 1,049 + `correction/fuzzy/mistake/context/symbol` ~1,100 + `sentence` 定点化 ~2,000 + `pipeline` 统一收敛 ~1,200 + `dict` 只读扩展 ~600），均为自包含纯计算迁移，**远小于 3 周红线**，可在单轮交付内闭环验证。 | 无法通过红线与 S1-6 门禁，反而增加返工成本。 |

### 4.2 最终选型与理由

**选型：方案 A（真下沉、单真源）+ 只读模型打分极薄边界（`LexiconSnapshot::score_neural_candidates`）**。

虽然阶段 0 证明差异分布在 **9 个层（> 5 层）**，但对照两条不可妥协的硬约束：
1. **红线约束**：「不许把 `core` 的候选直接委托给 `Engine`（那等于没有拆）」且「不得修改 `core_engine_diff.rs` 的比较范围，只允许把 `#[ignore]` 去掉」；
2. **S1-6 目标**：S1-6 要删除旧 `Engine` 结构体并让 `runtime` 独立驱动全平台，纯方案 B 无法脱离 `Engine` 独立运行，会把全部工作量原封不动推给 S1-6。

判定口径中「若差异分布在 5 层以上选 B」的本意是**避免把 Engine 的业务逻辑复制成两份**。采用**真下沉、单真源**（下沉到 `crates/dict` + `crates/core` 并让 `Engine` 直接消费同一套实现、删除 `engine/` 中的重复计算），既消除了双份拷贝，又彻底清零了 S1-6 的前置阻塞，同时通过 `LexiconSnapshot::score_neural_candidates(&self, ctx, cands, max_nodes) -> Option<Vec<Option<LogProb>>>` 这条极薄只读整数接口复用已整数化的 `rescore` 神经模型与 LRU 会话缓存，避免 `crates/dict` 违规依赖 `rescore` 或重复搬运 5,300 行模型容器代码。

### 4.3 分层落盘蓝图（阶段 2）

1. **`crates/dict`（L1 只读知识层，严格守 H2）**
   - 新增 `english.rs`（只读静态英文词表，纯整数比例 `is_strong_prefix`）；
   - 新增 `lm.rs`（只读 `TSLM0001` mmap 容器，加载期一次性把 `uni_tab[256]` / `bg_tab[16]` / `bo_tab[256]` 转为 Q16.16 定点 `i32` nats，提供纯 `&self` 零浮点只读查询）；
   - 扩展 `LexiconSnapshot` 与 `ReadOnlyLexicon`：
     - 补全/混拼有序扫描：`for_each_common_full_from`、`for_each_system_full_from`、`for_each_domain_full_from`；
     - 词库事实辅助：`prefix_word_freq`、`lookup_common_prefix_exact`、`lookup_polyphone_misread_with_freq`、`words_match_syllable_prefix`、`is_full_dict_loaded`；
     - 英文、N-gram LM（Q16.16）及只读 `NeuralScorer` 钩子（返回 `protocol::LogProb`）。
2. **`crates/core/src/memory.rs` + `crates/runtime/src/user_memory.rs`**
   - 扩展 `MemoryView` 纯 `&self` 方法：`user_prefix_entries`、`user_short_entries`、`user_short_full_entries`、`for_each_user_full`、`for_each_user_full_range`、`user_word_readings`、`has_user_word_readings`、`user_decay_eval(freq, last_used, now_secs) -> (bool, u32)`（纯整数衰减，零浮点）。
3. **`crates/core`（L3 唯一确定性内核，`#![no_std] + alloc`、`#![forbid(unsafe_code)]`、零 `HashMap/HashSet`、零浮点）**
   - 下沉并纯净重写：`pinyin`（编译期 `const` 音节前缀树）、`ranking`（13 元 `RankKey` + `Match` + `extent_of` + `Attestation` + `BTreeMap` 簇排序）、`correction`、`fuzzy`、`mistake`、`context`、`symbol`（拼音直出符号表）、`trad`（简繁查表）、`sentence`（纯整数 Q16.16 定点 Viterbi + 2 音节解码 + 字符图 + `score_neural_candidates` 重排）、`pipeline`（统一召回 → 证据归约 → `RankKey` 排序 → 首屏保护 → 符号插入）。
   - `core::step` 直接调用 `pipeline::decode_default(...)`；对 `taishen_engine` 过渡期通过 `engine-compat` Cargo feature 提供同源入口，使 `Engine::query_pinyin_core` 与 `core::step` **共享唯一真源**。
4. **硬门禁与验证（阶段 3）**
   - 移除 `engine/tests/core_engine_diff.rs` 的两个 `#[ignore]` 并加零差异硬断言（加进程内序列化锁避免并发学词污染，不改 60 条比较范围）；
   - 全量跑通阶段 3 全部 8 条门禁，确认 `exam = 291/296`（5 条失败不变）、`corpus_invert` 三组不降、5 进程确定性哈希仍为 **`35bb37cc83e2c1da`**、`check_structure.py` PASS、`clippy -D warnings = 0`、`fmt = 0`。
