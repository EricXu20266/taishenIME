# S3-1 设计文档 — 三段管线（信道 FST + 召回 → 打分 → 过滤）

- **状态**：设计定稿（本轮仅交付设计文档，零实现代码改动）
- **日期**：2026-12-09
- **分支 / 基线提交**：`feature/omniplatform-p0-s0-s05` @ `8d0ba4c`（版本号 `0.2.4`）
- **前置已完成项**：P0 / S0 / S0.5 / S1 / S2 / S6-1 / S3-5（`objective.toml`）/ S3-3（`EventLog`）
- **下游依赖项**：S3-2（V1 WFST 实验与 `decode.bin` 决策）、S3-4（反事实门禁与慢脑 `ranking_weights` 优化器）
- **冻结行为基线（实测 @ `8d0ba4c`）**：
  - 单元测试：`cargo test --workspace --release -- --test-threads=1` → **203 passed**
  - 考试基线：`exam.exe --cases tools/eval/exam-cases.tsv` → **291/296**（已知缺陷 11/11）
  - 语料反演（HEAD 实测）：`full_pinyin = 96.14%`（KSPC `3.089`）、`typo_injected = 74.60%`（KSPC `3.089`）、`article_words = 72.59%`（KSPC `2.763`）
  - 跨进程确定性（5 轮）：`unique_hashes = 1`，首哈希 **`f5abd6b070e8b316`**

---

## D1 · 现状盘点（基于 `8d0ba4c` 实测行号）

> **历史文献勘误声明**：`docs/ARCHITECTURE-OMNIPLATFORM.md` §4（第 559–574 行）中引用的 `engine/src/lib.rs:646-655`、`query_all(:3716)`、`query_all_shuangpin(:6092)`、`lib.rs:724-726 ranking_v2 / shadow_snapshot` 均指向**已在 S1-6/S1-7（提交 `9820c0d`）整目录退役删除的旧 `engine/`**，属于**历史参考，需重新定位**。以下盘点 100% 基于当前工作树 `crates/core/src/pipeline.rs`（物理总行数 **3979 行**，非空代码/注释行 **3803 行**；生产代码 `:1..=3649`，单元测试 `:3650..=3979`）及相邻文件实测定位。

### D1.1 `pipeline.rs` 全量函数逐项三段归属表（含全部 `pub fn` 与私有函数）

| 现有函数（含可见性与行号区间） | 物理行数 | 目标三段归属 | 保留 / 拆解 / 合并 / 删除 | 判断理由 |
|---|---:|---|---|---|
| `DecodeConfig::default`（`fn`, `:99-125`） | 27 | 配置投影（跨段只读） | **拆解** | 按段拆为 `ChannelConfig` / `RecallConfig` / `ScoreConfig` / `FilterConfig`，消除单结构跨段透传全部字段 |
| `DecodeConfig::from_options`（`pub fn`, `:130-167`） | 38 | 配置投影（`step` 入口） | **保留并瘦身** | 保留作为 `DecodeOptions → 分段配置` 的唯一纯整数转换入口，未来消费 `RankingWeights` |
| `meta_tier_for_source`（`pub(crate) fn`, `:181-192`） | 12 | 过滤段尾投影（Present） | **保留（收归 `filter::present`）** | 供 `step.rs` 特殊模式（`v` 符号 / `u` 拆字）与常规候选共用诊断 `tier` 映射 |
| `meta_tier_from_candidate`（`fn`, `:195-221`） | 27 | 过滤段尾投影（Present） | **合并进 `ScoreTrace::diag_tier`** | 原本从 `Candidate.attest` 二次推导 `diag_tier`，迁入 `ScoreTrace` 方法避免重复分支 |
| `detect_cap_state`（`pub fn`, `:249-261`） | 13 | 信道段（Channel） | **保留（迁入 `channel`）** | 从原始按键串提取 `CapState`（Lower/Capitalize/Upper），纯输入形态分析 |
| `apply_cap`（`pub fn`, `:263-283`） | 21 | 过滤段尾投影（Present） | **保留（迁入 `filter::present`）** | 仅作用于最终输出的英文候选展示文本，不影响 `raw_word`、打分与学习 |
| `split_cn_en_camel`（`pub fn`, `:285-303`） | 19 | 信道段（Channel） | **保留（迁入 `channel`）** | 识别 `woshiEric` 这类中英驼峰切分点，属纯输入串词法切分 |
| `is_builtin_pin_word`（`pub fn`, `:323-325`） | 3 | 打分段（Score） | **保留（迁入 `score`）** | 判断内置词级置顶（`的/吗/嘛`），仅在计算 `explicit_rank` 时读取 |
| `builtin_phrase`（`pub fn`, `:328-333`） | 6 | 召回段（Recall） | **保留（迁入 `recall`）** | 内置快捷短语查表，仅召回段短语子阶段使用 |
| `lookup_phrase_effective`（`fn`, `:337-350`） | 14 | 召回段（Recall） | **保留（迁入 `recall`）** | 合并用户短语优先与空词库保护，不再在长句词长过滤处二次重查 |
| `user_short_hit`（`fn`, `:353-362`） | 10 | 召回段（Recall） | **保留（迁入 `recall`）** | 日期简码让位用户简拼词与中英混输用户词可信度辅助判断 |
| `ln_q20_from_centi`（`fn`, `:365-388`） | 24 | 打分段（Score） | **保留（迁入 `score`）** | 纯整数泰勒级数计算 `ln(y/100)` Q20 定点值，单声母用户词衰减加成核心算子 |
| `calibrate_exact_freq_with_lm`（`fn`, `:391-417`） | 27 | 打分段（Score） | **保留并扩展返回值** | 精确词库词频的一元 LM 校准；改造为同时返回 `(calibrated_freq, lm_q20, bonus)` 写入 `ScoreTrace` |
| `shape_common_lm_freq`（`fn`, `:421-428`） | 8 | 打分段（Score） | **保留（迁入 `score`）** | 简拼常用词无词频时的一元 LM 定点映射（`0..=3800`） |
| `Candidate::default` / `new` / `with_reason` / `with_pinyin` / `cluster_key` / `Deref` / `PartialEq`（`pub fn` + trait impl, `:464-545`） | 82 | 跨段候选载体 | **删除 `Candidate`，替换为 `CandidateRecord`** | 旧 `Candidate` 混杂 12 个散落 `bool` 与名不副实的 `score: Option<i32>`，由 `CandidateRecord` 统一替代 |
| `first_index_of`（`fn`, `:547-549`） | 3 | 召回段（Recall） | **删除或内联为私有辅助** | 仅用于查找英文区起点与短语豁免，改用 `PositionHint` 与显式短语豁免条件后不再依赖位置扫描 |
| `permute_all`（`fn`, `:551-569`） | 19 | 过滤段（Filter） | **保留（迁入 `filter`）** | 按 `RankKey` 排序索引重排候选切片的无克隆原地置换算子 |
| `split_syllables_lenient_str`（`pub fn`, `:571-612`） | 42 | 信道段（Channel） | **保留（迁入 `channel`）** | 含隔音符与不完整声母尾串的宽松音节切分，属信道切分算子 |
| `ambiguous_compose_split`（`fn`, `:614-638`） | 25 | 召回段（Recall · 前缀选段辅助） | **保留（迁入 `recall::compose`）** | 需查 `LexiconSnapshot` + `MemoryView` 消解歧义音节数（如单音节与双音节并存词），故归入 Recall 而非纯无词库的 Channel |
| `split_compose_syllables_for`（`pub fn`, `:640-717`） | 78 | 召回段 / `step` 组词切分辅助 | **拆解** | 纯隔音符/贪心音节切分下沉 `channel`，查词库消歧的 `ambiguous_compose_split` 留在 `recall::compose`，对 `step.rs:1018` 保持签名兼容 |
| `decode_pinyin_candidates`（`pub fn`, `:747-757`） | 11 | 管线总编排入口 | **合并为统一 `decode` 入口** | 仅是 `decode_pinyin_candidates_with_compose` 的无组词薄包装，收口为 `pipeline::decode` |
| `decode_pinyin_candidates_with_compose`（`pub fn`, `:761-873`） | 113 | 管线总编排 + 过滤段尾投影 | **拆解** | 前半上下文提取（`:772-827`）归编排入口；末尾 44 行 `Candidate → PipelineCandidate` 映射（`:829-872`，与双拼 `:1278-1321` 完全重复）合入 `filter::present` |
| `decode_shuangpin_candidates`（`pub fn`, `:876-1322`） | 447 | 信道段 `S`（前 60 行）+ 下游复用 | **删除独立管线，降为 `ShuangpinChannel`** | 上游双拼格展开迁入 `ShuangpinChannel`（`ChannelModel` 实现），下游召回、整句注入、打分、首屏保护与尾投影 100% 走统一三段管线 |
| `decode_pinyin_full`（`pub fn`, `:1325-2388`） | 1064 | 跨三段巨石函数 | **彻底拆解并删除** | 内部塞入 28 个编号子阶段（见表 D1.2），拆为 `FullPinyinChannel` + 模块化 `RecallStage` 表 + `score_candidates` + `filter_and_present` |
| `source_to_kind`（`fn`, `:2391-2400`） | 10 | 过滤段尾投影（Present） | **保留（迁入 `filter::present`）** | `Source → protocol::CandidateKind` 纯映射 |
| `apply_sentence_candidates`（`fn`, `:2403-2548`） | 146 | 召回段（Recall · 整句子阶段） | **保留并拆清职责（迁入 `recall::sentence`）** | 负责整句准入门控、调用 `sentence::decode_*` 及短语组共识抬升，并将分解前的 `lattice_score_q20` / `neural_logprob` / `phrase_group_lift_q20` 完整写入 `SentenceEvidence` |
| `inject_sentence_entries`（`pub fn`, `:2551-2699`） | 149 | 召回段（Recall · 整句准入与合池） | **保留（收为 `pub(crate)`，迁入 `recall::sentence`）** | 它是**召回期候选池合入与早剪枝**（按与本批榜首整句的 `delta_q20` 决定哪些整句进入候选池或升级已有 `Combo/Correction/Fuzzy` 词条），在全局 `Score` 之前运行 |
| `append_prefix_compose_candidates`（`pub fn`, `:2702-2848`） | 147 | 召回段（Recall · 前缀选段子阶段） | **保留（收为 `pub(crate)`，迁入 `recall::compose`）** | 产出消费前 `cut` 个音节的 `PREFIX_WORD` 与首音节 `PREFIX_CHAR` 候选记录（写 `consumed_syllables`），属典型召回器 |
| `attach_form_variants`（`pub fn`, `:2851-2875`） | 25 | 召回段（Recall · 形态派生的末阶段） | **保留（收为 `pub(crate)`，迁入 `recall::variants`）** | 为已召回的中文文本候选派生 `Form::Emoji` 变体并写 `PositionHint.cluster_anchor`；必须在 `Score` 前完成以便同批参与 `RankKey` 簇锚定排序 |
| `rank_and_truncate`（`pub fn`, `:2878-2955`） | 78 | **跨段耦合函数**（Score + Filter） | **拆解并删除原包装** | `:2889-2898` 调 `reduce_candidates` 属 **Score**；`:2900-2924` 簇锚点对齐属 **Score 收尾**；`:2926-2954` 全序排列、同簇坑位限额 `cluster_slot_limit` 与容量截断 `page_size * max_pages`（含降权尾保留）属 **Filter** |
| `reduce_candidates`（`fn`, `:2958-3461`） | 504 | 打分段（Score 核心） | **重写为纯函数 `score_candidates`** | 当前直接原地改写 `&mut [Candidate]` 的 `reasons` 与 `attest`；改写为只读 `&[CandidateRecord]` 产出等长 `Vec<ScoreTrace>`，消除隐式交叉污染 |
| `rank_v2_order`（`pub fn`, `:3463-3486`） | 24 | 过滤段（Filter · 全序排序） | **保留并改为只读 `ScoreTrace`** | 改由 `ScoreTrace::to_rank_key()` + `ranking::cluster_sort_order` 计算确定性全序排列，不再重扫词库语义 |
| `apply_first_page_protections`（`pub fn`, `:3488-3609`） | 122 | 过滤段（Filter · 首页保护重排） | **保留（迁入 `filter::guards`，追加位移记账）** | 属于**过滤段的槽位预算与首页保护重排**（非打分修正：它不改候选内在得分，而是按 `page_size` 首屏配额将超额补全、次级整句、被阻断多音字推迟到第 2 页起，并将两字母手滑放回槽位 1/2），每次移动写入 `PageGuardTrace` |
| `reposition_promoted_english`（`pub fn`, `:3611-3632`） | 22 | 过滤段（Filter · 首页槽位重排） | **保留（迁入 `filter::guards`，写 `ENGLISH_REPOSITIONED`）** | 当存在可信中文候选时把提权英文移到前 2 条中文之后，属首屏展示槽位编排（Filter），非打分修正 |
| `insert_symbol_hints`（`pub fn`, `:3635-3648`） | 14 | 过滤段（Filter · 固定槽位注入） | **保留（迁入 `filter::guards`，写 `SYMBOL_INSERTED`）** | 在排序与首屏保护全部完成后，将拼音直出符号（如 `dian → ·`）硬插到首屏固定第 5 槽（`SYMBOL_HINT_SLOT = 4`），属过滤/呈现层固定槽位装配 |

