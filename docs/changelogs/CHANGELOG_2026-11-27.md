# CHANGELOG 2026-11-27

## 自动组词退场与整句分差剪枝（M1–M4，v0.1.96）

### 背景

以未登录四字词 `jitoubailian` 为典型，候选窗出现三类污染：

- 未登录词首屏 5 格中有 4 格是同音整句拼凑（`鸡头白脸 / 机头白脸 / 几头白脸 / 机头白莲`），首音节单字「急」被挤到第 3 页；
- 已有精确整词（`shurufa` / `houxuanchuangkou` / `woshizhongguoren`）首屏 `#2~#5` 仍 100% 被整句占满，尾部再挂数条 `STITCHED` 笛卡尔拆组词；
- 翻 3 页进入单字优先组词态后，刚被否决的整句又被重新塞回前两页。

### 根因

1. `phrase_group_guess` / `combo_guess` 用无语言模型的笛卡尔拼接直接注入候选池。705 串去重实测：两者对 `Sentence` 通道的**独占命中期望词均为 0**（PG 0/496、CG 0/269），只产噪声。
2. `sentence.rs` 的 `char_graph` / `viterbi` 在 `words < min_words` 时直接跳过单块精确路径，未记录其分数作为基准，导致次优整句的 LM 分差被人为拉低 4~5 nats。
3. 次优整句恒落 `tier 5`，在 2 音节精确词场景（`xinban`）反超 `tier 6` 的词库低频精确词（`锌板 / 锌版 / 心瓣`）。
4. 组词态仍执行完整整句解码，已否决的整句重新回到首屏。

### 改动

- **M1**（`engine/src/lib.rs:3706-3724`）：`phrase_group_guess` / `combo_guess` 彻底退出主候选链，仅保留 `query_combo` 精确简拼整词匹配；短混拼（`!is_complete && len ≤ 8`）保留只读 `+0.6` 共识破平，不注入任何拆组候选。
- **M2**（`engine/src/sentence.rs:190-198`、`engine/src/lib.rs:599-611`）：`SentenceEntry` 新增 `ref_score`（同次路径图最高分，含被 `words < min_words` 过滤的单块路径）与 `seg_mask`（词边界位图）；`GEN_SENTENCE_LIMIT` 6→3；分差剪枝全拼 `δ ≤ 2.0`、简拼/混拼 `δ ≤ 2.8`、`#2` 等段数异边界宽限 `δ ≤ 3.8`。
- **M3**（`engine/src/lib.rs:2426-2451`、`engine/src/ranking.rs:700-705`）：`exact_has_credible` 时 3+ 音节异形整句至多 1 条且需 `δ ≤ 2.0`，2 音节仅保留 `strong_bigram`；次优整句在存在可信精确词时由 `tier 5` 下沉 `tier 6`。
- **M4**（`engine/src/lib.rs:3806-3816`）：`in_compose && compose_char_first && compose_chars.is_empty()` 时跳过整句解码。

### 验证

| 检查 | 结果 |
|---|---|
| `cargo test -- --test-threads=1` | 457 单元 + 13 集成套件全绿（新增 Section 11a–11e） |
| `exam`（301 条） | 290/290 + 已知缺陷 11/11 |
| `biome check .` / `cargo fmt --check` | 0 error / 通过 |
| 6 探针 `probe_compose_audit` | 精确词首屏遭整句 72/72 → **10/72**；槽位 86.8% → **4.2%**；全池 `Sentence` 378 → **13**、`STITCHED` 368 → **0**；OOV 手动词首屏错占 4.14 → **2.17 格**、翻页 1.00 → **0.20 页**；组词态 8/8 零整句；2 音节首屏整句 2.93 → **0.63 格** |
| `sentence_blind_eval` | Top-1 **316/500**、Top-3 **394/500** |

### 数据口径提示

