# 核心引擎深度审阅与商业化对标演进方案

> 日期：2026-11-27
> 基线版本：`v0.1.96` · HEAD `2198c00`
> 审阅范围：`engine/src/` 核心模块（`lib.rs`、`ranking.rs`、`sentence.rs`、`lm.rs`、`dictionary/mod.rs`、`english.rs`、`fuzzy.rs`、`pinyin/mod.rs`、`shuangpin.rs`、`tuning.rs`）
> 关联背景：[候选垃圾词组来源定位与 query_combo 退役记录](../bugs/BUG_2026-11-27_candidate_garbage_source_and_combo_retire.md)、[自动组词与整句分差剪枝记录](../bugs/BUG_2026-11-27_compose_sentence_crowding.md)、[候选细节六项优化记录](../bugs/BUG_2026-11-27_candidate_ranking_learning_and_digit_punct.md)

---

## 一、现行引擎底座确认（避免重复建设）

在 `v0.1.90`–`v0.1.96` 连续迭代后，泰深核心引擎已具备以下基础设施，后续演进应在此基础上做收敛与升维，而非推倒重来：

| 能力域 | 现行实现 | 代码位置 |
|---|---|---|
| **三层排序管线 v2** | `Evidence → Reduction → Decision` 已默认启用（`ranking_v2: true`），采用 13 元组 `RankKey` 全序字典序与 Emoji 形态簇锚定排序 | `engine/src/ranking.rs`、`engine/src/lib.rs:4346-4905` |
| **机械可解释归因** | `Attestation` 归约证据、`candidate_explain`、`explain_pair` 逐维胜负归因及 `shadow_diff_current` 影子对比 | `engine/src/lib.rs:1754`、`engine/src/ranking.rs:868` |
| **零拷贝词库与量化 LM** | `system_dict.db.bin` 与 `TSLM0001`（`lm_cache.bin`）全量 mmap 映射；`char_graph` 使用二元条件概率 + 词缀退避 `AffixLift` + `bigram.db` 共现兜底 | `engine/src/dictionary/mapped.rs`、`engine/src/lm.rs`、`engine/src/sentence.rs:1739` |
| **冗余拆组退场与整句剪枝** | `phrase_group_guess`、`combo_guess`、`query_combo` 已先后退出主候选注入链；`SentenceEntry` 引入 `ref_score` 与分差剪枝（`M1–M4`） | `engine/src/lib.rs:2307-2503, 3733` |
| **全/简/混统一热词学习** | 规范全拼解析落库、对数历史压缩 + 30 分钟冲刺 + 6 小时热身衰减，跨全拼/紧凑简拼/双声母简拼/混拼共享衰减分 | `engine/src/dictionary/mod.rs`、`engine/src/lib.rs:2028-2045` |
| **音节边界模糊音与外置调参** | 9 组独立模糊音在声韵边界替换并校验合法音节；7 项上下文/降权/簇参数支持 `tuning.json` 外置钳制加载 | `engine/src/fuzzy.rs`、`engine/src/tuning.rs` |

---

## 二、近期首屏垃圾问题（类型 A/B/C）的闭环解法

针对 `releas → 人类按时`、`succe → 苏猜测`、`funct → 妇女传统`、`pyth → 朋友挺好` 等首屏垃圾，实测结论如下：

### 2.1 实测判据验证

1. **单靠每字均分无法分离正负例**：`funct → 妇女传统`（`-5.70 nats/字`）、`releas → 人类按时`（`-6.10 nats/字`）与正例混拼 `kzhibo → 看直播`（`-5.05 nats/字`）、`mkafei → 买咖啡`（`-6.35 nats/字`）得分高度重叠。
2. **「非完整拼音 + 常用英文长前缀」信号正交且干净**：
   - 在垃圾样本、正例混拼样本与 `exam-cases.tsv` 全部 `>= 4` 字母输入上交叉检验，同时满足 `!is_complete`、命中常用英文前缀、且 `sentence::decode_meta` 非空的输入仅命中 `releas`、`succe`、`succes`、`funct`、`pyth`（及已被精确闸门拦截的 `world`）。
   - `gxuqiu`、`kzhibo`、`mkafei`、`nimzai`、`shurus`、`jtws`、`zhrmghg`、`haisyouxi` 等中文简混拼正例无一命中英文前缀，零误伤。
   - `chang`（`change` 前缀）、`women`（`womens` 前缀）因 `is_complete == true` 天然放行，无需额外白名单。
   - `pyth`（4 字母纯辅音）走 `char_graph` 纯声母通道产出「朋友挺好」，因此长度下限须设为 **`4`** 而非 `5`。

