# P0 交付与 P1 交接说明

> 接收方：后续开发会话
> 基线：`v0.1.96` · `b2d688d` + P0 提交
> 上游文档：[引擎改进路线图](ENGINE_ROADMAP_2026-11-28.md) · [架构审阅](ENGINE_ARCHITECTURE_REVIEW_2026-11-27.md)
> 本文档只讲「下一步做什么、边界在哪、怎么验收」。判断依据见路线图。

---

## 一、三条已知结论（不要重复验证）

1. **tier 是结构约束，不是可补偿分数。**
   把 `effective_match_tier`（`ranking.rs:512` `RankKey` 第 4 位）移出后，exam 从 `290/290` 跌到 `260/290`，31 条崩溃全在匹配质量维度。
   → **不要尝试裸删 tier。** 正确方向是用连续质量分替换粗分级（路线图 P3 → P4）。

2. **exam 已全绿，失去判别力。**
   `290/290`，已知缺陷组 `11/11`。它只能测崩溃式退化。
   → **每次改动必须同时跑 `corpus_eval`。**

3. **三套标尺不可比。**
   整句是 nats（`ABBREV_PENALTY=4.0`），英文是 `rank` 序数，词库是 `freq` + `tier`。

---

## 二、P0 已交付

### 产物

| 文件 | 作用 |
|---|---|
| `engine/examples/corpus_eval.rs` | 语料评测器：正例 3496 条 / 负例 4313 条 |
| `docs/baseline/v0.1.96-corpus/baseline.md` | 基线数字落档 |

### 用法

```powershell
cargo build --release --manifest-path engine/Cargo.toml --example corpus_eval
.\engine\target\release\examples\corpus_eval.exe                # 全量（约 105s）
.\engine\target\release\examples\corpus_eval.exe --limit 20     # 冒烟（每分组各取 20）
.\engine\target\release\examples\corpus_eval.exe --only negative
.\engine\target\release\examples\corpus_eval.exe --dump tmp\corpus   # 导出样本
```

### 基线（`b2d688d`）

| 指标 | 数值 |
|---|---|
| 正例 Top-1 | **71.4%** |
| 正例 Top-3 | 88.4% |
| 正例 Top-5 | 93.3% |
| 正例均位次 | 1.42 |
| 负例 Top-1 中文侵入 | **49.7%** |
| 负例 Top-5 中文侵入 | 52.2% |

分组明细见基线文档。四个弱项值得记住：`sentence/homophone_de 40%`、`sentence/tech_dev 52.9%`、`word/initial 44.8%`、`neg/*` 整体一半侵入。

---

## 三、P1 任务书：参数外置（Tuning v2）

### 现状

`engine/src/tuning.rs`（276 行）：

- `Tuning` 结构体，7 个整数参数。
- `FIELDS: &[FieldSpec]` 表驱动，`FieldSpec { key, min, max, default }`，全部按 `u64` 解析。
- `Tuning::parse()` 纯函数：缺失回退默认、越界钳制并告警、非法值回退。
- `tuning()` 用 `OnceLock` 进程内只读一次，**设计上不做热更新**（可复现性优先）。

### 要做

1. **`Tuning` 增加 f64 字段**，覆盖下列编译期常量（默认值与现值逐项一致）：

| 常量 | 位置 | 当前值 |
|---|---|---|
| `SENTENCE_DELTA_LIMIT` | `lib.rs:607` | 2.0 |
| `SENTENCE_ABBREV_DELTA_LIMIT` | `lib.rs:610` | 2.8 |
| `ABBREV_PENALTY` | `sentence.rs:172` | 4.0 |
| `EDIT_COST` | `sentence.rs:50` | 8.0 |
| `LOW_FREQ_PENALTY` | `sentence.rs:90` | 1.0 |
| `TWO_CHAR_STRONG_SCORE` | `sentence.rs:380` | -15.6 |
| `TWO_CHAR_MARGIN_SCORE` | `sentence.rs:381` | -17.6 |
| `CREDIBLE_EXACT_FREQ` | `lib.rs:92` | 1600（u32） |
| `LOW_FREQ_CUTOFF` | `sentence.rs:89` | 260（u32） |
| `BIGRAM_MIN_COUNT` | `sentence.rs:110` | 2（u32） |

