# S1-1 确定性清扫 — 盘点与分类审计报告

> **工作包**：S1-1（`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` §四 S1）
> **分支 / 基线**：`feature/omniplatform-p0-s0-s05`（HEAD `6b25783`）· 词库 `2026.12.03.1` · `tools/baseline/2026-12/baseline.json`
> **审计范围**：`engine/src/**` 全部 `HashMap` / `HashSet` / `RandomState` 与 `partial_cmp` 使用点（只盘点、不改代码）
> **日期**：2026-12-06

---

## 一、核心结论（诚实评估）

1. **`HashMap` / `HashSet` / `RandomState`（共 291 行，跨 16 文件；显式 `RandomState` 为 0 处）**：
   - 291 行中含生产代码 260 行（其中 `use` 导入 13 行、注释 6 行、实际代码 241 行）与 `#[cfg(test)] mod tests` 单测代码 31 行。
   - **真正属于 A 类（迭代顺序会直接或经持久化间接进入候选序列 / 词库加载 / LM 词表）的仅 3 处**，且**均不落在无用户词库的默认 `exam` 热路径上**：
     - `engine/src/dictionary/mod.rs:2770`（`heal_user_dict_once` 的 `merged`，仅在启用用户词库且首次自愈时触发）
     - `engine/src/dictionary/write_back.rs:280`（`apply_pending` 的 `word_agg`，批量落盘 `user_dict` 时决定 `rowid` 插入序，配合 `load_user_dict` 无 `ORDER BY` 读回跨进程影响同频用户词顺序）
     - `engine/src/lm.rs:204`（`SourceLm::load` 的 `map`，遍历填充 `orig_i2w` 存在首次写入胜出语义；实测当前 `resources/lm/lm_words.json` 523,386 条无重复 ID，属**结构性潜在 A 类隐患**）
   - 其余生产代码中的全部 `HashMap` / `HashSet` 均属 **B 类**（只查不迭代、保序去重集、按桶独立操作、或迭代后经 `keys.sort_unstable()` / 唯一键严格全序排序 / 转 `BTreeMap` 彻底消解迭代序）或 **C 类**（临时记忆化缓存、连接池、会话暂存），**不在 S1-1 批量替换**。
2. **`partial_cmp`（共 10 处，跨 2 文件）**：
   - **10 处全部为 A 类**（`engine/src/lib.rs` 1 处 + `engine/src/sentence.rs` 9 处），直接参与整句候选与束搜索节点排序。
   - 全部采用 `b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal)` 浮点偏序比较：违反架构 §3.7 与 N5（遇 `NaN` 破坏严格弱序传递性；浮点尾差无统一 `LogProb = i32` 1/1024 nat 量化边界；未使用 `RankKey { score, len, entry_id }` 全序决胜键；其中 `sentence.rs:2050` `prune_at` 对同 `full_text` 同分节点未按 `(start, back)` 决胜）。
   - **建议**：10 处全部替换为基于 `LogProb = i32`（1/1024 nat）与 `RankKey { score, len, entry_id }` 的全序比较（并在哈希碰撞兜底链上保留字典序 / `(start, back)` 保证数学严格全序）。
3. **本阶段价值定位**：
   - 默认无用户词库的常规查询路径上，现有引擎已经对绝大多数 `HashMap` 迭代做了排序消解（例如 `mapped.rs` 写盘前 `keys.sort_unstable()`、`sort_abbrev_candidates_with_mask` 按唯一 `word` 严格全序排序、`ranking::cluster_sort_order` 不迭代 `anchors`）。
   - 因此 S1-1 的核心工程价值在于：**① 把裁判从「2 次汇总行比对」加固到「≥ 20 次独立进程 × 全量候选列表比对」以守住确定性；② 定向清除 3 处 A 类 `HashMap`（含用户词库跨进程路径）与全部 10 处 A 类 `partial_cmp` 浮点偏序排序，同时坚决不动 B/C 类容器以避免无谓性能回退与评审噪音。**

---

## 二、全量盘点统计

### 2.1 `HashMap` / `HashSet` / `RandomState` 按文件统计（总计 291 行）