### 2.2 代码落点（短期止血）

1. **`engine/src/english.rs` 新增前缀强度判定**（暴露词频排名 `rank` 与前缀覆盖率约束，避免冷门长词误拦短前缀）：

```rust
/// 输入是否为高频英文词的强前缀：len(input) / len(word) >= min_ratio 且 rank <= max_rank。
pub fn is_strong_prefix(input: &str, min_ratio: f64, max_rank: u32) -> bool {
    let p = input.to_ascii_lowercase();
    words().iter().any(|(code, _, rank)| {
        *rank <= max_rank
            && code.len() > p.len()
            && code.starts_with(&p)
            && p.len() as f64 / code.len() as f64 >= min_ratio
    })
}
```

2. **`engine/src/lib.rs:2347`（`apply_sentence_candidates`）补充英文前缀闸门**：

```rust
if self.mix_mode_enabled
    && !is_complete
    && pinyin_str.len() >= 4
    && crate::english::is_strong_prefix(pinyin_str, 0.5, 5000)
{
    return;
}
```

三个限定条件各司其职：`mix_mode_enabled` 尊重中英混输开关；`min_ratio = 0.5` 防止 4 字母短串因巧合撞上 10+ 字母长单词开头而被拦；`max_rank = 5000` 仅认高频常用英文词。

3. **类型 B / C 协同止血**：
   - **类型 B（`niqu → 你全家都死了`）**：引擎侧对非用户词前缀扩展加音节跨度上限（`候选字数 <= 输入音节数 + 2`）；词库侧在 `taishen-dict` 清洗口语长句词条。
   - **类型 C（`niye → 拟叶腕水母`、`depl → 德平路 / 得普利麻`）**：垂直冷门领域（动物、医学、地名）退出未激活态下的前缀扩展、简混拼与整句混拼段扫描（详见 §3.4）。

---

## 三、对标主流商业输入法的六大结构性差距

在对标搜狗、微信输入法、微软拼音与 Rime（雾凇）时，当前核心引擎的主要差距已不在“缺功能模块”，而在**管线耦合度、信道代价精细度、全/双拼统一性与自适应闭环**。

### 3.1 排序 v2 的三层公理正被「前置重复预判 + 排后位置搬运」侵蚀

排序 v2 设计稿的核心约束是“同一事实在归约层只算一次，裁决层出口后不再改动顺序”。当前实现存在三处退化：

1. **生成层与归约层重复计算同一事实，口径易漂移**：
   - `exact_has_credible` 在生成层 `engine/src/lib.rs:3261-3295` 计算一次，在裁决层 `rank_v2_order`（`engine/src/lib.rs:4886-4891`）又按 `Attestation::credible()` 重算一次；
   - `dict_has_credible_mixed`（`lib.rs:3314-3328`）与 `has_credible_chinese`（`lib.rs:3784-3801`）各自维护一套过滤逻辑，且因执行时序早于 `apply_sentence_candidates`（`lib.rs:3900`）和原生前缀选段（`lib.rs:3950`），英文提权逻辑无法感知整句与前缀词状态。
2. **裁决层出口后仍存在硬编码搬运**：
   - `reposition_promoted_english`（`engine/src/lib.rs:4278-4310`）先借 `explicit::PROMOTED` 把英文排到首位，待 `rank_and_truncate` 排完并记录 `shadow_snapshot`（`lib.rs:4413`）后，再手动抽离英文插入第 3 位（下标 `2`）。这不仅破坏了 `RankKey` 全序性，还导致 `shadow_diff_current` 快照与真实展示顺序失真。
   - 组词态首字保底（`lib.rs:4269-4276`）同样在裁决层之后直接 `remove` + `insert(0)`。
