# 候选垃圾词组来源定位、query_combo 退役与组词逻辑记录

> 日期：2026-11-27
> 基线：v0.1.96 · HEAD `6727111`
> 关联提交：`6727111`（退役 query_combo）、`688a4b4`（六项候选修复）
> 状态：query_combo 已退役并通过回归；**P1 英文前缀闸门（类型 A）已实施并通过全量回归**；类型 B/C/D 待分项治理
> 原始诉求（用户）：候选首屏/次屏出现「莫名奇妙的垃圾组词」；并想确认 combo 能否完全退役

---

## 一、用户诉求

1. 候选窗首屏、次屏、组词态出现莫名其妙的垃圾词组。典型例子：
   - `releas` → 「人类按时」「人类阿三」
   - `succe` → 「苏猜测」「素猜测」
   - `funct` → 「妇女传统」「妇女词条」
   - `niqu` → 「你全家都死了」「你去打野吧」
   - `niye` → 「拟叶腕水母」
2. 疑问：`combo`（组合式候选）是否可以完全退役。
3. 要求：不做猜测，用探针实测「关闭 query_combo 后垃圾是否减少」。
4. 要求：记录本次需求、全部测试（成功与失败）、结果，以及当前的组词逻辑。

---

## 二、结论速览

| 问题 | 结论 |
|---|---|
| Combo 能否整体退役 | **不能**。`Source::Combo` 承载简拼 / 缩写+全拼 / 混拼三条主能力，整体退役等于废掉这三类输入 |
| query_combo 能否单独退役 | **能**。A/B 实测独占可见贡献仅 29 条噪声，正例零掉词，exam 290/290 不变，已提交 `6727111` |
| 退役后首屏垃圾是否消失 | **没有**。`releas` / `succe` / `funct` 的垃圾与 query_combo 无关 |
| 垃圾真实来源 | **整句解码 `char_graph`**：把拉丁串当混拼/简拼，逐段拼出中文短语 |
| 「每音节至少 2 字母」约束能否治 | **不能**。实测几乎无效（见第六节 T5），主路径来自简拼索引而非该递归 |
| 「英文前缀闸门」 | **已实施（类型 A 清零）**。`english::is_strong_prefix`（`len >= 4` / 覆盖率 `>= 0.5` / `rank <= 5000`）+ `!is_complete` + `mix_mode_enabled` + 无隔音符；A/B 实测 44 基线仅 5 条目标词变化，24 条正负例零误伤，`chang`/`women`/`langu` 天然豁免 |

---

## 三、当前组词与整句解码逻辑（现状）

### 3.1 候选来源总览

主入口 `Engine::query_pinyin_core`（`engine/src/lib.rs`），按顺序向候选池注入：

| 顺序 | 通道 | 入口 | 触发条件 | Source | tier |
|---|---|---|---|---|---|
| 1 | 词库精确 / 前缀 | `dictionary::query` / `query_prefix` | 全拼或合法前缀 | Dictionary | EXACT(1) |
| 2 | 前缀补全 | 补全逻辑 | 全拼且候选不足 | Completion | COMPLETION(2) |
| 3 | 简拼 | `query_short_meta` | `!is_full_pinyin` | Combo | COMPOSED(4) |
| 4 | 缩写+全拼 | `query_abbrev_full_meta` | 含元音且 `len >= 3` | Combo | COMPOSED(4) |
| 5 | 混拼 | `query_mixed_meta` | `!is_full_pinyin` 且池未满 | Combo | COMPOSED(4) |
| 6 | 宽松整词 | `query_combo` | **已于 `6727111` 退役** | Combo | COMPOSED(4) |
| 7 | 英文 | `english::query` + `promote_english*` | 精确英文 / 前缀 / 2 字母纯英文 | English | ENGLISH(5)，命中时可提至 T0～T1 |
| 8 | 纠错 / 模糊音 | `correction` / `fuzzy` | 候选不足 | Correction / Fuzzy | INFERRED(3) |
| 9 | **整句解码** | `apply_sentence_candidates` → `sentence::decode_meta_with_boundaries` → `char_graph` | 非精确英文、长度达标 | Sentence | COMPOSED(4) |
| 10 | 前缀词 / 单字 | Phase 2 增量选段 | `in_compose` 或 ≥2 音节 | Dictionary | 按 match 判定 |