| 文件 | 总行数 | 生产代码行 | 单测行 | 生产代码内分类结论 |
|---|---:|---:|---:|---|
| `engine/src/context.rs` | 5 | 5 | 0 | 全 B 类（静态只读查找表 `BUILTIN`） |
| `engine/src/correction.rs` | 6 | 6 | 0 | 全 B 类（静态查找表 `MAP` 桶内排序 + 保序去重 `seen`） |
| `engine/src/dictionary/mapped.rs` | 20 | 14 | 6 | 全 B 类（`WordPoolBuilder.index` 仅按已排序键 `intern`；构建函数入参均先 `keys.sort_unstable()`） |
| `engine/src/dictionary/mod.rs` | 166 | 145 | 21 | **1 处 A 类**（L2770 `merged`）；其余全 B/C 类 |
| `engine/src/dictionary/write_back.rs` | 9 | 9 | 0 | **1 处 A 类**（L280 `word_agg`）；其余全 B/C 类 |
| `engine/src/fuzzy.rs` | 4 | 3 | 1 | 全 B 类（保序去重 `seen`） |
| `engine/src/lib.rs` | 39 | 37 | 2 | 全 B/C 类（字段只查/去重；`sentence_learn_staging` 为 C 类暂存） |
| `engine/src/lm.rs` | 6 | 6 | 0 | **1 处 A 类**（L204 `map` 结构性隐患）；`w2i`/`blocks` 为 B 类 |
| `engine/src/mistake.rs` | 1 | 0 | 1 | 仅单测（L101） |
| `engine/src/neural_lm.rs` | 10 | 10 | 0 | 全 B/C 类（`extra_char_to_id`/`tensor_map` B 类；`PrefixCache.map` C 类） |
| `engine/src/pinyin/mod.rs` | 1 | 1 | 0 | 仅文档注释（L50） |
| `engine/src/radical.rs` | 3 | 3 | 0 | 全 B 类（按文件序构桶 + 桶内稳定排序 + `.get()` 查询） |
| `engine/src/ranking.rs` | 2 | 2 | 0 | 全 B 类（`anchors` 仅做交换结合律 `min` 归约与 `.get()` 查询） |
| `engine/src/sentence.rs` | 9 | 9 | 0 | 全 B/C 类（`SpanWordCache`/`AbbrevSpanWordCache`/`near_cache`/`poly_cache` C 类；`seen` B 类） |
| `engine/src/trad_full.rs` | 5 | 5 | 0 | 全 B 类（静态只读简→繁映射 `MAP`） |
| `engine/src/trad_simp.rs` | 5 | 5 | 0 | 全 B 类（静态只读繁→简映射 `MAP`） |
| **合计** | **291** | **260** | **31** | **A 类 3 处（3 个容器）**；生产代码含 13 行 `use`、6 行注释、241 行代码 |

> 校验：显式 `RandomState` 与 `DefaultHasher` 在 `engine/src` 中均为 **0 处**；所有 291 行均来自 `std::collections::{HashMap, HashSet}` 默认随机哈希器。

### 2.2 `partial_cmp` 按文件统计（总计 10 处）

| 文件 | 数量 | 行号 | 分类结论 |
|---|---:|---|---|
| `engine/src/lib.rs` | 1 | L2940 | **全 A 类**（整句候选加分后重排） |
| `engine/src/sentence.rs` | 9 | L390, L463, L624, L737, L915, L1307, L1897, L2050, L2159 | **全 A 类**（整句解码、双音节解码、神经 LM 重排、束搜索剪枝排序） |
| **合计** | **10** | — | **10 处全部为 A 类** |

> 附注：仓库中另有 3 处浮点 `total_cmp` 排序（`engine/src/lm.rs:280`、`engine/src/dictionary/mod.rs:3970`、`engine/src/dictionary/mod.rs:4011`），均已使用全序 `total_cmp` 并带唯一键决胜（`id` / `word`），不属于 `partial_cmp` 偏序排序；其彻底整数化将在 S1-2 / S1-3 完成。

---

## 三、A 类清单（必须修复）

### 3.1 A 类 `HashMap` / `HashSet`（共 3 处）