3. **单候选证据 `Attestation` 混入整池全局布尔网**：
   - `Attestation`（`engine/src/ranking.rs:633-638`）塞入了 `has_exact_word`、`has_clean_sentence`、`has_credible_shape` 三个整池标志，并在 `reduce_candidates` 末尾二次遍历回填（`lib.rs:4875-4881`）。`effective_match_tier`（`ranking.rs:699-826`）膨胀为 120 行布尔分支树，每修一个边缘用例都会增加跨层耦合。

**演进方向**：
- 将整池状态抽离为独立的只读结构体 `PoolSummary`，作为 `Decision` 阶段入参，`Attestation` 只保留单候选自身属性；
- 将“英文保底第 3 槽位”“组词态首字保底”正式建模为 `Decision` 内部的第二子阶段 **Slot Policy（首屏槽位编排 / Blending）**——先做纯相关性全序（Ranking），再执行声明式槽位编排（Blending），最后统一生成诊断快照并发布。

---

### 3.2 整句解码器（`char_graph`）与 `TSLM` 的三个机制短板

1. **混拼边按「边」一口价计罚，未按「丢失信息量（缩写音节数）」计罚**：
   - `engine/src/sentence.rs:1093-1124` 中，只要 `seg.len() >= 2`，无论 `shurf → 输入法`（5 字母匹配 7 字母，仅省 2 个韵母）还是 `as → 按时`（2 字母纯声母/零声母匹配 5 字母）、`cce → 猜测`（单声母 `c` + `ce`），一律固定扣减 `ABBREV_PENALTY * 0.5 = 2.0 nats`。
   - 在固定边罚分下，`rele(人类, -2.0) + as(按时, -2.0)` 合计仅扣 `4.0 nats`，两个高频词的先验概率即可填平。这是任意拉丁串或代码标识符（如 `strcp`、`kubectl`、`reqwest`）能拼出高分中文短语的根本机制原因。
   - **解法**：将简拼/混拼惩罚改为**逐缩写音节计费**（按该词块内仅靠声母匹配的音节数线性累加，并对非首音节零声母缩写 `a/e/o` 额外加罚），使信道代价真实反映按键省略程度。
2. **整句上屏「零学习闭环」，跨句上下文断裂**：
   - `engine/src/lib.rs:2020` 与 `lib.rs:2073` 对 `is_sentence` 一刀切跳过词频学习、跳过 `learn_context_pair`、且**不更新 `last_committed`**。
   - 后果：① 用户打完一整句上屏后，`last_committed` 仍停留在更早之前的旧词，下一句句首联想错位；② 对 `2~4` 字未登录新词、人名或常用短语，用户即使多次在候选窗选中同一整句，引擎也永远不会习得。
   - **解法**：`SentenceEntry` 保留词块切分序列 `Vec<String>`；整句上屏时将末词写入 `last_committed`，记录内部相邻词块的用户侧二元共现，并对连续选用 `>= 2` 次的 `2~4` 字同切分短句自动晋升写入用户词库。
3. **`TSLM` 二元概率 4-bit 量化偏粗 + 缺乏跨虚词三元约束**：
   - `engine/src/lm.rs:124` 中 `bg_tab` 仅设 **16 个量化桶（4-bit）**，覆盖约 `13.8 nats` 动态范围，相邻桶步长约 `0.8~0.9 nats`，导致部分同音搭配落入同一量化桶失去区分度；升级至 8-bit（256 桶）存储代价极小，但能消除量化台阶误差。
   - 纯二元 Viterbi 遇到中间夹虚词/助动词的结构（如 `他|会|来` vs `他|回来`、`在|这里|干什么`）会丢失前词约束。商业本地引擎普遍采用 **Pruned Trigram（仅保留含高频虚词/介词/助动词的剪枝三元边）**，mmap 体积仅增数 MB，单键延迟仍稳定在 `1~2 ms`，比直接引入重型神经网络重排更契合纯本地低延迟定位。

---

### 3.3 双拼（`query_all_shuangpin`）与全拼管线分叉，核心体验缺位