2. **`FieldSpec` 支持浮点**：加 `kind: FieldKind { Int, Float }`，解析时按类型走 `as_u64` 或 `as_f64`。浮点区间钳制用 `f64::clamp`。

3. **`schema_version` 升到 2**：`1` 仍按当前 7 字段解析并告警提示升级，`2` 才启用新字段。

4. **替换消费点**：`const X: f64 = ...` → 函数入口取一次 `let x = tuning().x;` 再在循环内使用。不要在热路径循环体内反复调用 `tuning()`（虽然只是 atomic load，但可读性差）。

### 不要做

- **不要改成热更新。** 现有设计明确不热更，理由是「这次输入为什么变了」无法复现。这条不要推翻。
- **不要动结构性常量**：`MAX_SYLLABLES`、`MAX_INPUT_CHARS`、`MIN_SYLLABLES`、`MAX_WORD_SYLLABLES`、`BEAM_WIDTH_DEFAULT`、`EXACT_NODE_BUDGET`、`ABBREV_MARK`、`CONFLICT_*`。它们参与缓冲区尺寸或标记语义，不是调参对象。

### 验收

```powershell
# 1. 单元测试
cargo test --manifest-path engine/Cargo.toml -- --test-threads=1

# 2. 写一份 tuning.json 覆盖 abbrev_penalty，不重编，行为随之变化
$env:TAISHEN_TUNING = "tmp\tuning-test.json"
# 文件内容：{"schema_version":2,"abbrev_penalty":2.0}
.\engine\target\release\examples\corpus_eval.exe --only positive

# 3. 对比默认值下的同一指标，确认数字有变化且可复现
```

通过判据：改 `abbrev_penalty` 后，`word/initial` 与 `word/mixed` 的 Top-1 有可观测变化；改回默认值数字复原。

---

## 四、硬约束（违反即返工）

1. **不许修改 `engine/tests/exam-cases.tsv` 的断言来让用例通过。** 用例是标尺，不是待办。
2. **tier 不能裸删**（见第一条结论，有实验数据）。
3. **词库不在本仓库改。** `resources/` 是 `taishen-dict` 的同步产物，改词库挂载 `E:\AllinDeepSeek\taishen-dict` 在那边改 `curate/`。
4. **每次改动跑四连**：`cargo build` → `cargo test` → `exam` → `corpus_eval`。
5. **一次只做一个 `Px.y`**，一个 commit 一个变量。
6. `commit` 格式：`type: [AI:泰深] 描述`。

---

## 五、已经踩过的坑

| 坑 | 说明 |
|---|---|
| 编译耗时 | 改 `engine/src/*.rs` 触发全量重编约 80s；只改 `examples/*.rs` 约 40s。不要因为慢就跳过重编验证。 |
| 测试耗时 | 完整 `cargo test` 约 179s（lib 459 例 + 13 个集成测试文件）；`cargo test --lib` 约 36s，日常迭代可只跑它。 |
| 后台命令无中间输出 | `cargo build ... \| Select-Object -Last N` 会缓冲到结束。不要靠 poll 判断进度，直接看 `target/release/examples/*.exe` 是否生成。 |
| `--limit` 语义 | 每分组各取 N 条，用于冒烟。不是全局前 N 条。 |
| 负例侵入率口径 | 「Top-N 出现中文」即算侵入，不区分是否在词库内。不要改成"词库外候选"，那个需要查库、不可复现。 |
| PowerShell 正则引号 | 双引号内写 `[` 会被当成类型字面量。正则用单引号包裹。 |
| 词库初始化 | 每个 example 都要 `dictionary::init_blocking` + `set_bigram`，否则行为与真实引擎不一致。 |
| 测试数据路径 | 测试里混用 `../resources` 与 `../../resources`，`corpus_eval` 用 `CARGO_MANIFEST_DIR` 的上级目录，别照抄 `blind_eval`。 |

---

## 六、P1 之后（不要提前做）

P2（候选特征出口）依赖 P1 的参数外置，P3（输入模型连续化）依赖 P2 的特征。**按路线图顺序走，不要跳。**

如果 P1 过程中发现某个常量无法外置（比如被用于类型系统或数组长度），记录下来并在 PR 说明里注明，不要硬改。