| # | 文件:行号 | 符号与类型 | 为什么影响输出（因果链） | 建议修复 |
|---|---|---|---|---|
| **H1** | `engine/src/dictionary/mod.rs:2770`（迭代点 L2865、L2892） | `merged: HashMap<(String, String), (u32, i64)>`（`heal_user_dict_once`） | 自愈归并后直接遍历 `&merged`（L2865）写回 SQLite `user_dict` 并以 `merged.into_iter()`（L2892）返回 `final_rows` 喂给 `load_user_dict`（L2565 `add_user_entry_inner`）。`user_short_index` / `user_short_full_index` / `user_full_index` / `user_word_readings` 未排序，且 `sort_by_exact_then_freq_user`（L590）无 `word` 决胜键、SQL 读表（L2542）无 `ORDER BY`。跨进程 `RandomState` 迭代序直接决定同频用户词在内存索引与磁盘 `rowid` 中的排列顺序，进而进入候选输出。 | 换 **`BTreeMap<(String, String), (u32, i64)>`**；配套在 `load_user_dict`（L2542）SQL 加 `ORDER BY pinyin, word` 并在 `sort_by_exact_then_freq_user`（L590）补 `.then_with(\|\| a.0.cmp(&b.0))` 彻底闭合。一次性冷路径，零热路径成本。 |
| **H2** | `engine/src/dictionary/write_back.rs:280`（迭代点 L288） | `word_agg: HashMap<(&str, &str), (i64, i64)>`（`apply_pending`） | 批量落盘用户词学习记录时，按 `HashMap` 迭代序对 `user_dict` 执行 `INSERT ... ON CONFLICT DO UPDATE`。`user_dict` 为带 `rowid` 的普通表，同批次首次插入的新词按 `RandomState` 顺序分配 `rowid`；下个进程启动时 `load_user_dict` 读表顺序受 `rowid` 影响，跨进程改变同频用户词加载序。 | 换 **`BTreeMap<(&str, &str), (i64, i64)>`**（每批次仅 ≤ 20–400 条，落盘 I/O 路径，零性能影响）。 |
| **H3** | `engine/src/lm.rs:204`（迭代点 L228） | `map: HashMap<String, u32>`（`SourceLm::load`） | L228 遍历 `map` 构建 `orig_i2w`，L237 写 `if orig_i2w[id as usize].is_none() { orig_i2w[id as usize] = Some(clean); }`。一旦 `lm_words.json` 出现多个键（或去除控制字符后不同串）映射到同一节点 ID，`orig_i2w[id]` 的胜出值取决于 `RandomState` 迭代序，继而影响 L243–271 前序 Trie 多音单字父节点恢复、`lm_cache.bin` 内容与整句 LM 打分。实测当前 `resources/lm/lm_words.json`（523,386 条）重复 ID 为 0，属**结构性 A 类隐患**。 | 换 **`BTreeMap<String, u32>`**（仅离线重建 `lm_cache.bin` 时触发，运行时 mmap 加载完全不走此处）。 |

### 3.2 A 类 `partial_cmp`（共 10 处，全部位于整句排序路径）