对比 `engine/src/lib.rs:5034-5201`（双拼）与 `query_pinyin_core`（全拼），双拼目前是独立维护的简化分支：
- **无整句解码**：未接入 `apply_sentence_candidates`，双拼长句输入无法一次上屏整句；
- **无原生增量选段 / 组词态**：`select_candidate`（`lib.rs:1962`）显式限定 `!self.shuangpin_mode`，选定前缀词后会清空剩余双拼按键而非冻结推进；
- **无前缀补全、智能纠错、快捷短语与日期简码**。

**演进方向**：
商业输入法不会维护两套查询主干。双拼每两键可确定性映射为 `1~2` 个合法全拼音节（切分歧义远少于全拼），末尾奇数单键映射为声母前缀。应将双拼收敛为前端 **Key-to-Syllable 音节格构建器**，后端统一汇入 `query_pinyin_core`、`char_graph` 与 `compose` 状态机，一次性补齐双拼整句与增量组词能力，并移除约 200 行重复旁路代码。

---

### 3.4 词库分层与领域词（`domains.db`）缺少冷启动隔离

审阅 `engine/src/dictionary/mod.rs:4264-4318` 与 `mod.rs:3812` 可见：
1. **未激活的垂直冷门领域全通道透出**：
   - 虽然 `record_domain_hit`（`mod.rs:3004`）维护了 `domain_heat`，但 `domain_heat == 0` 的冷门垂直库（动物学 `thuocl_animal`、医学药名 `thuocl_medical`、细粒度路名 `thuocl_diming`）仍无条件参与 `query_with_split_meta` 第二层前缀扩展（每次拉取最多 60 条）、3+ 字母简拼以及整句 `abbrev_span_candidates` 区间扫描（对 `freq == 0` 的领域词甚至硬赋 `1200` / `2200` 分）。
2. **前缀扩展缺少音节跨度约束**：
   - `query_with_split_meta` 第二层未限制候选音节跨度，2 音节输入可将 6~7 字口语长句直接拉入候选池。

**演进方向**：
- **领域分级与热度门控（对标商业细胞词库激活策略）**：将领域划分为「常驻通用域（如 IT/互联网常用词）」与「垂直冷领域（动植物、医药、冷门地名等）」。垂直冷领域在 `domain_heat == 0` 时，**仅允许 `>= 3` 音节全拼精确命中**，禁止进入前缀扩展、简混拼 `Combo` 与整句混拼段扫描；当用户主动选用某领域词使其升温后，再动态放开该领域的前缀与简拼召回（并持久化近期领域热度）。
- **双端长句治理**：引擎侧限制普通前缀扩展跨度 `<= 输入音节数 + 2`；词库侧在 `taishen-dict` 构建管线中基于 `TSLM` 点互信息（PMI）与句法特征自动剔除伪词长句。

---

### 3.5 用户自适应缺少「隐式负反馈」与「退格纠偏」

正向学习已在 `688a4b4` 收口，但商业输入法“越用越干净”还依赖负向自愈机制：
1. **上屏即删改回滚（Commit-and-Backspace Rollback）**：当前 `select_candidate`（`lib.rs:2043`）在候选上屏瞬间立即写入 `dictionary::learn` 正反馈。若用户手滑误选词 A、2 秒内按退格删掉并重打同前缀改选词 B，误学记录仍永久留在 `user_dict.db`。引擎应缓存最近一次学习事务 `(timestamp, norm_pinyin, word)`，在检测到短时退格重打改选时自动撤销前次 `+1` 计数。
2. **首屏高频曝光跳过衰减（Exposure Skip Decay）**：当某非核心词或历史用户词在同一输入下连续多次占据首屏 `#1/#2`，而用户每次均翻页或选择 `#3+` 候选时，自动下调其有效衰减权重，无需用户手动右键降权。

---

### 3.6 评测护城河与巨石模块治理

1. **建立常驻「反垃圾负例基准（Anti-Garbage Benchmark）」**：
   - 现有 `exam`（301 条）聚焦单点召回，`sentence_blind_eval`（500 句）聚焦合法中文长句准确率，尚缺专门衡量“不该出什么”的负例门禁。
   - 建议构建自动化负例集：**Top-2000 英文词全部 `>= 4` 字母前缀（约 8,000 串）+ 常见代码标识符前缀 + 键盘滑行串 + 2~3 音节口语前缀**，硬性断言首屏（Top-5）零词库外无强搭配支撑的硬拼短语、零未激活冷领域专名。