> **完备性校验**：`pipeline.rs` 生产区内共 **24 个 `pub fn` / `pub(crate) fn`（含公开关联方法）** 与 **14 个私有函数**，已 100% 列入上表，零遗漏。测试模块 `mod tests`（`:3651-3979`，含 2 个夹具辅助函数 + 8 个 `#[test]`）在迁移全程保留作为回归锚点，并在 B6 升级为直接断言 `ScoreTrace` 与 `PresentationModel`。

### D1.2 `decode_pinyin_full`（1064 行）内部 29 个编号子阶段拆解表

`decode_pinyin_full`（`:1325-2388`）之所以被架构文档统称为「27 阶段」（实测源码带编号注释共 **29 个子阶段**：`0`..`24` 共 25 个编号，另含 `14b`、`19b`、`20b`、`22b`），是因为把**信道切分、13 种召回源、4 处池内早剪枝、打分归约、首屏重排**全部串在一个可变 `Vec<Candidate>` + `BTreeSet<String>` 上：

| 原编号与行号 | 现有职责简述 | 目标归属段 | 目标落点 |
|---|---|---|---|
| 序言 `:1330-1407` | 空串/`secure_mode` 短路、`parse_delimited`、隔音符切分 `delim_syls`、`is_full_pinyin` | **Channel** | `FullPinyinChannel::expand` |
| `0.` `:1408-1418` | 日期/时间/星期/农历简码种子（`rq/sj/xq/nl` 等）预采样 | **Recall** | `StageId::DATETIME_SHORTCODE`（直接写 `SlotHint::DatetimeHead`，废除先采样到局部变量再到 `22b` 拼接的跨千行耦合） |
| `1.` `:1420-1471` | 词库精确/前缀直出 + 显式隔音符前缀掩码过滤 | **Recall** | `StageId::DICT_EXACT_AND_PREFIX` |
| `2.` `:1473-1502` | 精确段可信度判定（查 `exact_word_freq` / `is_user` / `is_common`，算 `exact_has_credible`） | **Recall**（信号） | 合入 `StageId::DICT_EXACT_AND_PREFIX`，写 `RawFreqProfile.exact_key_freq` 与 `RecallSignals.exact_has_credible` |
| `3.` `:1504-1531` | 英文精确命中预判（算 `suppress_pinyin_correction`） | **Recall**（门控） | `StageId::ENGLISH_PRECHECK`（写入 `RecallPool` 门控上下文） |
| `4.` `:1533-1560` | 前缀补全（`completion_candidates_meta`） | **Recall** | `StageId::COMPLETION` |
| `5.` `:1562-1577` | 繁体模式补充原生繁体词条（`query_trad_meta`） | **Recall** | `StageId::NATIVE_TRAD` |
| `6.` `:1579-1597` | 快捷短语精确查表（用户短语优先于内置短语） | **Recall** | `StageId::PHRASE` |
| `7.` `:1599-1658` | 简拼 / 缩写+全拼 / 混拼（`Combo`）四路查询 | **Recall** | `StageId::COMBO` |
| `8.` `:1660-1687` | 模糊音容错（`Channel` 产出变体键 → `Recall` 查词） | **Channel + Recall** | `Channel::noise_variants(Fuzzy)` + `StageId::FUZZY` |
| `9.` `:1689-1720` | 拼写纠错 `spelling_variants`（`Channel` 变体 + `Recall` 查词） | **Channel + Recall** | `Channel::noise_variants(Spelling)` + `StageId::CORR_SPELLING` |
| `10.` `:1722-1738` | 2 字母高频手滑白名单 | **Channel + Recall** | `Channel::noise_variants(TwoLetterTypo)` + `StageId::CORR_TWO_LETTER` |
| `11.` `:1745-1791` | 多打字母删字容错 `deletion_variants` | **Channel + Recall** | `Channel::noise_variants(Deletion)` + `StageId::CORR_DELETION` |
| `12.` `:1793-1886` | 邻键/相邻交换纠错 `correction_variants`（含二次模糊音叠加与常用词/词频筛选） | **Channel + Recall** | `Channel::noise_variants(NeighborSwap)` + `StageId::CORR_NEIGHBOR` |
| `13.` `:1888-1922` | 漏打字母容错 `insertion_variants` | **Channel + Recall** | `Channel::noise_variants(Insertion)` + `StageId::CORR_INSERTION` |
| `14.` `:1924-1944` | 易错读音提示 `mistake::lookup` + `RANKING_CANDIDATE_BUDGET(4096)` 池硬上限截断 | **Channel + Recall** | `Channel::noise_variants(PronunciationMistake)` + `StageId::CORR_MISTAKE` |
| `14b.` `:1946-1956` | 自然语言拼音触发日期候选（`riqi/shijian` 等） | **Recall** | `StageId::DATETIME_PINYIN` |
| `15.` `:1958-2077` | 中英混输候选生成、两字母纯英文清场与英文前缀提权标记 | **Recall** | `StageId::ENGLISH_MIX` |
| `16.` `:2079-2107` | 整句解码注入 + 强双字整句命中时清理弱纠错项 | **Recall** | `StageId::SENTENCE` |
| `17.` `:2109-2136` | P2-1 多音字误读纠错通道（`POLYPHONE_HARD_CAP = 2`） | **Recall** | `StageId::POLYPHONE_MISREAD` |
| `18.` `:2138-2152` | 显式隔音符全候选音节前缀一致性过滤 | **Recall**（收口校验） | `StageId::DELIM_CONSISTENCY_PRUNE`（召回出口一致性剪枝，在 `Score` 前剔除违背用户隔音符切分的跨阶段召回项） |
| `19.` `:2154-2178` | 前缀选段候选（`PREFIX_WORD` / `PREFIX_CHAR`） | **Recall** | `StageId::PREFIX_COMPOSE` |
| `19b.` `:2180-2192` | 增量组词态边界过滤（只保留 `1..=剩余音节数` 的纯汉字项） | **Recall**（收口校验） | `StageId::COMPOSE_BOUNDARY_PRUNE` |
| `20.` `:2194-2205` | 繁体模式展示去重（按转繁后文本保留首条） | **Recall**（收口去重） | `StageId::TRAD_EQUIV_DEDUP`（必须在 `Score` 前保持与现行相同的候选池集合，因为池级信号如 `primary_user_count` 依赖池成员） |
| `20b.` `:2207-2210` | Emoji 形态变体挂接 `attach_form_variants` | **Recall** | `StageId::EMOJI_VARIANTS` |
| `21.` `:2212-2233` | 词级最大词长过滤（`<= 10` 字，整句与短语豁免） | **Recall**（收口校验） | `StageId::MAX_WORD_LEN_PRUNE`（短语直接按 `c.source == Source::Phrase` 豁免，废除先删再查表插回 `0` 号位的补丁写法） |
| `22.` `:2235-2321` | 中英驼峰混输（`woshiEric`）合成候选 | **Recall** | `StageId::CAMEL_CN_EN` |
| `22b.` `:2323-2337` | 日期简码种子前置 | **Recall** | 与阶段 `0.` 合并为单一 `StageId::DATETIME_SHORTCODE`（`explicit_rank = DATETIME(0)` 天然在 `RankKey` 排第一，无需物理 `splice(0..0)` 才保位，仅需同组保序） |
| `23.` `:2339-2352` | `InputShape::build` + `rank_and_truncate` + `shadow_snapshot` | **Score + Filter** | 拆为 `score_candidates`（Score）+ `filter_and_present` 前半（排序/簇限额/容量截断）；**彻底删除 `shadow_snapshot`** |
| `24.` `:2354-2382` | 组词态多字预算/单字兜底，或首屏保护 + 英文让位 + 拼音直出符号 | **Filter** | `filter_and_present` 后半（`FilterMode::Compose` / `FilterMode::Standard`），全量写入 `PageGuardTrace` |

### D1.3 5 张 side-table 的历史渊源与当前代码现物定位

#### （1）历史基准核实（`9820c0d^:engine/src/lib.rs:359-368`，初始化于 `:638-642` — 历史参考）

在退役前的 `Engine` 结构体中，与 `all_candidates: Vec<String>` 按下标严格等长对齐的 5 张 side-table 原物为：

1. `candidate_src: Vec<Source>`（候选主来源）
2. `candidate_meta: Vec<CandidateMeta>`（`tier`, `reasons`, `score`, `match_level`, `form`, `consumed_syllables`）
3. `candidate_cluster: Vec<Option<String>>`（Emoji 等派生形态所属的本体词簇键）
4. `candidate_features: Vec<Option<CandidateFeatures>>`（18 维 `f32` 归约特征快照，供旧 `exam --explain` 读取）
5. `candidate_sentence_spans: Vec<Option<Vec<SentenceWordSpan>>>`（整句候选的分词词块轨迹）

#### （2）当前代码（`8d0ba4c`）中的 5 处现物定位与判断依据

S1-6 删除 `engine/` 时，上述 5 张表**并未真正合并为单一可归因记录**，而是演变成了 `pipeline.rs` + `step.rs` + `memory.rs` 中的 **「四重结构体断层 + 管线内 5 组平行侧表/冗余快照」**。具体现物与判断依据如下：