| # | 文件:行号 | 所在函数 | 排序对象与当前比较逻辑 | 为什么影响输出 / 违反 N5 | 建议修复 |
|---|---|---|---|---|---|
| **P1** | `engine/src/lib.rs:2940` | `Engine::append_sentence_candidates`（整句上下文提权后重排） | `sentences: Vec<SentenceEntry>`：`b.score.partial_cmp(&a.score).unwrap_or(Equal).then_with(\|\| a.text.cmp(&b.text))` | 浮点偏序直接决定截断前（`sentences.truncate(sentence_limit)`）保留的整句候选顺序；遇 `NaN` 破坏严格弱序；未按 `LogProb` 定点化 + `RankKey` 全序决胜。 | 改用 `sentence::cmp_sentence_entry`（基于 `RankKey { score: LogProb, len: u8, entry_id: u32 }` 全序 + `text` 兜底）。 |
| **P2** | `engine/src/sentence.rs:390` | `finalize_sentence_entries` | `scored: Vec<SentenceEntry>`：同上 | 决定送入神经 LM 重排池与最终输出的前 `pool_limit` 条整句。 | 改用 `cmp_sentence_entry`（`RankKey` 全序）。 |
| **P3** | `engine/src/sentence.rs:463` | `decode_slot_lattice`（2 槽分支） | `all: Vec<SentenceEntry>`：同上 | 决定双拼 2 音节整句候选最终返回前 `limit` 条顺序。 | 改用 `cmp_sentence_entry`（`RankKey` 全序）。 |
| **P4** | `engine/src/sentence.rs:624` | `decode_slot_lattice`（≥3 槽分支） | `nodes[n]: Vec<Node>`：`b.score.partial_cmp(&a.score).unwrap_or(Equal).then_with(text, start, back)` | 决定双拼音节格终态路径回溯与 `best_all_score` 基准。 | 改用 `cmp_node`（`RankKey { score, len, entry_id }` 全序 + `(text, start, back)` 兜底）。 |
| **P5** | `engine/src/sentence.rs:737` | `rerank_with_neural_lm` | `entries[..rerank_n]: &mut [SentenceEntry]`：`b.score.partial_cmp(&a.score)...` | 神经 LM 打分叠加后的最终整句重排（直接决定首选整句）。 | 改用 `cmp_sentence_entry`（`RankKey` 全序）。 |
| **P6** | `engine/src/sentence.rs:915` | `decode_two_syllables` | `scored: Vec<(SentenceEntry, bool)>`：`b.0.score.partial_cmp(&a.0.score)...` | 2 音节未登录短词二元解码候选顺序与强搭配门槛判定。 | 改用 `cmp_sentence_entry(&a.0, &b.0)`（`RankKey` 全序）。 |
| **P7** | `engine/src/sentence.rs:1307` | `decode_syllable_graph`（legacy 音节图） | `nodes[n]: Vec<Node>`：`b.score.partial_cmp(&a.score)...` | 音节图终态节点排序与回溯顺序。 | 改用 `cmp_node`（`RankKey` 全序）。 |
| **P8** | `engine/src/sentence.rs:1897` | `decode_char_graph`（主字符图） | `nodes[n]: Vec<Node>`：`b.score.partial_cmp(&a.score)...` | 主整句解码字符图终态节点排序与回溯顺序。 | 改用 `cmp_node`（`RankKey` 全序）。 |
| **P9** | `engine/src/sentence.rs:2050` | `prune_at`（束搜索去重前） | `tagged: Vec<(String, Node)>`：`b.1.score.partial_cmp(&a.1.score).unwrap_or(Equal).then_with(\|\| a.0.cmp(&b.0))` | 决定同 `full_text` 哪条路径在 `seen.insert` 去重中保留，以及束搜索各冲突簇保留哪些路径；且同 `full_text` 同分时原逻辑缺少 `(start, back)` 决胜。 | 改用 `cmp_tagged_node`（基于 `full_text` 的 `RankKey { score, len, entry_id }` 全序 + `(full_text, start, back)` 兜底）。 |
| **P10** | `engine/src/sentence.rs:2159` | `prune_at`（束搜索最终保留） | `kept: Vec<Node>`：`b.score.partial_cmp(&a.score)...` | 决定 `nodes[pos]` 下一层扩展的前驱遍历与剪枝次序。 | 改用 `cmp_node`（`RankKey` 全序）。 |

> **定点 `RankKey` 口径（严格对齐 `ARCHITECTURE-OMNIPLATFORM.md §3.7` 与 `crates/protocol/src/lib.rs:20-38`）**：
> - `pub type LogProb = i32`：1/1024 nat 定点对数概率；`score_to_log_prob(f64) -> LogProb` 将 `NaN` / `<= i32::MIN/1024` 饱和映射到 `i32::MIN`，`>= i32::MAX/1024` 映射到 `i32::MAX`，有限值四舍五入 `(score * 1024.0).round() as i32`。
> - `pub struct RankKey { pub score: LogProb, pub len: u8, pub entry_id: u32 }`：实现 `Ord`，按 `other.score.cmp(&self.score)`（降序）→ `self.len.cmp(&other.len)`（升序）→ `self.entry_id.cmp(&other.entry_id)`（升序）。
> - `entry_id` 采用无随机种子的确定性 32 位 FNV-1a 哈希（基于规范文本，节点同时纳入 `start` / `back`），并在比较器末尾串联 `.then_with(...)` 字典序兜底，确保即便发生极低概率 32 位哈希碰撞仍严格满足全序反对称性。

---

## 四、B 类与 C 类摘要（本轮坚决不动，避免无谓性能回退与噪音）

### 4.1 B 类（只做查找、保序去重、或迭代后经严格全序消解）