`BUG_2026-11-27_compose_sentence_crowding.md` 第二节记录的"改前基线"（`sentence_blind_eval` Top-1 315/500、Top-3 404/500）在 `17208af` 隔离副本上复测为 **146/500、222/500**，无法复现；同副本的探针 P1 独立测得 147/500，两套工具一致。若该复测成立，本次修复的真实收益是 Top-1 与 Top-3 双升，而非文档原先表述的"Top-1 +1、Top-3 -2.5%"。该基线待原环境复核后统一。

### 后续词库跟进

「急头白脸」「电子榨菜」「双向奔赴」等口语/新词缺口属词库覆盖问题，按双仓库边界在 `taishen-dict` 侧补录并单向同步，本仓库不手改词库产物。

---

## 候选细节六项根因修复与数字后半角标点稳定性整改（`688a4b4`）

详细实测对照与排查记录见 [`bugs/BUG_2026-11-27_candidate_ranking_learning_and_digit_punct.md`](../bugs/BUG_2026-11-27_candidate_ranking_learning_and_digit_punct.md)。

### 背景

- 纯 2 字母英文（`ok`/`on`/`of`）混出冷门地名/低频中文组词（`欧坑`/`哦开机可`/`欧空局`/`鸥鸟`/`偶发`）；
- 2 音节口语/OOV（`niye`/`taye`/`taqu`/`woqu`/`niqu`/`xuya`）残余大比分差拆分、错纠及超长删字前缀；
- 简拼（`zhx`/`chx`/`shx`/`zhs`）常用词受跨读音误标（`重写`）与 `common_dict` 追加行序倒挂压制，导致「这些 / 出现 / 实行 / 正式 / 知识」靠后；
- 英文长前缀补全（`relea`/`succe`）直到打满全词才显现，`key` 首屏占用 3 个英文槽位；
- 全拼、简拼（`ds`）、完整声母简拼（`shh`）及混拼（`shurf`/`dshi`/`shhou`/`zhx`）热词学习与拥挤词库提权不统一；
- Windows 宿主重入 `OnTestKeyDown` 或虚键干扰导致数字后小数点（`1.23.6. 6.2`）退回全角。

### 根因

1. `query_short_meta` 等未传递本键常用身份与真实系统词频；`common_order` 未对 200+ 名次多字简拼归平，且 2 字母领域简拼拉入了前缀扩展与无门控纯英文词下的低频噪音。
2. `apply_sentence_candidates` 在 2 音节 fallback 放过了超分差 `strong_bigram` 且未向已有 `Dictionary` 候选传播 `strong_two_char`；`Match::Inferred`/`Truncation`/`Extension` 对可信 `Shape` 及超低频 4+ 字长缀缺少门控。
3. 英文前缀在未精确命中时直接落入 `tier 9`，且 `has_credible_chinese` 未过滤 `freq=1` 非完整拼音别名。
4. 用户词库缺少 `user_short_full_index` 与 `user_word_readings`，线性历史计数与 `>=15` 拥挤阈值导致 `ds`/`shh`/混拼无法顺畅升位。
5. `OnTestKeyDown` / `ImeProcessKey` 在预判阶段消费 `g_lastCommitEndsWithDigit`，在宿注重入时过早清零标志。

### 改动