`Source` → `tier` 映射见 `lib.rs:219 meta_tier_for_source`：
`Combo` 与 `Sentence` 同为 `tier::COMPOSED = 4`。

### 3.2 整句解码 `char_graph` 的建图规则

`sentence.rs:997 char_graph`：节点是字符位置，边覆盖一段连续字母 `[start, end)`，每条边的候选词必须能"读通"这段字母。边有 **四类来源**：

| 边类型 | 产生函数 | 规则 | 惩罚 |
|---|---|---|---|
| ① 精确段 | `dictionary::span_candidates(seg)` | `seg` 必须是完整拼音，命中 `full_index` 精确键 | 0 |
| ② 纯声母段 | `is_pure_initials(seg)` 为真时 `pure_initial_span_candidates(seg)` | 段内不含 `a/e/i/o/u/v`，整段当声母串查简拼索引 | `ABBREV_PENALTY × 0.5`（单字母 `× 0.65`） |
| ③ 混拼段 | `abbrev_span_candidates(seg)` | 内部两条：<br>a) `collect_short_index_candidates(key)` —— 直接查简拼索引精确键<br>b) `combo_match` 区间扫描 —— 每音节消耗 1..len 个字母前缀 | `ABBREV_PENALTY × 0.5` |
| ④ 纠错段 | `near_syllables(seg)` → `span_candidates(syl)` | 段读不成任何词时，用编辑距离 1 的音节替换（仅限该段） | `EDIT_COST` |

**关键门控**：`exact_clean`（输入能被完整切成合法音节序列）为真时，②③ 不展开，只剩 ①④。

> 这也是 `releas` 之所以能出「人类按时」的前提：`releas` 无法切成合法音节序列（`s` 不是音节），`exact_clean = false`，②③ 全开。

### 3.3 整句候选的准入与剪枝

`lib.rs:2307 apply_sentence_candidates`：

- **英文精确闸门**（`lib.rs:2347`）：`english::query(input)` 里存在与输入**等值**的词 → 直接放弃整句解码。
  `releas` 不是 `release`，所以放行——这是当前最大的口子。
- 长度门槛：完整拼音 `2` / 纯声母 `4` / 可信 ≥3 音节混拼 `5` / 其他 `8`。
- 条数上限：`GEN_SENTENCE_LIMIT = 3`（短混拼多取 1 条，用于共识破平后截断回 3）。
- 分差剪枝（`δ = top_score - score`）：
  - `clean_coverage = true`：`δ ≤ SENTENCE_DELTA_LIMIT = 2.0`
  - `clean_coverage = false`（含混拼段）：`δ ≤ SENTENCE_ABBREV_DELTA_LIMIT = 2.8`
  - `rank == 1` 且段边界结构不同：`δ ≤ SENTENCE_ALT_SPLIT_DELTA_LIMIT = 3.8`
- **`rank 0` 无条件保留**，无论是否 clean、分差多少。

### 3.4 关键常量

| 常量 | 值 | 位置 |
|---|---|---|
| `GEN_SENTENCE_LIMIT` | 3 | `lib.rs:603` |
| `SENTENCE_DELTA_LIMIT` | 2.0 | `lib.rs:607` |
| `SENTENCE_ABBREV_DELTA_LIMIT` | 2.8 | `lib.rs:610` |
| `SENTENCE_ALT_SPLIT_DELTA_LIMIT` | 3.8 | `lib.rs:613` |
| `MIN_SYLLABLES` | 3 | `sentence.rs:19` |
| `MAX_SYLLABLES` | 30 | `sentence.rs:15` |
| `BEAM_WIDTH_DEFAULT` | 12 | `sentence.rs:25` |
| `EDIT_COST` | 8.0 | `sentence.rs:50` |
| `ABBREV_PENALTY` | 4.0 | `sentence.rs:172` |
| `MAX_EDGE_CHARS` | 12 | `sentence.rs:950` |
| `ABBREV_QUERY_BUDGET_DEFAULT` | 256 | `sentence.rs:953` |
| `GEN_POOL_CAP` | 72 | `lib.rs:601` |