1. **静态/只读查找表（仅 `.get()` / `.contains()`，永不迭代输出）**：
   - `context.rs`：`BUILTIN`（内置上下文搭配表）
   - `correction.rs`：`MAP`（邻键表，构建期 `values_mut()` 独立 `sort_unstable + dedup`，查询只 `.get()`）
   - `trad_full.rs` / `trad_simp.rs`：`MAP`（简繁静态映射）
   - `radical.rs`：`RADICAL_STATE`（按文件序构桶，桶内 `sort_by_key` 稳定排序，查询只 `.get()`）
   - `neural_lm.rs`：`extra_char_to_id`、`tensor_map`（仅精确查找）
   - `lm.rs`：`blocks`（容器段表仅按 tag `.get()`）；`w2i`（桶内按 `(unigram DESC, out_degree DESC, id ASC)` 独立全序排序，序列化经 `mapped::build_u32_list_map_section` 按键全序排序）
   - `lib.rs`：`word_annotations`、`phrase_map`、`user_phrase_keys`、`pin_words`、`demoted_words`、`scoped_pins`、`scoped_demotes`、`context_map`、`context_prior`、`anchor_meta`、`counts`
   - `ranking.rs:554`：`anchors`（对同簇求最小 `(is_non_text, RankKeyPrefix)`，满足交换结合律，排序比较器内仅索引读取 `anchors[ca].1`）
   - `dictionary/mod.rs`：
     - `common_index` / `common_short_index` / `common_short_full_index` / `common_words` / `common_ranks`（桶内按词表 `rank` 独立排序，查询仅 `.get()` / `.contains()`）
     - `user_index` / `user_short_index` / `user_short_full_index` / `user_word_readings` / `user_words`（查询仅 `.get()` / `.contains()`；`prune_user_dict_lru_protect` L3006 迭代 `user_word_readings` 后 L3015 按唯一键 `(pinyin, word)` 结尾的全序排序彻底消解；`remove_user_entry` 仅按桶独立 `retain`；`.values().map(Vec::len).sum()` 仅求和计数）
     - 构建期临时映射 `index_map` / `short_index` / `short_index_full` / `suffix_map` / `trad_map` / `dom_index` / `dom_short` / `dom_exact` / `dom_trad` / `word_domain`：全部由 `mapped.rs` 的 `build_index_section_triples` / `build_suffix_sections` / `build_u32_map_section` 先 `keys.sort_unstable()` 再按有序键调用 `WordPoolBuilder::intern` 并落盘，`WordPoolBuilder.index` 本身仅按有序键查重驻留。
     - `bigram` 表（`load_bigram` / `save_bigram_bin` / `install_bigram`）：落盘或转 `MappedIndex` 前均转为 `BTreeMap`。
     - `readings`（L2728）、`sys_freq_map`（L5295）、`common_key_set`（L5302）、`polyphone_misread_index`（L9379）：只做精确 `.get()` / `.contains()`。
2. **保序去重集（遍历有序 `Vec`/`BTreeMap`/`MappedIndex` 时仅调用 `seen.insert` / `seen.contains`）**：
   - `correction.rs:182`、`fuzzy.rs:166,183`、`sentence.rs:2055`
   - `lib.rs`: `cand_seen` / `corr_seen` / `seen`（L2804, L2965, L3969, L4085, L4288, L4722, L5105, L5943, L6114, L6408）
   - `dictionary/mod.rs`: `seen` / `out_seen` / `need_words`（L926, L1164, L2198, L2699, L3225, L3242, L3864, L4499, L4504, L4514, L4634, L4638, L4655, L5017, L5081, L5144, L5315, L5467, L5694, L6113, L6161, L6325, L6602, L7057）
3. **迭代后立即全序排序消解**：
   - `dictionary/mod.rs:3981–4328`（`pure_initial_span_candidates` / `abbrev_span_candidates_with_mask` / `sort_abbrev_candidates_with_mask` 中的 `short_best` / `best` / `with_mask` / `plain`）：跨 `HashMap` 转换均为唯一键 `word` 的 1-to-1 映射，`span_prior_score_precomputed` 为纯只读函数无副作用，最终在 L4010 按 `b.0.total_cmp(&a.0).then_with(|| b.2.cmp(&a.2)).then_with(|| a.1.cmp(&b.1))` 排序（`a.1` 为唯一键 `word`），严格全序完全消除迭代序。
   - `dictionary/write_back.rs:166,170`（`words` / `pairs`）：L187 `paths.sort()` 排序后再按路径出队。

### 4.2 C 类（临时缓存 / 生命周期内不跨进程影响输出）