| # | 历史 side-table（参考） | 当前 `8d0ba4c` 现物精确位置 | 判断依据（源码实证） | 现状缺陷 |
|---|---|---|---|---|
| **ST-1** | `candidate_src` | `Candidate.source`（`pipeline.rs:434`）→ `source_to_kind`（`:2391`）→ `PipelineCandidate.{source, kind}`（`:231-232`）→ `step::DecodedCandidate.{source, kind}`（`step.rs:51-52`）→ `CandidateDiag.source_name`（`memory.rs:165`），外加召回期同步维护的去重侧集 **`cand_seen: BTreeSet<String>`**（`:935, :1531, :2196, :2853`） | `cand_seen` 与 `Vec<Candidate>` 分离维护，每逢 `truncate`/`retain` 必须在 `:1943, :2019, :2106, :2151` 全表重扫重建；且 `PipelineCandidate` 与 `step::DecodedCandidate` 12 个字段逐字相同（`step.rs:1634` `pipeline_to_decoded` 纯搬运） | 双容器易失步；跨模块重复定义一模一样的 12 字段中间表 |
| **ST-2** | `candidate_meta` | `Candidate.{reasons, score, form, consumed_syllables}`（`pipeline.rs:435-458`）+ `meta_tier_from_candidate`（`:195-221`）→ `PipelineCandidate.{tier, match_level, form, score, consumed_syllables, reasons}`（`:233-240`） | `CandidateMeta` 的 6 个字段被原样摊入 `PipelineCandidate` 与 `CandidateDiag`（`memory.rs:166-171`）；其中 `Candidate.score: Option<i32>` 仅在 `:997, :1491, :1784, :1873` 存入**精确键词频**，绝非候选总分 | `score` 命名严重误导：整句、简拼、补全候选在 `exam --explain` 中 `score` 列全为 `-` |
| **ST-3** | `candidate_cluster` | `Candidate.cluster: Option<String>`（`pipeline.rs:459`）+ `rank_and_truncate` 内临时侧表 **`anchor_meta: BTreeMap<String, (Match, bool, u8)>`**（`:2902`）与 **`counts: BTreeMap<String, usize>`**（`:2931`）+ `ranking::cluster_sort_order` 内 **`anchors: BTreeMap`**（`ranking.rs:556`） | 仅 `attach_form_variants`（`:2869`）写入 `c.cluster`；随后在 `rank_and_truncate` 与 `cluster_sort_order` 中三次构造以 `cluster_key` 为键的临时 `BTreeMap`；到 `:857` / `:1306` 转 `PipelineCandidate` 时 **`cluster` 字段被直接丢弃** | 同一簇关系在打分后半段与排序中被建表扫描 3 次，且出管线即丢失簇归属 |
| **ST-4** | `candidate_features` | `Candidate.attest: Option<ranking::Attestation>`（`pipeline.rs:460`，定义于 `ranking.rs:587-618` 共 30 字段）+ `reduce_candidates` 内按候选下标对齐的 **4 组平行 `Vec` 侧表**：`facts: Vec<WordFact>`（`:2976`）、`context_lifts: Vec<u8>`（`:2978`，含 `bigram_lifts: Vec<u32>` `:2993`）、`match_levels: Vec<Match>`（`:3022`）、`sentence_flags: Vec<bool>`（`:3023`） | 旧 18 维 `f32` `CandidateFeatures` 因违反 `core` 零浮点红线在 S1-6 被删，只留下内部 `Attestation`；而 `:854-857` 转 `PipelineCandidate` 时 **`c.attest` 被整体丢弃**（仅抽出 `match_level` 1 个字节），导致 `exam.rs:613` 与 `runtime` 完全拿不到词频校准、用户衰减、bigram、神经 LM 等任何归因因子 | **这是当前「分数不可归因」的直接根因**：归约证据在离开 `pipeline.rs` 前被截断销毁 |
| **ST-5** | `candidate_sentence_spans`（及旧双轨快照 `shadow_snapshot`） | ① `Candidate.{sentence_score_q20, sentence_neural_scored, sentence_spans}`（`pipeline.rs:444-446`）；② `PipelineOutput.shadow_snapshot: Option<(InputShape, Vec<Candidate>)>`（`:743`，由 `DecodeRequest.capture_shadow` `:734` 控制） | ① `sentence_spans` 在 `inject_sentence_entries`（`:2679, :2694`）克隆写入，但全文件**零读取**，`sentence.rs:140, 159` 标有 `#[allow(dead_code)]`，转 `PipelineCandidate` 时直接丢弃；② `shadow_snapshot` 标有 `#[allow(dead_code)]`（`:742`），生产入口 `:825` 恒传 `capture_shadow: false`，全仓仅 `pipeline.rs:3726, 3827` 单测引用 | `sentence_spans` 写而不用、出管线即丢；`shadow_snapshot` 是架构 §4 点名必须删除的历史双轨遗留物 |

---

## D2 · 三段边界定义

```text
信道（Channel）  : ChannelInput（原始键串/双拼码/组词剩余音节）   → ChannelSpace Ω（音节路径格 + 噪声变体生成器）
召回（Recall）   : (&ChannelSpace, &RecallCtx)                 → RecallOutput（去重 CandidateRecord 池 + 池级信号）
打分（Score）    : (&[CandidateRecord], &ScoreCtx)             → Vec<ScoreTrace>（等长定点因子分解，零候选增删）
过滤（Filter）   : (Vec<CandidateRecord>, &FilterCtx)          → PresentationModel（全序排列 + 首屏保护 + 截断 + 展示投影）
```

> **C4 门禁硬约束**：`crates/core/src/lib.rs` 对外导出的 `pub fn` 必须严格保持 `{"classify_ref", "step"}`（由 `tools/check_structure.py:620-627` 硬门禁锁死，且禁止 `pub mod`）。因此以下三段类型与函数均为 `crates/core/src/pipeline/` 内部模块（`pub(crate)`），仅将只读诊断类型 `ScoreTrace` / `PageGuardTrace` / `GuardMoves` / `FreqOrigin` 通过 `pub use` 挂到 `CandidateDiag` 上供 `runtime`、`exam --explain` 与 S3-4 反事实门禁消费。

### D2.1 四段（信道 + 三段核心）权限矩阵总览

| 阶段 | 允许读取的状态 | **严禁**读取的状态（编译期由参数类型物理隔离） | 是否可改候选集合基数 | `#![no_std]` / 纯函数性质 |
|---|---|---|---|---|
| **1. Channel** | `ChannelInput`（从 `EditState` 提取的按键切片、组词音节切片）、`ChannelConfig`（`fuzzy_flags`、`correction_enabled`）、静态音节/双拼/纠错表 | **严禁读** `LexiconSnapshot`、`MemoryView`、`EditState` 本体、墙钟、上文 `rolling_cjk` | 不触碰候选（只产出键空间 Ω） | `#![no_std] + alloc`，纯函数，无副作用，无全局单例 |
| **2. Recall** | `ChannelSpace`、`&dyn LexiconSnapshot`、`&dyn MemoryView`、`RecallCtx`（从 `EditState` 提取的 `now_secs`/`prev_word`/`neural_ctx`/模式位）、`RecallConfig` | **严禁读** `EditState` 本体（`cursor`/`page`/`page_len`/`punct` 等 UI 状态）、`ScoreConfig`（`sort_mode`/置顶表）、`FilterConfig`（`page_size`/`max_pages`/`cluster_slot_limit`） | **唯一允许产出与早剪枝候选的阶段**（硬上限 `RANKING_CANDIDATE_BUDGET = 4096`） | `#![no_std] + alloc`，纯确定性（仅用 `BTreeSet`，零 `HashMap`），无墙钟 |
| **3. Score** | `&[CandidateRecord]`（只读切片！）、`&dyn LexiconSnapshot`（词频/一元 LM/bigram）、`&dyn MemoryView`（pin/demote/衰减/学习上下文）、`&InputShape`、`ScoreConfig` | **严禁读** `EditState`、`FilterConfig`（`page_size`/`max_pages`/`cluster_slot_limit`）；**严禁改** `CandidateRecord` 文本或增删重排候选 | **严禁增删或重排**（输出 `Vec<ScoreTrace>` 长度恒等于输入切片长度） | `#![no_std] + alloc`，纯函数，全定长整数零浮点，无全局单例 |
| **4. Filter** | `Vec<CandidateRecord>`（已填入 `ScoreTrace`）、`RecallSignals`、`FilterCtx`（`page_size`/`max_pages`/`cluster_slot_limit`/`CapState`/`traditional_mode`/`ascii_mode`/`active_pinyin`）、静态 `symbol::hints_for_pinyin` 与 `trad::to_traditional` | **严禁读** `LexiconSnapshot`、`MemoryView`、`EditState` | 只允许减量截断（簇限额、总页数容量、组词多字预算）+ 首屏位置调整 + 最多 1 条固定槽位符号提示 | `#![no_std] + alloc`，纯函数（仅用 `BTreeMap` 做簇计数），无副作用 |

### D2.2 逐段接口草案与现有函数映射

#### （1）信道段（Channel）