---

## 四、垃圾来源谱系（实测）

四类，来源互不相同，必须分开治。

### 类型 A：拉丁串被整句解码读成中文短语（无词条）

| 输入 | 首屏垃圾 | 唯一可行切分 | 对应词与拼音 | 段来源 |
|---|---|---|---|---|
| `releas` | 人类按时 | `rele` + `as` | 人类(ren'lei) + 按时(an'shi) | ③ combo_match + ③ 简拼索引 |
| `succe` | 苏猜测 | `su` + `cce` | 苏(su) + 猜测(cai'ce) | ① 精确段 + ③ 混拼 |
| `funct` | 妇女传统 | `fun` + `ct` | 妇女(fu'nv) + 传统(chuan'tong) | ③ 混拼 + ③ 简拼索引 |
| `succes` | 俗称测试 | `suc` + `ces` | 俗称(su'cheng) + 测试(ce'shi) | ③ 混拼 + ③ 混拼 |

段通道实测（`abbrev_span_candidates` 返回值，格式 `词(词频)`）：

```
[rele] → 人类(3343), 热泪(2275)
[as]   → 按时(2403), 暗示(2444), 阿三(1093), ...
[fun]  → 妇女(3144), 父女(2052), ...
[ct]   → 传统(3412), 词条(3379), 冲突(2890), ...
[cce]  → 猜测(2460), 层层(2398), ...
[suc]  → 素材(2032), 俗称(2581), ...
[ces]  → 测试(2848), 厕所(2486), ...
```

这些词条**不在** `system_dict`（Python 查证：`人类按时` / `苏猜测` / `妇女传统` / `俗称测试` 均 NOT IN DICT），是运行时拼装。

### 类型 B：词库把整句收成词条，被前缀扩展拉出

| 输入 | 拉出的词 | 拼音 | 词频 |
|---|---|---|---|
| `niqu` | 你全家都死了 | niquanjiadousile | 1093 |
| `niqu` | 你去打野吧 | niqudayeba | 1093 |
| `niqu` | 你去其他路 | niquqitalu | 1495 |
| `woqu` | 我去上厕所 | woqushangcesuo | 1495 |
| `woqu` | 我缺蓝 | woquelan | 1495 |

这类是**词库数据问题**（语料长句被当词条收录）叠加前缀扩展不限字数，与 `char_graph` 无关。

### 类型 C：领域长尾词进首屏

| 词 | pinyin | 领域库 |
|---|---|---|
| 拟叶腕水母 | niyewanshuimu | `thuocl_animal` |
| 德平路 | depinglu | `thuocl_diming` |
| 得普利麻 | depulima | `thuocl_medical` |

位于 `resources/domains/domains.db` 的 `domain_words` 表。`688a4b4` 的「领域词频压到 1500」治不了——这些词本来就有 1000+ 词频。

### 类型 D：正常低频词排序过高

| 词 | pinyin | 词频 |
|---|---|---|
| 得票数 | de'piao'shu | 875 |
| 德扑圈 | depuquan | 1495 |
| 双人房 | shuang'ren'fang | 401 |
| 属人法 | shu'ren'fa | 1160 |
| 甘似蜜 | gan'shi'mi | 253 |
| 和圣玛 | he'sheng'ma | 253 |

这些是真实词条，问题在排序层，不在生成层。

---

## 五、测试记录（成功）

### T1 query_combo A/B —— 结论：可退役

**方法**：在 `lib.rs` 的 `query_combo` 调用处加运行时开关 `TAISHEN_NO_COMBO=1`，一次编译、两遍运行。探针取每输入前 3 屏（`page_size = 5`）加「连续翻 3 页后的组词态」，共 44 个输入。

**结果**：

| 指标 | 数值 |
|---|---|
| 受影响输入 | 4 个（`depl` / `heshenm` / `shurf` / `ganshm`） |
| 消失候选 | 29 条（首屏 8 / 次屏 8 / 三屏 7 / 组词态 6） |
| 首位变化 | 仅 `ganshm`：干啥 → 干什么（`gan+sh+m` 对齐「干什么」，更正确） |
| 正例掉词 | 0 |
| exam | 开 / 关均 290/290 + 已知缺陷 11/11 |
| 单元测试 | 457 passed / 0 failed |
| fmt / biome | 通过 |

**query_combo 独占贡献清单**（全部为噪声）：
`depl`→得票率 / 德佩罗 / 得普利麻；`wert`→维尔特等 7 个人名；`json`→解送 / 夹送 10 条；`heshenm`→和圣玛；`shurf`→双人房 / 属人法；`ganshm`→刚什么 / 甘似蜜 / 赶时髦。

**处置**：已提交 `6727111`。只移除调用，函数体保留以便回退。

### T2 垃圾词切分反推 —— 结论：来源确定

**方法**：用 Python 复刻 `combo_rec_slices` 规则，对每个垃圾词枚举全部切分，找出能让两段分别命中目标词拼音的唯一路径（`tmp/trace_garbage.py`）。

**结果**：每个词只有唯一可行切分，见第四节类型 A 表。

### T3 段通道探针 —— 结论：推翻「1 字母 bug」假设

**方法**：临时 example（`zz_probe_seg.rs`，已删）对每个候选段分别调用 `span_candidates` / `abbrev_span_candidates` / `pure_initial_span_candidates`，输出词与词频。

**关键发现**：`abbrev_span_candidates("as")` 返回「按时(2403)」，且**打开 MIN2 开关后依然返回**。说明这条不经过 `combo_rec_slices`，而走 `collect_short_index_candidates`（简拼索引精确键 `as` = `an'shi` 的声母）。

### T4 词库 / 领域库归属排查 —— 结论：三类数据源明确

**方法**：Python 直查 `resources/system_dict.db`（表 `system_dict`）与 `resources/domains/domains.db`（表 `domain_words`）。

**结果**：见第四节 B / C / D 三张表。确认 `人类按时` 等不在任何词库，`拟叶腕水母` 等位于领域库。

### T5 英文精确闸门现状核查 —— 结论：口子确认

**方法**：读 `lib.rs:2347`。

**结果**：闸门只拦「与输入等值的英文词」。`releas` / `succe` / `funct` 都不是完整英文词，全部放行。这是类型 A 垃圾能进入整句解码的直接原因。

### T6 英文前缀闸门 A/B 与全词典冲突审计 —— 结论：类型 A 清零、正例零误伤

**实现**：
- `engine/src/english.rs` 新增 `is_strong_prefix(input, min_ratio=0.5, max_rank=5000)`：判定输入是否为常用英文词（`rank <= 5000`）的严格长前缀（`len(input) / len(word) >= 0.5`）。
- `engine/src/lib.rs`（`apply_sentence_candidates`）在精确英文闸门后追加前置准入条件：`self.mix_mode_enabled && !self.ascii_mode && boundaries.is_empty() && !is_complete && pinyin_str.len() >= 4 && crate::english::is_strong_prefix(pinyin_str, 0.5, 5000)`，命中则跳过中文整句解码。

**离线全词典冲突审计（5,760 个新增拦截前缀）**：
- `exam-cases.tsv`（301 条）：**0 冲突**。
- `common_dict.txt`（≥3 音节词的简拼/混拼）：仅 1 条（`elem`→饿了么，本身仅 4 字母含元音不进入混拼整句，且词库直出不受影响）。
- `system_dict.db`（`freq >= 1500`）4+ 字母纯声母简拼：**0 冲突**（全部 19 个纯辅音强前缀均为纯英文前缀，如 `pyth`/`syst`/`psych`/`mysq`）。
- `system_dict.db`（`freq >= 1500`）混拼：仅 5 条（`alab`/`alas` 不进入整句；`datab`/`perma` 清除垃圾整句「打他不」「平儿吗」，词库/纠错正例「大踏步」「帕尔马」保留）。

**单次编译双遍 A/B 实测（`TAISHEN_NO_ENG_PREFIX_GATE=1` vs 默认开启）**：

| 指标 | 结果 |
|---|---|
| 44 条基线输入（与 T1 同集） | 仅 **5/44** 变化，且全为目标类型 A 垃圾：`releas`、`succe`、`succes`、`funct`、`pyth`；其余 39 条完全不变 |
| 24 条扩展正负例 | 仅 **6/24** 变化，且全为英文前缀整句垃圾清除：`handl`（含大量/汉地理/韩道路）、`syst`（所以身体/生态/试图）、`datab`（打他不）、`perma`（平儿吗）、`psych`（拍摄一场）、`machin`（马池内/吗吃奶） |
| 正例保护（18/24 完全不变） | `chang` / `women` / `langu` / `nihao` / `danshi` / `zhongguo` / `relea` / `gxuqiu` / `kzhibo` / `mkafei` / `jtws` / `zhrmghg` / `haisyouxi` / `elem` / `asdfg` / `ghjkl` 零误伤 |
| 首屏形态说明 | `releas`/`succe`/`succes`/`funct` 清除全部类型 A 垃圾整句（并连带消除 `PREFIX_WORD` 误挂的「热泪/俗称/赋能」），保持「中文前 2 位 + 英文补全第 3 位」；`pyth` 无有效中文候选，直接由 `Python` 居首位 |
| `exam`（301 条） | OFF / ON 均为 **290/290（100.0%）+ 已知缺陷 11/11（100.0%）** |
| 全量测试与格式化 | `cargo test --release --lib --tests -- --test-threads=1` **459 单元 + 21 集成通过（0 失败）**；`cargo fmt --check` / `npx biome check .` 通过 |

> 附注：独立核验确认 `asdfg` / `ghjkl`（以及 `asdfgh` / `qwerty` / `zxcvbn`）在引擎主链路中已被 `is_keyboard_run` 拦截，仅输出原样英文，不存在垃圾整句泄漏。

---

## 六、测试记录（失败）

### F1 `combo_rec_slices` 「非末段至少消耗 2 字母」（MIN2）

**假设**：`releas` 的 `le` 只吃 1 个字母就能匹配 `lei`，把最小消耗提到 2 即可阻断这类拼装。

**方法**：在 `dictionary::combo_rec_slices` 加
`min_len = if 非末段 { 2 } else { 1 }`，用 `TAISHEN_ABBREV_MIN2=1` 做 A/B（一次编译、两遍运行）。

**结果**：

| 输入 | MIN2 关闭 | MIN2 开启 |
|---|---|---|
| `releas` | 人类按时 | 人类按时（不变） |
| `funct` | 妇女传统 | 妇女传统（不变） |
| `succe` | 苏猜测 | 俗称测（换了个垃圾） |
| `shurf` | 输入法 | 输入法 + **新增**「输入房」 |

移除 3 条、新增 3 条，净收益为零，并引入新噪声。

**失败原因（三条）**：

1. 「按时」来自 `collect_short_index_candidates`（简拼索引精确键），不经过 `combo_rec_slices`，MIN2 拦不到。
2. 「人类」「妇女」等来自合法的 `combo_match`：`rele` 匹配 `ren'lei` 时每段已消耗 2 字母，MIN2 不触发。
3. 该约束只改变了少数边的可达性，束搜索路径随之重排，反而放出新的低质组合（如「输入房」）。

**结论**：在 `combo_rec_slices` 上加约束是**错的治理位置**。类型 A 的本质是「整句图允许把任意拉丁串当合法混拼组合」，不是某个函数的边界 bug。

**处置**：代码已回退，`combo_rec_slices` 保持原样；工作区干净，HEAD 仍为 `6727111`。

---

## 七、待办与建议方案

### P1 英文前缀闸门（✅ 已实施，见 T6）

已在 `engine/src/english.rs` 新增 `is_strong_prefix(input, 0.5, 5000)` 并在 `engine/src/lib.rs`（`apply_sentence_candidates`）落地准入闸门：

- 限定条件：`mix_mode_enabled && !ascii_mode && boundaries.is_empty() && !is_complete && pinyin_str.len() >= 4` + `is_strong_prefix(pinyin_str, 0.5, 5000)`。
- 效果：`releas` / `succe` / `succes` / `funct` / `pyth` / `handl` / `syst` / `psych` / `machin` / `datab` / `perma` 的类型 A 垃圾整句全部清除；完整拼音（`chang` / `women` / `langu`）与正常混拼/简拼零误伤。
- 回归保护：已补入 `english::tests` 单元测试与 `engine/tests/candidate_quality_20261126.rs`（第 12d 节，含 `pyth` 首位直出 `Python`、垃圾整句禁用断言、`mix_mode=false` 行为校验与中文正例保护）。
- 注：`depl` 的「德平路 / 得普利麻」来自 `Combo`（领域库），非整句通道，归属下方 P3 治理。

### P2 词库长句治理（数据侧）

`query_with_split` 的前缀扩展加字数上限（≤ 音节数 + 1），或由 `taishen-dict` 侧清理语料长句词条。跨仓库边界，须在词库侧处理。

### P3 领域词门控（数据侧）

按 `domain_name` 过滤（动物 / 医学 / 地名不进通用首屏），不依赖词频阈值。当前阈值方案的漏洞：领域词本身就带 1000+ 词频。

### P4 低频正经词排序

排序层门槛，与生成无关。

---

## 八、复现命令与产物

```powershell
# 编译探针
cargo build --release --manifest-path engine/Cargo.toml --example probe_candidates

# 候选基线（page_size 9）
& engine\target\release\examples\probe_candidates.exe --page-size 9 releas succe funct niqu woqu zhx

# 全量回归
cargo test --release --manifest-path engine/Cargo.toml --lib
& engine\target\release\examples\exam.exe
```

产物目录：`sessions/ea0c2cce/outputs/`

| 文件 | 内容 |
|---|---|
| `combo_ab_report.txt` | query_combo A/B 差异分析（T1） |
| `combo_on.txt` / `combo_off.txt` | A/B 原始候选快照 |
| `combo_source.txt` | 各通道对 `releas` / `succe` 的产出 |
| `sentence_src.txt` | decode 结果与段通道数据（T2 / T3） |
| `exam_on.txt` / `exam_off.txt` | exam 双模式结果 |

`tmp/` 下的临时件（可随时清理）：`abbrev_report.txt`（MIN2 结果）、`trace_garbage.py`（切分枚举）、`seg_probe.txt`（段通道输出）、`abbrev_on.txt` / `abbrev_off.txt`。

---

## 九、给后续维护者

`query_combo` 退役解决的是「零散噪声」，解决不了「拉丁串被读成中文短语」。

后者是整句解码的设计行为，要治只能在准入层（英文前缀闸门）或词库层下手。在 `combo_rec_slices` 上加约束已被实测证伪，不要重复这条路。

判定某条候选是不是垃圾，先查三件事：**在不在 system_dict / 在不在 domains.db / 段切分能不能对上**。三查做完，来源一定落在本文第四节四类之一。