- `neural_lm.rs:1198,1212`：`PrefixCache.map`（LRU 精确键查找缓存）
- `sentence.rs:250,251,298,507,1596,1598,1601`：`SpanWordCache`、`AbbrevSpanWordCache`、`near_cache`、`poly_cache`（单次整句解码内记忆化缓存）
- `dictionary/mod.rs:5966,5980,6012,6912,6918,9221,9223,9232,9238`：`picks_cache`、`GroupCaches`、`SpanCacheMap`、`AbbrevSpanCacheMap`（查询记忆化缓存）
- `lib.rs:694,972`：`sentence_learn_staging`（会话内学习次数计数暂存，仅 lookup 与按值阈值 `retain`）
- `dictionary/write_back.rs:34,43,298`：`conns`（SQLite 连接池）；`pair_agg`（写入 `context_pairs` 表，读回 `load_context_pairs` L8808 强制带 `ORDER BY prev, count DESC, next`）

---

## 五、盘点附带发现（非 S1-1 范围，留待后续 WP 追踪）

以下非 `HashMap` / `partial_cmp` 因素也具备跨进程 / 跨架构非确定性潜力，按职责归口登记，本轮不越界修改：

1. **墙钟截断预算（架构 N9 → S1-5）**：`engine/src/lib.rs:2917` 调用 `dictionary::set_group_limits(400, Some(10))`，使 `dictionary/mod.rs:6621` 在拆组递归 `group_rec` 中每 32 节点检查 `Instant::now() > deadline`（10ms）。若主机 CPU 负载突增，极长输入可能在不同进程截断于不同深度。S1-5 迁入 `core::step` 时应改为纯确定性节点预算。
2. **用户词衰减时钟（架构 N9 → S1-4 / S1-5）**：`dictionary/mod.rs:667` `unix_now()` 直接读 `SystemTime::now()`（仅启用用户词库时生效）。S1-4/S1-5 后时间将统一经 `InputEvent::Tick` 注入。
3. **神经 LM 跨架构 kernel（架构 N5 → S1-2）**：`neural_lm.rs` 在 ARM64 走 NEON FP16、其余架构走标量 kernel，已安排于下一棒 S1-2 `crates/rescore` 整数化解决。

---

## 六、阶段 2 · 加固判据基线实测（修改 `engine/src` 前）

裁判加固：`engine/examples/exam.rs` 新增 `--dump-cases` 输出全部 307 条考题用例（296 条计分 + 11 条已知缺陷）的前 N 完整候选列表与候选总数；`tools/baseline/collect_baseline.py` 的 `run_determinism()` 改为启动 `--determinism-runs N` 个独立进程比对完整输出 SHA-256。

在**未修改任何 `engine/src/**` 代码**的基线状态（HEAD `51ab32d`）下实跑 20 进程比对：

1. **原始输出（未归一化墙钟前）**：20 进程产出 20 个不同哈希，**全部 3 处差异均集中在第 156–158 条 `sj` 用例的 `Source::Datetime` 墙钟秒数**（如 `21:15:36(Datetime)` vs `21:15:41(Datetime)`，来自 `engine/src/datetime.rs:12` `SystemTime::now()`）。旧裁判因 `sj` 用例断言通过而不打印 `实际:` 行，从未暴露此 N9 墙钟依赖。
2. **仅归一化 6 个 `Source::Datetime` 槽位文本后**（保留槽位顺序、数量、`Datetime` 来源标签及同行其余全部候选）：
   - 命令：`python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 20`
   - 覆盖：`307` 条用例 × 前 `9` 个候选（归一化 `6` 个 `Datetime` 槽位）
   - 结果：**20/20 次独立进程全一致**，`unique_hashes = 1`（`35bb37cc83e2c1da`），`identical = true`，`first_diff = null`。
3. **结论**：该实测结果与阶段 1 源码审计完全吻合——**当前无用户词库的默认 `exam` 代码路径尚未暴露 `HashMap` 随机种子非确定性**（288 行 B/C 类确实不泄漏迭代序）；3 处 A 类 `HashMap` 位于用户词库自愈/写回及 LM 词表构建路径，10 处 A 类 `partial_cmp` 为浮点偏序与 N5 规范违例隐患。阶段 3 将定向修复这 3 + 10 处 A 类问题，绝不误伤 B/C 类。

---

## 七、主会话复核（2026-12-06）

复核方式：不采信自述，逐项实跑。