- **词库索引与衰减弱化重构**（`engine/src/dictionary/mod.rs`）：新增 `ComboMetaEntry`、`user_short_full_index`（同步至增删改/迁移/清理/重载）、`user_word_readings`、`effective_user_decay` 对数压缩+30分钟冲刺+6小时热身，`batch_word_facts` 统一全/简/完整声母/混拼最高衰减分并保持单音节隔离，2 字母领域跳过前缀扩展。
- **排序与候选通道收敛**（`engine/src/lib.rs`、`engine/src/ranking.rs`）：新增 `is_two_letter_pure_eng`、`promote_english_prefix`、`is_credible_user_cn`、`combo_common_checked`、`has_credible_shape`；收敛 2 音节 fallback 分差与 `Correction` 噪音、按音节数过滤删字无精确命中前缀、多字简拼 200+ `common_order` 归并系统词频并配合 TSLM unigram 校准、统一多字符简拼/混拼提权门槛、`key` 首屏英文收紧至 2 个、`query_combo` 接入键盘连打过滤；`ranking.rs` 补充 `has_credible_shape` 避让与超低频 4+ 字长缀降级。
- **Windows 数字后半角标点原子化**（`platform/windows/src/tsf_key_sink.cpp`、`tsf_keyevent.cpp`、`tsf_text_service.h`、`imm32/imm32_ime.cpp`）：移除 `OnTestKeyDown` / `ImeProcessKey` 消费逻辑与 `m_lastDigitPunct*`，改为在 `HandleKeyDown` / `tryHandleRemotePunct` / `tryPunct` 依据 `hadDigitBefore && !hasActiveInput` 原子上屏半角 `, . :`。
- **回归测试补强**（`engine/tests/candidate_quality_20261126.rs`、`platform/windows/test/test_ascii_mode.cpp`）：新增第 12 节（12a–12e）引擎综合回归与 `STEP15` `1.23.6. 6.2` / `ShouldEatKey` 3 次重入幂等校验。

### 验证

| 检查 | 结果 |
|---|---|
| `cargo fmt --manifest-path engine/Cargo.toml` | 通过 |
| `cargo test --manifest-path engine/Cargo.toml -- --test-threads=1` | 457 单元 + 21 集成通过，0 失败（7 ignored） |
| `exam`（301 条） | **290/290 + 11/11（100.0%）** |
| `ctest --test-dir platform/windows/build -LE gui --output-on-failure` | **13/13 通过**（含 `test_ascii_mode` `STEP15` 全量场景） |
| `npx biome check .` | 通过（0 错误） |

---

## 整句准入英文前缀闸门（类型 A 拉丁前缀垃圾清零）

详细排查、全词典冲突审计与 A/B 对照记录见 [`bugs/BUG_2026-11-27_candidate_garbage_source_and_combo_retire.md`](../bugs/BUG_2026-11-27_candidate_garbage_source_and_combo_retire.md)（T6）。

### 背景

`query_combo` 退役（`6727111`）后，`releas`（人类按时/人类阿三）、`succe`（苏猜测/素猜测）、`succes`（俗称测试/素材测试）、`funct`（妇女传统/妇女词条）、`pyth`（朋友挺好/朋友谈话）等拉丁前缀仍进入整句 `char_graph` 拼出中文短语。

### 改动

- **`engine/src/english.rs`**：新增 `is_strong_prefix(input, min_ratio, max_rank)` 及边界单测（覆盖率、词频排名、严格前缀与中文混拼负例）。
- **`engine/src/lib.rs`**：`apply_sentence_candidates` 在精确英文闸门后追加英文强前缀闸门（`mix_mode_enabled && !ascii_mode && boundaries.is_empty() && !is_complete && pinyin_str.len() >= 4 && english::is_strong_prefix(pinyin_str, 0.5, 5000)`），跳过中文整句猜测，天然豁免完整拼音（`chang`/`women`/`langu`）。
- **`engine/tests/candidate_quality_20261126.rs`**：更新第 12d 节断言（`pyth` 无有效中文候选后首位直出 `Python`），补入类型 A 垃圾整句清零断言、正例保护与 `mix_mode=false` 切换校验。

### 验证

| 检查 | 结果 |
|---|---|
| 44 基线 + 24 正负例 A/B | 基线仅 5/44 变化（全为 `releas`/`succe`/`succes`/`funct`/`pyth`）；扩展仅 6/24 变化（`handl`/`syst`/`datab`/`perma`/`psych`/`machin`）；中文正例零误伤 |
| `cargo test --release --lib --tests -- --test-threads=1` | **459 单元 + 21 集成通过，0 失败** |
| `exam`（301 条） | **290/290 + 11/11（100.0%）** |
| `cargo fmt --check` / `npx biome check .` | 通过 / 0 错误 |