2. **拆分万行源文件与扩展 `Tuning` 覆盖面**：
   - `engine/src/lib.rs`（9,188 行，其中内联测试约 3,900 行，`query_pinyin_core` 单函数 1,156 行）与 `engine/src/dictionary/mod.rs`（11,225 行）体量过大。建议按职责无损拆分为 `compose.rs`（增量组词状态机）、`mix_english.rs`（中英混输与驼峰切分）、`pipeline.rs`（候选装配与归约）及独立测试模块。
   - `engine/src/tuning.rs` 目前仅覆盖 7 个整数参数，而决定整句与净屏质量的核心超参（`SENTENCE_DELTA_LIMIT`、`SENTENCE_ABBREV_DELTA_LIMIT`、`ABBREV_PENALTY`、`CREDIBLE_EXACT_FREQ` 等）仍为编译期常量。将其纳入 `Tuning`（升 `schema_version: 2`）后，可直接驱动 `sentence_blind_eval` + 反垃圾基准做离线网格寻优，无需每次重编 release 二进制。

---

## 四、差异化定位与分阶段演进路线图

相较于拥有海量云端日志与大参数服务端模型的商业输入法，泰深引擎的核心差异化壁垒应当锚定在：**100% 纯本地零隐私上传、毫秒级确定性响应、面向开发者与专业用户的极致中英/代码混输体验、以及完全透明可调的排序归因**。

| 阶段 | 核心工作项 | 主要涉及模块 | 验收门禁 |
|---|---|---|---|
| **Phase 1：止血净屏（立即可做）** | 1. 落地英文长前缀整句闸门（`len >= 4`）<br>2. 垂直冷门领域在 `domain_heat == 0` 时退出前缀扩展、简混拼与整句混拼段扫描<br>3. 普通前缀扩展增加 `+2` 音节跨度护栏 | `english.rs`<br>`lib.rs`<br>`dictionary/mod.rs` | `releas/succe/funct/pyth/niye/depl/niqu` 首屏净屏；`exam` 290/290 不退化；`cargo test` 全绿 |
| **Phase 2：解码信道与门禁加固** | 1. 新增常驻「反垃圾负例基准」探针与回归集<br>2. `char_graph` 混拼边改为按缩写音节数与零声母类型计罚<br>3. 整句上屏更新末词 `last_committed`，打通内部词对共现与短句转正闭环 | `sentence.rs`<br>`lib.rs`<br>`engine/tests/` | 8,000+ 英文/代码前缀首屏零硬拼鬼话；`sentence_blind_eval` Top-1/Top-3 不降；跨句上下文不断裂 |
| **Phase 3：管线收敛与负反馈自愈** | 1. 双拼前端转音节格并汇入 `query_pinyin_core` + `char_graph` + `compose` 主干<br>2. 抽离 `PoolSummary`，以正式 `Slot Policy`（Blending 层）替代 `reposition_promoted_english`<br>3. 实现「2 秒内退格重打改选」自动回滚误学 | `shuangpin.rs`<br>`lib.rs`<br>`ranking.rs`<br>`dictionary/mod.rs` | 双拼支持整句与增量选段；`RankKey` 全序与 `shadow_diff_current` 100% 一致；误触退格零残留 |
| **Phase 4：模型升维与工程减负** | 1. `TSLM` 二元表升 8-bit（256 桶）+ 引入高频虚词剪枝三元边（Pruned Trigram）<br>2. 拆分 `lib.rs` / `dictionary/mod.rs` 巨石文件<br>3. 核心解码与排序阈值纳入 `Tuning` v2 支持自动网格寻优 | `lm.rs`<br>`sentence.rs`<br>`tuning.rs`<br>`lib.rs` | `sentence_blind_eval` Top-1 显著提升；单键 P99 延迟保持 `< 5 ms`；单文件行数收敛至可维护区间 |