| 门禁 | 结论 | 实测 |
|---|---|---|
| `cargo test --release --lib --tests -- --test-threads=1` | ✅ | 489 passed / 5 ignored；集成测试 30 passed / 0 failed |
| `exam`（`engine/tests/exam-cases.tsv` 307 用例） | ✅ | 291/296，`failed_cases` 5 条与基线逐条相同（L3-A `nihaoshj`、L3-B `dianjishiyong`、L4-A `nihaoa`、L4-B `nihao`、L5-B `xswl`） |
| 跨进程确定性 `--determinism-runs 20 --determinism-top 9` | ✅ | 20/20 一致，`unique_hashes=1`，`cases_covered=307`，`datetime_slots_normalized=6` |
| `corpus_invert --baseline` | ✅ | full_pinyin / typo_injected / article_words 全 PASS，KSPC 3.089 / 3.089 / 2.719 与基线逐位相同 |
| `cargo fmt -- --check` | ✅ | 0 |
| `cargo clippy -- -D warnings`（CI 口径，默认 targets） | ✅ | 0 |
| `cargo clippy --lib --tests -- -D warnings` | ⚠️ | 9 个既有测试代码风格告警（与本 WP 改动无关），见 §7.2 第 4 条 |

### 7.1 最强证据：改动前后输出逐位相同

| 时点 | HEAD | 20 进程唯一哈希 |
|---|---|---|
| 改动前 | `51ab32d` | `35bb37cc83e2c1da` |
| 改动后 | `d3eea1f` | `35bb37cc83e2c1da` |

排序实现重写、容器类型替换后，307 条用例 × 前 9 候选的完整输出哈希**完全不变**，证明两点：

1. 本 WP 未引入任何候选顺序回归；
2. 该隐患在 `exam` 覆盖的路径上从未暴露（与 §一 的源码审计结论一致）。

`engine/src` 下 `partial_cmp` 复核为 **0 处残留**；H1/H2/H3 三处 `BTreeMap` 替换与配套 `ORDER BY pinyin, word`、`sort_by_exact_then_freq_user` 的 `word` 决胜键均已到位；`sentence::RankKey` 与 `protocol::RankKey` 的 `Ord` 语义（score 降序 → len 升序 → entry_id 升序）逐项一致。

### 7.2 复核发现（不入本 WP 门禁，登记待后续）

1. **同分语义发生变化（有意，需知情）**：同分比较由 `text` 字典序改为 `len` 升序 → `entry_id`(FNV) → `text`。同分但长度不同的候选顺序会翻转（短词优先）。`exam` 未触发该分支，真机在长句 / 用户词库场景可能触发——这是对齐 N5 的有意变更，不是缺陷。
2. **比较器每次 O(len) 重算（P2 性能）**：`node_rank_key` / `cmp_tagged_node` 每次比较都执行 `chars().count()` 与 FNV 哈希，而 `prune_at` 每 32 节点调用一次。建议在 `Node` 创建时预计算 `RankKey` 缓存到字段，比较时 O(1)；可与 S1-2 整数化一并处理。
3. **`RankKey` 双份定义（P2 技术债）**：`engine/src/sentence.rs` 自建 `RankKey` 与 `crates/protocol/src/lib.rs::RankKey` 字段 / 顺序一致但未共享（engine 尚不能依赖 protocol）。需在 S1-3 抽取后收口，避免两处语义漂移。
4. **clippy 口径未标注（P2 文档）**：`cargo clippy -- -D warnings`（CI 口径）为 0；补 `--lib --tests` 后报 9 个既有测试代码告警——`engine/tests/repro_issues.rs:31`、`engine/tests/repro_learn.rs:30,75`（`unused_unsafe`）、`engine/tests/first_char_verify.rs:180`（`manual_div_ceil`）、`engine/src/lm.rs:1381`（`bool_assert_comparison`）、`engine/src/neural_lm.rs:4823`（`needless_range_loop`）、`engine/src/lib.rs:7244,8090,8537`（测试段风格）。均为历史遗留，非本 WP 引入。
5. **墙钟依赖已隔离但未消除**：`Determinism` 裁判对 3 条 `sj` 用例的 6 个 `Datetime` 槽位做保序文本归一化（归一化前 20 进程 20 个不同哈希，差异全部落在此处）。归口 S1-4 / S1-5（N9 → `InputEvent::Tick` 注入），**不得遗漏**——否则真机 CPU 抖动仍可造成跨进程差异。

### 7.3 CI 侧加固

`Exam baseline gate` 的确定性比对由默认 2 次进程提升到 **5 次**（单进程约 3 秒，成本可忽略），降低「2 次碰巧一致」的漏检概率。