- **输入与输出类型签名草案**：
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  pub(crate) enum ChannelId {
      FullPinyin,
      Shuangpin { scheme_idx: u8 },
  }

  #[derive(Clone, Copy, Debug)]
  pub(crate) struct ChannelInput<'a> {
      pub raw_input: &'a str,
      pub active_code: &'a str,
      pub compose_syls: Option<&'a [String]>,
      pub compose_char_first: bool,
      pub compose_chars_empty: bool,
      pub fuzzy_flags: u32,
      pub correction_enabled: bool,
  }

  pub(crate) trait ChannelModel {
      fn id(&self) -> ChannelId;
      fn expand(&self, input: &ChannelInput<'_>) -> ChannelSpace;
      fn noise_variants(&self, space: &ChannelSpace, kind: NoiseKind) -> Vec<NoiseVariant>;
  }
  ```
- **状态隔离与纯函数性质**：不接收 `LexiconSnapshot`、`MemoryView`、`EditState`。`noise_variants` 采用**按类别惰性展开**（`Fuzzy` / `Spelling` / `TwoLetterTypo` / `Deletion` / `NeighborSwap` / `Insertion` / `PronunciationMistake`），因为是否需要展开某类纠错变体取决于前序召回池是否已充足（`records.len() < GEN_SUFFICIENT_COUNT` 等），将「如何从输入键生出变体键（Channel 职责）」与「何时查词库（Recall 闸门职责）」干净解耦。
- **现有函数映射**：`detect_cap_state`、`split_cn_en_camel`、`split_syllables_lenient_str`、`split_compose_syllables_for`（纯音节切分部分）、`decode_pinyin_full` 序言（`:1355-1406`）、`decode_shuangpin_candidates` 音节格展开段（`:917-933`），以及对 `fuzzy::*`、`correction::*`、`mistake::lookup`、`shuangpin::*` 的调用。

#### （2）召回段（Recall）

- **输入与输出类型签名草案**：
  ```rust
  pub(crate) fn recall_candidates(
      ctx: &RecallCtx<'_>,
      cfg: &RecallConfig,
      channel: &dyn ChannelModel,
      space: &ChannelSpace,
  ) -> RecallOutput;
  ```
  内部由一张静态有序阶段表 `&[RecallStage]` 驱动，每个阶段签名为 `fn(&RecallCtx<'_>, &RecallConfig, &dyn ChannelModel, &ChannelSpace, &mut RecallOutput)`，按 `space.enabled_stages` 位掩码执行并自动在 `CandidateRecord::{origin_stage, stage_mask}` 上留痕。
- **状态隔离与纯函数性质**：只读 `LexiconSnapshot` 与 `MemoryView`；`EditState` 在进入管线前已被编排层投影为纯标量（`now_secs`、`prev_word`、`neural_ctx`、`ascii_mode`、`traditional_mode`、`in_compose`），召回段拿不到 `EditState` 引用。`RecallOutput` 将 `Vec<CandidateRecord>` 与 `seen: BTreeSet<String>` 封装在同一结构体的私有不变量下，提供 `insert_unique` 与 `retain_and_sync`，彻底根除手动同步 `cand_seen` 漏刷的隐患。
- **现有函数映射**：`builtin_phrase`、`lookup_phrase_effective`、`user_short_hit`、`ambiguous_compose_split`、`apply_sentence_candidates`、`inject_sentence_entries`、`append_prefix_compose_candidates`、`attach_form_variants`，以及 `decode_pinyin_full` 的子阶段 `0`..`22b` 与 `decode_shuangpin_candidates` 的词库/尾码/整句/混输/选段召回逻辑（`:939-1250`）。

#### （3）打分段（Score）

- **输入与输出类型签名草案**：
  ```rust
  pub(crate) fn score_candidates(
      ctx: &ScoreCtx<'_>,
      cfg: &ScoreConfig,
      records: &[CandidateRecord],
  ) -> Vec<ScoreTrace>;
  ```
- **状态隔离与纯函数性质**：输入是不可变切片 `&[CandidateRecord]`，从类型签名上**物理禁止**在打分段增删候选、交换顺序或偷偷篡改 `CandidateRecord.text` / `source`。只读查询 `recall::batch_word_facts`、`LexiconSnapshot::{lm_unigram_log10_q20, bigram_scores, is_strong_english_prefix}`、`MemoryView::{learned_context, context_prior, is_demoted_for, is_pinned_for, is_scoped_pinned}`。`# [no_std] + alloc`，零浮点，零全局状态。
- **现有函数映射**：`reduce_candidates`（`:2958-3461`）、`rank_and_truncate` 中的簇锚点对齐块（`:2900-2924`，前移至 `score_candidates` 尾部以保证 Emoji 变体的 `ScoreTrace` 本身携带对齐后的 `match_level`/`demoted`/`explicit_rank`/`effective_match_tier`）、`is_builtin_pin_word`、`ln_q20_from_centi`、`calibrate_exact_freq_with_lm`、`shape_common_lm_freq`。

#### （4）过滤段（Filter + Present）

- **输入与输出类型签名草案**：
  ```rust
  pub(crate) fn filter_and_present(
      ctx: &FilterCtx<'_>,
      records: Vec<CandidateRecord>, // 每条均已完成 rec.score_trace = traces[i]
  ) -> PresentationModel;
  ```
- **状态隔离与纯函数性质**：**不接收 `LexiconSnapshot`、不接收 `MemoryView`、不接收 `EditState`**。所有排序与首屏保护决策 100% 只能依据 `CandidateRecord` 自身的 `score_trace`、`source`、`form`、`length`、`evidence.flags` 与 `RecallSignals` 完成！
  - *关键清理点*：现行 `apply_first_page_protections`、`reposition_promoted_english`、`insert_symbol_hints`、`rank_v2_order` 经源码逐行核查，**本来就不调用任何 `dict.*` 或 `memory.*` 方法**——将它们放入无 `dict`/`memory` 参数的 `filter_and_present`，可直接由编译器永久锁死这一纯净边界。
- **内部固定四步流水线**：
  1. **全序排序**：由 `rec.score_trace.to_rank_key()` + `ranking::cluster_sort_order` + `permute_all` 完成严格全序排列，写入每条记录的 `score_trace.page_guard.rank_after_score = i as u16`。
  2. **配额裁剪**：执行同簇坑位上限 `cluster_slot_limit` 裁剪与 `page_size * max_pages` 总容量截断（保留最多 `cap / 2` 条降权尾项并打标 `GuardMoves::DEMOTED_TAIL`）。
  3. **模式化首屏保护与槽位编排**：
     - `FilterMode::Compose`：执行多字候选预算 `page_size * 3` 与 `compose_char_first` 单字置首（写 `GuardMoves::COMPOSE_CHAR_FIRST`）。
     - `FilterMode::Standard`：依次执行 `apply_first_page_protections`（写对应 `GuardMoves` 位）、条件触发 `reposition_promoted_english`（写 `ENGLISH_REPOSITIONED`）、当 `allow_symbol_hints` 为真时执行 `insert_symbol_hints`（写 `SYMBOL_INSERTED`），最后统一回填每条存活候选的 `rank_final = idx as u16`。
  4. **唯一展示投影（Present）**：合并现行全拼（`:829-872`）与双拼（`:1278-1321`）两份完全重复的 44 行转换代码，应用 `apply_cap` / `trad::to_traditional` / `source_to_kind` / `learnable` 规则，一步产出 `PresentationModel`（同时取代 `PipelineCandidate` 与 `step::DecodedCandidate`）。

---

## D3 · `CandidateRecord` 与 `ScoreTrace` 类型草案

> **编译验证说明**：以下全部类型已在独立 `#![no_std]` + `#![forbid(unsafe_code)]` 验证包（Edition 2024，零外部依赖，仅 `core` + `alloc`）中通过 `cargo clippy --all-targets -- -D warnings`、`cargo test` 与 `cargo fmt --check` 编译实测。64 位目标下实测内存尺寸：**`ScoreTrace = 104 bytes`（`Copy`）**、**`PageGuardTrace = 6 bytes`（`Copy`）**、**`CandidateRecord = 328 bytes`**；所有打分与长度字段均采用定长整数（`u8`/`u16`/`i16`/`u32`/`i32`/`i64`），**零 `f32`/`f64`，零平台字长相关的 `usize`**，确保 Windows `i686`（32 位 TSF DLL 所在目标架构）与 `x86_64` / `aarch64` 字段语义与取值上界 100% 一致。

### D3.1 5 张表合并对照与信息取舍账本

| 原表 / 现物 | 合并进 `CandidateRecord` 的目标字段 | 合并后丢弃什么 | 原本被误丢、本轮**恢复保留**什么 |
|---|---|---|---|
| **ST-1** `candidate_src` + `cand_seen` | `source: Source`、`origin_stage: StageId`、`stage_mask: u32`（去重集收归 `RecallOutput::seen` 私有维护） | 丢弃 `step::DecodedCandidate` 与 `PipelineCandidate` 的双份结构拷贝（二合一为 `PresentationCandidate`） | **新增保留**多阶段触碰轨迹 `origin_stage` + `stage_mask`（例如某词由词库召回后又被补全或整句阶段升级，位图完整留痕） |
| **ST-2** `candidate_meta` | `length: LengthProfile`（`consumed_syllables` 等）、`evidence.reasons: u32`、`raw_freq.exact_key_freq: Option<u32>`、`form: Form` | 废弃 `Candidate::score: Option<i32>` 这一歧义字段名（对外兼容列改名/映射自 `exact_key_freq`） | `tier` 与 `match_level` 直接由 `ScoreTrace` 读取，不再在出管线时二次猜测 |
| **ST-3** `candidate_cluster` | `position_hint.cluster_anchor: Option<String>` | 删除 `rank_and_truncate` 中重复建表的 `anchor_meta` 临时表（簇属性对齐在 `Score` 尾部一次完成） | **恢复保留**簇锚点信息直至 `Filter` 结束（可供调试探针观察某 Emoji 变体依附于哪个本体词） |
| **ST-4** `candidate_features` + `Attestation` + 4 组对齐 `Vec` | `score_trace: ScoreTrace` | **永久丢弃**旧 engine 的 18 维 `f32` `CandidateFeatures` 浮点数组（违反 N5 零浮点红线） | **核心恢复**：将原本在 `Candidate → PipelineCandidate` 时被彻底丢弃的 30 项归约证据 + 一元 LM 校准增量 + 用户衰减分 + bigram/学习联想拆分 + 神经 LM 分数全部以定长整数保留在 `ScoreTrace` 中并透传到 `CandidateDiag` |
| **ST-5** `candidate_sentence_spans` + `shadow_snapshot` | `evidence.sentence: Option<SentenceEvidence>`（含 `spans: Vec<SentenceWordSpan>` 及拆分前的 `lattice_score_q20` / `neural_logprob` / `channel_penalty_q20`） | **永久删除** `PipelineOutput.shadow_snapshot` 与 `DecodeRequest.capture_shadow`（不再需要克隆整份排序后候选池） | **恢复保留**整句候选在被神经重排与短语组共识覆盖前的各分项 Q20 得分与 `SentenceWordSpan` 分词轨迹 |

### D3.2 Rust 类型定义草案（`#![no_std]` + `#![forbid(unsafe_code)]` 实测通过）

```rust
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use protocol::LogProb; // pub type LogProb = i32 (1/1024 nat, Q10)

/// 召回子阶段稳定编号（0..=31），用于 `origin_stage` 与 `stage_mask` 位图溯源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct StageId(pub u8);

impl StageId {
    #[inline]
    pub const fn bit(self) -> u32 {
        1u32 << (self.0 & 31)
    }
}

/// 召回期布尔证据位（合并现 `Candidate` 上 12 个散落 `bool` 字段，定长 `u16`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvidenceFlags(pub u16);

impl EvidenceFlags {
    pub const EXPLICIT_PROMOTED: u16 = 1 << 0;
    pub const EXPLICIT_DATETIME: u16 = 1 << 1;
    pub const LOOSE_COMBO: u16 = 1 << 2;
    pub const EXACT_DELETION: u16 = 1 << 3;
    pub const VARIANT_PREFIX: u16 = 1 << 4;
    pub const PHRASE_GROUP: u16 = 1 << 5;
    pub const SECONDARY_SENTENCE: u16 = 1 << 6;
    pub const EXACT_SPELLING_SINGLE: u16 = 1 << 7;
    pub const TWO_LETTER_TYPO: u16 = 1 << 8;
    pub const STRONG_TWO_CHAR: u16 = 1 << 9;
    pub const COMBO_COMMON_CHECKED: u16 = 1 << 10;
    pub const CLEAN_COVERAGE: u16 = 1 << 11;

    #[inline]
    pub const fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }
}

/// 原始频次档案（消除现 `Candidate::score` 与 `dict_freq` 的混淆）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RawFreqProfile {
    pub dict_freq: Option<u32>,
    pub exact_key_freq: Option<u32>,
    pub dict_layer: Option<u8>,
}

/// 定长整数长度与覆盖档案（严禁使用平台字长相关的 `usize`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LengthProfile {
    pub hanzi_chars: u16,
    pub total_chars: u16,
    pub pinyin_bytes: u16,
    pub segment_count: u8,
    pub consumed_syllables: u8,
}

/// 位置提示与形态簇锚点（合并原 `candidate_cluster` 侧表）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotHint {
    #[default]
    Natural = 0,
    DatetimeHead = 1,
    PhraseHead = 2,
    ExplicitPromoted = 3,
    FixedPageSlot(u8) = 4,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PositionHint {
    pub slot: SlotHint,
    pub cluster_anchor: Option<String>,
}

/// 整句候选在召回期的定点分解证据（合并原 `candidate_sentence_spans` 侧表）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentenceEvidence {
    pub lattice_score_q20: i64,
    pub channel_penalty_q20: i64,
    pub neural_logprob: Option<LogProb>,
    pub neural_contrib_q20: i64,
    pub phrase_group_lift_q20: i64,
    pub total_score_q20: i64,
    pub ref_score_q20: i64,
    pub delta_to_top_q20: i64,
    pub abbrev_edges: u8,
    pub seg_mask: u64,
    pub spans: Vec<SentenceWordSpan>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecallEvidence {
    pub matched_pinyin: Option<Arc<str>>,
    pub reasons: u32,
    pub flags: EvidenceFlags,
    pub sentence: Option<SentenceEvidence>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FreqOrigin {
    #[default]
    None = 0,
    ExactKey = 1,
    SysFreq = 2,
    DictLayer = 3,
    LmCalibrated = 4,
    ShapeLm = 5,
    SentenceMapped = 6,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardMoves(pub u16);

impl GuardMoves {
    pub const PROMOTED_OVER_COMPLETION: u16 = 1 << 0;
    pub const POLYPHONE_DEFERRED: u16 = 1 << 1;
    pub const SECONDARY_SENTENCE_DEFERRED: u16 = 1 << 2;
    pub const COMPLETION_DEFERRED: u16 = 1 << 3;
    pub const VARIANT_DEFERRED: u16 = 1 << 4;
    pub const TYPO_REPOSITIONED: u16 = 1 << 5;
    pub const ENGLISH_REPOSITIONED: u16 = 1 << 6;
    pub const SYMBOL_INSERTED: u16 = 1 << 7;
    pub const COMPOSE_CHAR_FIRST: u16 = 1 << 8;
    pub const DEMOTED_TAIL: u16 = 1 << 9;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageGuardTrace {
    pub rank_after_score: u16,
    pub rank_final: u16,
    pub moves: GuardMoves,
}

/// 单候选完整定点分数归因（104 字节，`Copy`，零浮点，零 `usize`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScoreTrace {
    pub scored: bool,
    // 1. 来源优先级与用户主权（N10）
    pub explicit_rank: u8,
    pub demoted: bool,
    pub rare_demoted: bool,
    pub match_level: Match,
    pub oov_demoted: bool,
    pub effective_match_tier: u8,
    pub form_rank: u8,
    // 2. 长度惩罚与结构覆盖
    pub pref_rank: u8,
    pub extent_rank: u8,
    pub segment_count: u8,
    pub hanzi_chars: u16,
    // 3. 用户记忆权重与时间衰减
    pub user_tier: u8,
    pub user_freq: u32,
    pub user_raw_freq: u32,
    pub user_decay_score: u32,
    // 4. Bigram / 上下文联想
    pub context_lift: u8,
    pub ctx_learned_capped: u8,
    pub ctx_bigram: u8,
    // 5. 词频与静态一元 LM
    pub common_order: u32,
    pub base_freq: u32,
    pub freq_origin: FreqOrigin,
    pub lm_unigram_q20: i32,
    pub lm_calib_delta: i16,
    pub lexicon_freq: u32,
    // 6. 整句信道惩罚与 rescore 神经 LM（Q20 / Q10 LogProb）
    pub sentence_lattice_q20: i64,
    pub channel_penalty_q20: i64,
    pub neural_logprob: LogProb,
    pub neural_contrib_q20: i64,
    pub phrase_group_lift_q20: i64,
    // 7. S3-4 慢脑层内定点线性微调项（S3-1 恒为 0）
    pub linear_bonus_q20: i64,
    // 8. Filter 段首页保护与槽位位移账本
    pub page_guard: PageGuardTrace,
}

/// 合并 5 张侧表后的唯一内部候选记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateRecord {
    pub text: String,
    pub source: Source,
    pub form: Form,
    pub origin_stage: StageId,
    pub stage_mask: u32,
    pub raw_freq: RawFreqProfile,
    pub length: LengthProfile,
    pub position_hint: PositionHint,
    pub evidence: RecallEvidence,
    pub score_trace: ScoreTrace,
}
```

### D3.3 `ScoreTrace` 全因子归因字典（全部定长整数、零浮点）

| 因子族 | 字段名 | 定长整数类型 | 取值范围 | 来源数据 | 是否可关闭（配置开关 / 慢脑约束） |
|---|---|---|---|---|---|
| **来源优先级 & N10 主权** | `explicit_rank` | `u8` | `0..=4`（`0=Datetime, 1=Phrase, 2=Pinned, 3=Promoted, 4=Natural`） | `Source` + `MemoryView::{is_pinned_for, is_scoped_pinned}` + `BUILTIN_PIN_WORDS` | 内置置顶可由 `use_builtin_pins=false` 关闭；**用户 `Pinned(2)` 受 N10 保护，永不可关闭** |
| 同上 | `demoted` | `bool`（入键转 `u8` `0..=1`） | `false` / `true` | `MemoryView::is_demoted_for` + `WordFact::valid_single_reading` | **用户显式降权受 N10 保护，永不可关闭** |
| 生僻字惩罚 | `rare_demoted` | `bool`（入键转 `u8` `0..=1`） | `false` / `true` | `pinyin::has_rare_hanzi`（非常用/非用户/非显式） | 可由 `ranking_weights.toml` `enable_rare_demote` 关闭（默认 `true`） |
| 来源/匹配层级 | `match_level` / `oov_demoted` / `effective_match_tier` | `Match(u8)` / `bool` / `u8` | `match_level: 0..=6`；`effective_match_tier: 0..=9` | `InputShape` + `ranking::match_of` + `credible_exact_freq` + `english_prefix_demote_oov` | OOV 降级可设 `english_prefix_demote_oov = 0` 关闭；tier 门槛由 `credible_exact_freq` 控制 |
| 形态优先级 | `form_rank` | `u8` | `0..=2`（`0=Text, 1=Emoji, 2=Symbol`） | `CandidateRecord.form` | `emoji_enabled = false` 时无 `Emoji(1)` 产生 |
| **长度与切分惩罚** | `pref_rank` | `u8` | `0..=2` | `sort_mode`（`0=默认, 1=单字优先, 2=长词优先`）× `hanzi_chars` | `sort_mode = 0` 时恒为 `0`（默认关闭） |
| 同上 | `extent_rank` | `u8` | `0..=255` | `ranking::extent_of`（音节覆盖差 / 补全超出字数 / 次级整句惩罚 `10`） | 结构匹配不变量，不可关闭（次级整句惩罚值可调） |
| 同上 | `segment_count` | `u8` | `1..=255` | 词库直出 `1` / 整句分词块数 `2..` / 松散简拼字数 | 结构匹配因子，不可关闭 |
| 同上 | `hanzi_chars` | `u16` | `0..=128`（受 K4 128 字符上限约束） | `c.text.chars().filter(is_hanzi).count()` | 只读观测事实，不可关闭 |
| **用户记忆权重** | `user_tier` | `u8` | `0..=3`（`0` 最优，`3` 无加成） | `WordFact::{is_user, user_active}` + `primary_user_count` + `user_raw_freq` | 无用户词或 `secure` 模式（N11）下自然恒为 `3` |
| 同上 | `user_freq` / `user_raw_freq` / `user_decay_score` | `u32` / `u32` / `u32` | `0..=u32::MAX`（衰减分以 `1/100` 为单位；单声母融合经 `ln_q20_from_centi`） | `MemoryView::user_decay_eval` + `WordFact::user_freq` | `secure` 模式零读取/零学习；单声母对数系数可由 `ranking_weights` 设 `0` 关闭加成 |
| **Bigram / 上下文** | `context_lift` / `ctx_learned_capped` / `ctx_bigram` | `u8` / `u8` / `u8` | `0..=255`（`context_lift = max(learned, bigram)`） | `MemoryView::{learned_context, context_prior}` + `context::lookup` + `LexiconSnapshot::bigram_scores` | `context_enabled = false` 时三项全归 `0`；内置联想可设 `context_builtin_weight = 0` 单独关闭 |
| **词频与一元 LM** | `common_order` | `u32` | `0..=u32::MAX - 1`（未命中恒 `u32::MAX`） | `LexiconSnapshot::common_rank` | 只读常用词表序，不可关闭 |
| 同上 | `base_freq` / `freq_origin` / `lm_unigram_q20` / `lm_calib_delta` / `lexicon_freq` | `u32` / `FreqOrigin(u8)` / `i32` / `i16` / `u32` | `lm_unigram_q20`: Q20 `log10`（未命中 `i32::MIN`）；`lm_calib_delta`: `-3800..=3800`；`lexicon_freq`: `0..=u32::MAX` | `LexiconSnapshot::{exact_word_freq, lm_unigram_log10_q20}` + `SentenceEvidence::total_score_q20` | 一元 LM 校准可由 `enable_lm_freq_calibration = false` 关闭（关闭时 `lexicon_freq == base_freq`） |
| **整句信道 & 神经 LM** | `sentence_lattice_q20` / `channel_penalty_q20` | `i64` / `i64` | Q20 定点对数（`1.0 = 1_048_576`；`channel_penalty_q20 >= 0`） | `sentence::decode_*`（含 `edit_cost_q20`、`abbrev_penalty_q20`、`low_freq_penalty_q20`） | 各惩罚项在 `ranking_weights.toml` 中独立设为 `0` 即可单项关闭 |
| 同上 | `neural_logprob` / `neural_contrib_q20` | `i32`（Q10 nat）/ `i64`（Q20） | `neural_logprob`: `i32::MIN`（未跑）或 `(-2^30..=0)`；`neural_contrib_q20`: `(lp << 10) * w_milli / 1000` | `LexiconSnapshot::score_neural_candidates`（底层 `crates/rescore` 纯整数推理） | `neural_lm_weight_milli = 0` 时完全关闭（且 `runtime::neural_lm` 零磁盘 IO、零 mmap） |
| 同上 | `phrase_group_lift_q20` | `i64` | `0` 或 `0..=20 * 2^20`（默认 `629_146` 即 `0.6 * 2^20` 按神经权重放大） | `recall::phrase_group_guess` 命中非完整覆盖整句 | `phrase_group_consensus_lift_q20 = 0` 可关闭 |
| **慢脑层内微调** | `linear_bonus_q20` | `i64` | `-64 * 2^20 ..= 64 * 2^20`（**S3-1 恒为 `0`**） | `Score` 段按 `ranking_weights.toml` `[linear_tiebreak]` 计算 | `linear_tiebreak.enabled = false`（S3-1 默认关闭，S3-4 慢脑开启优化） |
| **首页保护归因** | `page_guard.{rank_after_score, rank_final, moves}` | `u16` / `u16` / `GuardMoves(u16)` | 名次 `0..=4096`（后插符号 `u16::MAX`）；`moves` 10 位掩码 | `Filter` 段每次推迟、提权、让位、硬插动作写入 | 组词态下自动跳过首屏保护；常规态受 `ranking_weights` 首屏配额控制 |

**可归因性判定准则（门禁可执行断言）**：
1. **分数完全归因**：任意两条同簇外候选 $a, b$ 在 `Score` 段后的先后次序，100% 由 `(a.score_trace.to_rank_key(), &a.text) < (b.score_trace.to_rank_key(), &b.text)` 唯一决定，不存在任何落在 `ScoreTrace` 之外的隐藏排序键。
2. **位移完全归因**：最终 `PresentationModel` 中任意候选若 `rank_final != rank_after_score`，则候选池内必存在至少一条 `page_guard.moves.0 != 0` 的首页保护记录解释该位移。

---

## D4 · 双拼降为信道 `S` 的方案

### D4.1 上游信道 `ShuangpinChannel` 做什么 vs 下游复用什么

现状中 `decode_shuangpin_candidates`（`:876-1322`，447 行）是一条从头到尾自立门户的平行管线。迁入三段架构后，`decode_shuangpin_candidates` 被彻底删除，双拼收敛为 `ChannelModel` 的一个具体实现 `ShuangpinChannel { scheme_idx: u8 }`：

```text
全拼输入 ─▶ FullPinyinChannel::expand  ─┐
                                        ├─▶ ChannelSpace Ω ─▶ recall_candidates ─▶ score_candidates ─▶ filter_and_present
双拼输入 ─▶ ShuangpinChannel::expand   ─┘
```

- **上游 `ShuangpinChannel` 独占职责（约 85 行，零词库访问）**：
  1. 按 `scheme_idx` 查 `shuangpin::scheme_by_index(scheme_idx)`，将输入切成偶数码对 `code[..pairs_len]` 与奇数码尾键 `tail_code`。
  2. 对偶数码对调用 `scheme.decode_lattice(&code)` 得到 `ShuangpinLattice`，展开最多 8 条全拼路径 `lat.expand_paths(8)` 填入 `ChannelSpace.paths: Vec<PhoneticPath>`，同时填入 `slots`（供双拼整句音节格解码）。
  3. 对奇数码尾键产出 `tail_initial: Option<String>`（如声母前缀）与 `tail_decoded_pinyins: Vec<String>`（`scheme.decode(&tail_code)` 单键全拼候选）。
  4. 构造双拼专属 `shape_key`（无尾码取 `primary_delimited`，有 `tail_initial` 取 `"{primary_delimited}'{tail_initial}"`，否则取 `code`），以及 `ChannelSpace.enabled_stages` 画像与 `allow_symbol_hints = false`。
- **下游 100% 复用的共享模块**：
  - **Recall 共享**：`StageId::DICT_EXACT_AND_PREFIX`（遍历 `space.paths` 的 `1..=8` 条路径）、`StageId::SHUANGPIN_TAIL`（仅当 `!space.tail_code.is_empty()` 时激活）、`StageId::FUZZY`、`StageId::SENTENCE`（`inject_sentence_entries`）、`StageId::ENGLISH_MIX`、`StageId::PREFIX_COMPOSE`（`append_prefix_compose_candidates`）、`StageId::TRAD_EQUIV_DEDUP`、`StageId::EMOJI_VARIANTS`（`attach_form_variants`）、`StageId::MAX_WORD_LEN_PRUNE`。
  - **Score 共享**：100% 共用 `score_candidates`（零双拼分支）。
  - **Filter + Present 共享**：100% 共用 `filter_and_present`（`rank_v2_order`、簇限额、容量截断、`apply_first_page_protections`、`reposition_promoted_english`、大小写/简繁展示投影）。

### D4.2 全拼与双拼现存 6 处细微行为差异的数据化对齐表（防合流踩坑）

为确保双拼合流后**既有行为零漂移**，源码对拍识别出的 6 处现存差异全部通过 `ChannelSpace` 数据字段显式表达，禁止在 `Score` / `Filter` 中写 `if shuangpin` 特判：

| # | 差异点（源码行号对照） | 全拼现状（`decode_pinyin_full`） | 双拼现状（`decode_shuangpin_candidates`） | 合流后的数据驱动表达方式 |
|---|---|---|---|---|
| 1 | 精确匹配挂载的 `pinyin` | `:1464` 挂 `WordEntry.pinyin` | `:975` 偶数码精确命中统一挂 `primary_arc`（主路径全拼） | `PhoneticPath` 携带 `exact_pinyin_override: Option<Arc<str>>`；双拼填 `primary_arc`，全拼填 `None` |
| 2 | 模糊音触发门控 | `:1661` `is_full_pinyin` 即触发，且额外查 `query_short_meta` | `:1010` 仅当主路径召回后 `candidates.is_empty()` 才作空池兜底，只查 `query_with_split_meta` | `ChannelSpace` 携带 `fuzzy_policy: FuzzyPolicy::{AlwaysWithShort, EmptyPoolFallbackOnly}` |
| 3 | QWERTY 全拼纠错与简拼 `Combo` | 启用阶段 `6, 7, 9..14, 17, 22` | 不启用（双拼 2 键 `vs` 是单音节 `zhong`，绝非简拼 `v+s` 或全拼漏字母） | 由 `ChannelSpace.enabled_stages` 位图精确控制启用阶段集 |
| 4 | 整句解码入口 | `:2482` 调字符串级 `sentence::decode_meta_with_context` + 双音节回退 | `:1109` 偶数码调 `sentence::decode_syllable_lattice(&lat.slots, ...)`；奇数码调 `decode_meta_with_context` + 3 槽回退 | `ChannelSpace` 携带 `lattice_slots: Option<Vec<Vec<String>>>`，`StageId::SENTENCE` 有 `slots` 时走音节格解码，无 `slots` 时走字符串解码 |
| 5 | 英文精确词抑制条件 | `:2001` `!exact_has_credible && !dict_has_credible_mixed && ...` | `:1093` `has_exact_eng && !looks_like_pinyin_code`（例如 `code` 本身不是合法全拼前缀时直接抑制双拼整句并提权英文） | 英文混输阶段读取 `space.raw_code_is_pinyin_like` 与统一的 `cn_has_common` 判定策略枚举 |
| 6 | 拼音直出符号槽（第 5 位） | `:2379` 调 `insert_symbol_hints(active_pinyin)`（如单音节 `dian → ·`） | `:1273-1277` **不调用**（4 键双拼 `dian` 是双音节 `di'an`，不是「点」`dm`） | `ChannelSpace.allow_symbol_hints`：全拼非组词态为 `true`，双拼冻结为 `false` |

### D4.3 双拼现有测试覆盖盘点与迁移期零退化保障

- **全仓现有双拼测试盘点（实测仅 5 处，考试与语料反演覆盖为 0）**：
  1. `crates/core/src/shuangpin.rs:595` `every_syllable_round_trips_across_all_schemes`（4 套独立方案全音节编解码往返）
  2. `crates/core/src/shuangpin.rs:612` `golden_vectors_and_lattice`（音节格展开金标）
  3. `crates/core/src/step.rs:2856` `shuangpin_mode_semicolon_full_preedit_and_compose`（微软双拼 `vs`/`x;` 全拼展开预编辑与增量组词）
  4. `crates/runtime/tests/quality_regressions.rs:115` `shuangpin_mspy_and_flypy_and_semicolon_key`（微软双拼 vs 小鹤双拼分号键与首屏候选）
  5. `crates/runtime/tests/ffi_step.rs:169`（FFI 双拼配置开关切换）
  - **盲区事实**：`tools/eval/exam-cases.tsv`（296 题）与 `tools/corpus_invert`（500 句 + 69 词）当前全部运行在全拼模式（`shuangpin_mode = false`）。
- **迁移期硬保障措施**：
  在动手合并双拼前（见 D6 **批次 B5 入场条件**），先用当前未改动的 `decode_shuangpin_candidates` 对 **4 套独立双拼方案（`0=mspy, 1=flypy, 2=sogou, 3=zrm`）× 240 组代表性输入**（覆盖偶数码单字/多字词、奇数码声母尾串、微软双拼 `;` 韵母、零声母 `aa/an/ang`、模糊音空池回退、中英混输 `work/idea`、繁体模式）采集确定性 SHA-256 金标测试集；B5 合流后要求 **960 组输出（`text`, `source`, `tier`, `match_level`, `consumed_syllables`, `reasons`）100% 逐项相等**，通过后才允许在 B6 删除旧函数。

---

## D5 · 配置 Schema 草案（只出草案，本轮不落地文件）

### D5.1 `crates/schema/channels/*.toml` 字段设计

目录布局草案：
- `crates/schema/channels/full_pinyin.toml`（全拼合法音节表、`v → ü` 归一规则、隔音符与声母前缀集）
- `crates/schema/channels/shuangpin.toml`（6 个方案索引 `0..=5`：`mspy`、`flypy`、`sogou`、`zrm` 及兼容别名 `ziguang`、`jiajia` 的声韵键位映射与零声母规则）
- `crates/schema/channels/fuzzy.toml`（10 组模糊音位标志 `0..=9` 与双向音节改写对）
- `crates/schema/channels/correction.toml`（拼写纠错规则、QWERTY 邻键表、2 字母手滑白名单、易错读音提示表及单类召回上限）

| 文件与节 | 字段名 | 类型 | 是否必须 | 默认值（等价当前基线） | 影响哪一段 | 说明 |
|---|---|---|---|---|---|---|
| `*.toml` `[meta]` | `schema_version` | `u32` | **必须** | `1` | 编译期校验 | Schema 版本号，`xtask` 严格校验 `== 1` |
| `*.toml` `[meta]` | `channel_id` | `String` | **必须** | `"full_pinyin"` 等 | Channel | 信道唯一标识符 |
| `full_pinyin.toml` `[rules]` | `normalize_v_to_u_umlaut` | `bool` | **必须** | `true` | Channel | `lv/nv → lü/nü` 键空间归一 |
| `full_pinyin.toml` `[rules]` | `delimiter` | `String` | **必须** | `"'"` | Channel | 显式隔音符字符 |
| `full_pinyin.toml` `[rules]` | `max_split_variants` | `u16` | 可选 | `32`（组词消歧 `64`） | Channel | 歧义切分路径展开上限（对齐 `pipeline.rs:1362, 628`） |
| `full_pinyin.toml` `[recall_profile]` | `allow_symbol_hints` | `bool` | **必须** | `true` | Filter | 是否启用首屏第 5 槽拼音直出符号 |
| `shuangpin.toml` `[[scheme]]` | `index` / `id` / `name` | `u8` / `String` / `String` | **必须** | `0..=5`（`0="mspy"`..） | Channel | 与 `settings.toml` `shuangpin_scheme` 严格同序 |
| `shuangpin.toml` `[[scheme]]` | `uses_semicolon` | `bool` | **必须** | `mspy=true`, `flypy=false`... | Channel & Classify | 控制 `EditState.semicolon_active`（与 `classify.bin` α 联动） |
| `shuangpin.toml` `[[scheme]]` | `initial_map` / `final_map` / `zero_initial_mode` | 表 / 表 / `String` | **必须** | 现 `shuangpin.rs:29-257` | Channel | 声母键、韵母键（一对多音节）及零声母双字母规则 |
| `shuangpin.toml` `[lattice]` | `max_expanded_paths` | `u8` | 可选 | `8` | Channel | `ShuangpinLattice::expand_paths(8)` 路径上限 |
| `shuangpin.toml` `[lattice]` | `fuzzy_policy` | `String` | **必须** | `"empty_pool_only"` | Channel + Recall | 对齐双拼空池模糊音兜底语义 |
| `shuangpin.toml` `[recall_profile]` | `allow_symbol_hints` | `bool` | **必须** | `false` | Filter | 双拼默认关闭全拼读音符号直出槽 |
| `fuzzy.toml` `[[pair]]` | `bit` / `name` / `from` / `to` / `position` | `u8` / `String` / `String` / `String` / `String` | **必须** | `0..=9`（`z/zh`, `n/l`, `an/ang`...） | Channel | 位序严格对齐 `FUZZY_*` 标志位，`position ∈ {"initial","final","syllable"}` |
| `correction.toml` `[caps]` | `corr_take_per_variant` | `u8` | **必须** | `3` | Recall | 单变体召回上限（`CORR_TAKE = 3`） |
| `correction.toml` `[caps]` | `sufficient_pool_count` | `u16` | **必须** | `9` | Recall | 充足池跳过纠错阈值（`GEN_SUFFICIENT_COUNT = 9`） |
| `correction.toml` `[caps]` | `soft_pool_cap` / `hard_ranking_budget` | `u16` / `u16` | **必须** | `72` / `4096` | Recall | `GEN_POOL_CAP = 72`、`RANKING_CANDIDATE_BUDGET = 4096` |
| `correction.toml` `[caps]` | `polyphone_hard_cap` / `completion_take` | `u8` / `u8` | **必须** | `2` / `2` | Recall | `POLYPHONE_HARD_CAP = 2`、`COMPLETION_TAKE = 2` |
| `correction.toml` `[[two_letter_typo]]` | `typo` / `canonical_pinyin` / `target_word` | `String` × 3 | 可选 | 现 `correction::two_letter_typo_variants` | Channel + Recall | 2 字母高频手滑白名单 |
| `correction.toml` `[[mistake_hint]]` | `wrong_pinyin` / `correct_pinyin` / `example_word` | `String` × 3 | 可选 | 现 `mistake.rs` 表 | Channel + Recall | 易错读音提示表 |

### D5.2 `crates/schema/ranking_weights.toml` 字段设计（零浮点，与 S3-4 慢脑直连）

> **零浮点铁律**：`ranking_weights.toml` 中所有对数概率、阈值、比率**一律以定长整数存储**（Q20 定点：`1.0 = 1_048_576`；毫分比：`1.0 = 1000`），严禁像旧 `runtime/src/tuning.rs` 那样存 `f64` 再调 `(v * 1048576.0).round()`，彻底杜绝 TOML 浮点解析与跨架构舍入差异。每个可调参数在 `[bounds.<field>]` 中声明 `{ min, max, step, tunable }`，供 S3-4 坐标下降优化器直接按整数步长 `step` 搜索并写回 TOML。

| 节（Section） | 字段名 | 整数类型 | 是否必须 | 默认值（100% 等价当前 `8d0ba4c`） | 合法范围 `[min, max]` | 影响哪一段 | S3-4 慢脑可调 |
|---|---|---|---|---:|---|---|---|
| `[meta]` | `schema_version` | `u32` | **必须** | `1` | `[1, 1]` | 校验 & `Provenance` | 否 |
| `[invariants]` | `respect_user_pin_demote` | `bool` | **必须** | `true` | 恒为 `true`（`false` 拒绝加载） | Score & Filter | **否（N10 硬锁）** |
| `[credibility]` | `credible_exact_freq` | `u32` | **必须** | `1600` | `[200, 10_000]` | Recall + Score + Filter | **是**（step `100`） |
| `[credibility]` | `credible_single_char_freq` | `u32` | **必须** | `2500` | `[500, 10_000]` | Score | **是**（step `100`） |
| `[credibility]` | `low_freq_exact_word_threshold` | `u32` | **必须** | `500` | `[0, 3000]` | Score | **是**（step `50`） |
| `[credibility]` | `english_prefix_demote_oov` | `u32` | **必须** | `2` | `[0, 2]` | Recall + Score | 否（离散策略档） |
| `[credibility]` | `enable_rare_demote` | `bool` | 可选 | `true` | `{false, true}` | Score | 否 |
| `[credibility]` | `enable_lm_freq_calibration` | `bool` | 可选 | `true` | `{false, true}` | Score | 否 |
| `[user_memory]` | `single_initial_user_log_scale` | `u32` | **必须** | `150` | `[0, 600]` | Score | **是**（step `15`） |
| `[user_memory]` | `single_initial_common_top100_bonus` | `u32` | 可选 | `300` | `[0, 1000]` | Score | **是**（step `25`） |
| `[context]` | `context_weight_cap` | `u32` | **必须** | `20` | `[1, 100]` | Score | **是**（step `2`） |
| `[context]` | `context_builtin_weight` | `u32` | **必须** | `32` | `[0, 255]` | Score | **是**（step `4`） |
| `[context]` | `bigram_min_count` | `u32` | **必须** | `2` | `[1, 100]` | Recall + Score | **是**（step `1`） |
| `[context]` | `context_tier1_min_lift` | `u8` | 可选 | `2` | `[1, 32]` | Score + Filter | **是**（step `1`） |
| `[sentence]` | `abbrev_penalty_q20` | `i64` | **必须** | `4_194_304`（`4.0 * 2^20`） | `[0, 31_457_280]` | Recall（整句解码） | **是**（step `262_144`） |
| `[sentence]` | `edit_cost_q20` | `i64` | **必须** | `8_388_608`（`8.0 * 2^20`） | `[0, 31_457_280]` | Recall（整句解码） | **是**（step `524_288`） |
| `[sentence]` | `low_freq_cutoff` | `u32` | **必须** | `260` | `[0, 5000]` | Recall（整句解码） | **是**（step `20`） |
| `[sentence]` | `low_freq_penalty_q20` | `i64` | **必须** | `1_048_576`（`1.0 * 2^20`） | `[0, 20_971_520]` | Recall（整句解码） | **是**（step `262_144`） |
| `[sentence]` | `two_char_strong_score_q20` | `i64` | **必须** | `-16_357_786`（`-15.6 * 2^20`） | `[-41_943_040, 0]` | Recall（整句解码） | **是**（step `524_288`） |
| `[sentence]` | `two_char_margin_score_q20` | `i64` | **必须** | `-18_454_938`（`-17.6 * 2^20`） | `[-41_943_040, 0]` | Recall（整句解码） | **是**（step `524_288`） |
| `[sentence]` | `sentence_delta_limit_q20` | `i64` | **必须** | `2_097_152`（`2.0 * 2^20`） | `[0, 20_971_520]` | Recall（整句合池） | **是**（step `262_144`） |
| `[sentence]` | `sentence_abbrev_delta_limit_q20` | `i64` | **必须** | `2_936_013`（`2.8 * 2^20`） | `[0, 20_971_520]` | Recall（整句合池） | **是**（step `262_144`） |
| `[sentence]` | `sentence_alt_split_delta_limit_q20` | `i64` | 可选 | `3_984_589`（`3.8 * 2^20`） | `[0, 20_971_520]` | Recall（整句合池） | **是**（step `262_144`） |
| `[sentence]` | `sentence_lm_floor_q20` | `i64` | **必须** | `-6_815_744`（`-6.5 * 2^20`） | `[-62_914_560, 0]` | Recall + Score | **是**（step `524_288`） |
| `[sentence]` | `phrase_group_consensus_lift_q20` | `i64` | 可选 | `629_146`（`0.6 * 2^20`） | `[0, 10_485_760]` | Recall（整句解码） | **是**（step `131_072`） |
| `[neural_lm]` | `neural_lm_weight_milli` | `i64` | **必须** | `1200`（`1.200`） | `[0, 10_000]` | Recall（神经重排） | **是**（step `100`） |
| `[neural_lm]` | `neural_rerank_top_n` | `u16` | **必须** | `16` | `[1, 64]` | Recall（神经重排） | 否（延迟预算项） |
| `[neural_lm]` | `neural_beam_width` | `u16` | **必须** | `12` | `[4, 64]` | Recall（整句束宽） | 否（延迟预算项） |
| `[neural_lm]` | `neural_sentence_lm_floor_q20` | `i64` | **必须** | `-12_792_627`（`-12.2 * 2^20`） | `[-62_914_560, 0]` | Recall + Score | **是**（step `524_288`） |
| `[linear_tiebreak]` | `enabled` | `bool` | **必须** | `false`（S3-1 锁死 `false`） | `{false, true}` | Score | S3-4 开启 |
| `[linear_tiebreak]` | `w_user_decay_milli` / `w_ctx_lift_milli` / `w_lex_freq_milli` / `w_neural_milli` | `i32` × 4 | 可选 | `0` / `0` / `0` / `0` | `[-10_000, 10_000]` | Score（写 `linear_bonus_q20`） | **是**（S3-4 主力连续微调轴） |
| `[filter]` | `cluster_slot_limit` | `u8` | **必须** | `2` | `[1, 5]` | Filter | 否 |
| `[filter]` | `page1_sentence_limit` / `long_sentence_limit` / `long_sentence_secondary_cap` | `u8` × 3 | 可选 | `3` / `10` / `7` | `[1, 10]` / `[3, 20]` / `[0, 15]` | Recall + Filter | 否 |
| `[filter]` | `page1_completion_limit` / `symbol_hint_slot` / `max_cand_word_len` | `u8` × 3 | 可选 | `1` / `4` / `10` | `[0, 3]` / `[1, 9]` / `[4, 32]` | Recall + Filter | 否 |

**与 `objective.toml` 慢脑优化器（S3-4）的读写闭环**：
1. S3-4 优化器在 `runtime`（`std` 环境）用 `toml::from_str` 加载 `crates/schema/ranking_weights.toml`（或设备本地生效补丁），遍历所有 `tunable = true` 字段按整数 `step` 做坐标下降扰动。
2. 每次扰动通过 `DecodeOptions` 注入 `RuntimeHost`，在 `tools/eval/*` + 本地 `EventLog` 上回放，产出 `CorpusReport` + `ExamSummary` + 跨权重首选稳定性 `compute_stability`，交由 `objective::Objective::score`（读取 `crates/schema/objective.toml`：`kspc=0.50, regret=0.30, stability=0.20` + `exam_hard_constraint=true`）打分。
3. 仅当 `exam` 零退化且综合损失严格优于当前权重时，由门禁构造函数封装为 `GatedUpgrade<RankingWeights>`（N8），以规范化整数 TOML 原子落盘并在会话空闲间隙切换 `MemoryView::decode_options()`（纳入 `DecodeOptions::config_hash128()` → `Provenance.config`，满足 N6）；同时 `[invariants].respect_user_pin_demote = true` 与 `RankKey` 第 0/1 槽硬编码结构从类型上保证慢脑任何权重组合都无法颠覆用户的 `pin` / `demote`（满足 N10）。

### D5.3 与 `xtask codegen` 的接入方式判断与理由

| 资产 | 接入决策 | 生成物 / 加载路径 | 判断理由 |
|---|---|---|---|
| `crates/schema/channels/*.toml` | **纯编译期生成 Rust `#![no_std]` 静态表**（**不**运行时读 TOML，**不**生成 C++ 头） | `xtask codegen` 校验全音节闭合性、双拼往返可达性、`uses_semicolon` 与 `settings.toml` 一致性后，生成 `crates/core/src/generated_channels.rs`（`&'static` 查表与 FST 转移数组）；S3-2 时 `crates/compiler` 读取同一份 TOML 离线编译 `decode.bin` | ① 音节表与双拼键位是静态语言学拓扑，慢脑绝不修改键位；② `crates/core` 是 `#![no_std]`，静态数组零解析开销、零堆分配；③ `compiler` 与 `core` 同源消费同一份 TOML，保证 V1 实验内外语义一致；④ 宿主 DLL 只跑 `interp(classify.bin)`，完全不接触音节信道，故无需 C++ 头 |
| `crates/schema/ranking_weights.toml` | **混合式：`xtask codegen` 生成 Rust 强类型与基线默认常量 + `runtime` 运行时 TOML 读写**（**不**生成 C++ 头；淘汰旧 `tuning.json`） | ① `xtask codegen` 校验范围与默认值合法性，生成 `crates/protocol/src/generated_ranking_weights.rs`（含 `#![no_std]` `Copy` 结构体 `RankingWeights`、`pub const BASELINE_RANKING_WEIGHTS` 及 `WEIGHT_BOUNDS` 元数据表），CI `git diff --exit-code` 防漂移；② `crates/runtime` 提供 `toml` 解析器与序列化器供启动加载及 S3-4 慢脑写回补丁 | ① 若仅运行时读盘，`#![no_std]` 的 `crates/core` 无法自持零 IO 默认值，单测与无文件系统嵌入端无法独立运行；② 若仅编译期生成死常量，则 S3-4 慢脑优化与用户端反事实门禁无法免重编更新权重；③ 宿主 C++ 层（TSF/IMM32/渲染窗）不参与任何候选打分或排序，生成 C++ 头只会引入零消费者的伪耦合；④ 顺带统一取代 `runtime/src/tuning.rs` 的浮点 `tuning.json`，根除 `f64_to_q20_i64` 浮点入口 |

---

## D6 · 分批迁移清单（每批 ≤ 500 行 · 可独立验证与独立回滚）

> **铁律**：
> 1. 每批净改动（新增 + 修改生产代码）严格 **≤ 500 行**；
> 2. 前一批退出条件未 100% 绿灯，**严禁**开启下一批；
> 3. **B1–B6 全程处于行为冻结期**：退出判据统一要求 `exam = 291/296`、`corpus_invert` 三组指标与 `rank_distribution` 逐字逐桶完全一致（`96.14% / 74.60% / 72.59%`，KSPC `3.089 / 3.089 / 2.763`）、5 轮确定性哈希恒为 **`f5abd6b070e8b316`**；
> 4. **B6 为专职「删旧路径」批次**，严禁留下新旧双轨并存。

| 批次 | 改动范围（预计改动量） | 入场条件 | 退出条件（可测量的硬判据） | 回滚方式 |
|---|---|---|---|---|
| **B1 · 数据契约骨架** | 新建 `crates/core/src/pipeline/record.rs`（`~320 行`）：落地 `CandidateRecord`、`ScoreTrace`、`PageGuardTrace`、`SentenceEvidence`、`RecallOutput` 及 `Candidate ↔ CandidateRecord` 临时无损互转桥；`crates/core/src/lib.rs` 零公开函数变化 | 当前 `8d0ba4c` 基线门禁全绿 | ① `cargo test --workspace --release -- --test-threads=1` 通过（新增 ≥ 6 条 `ScoreTrace::to_rank_key` 全序等价与尺寸 `<= 112B` 单测，总通过数 ≥ 209）；② `cargo check -p core_engine --target i686-pc-windows-msvc` 零警告（验证 32 位定长整数布局）；③ `clippy -D warnings`、`fmt --check`、`check_structure.py` 全绿；④ `exam` `291/296`、确定性哈希 `f5abd6b070e8b316` | `git revert <B1-sha>`（单提交删除 `record.rs` 引用，零外部影响） |
| **B2 · 打分段独立（`Score`）** | 新建 `crates/core/src/pipeline/score.rs`（`~460 行`）：将 `reduce_candidates` + 簇锚点对齐重写为纯函数 `score_candidates(&ScoreCtx, &ScoreConfig, &[CandidateRecord]) -> Vec<ScoreTrace>`，并在 `sentence.rs` 的 `SentenceEntry` 补齐保留拆分前的 `lattice_score_q20`/`channel_penalty_q20`/`neural_logprob`（不改得分公式） | B1 退出门禁全绿 | ① 全量 296 道 `exam` 用例上断言 `score_trace.to_rank_key()` 与旧 `Attestation::rank_key_with` **100% 逐候选逐槽相等**；② `exam` `291/296`；③ `corpus_invert` 三组输出 JSON 与 HEAD 基线 `corpus-head.json` **逐字段零 diff**（`96.14 / 74.60 / 72.59`）；④ 确定性哈希仍为 `f5abd6b070e8b316` | `git revert <B2-sha>`（退回 `reduce_candidates` 原地写 `Attestation`） |
| **B3 · 过滤与呈现段独立（`Filter + Present`）** | 新建 `crates/core/src/pipeline/filter.rs`（`~360 行`）：迁入 `rank_v2_order`、簇限额、容量截断、`apply_first_page_protections`、`reposition_promoted_english`、`insert_symbol_hints`、组词态预算及唯一展示投影 `PresentationModel`（每次位移写 `PageGuardTrace`，签名彻底移除 `LexiconSnapshot` / `MemoryView`）；`CandidateDiag` 挂载 `score_trace: Option<ScoreTrace>` | B2 退出门禁全绿 | ① 编译期证明 `filter.rs` 零 `use dict::*` / 零 `MemoryView` 引用；② 新增单测断言所有发生位移的候选 `rank_final != rank_after_score` 时池内必有 `GuardMoves != 0`；③ `secure` 模式下断言 `StepMetadata` 零候选/零 `ScoreTrace` 泄露（N11）；④ `exam` `291/296`、`corpus_invert` 三组逐字相同、确定性哈希 `f5abd6b070e8b316` | `git revert <B3-sha>` |
| **B4 · 全拼信道与模块化召回（`FullPinyinChannel` + `Recall`）** | 新建 `crates/core/src/pipeline/channel.rs` 与 `recall_stages.rs`（分 2 个原子子提交 B4a `~420 行` 拆前 14 个阶段、B4b `~440 行` 拆后 14 个阶段与收口剪枝，每个子提交 ≤ 450 行）：将 1064 行的 `decode_pinyin_full` 彻底改写为 `FullPinyinChannel` + `RecallStage` 阶段表驱动 | B3 退出门禁全绿 | ① 每个子提交均要求 `exam` `291/296`、`corpus_invert` 三组（`96.14 / 74.60 / 72.59`，`rank_distribution` 逐桶一致）、确定性哈希 `f5abd6b070e8b316`；② 每条产出候选的 `origin_stage` 与 `stage_mask != 0` 覆盖率 100%；③ 单文件行数全部降至 `< 1200` 行 | 按子提交 `git revert <B4b-sha>` / `<B4a-sha>` 独立回退 |
| **B5 · 双拼降为信道 `S` 合流** | 在 `channel.rs` 实现 `ShuangpinChannel`（`~190 行`）+ 在 `recall_stages.rs` 接入 `SHUANGPIN_TAIL` 与音节格分支（`~140 行`）+ 新增双拼 4 方案金标回归测试（`~150 行`），总计 `~480 行`；`step.rs:1674` 切至统一 `pipeline::decode(&ShuangpinChannel { .. }, ...)` | B4 退出门禁全绿，且已用旧 `decode_shuangpin_candidates` 导出 4 方案 × 240 输入 = **960 组双拼金标快照** | ① 960 组双拼金标快照在新信道管线下 **100% 逐候选逐字段相等**；② 既有双拼测试（`shuangpin.rs`、`step.rs:2856`、`quality_regressions.rs:115`、`ffi_step.rs:169`）全绿；③ 全拼 `exam` `291/296`、`corpus_invert` 三组与确定性哈希 `f5abd6b070e8b316` 零变化 | `git revert <B5-sha>`（切回旧 `decode_shuangpin_candidates` 调用点） |
| **B6 · 专职删旧路径与清扫双轨** | **纯清理批次**（预计删除 `~750 行`、修改胶水 `~150 行`，新增生产逻辑 `0 行`）：① **删除** `decode_shuangpin_candidates`、`decode_pinyin_full`、`decode_pinyin_candidates(_with_compose)`、`rank_and_truncate`、`reduce_candidates`；② **删除** `struct Candidate`、`PipelineOutput`、`shadow_snapshot`、`capture_shadow`；③ **合并删除** `PipelineCandidate` 与 `step::DecodedCandidate` 双份结构；④ 更新 `pipeline` 单测与 `exam --explain` 直接输出 `ScoreTrace` 定点分解列 | B5 退出门禁全绿 | ① 全仓 `rg "decode_shuangpin_candidates\|decode_pinyin_full\|shadow_snapshot\|capture_shadow\|struct PipelineCandidate\|struct DecodedCandidate"` 在 `crates/` 下 **0 命中**；② `cargo test --workspace --release`、`clippy -D warnings`、`check_structure.py` 全绿；③ `exam` `291/296`、`corpus_invert` 三组逐字相同、确定性哈希 `f5abd6b070e8b316` | `git revert <B6-sha>` |
| **B7 · Schema 外置与 `xtask codegen` 闭环** | 落地 `crates/schema/channels/*.toml` 与 `crates/schema/ranking_weights.toml` + `xtask codegen` 生成 `RankingWeights` 与信道静态表 + `runtime` TOML 加载器取代浮点 `tuning.json`（`~480 行`） | B6 退出门禁全绿 | ① `cargo run -p xtask -- codegen` 后 `git diff --exit-code` 为 0；② `BASELINE_RANKING_WEIGHTS` 下 `exam` `291/296`、`corpus_invert` 三组逐字相同、确定性哈希 `f5abd6b070e8b316`；③ N10 属性测试通过（随机扰动任意 `tunable=true` 权重均不可使 `demoted` 词排过正常词，亦不可使正常词排过 `pinned` 词） | `git revert <B7-sha>` |

---

## D7 · 风险清单

### D7.1 不可变行为清单（S3-1 全程硬红线）

1. **评测与确定性硬基线不可变**：`exam` 必须保持 **291/296**（且通过/失败题号集合完全一致，不得出现「新过 1 题同时新挂 1 题」的掩盖式漂移）；`corpus_invert` 三组在默认 `BASELINE_RANKING_WEIGHTS` 下必须逐位保持 **`96.14 / 74.60 / 72.59`**（KSPC **`3.089 / 3.089 / 2.763`**）；5 轮跨进程确定性哈希必须保持 **`f5abd6b070e8b316`**。
2. **结构与安全不变量不可变**：
   - **C4**：`crates/core` 仅公开 `classify_ref` 与 `step` 两个函数，零 `pub mod`，全仓 C FFI 严格等于 4 个。
   - **N5 / N9**：`crates/core` 保持 `#![no_std]` + `#![forbid(unsafe_code)]`，零 `f32`/`f64`、零 `HashMap`/`HashSet`、零墙钟读取。
   - **N10**：用户显式操作（词级/编码级 `pin`、`demote`、删词）永远优先于一切自动权重。
   - **N11**：`ModeBits::SECURE` 下管线在入口第 1 行立即返回空 `PresentationModel`，不查词库、不读用户记忆、不产出 `ScoreTrace`、不写 `EventLog`。

### D7.2 预期可变项及变化归因规范

- **S3-1 自身（B1–B7 默认权重）**：候选文本、顺序、页内槽位**预期零变化**；唯一预期新增的外部可见输出是诊断面——`CandidateDiag` 与 `exam --explain` 从原先仅 1 列经常为空的 `score` 升级为完整展示 `ScoreTrace` 的定点分项因子与 `PageGuardTrace` 首页保护动作。
- **Ship 之后（进入 S3-2 V1 实验或 S3-4 慢脑调参）若语料数字改善，如何归因**：
  1. **代码不可改数字，唯有资产变更可改数字**：任何准确率/KSPC 变化只能来自受控资产切换（`ranking_weights.toml` 补丁、`decode.bin` 图、或 `taishen-dict` 同步的词库版本），绝不允许混在重构提交里顺手改魔法数。
  2. **三层差分归因法**：对发生首选或排序变化的每条样本，对比前后两次运行的 `ScoreTrace`：
     - 若候选集合不同 → 由 `CandidateRecord.{origin_stage, stage_mask}` 直接定位是哪一个召回子阶段新增或淘汰了目标词；
     - 若候选集合相同但 `rank_after_score` 不同 → 用 `ScoreTrace::to_rank_key()` 逐槽对比（配合 `ranking::explain_pair`），精确定位是 14 个槽位中的哪一个因子（如 `neural_contrib_q20`、`context_lift`、`effective_match_tier`）翻转了胜负；
     - 若 `rank_after_score` 相同但 `rank_final` 不同 → 直接读取 `page_guard.moves` 位图定位是哪条首页保护规则触发了让位或推迟。

### D7.3 最可能让迁移中道崩殂的三个致命风险点与早期检测信号

| # | 致命风险点 | 为什么会导致中道崩殂 | 早期检测信号（在单批内立刻暴露） | 预防与止损设计 |
|---|---|---|---|---|
| **R1** | **召回子阶段的池状态顺序依赖被意外打乱** | `decode_pinyin_full` 中后序阶段并不是互相独立的纯并集：阶段 `9/11/12/13/14` 的准入闸门依赖当前 `candidates.len() < GEN_SUFFICIENT_COUNT(9)` 或 `< GEN_POOL_CAP(72)`，阶段 `13` 检查当前池前 3 条是否含常用词，阶段 `16/20` 的剪枝又会改变下游 `Score` 段统计的 `primary_user_count` 与 `has_exact_word`。一旦改变子阶段顺序或把早剪枝挪到 `Score` 之后，候选池基数变化会引发连锁排序雪崩 | B4a / B4b 跑 `collect_baseline.py --determinism-only` 时**确定性哈希立刻偏离 `f5abd6b070e8b316`**，或 `corpus_invert` 的 `typo_injected` 组 `rank_distribution` 分桶计数出现哪怕 ±1 的跳变 | D2/D6 明确将 `Recall` 设计为**固定顺序表驱动（`&[RecallStage]`）**，把阶段 `18/19b/20/21` 保留为 `Score` 之前的「召回出口收口剪枝」，B4 期间严格保持 28 个子阶段执行次序一字不差 |
| **R2** | **双拼合流时抹平了隐性差异导致双拼静默退化** | 全仓现有测试对双拼只有 5 个点状断言，`exam` 296 题与语料反演 569 样本全跑全拼。若 B5 合流时误给双拼开了 `insert_symbol_hints`（输入 4 键双拼 `dian` 被插进 `·`）、或误用全拼模糊音门控替代双拼的「空池才兜底」规则，现有 203 个测试与 `exam` **会全部绿灯放行**，直到真机双拼用户打字才炸 | B5 入场前固化的 **960 组双拼 4 方案金标快照 diff 出现 > 0 条不匹配**（特别是 4 字母双音节码如 `dian/xian/jian`、奇数码如 `vsz`、英文词如 `work/idea`） | 严格执行 D4.2 的 6 项数据化策略字段（`allow_symbol_hints=false`、`FuzzyPolicy::EmptyPoolFallbackOnly`、`lattice_slots` 等），没有 960 组双拼金标快照不允许开始 B5 |
| **R3** | **单测直接耦合旧内部函数签名 + `ScoreTrace` 生命周期/体积失控** | ① `pipeline.rs:3651-3979` 现有单测直接构造 `DecodeRequest { capture_shadow: true, .. }` 并直调 `decode_pinyin_full` / `apply_first_page_protections`；若在 B2–B5 中途强删旧类型会迫使单批同时大改实现与测试，突破 500 行上限且失去回归锚点；② 若在 `ScoreTrace` 中放入 `String`/`Vec` 堆对象或 `usize`，既会拖慢每次按键克隆数千候选的 P99 延迟，又会在 `i686` 32 位构建下产生跨架构布局不一致 | ① 单批 `git diff --stat` 改动超 500 行；② 编译期 `const _: () = assert!(size_of::<ScoreTrace>() <= 112)` 或 `assert_copy::<ScoreTrace>()` 报错；③ `cargo check --target i686-pc-windows-msvc` 失败 | ① B1–B5 保持旧测试零改动原样通过，直到 B6 专职删旧批才一次性切换单测断言；② 编译期静态断言锁死 `ScoreTrace: Copy` 且 `size_of <= 112`（实测 `104 B`，零堆分配） |
