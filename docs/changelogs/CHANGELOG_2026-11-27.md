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
