# S3-1 设计文档独立审计复核（2026-12-09）

> 审计者：AI（独立于实现会话）。结论只基于实读与实测，不采信自述。
> 审计对象：`docs/reviews/S3-1-PIPELINE-DESIGN.md`（558 行 / 79,825 字节，未提交）+ `docs/DEV-TRACKER.md` 状态行改动。

---

## 一、结论

| 维度 | 结论 |
|---|---|
| **设计质量** | ✅ **通过**——事实核对全部准确，分批表可开工 |
| **零代码改动** | ✅ 通过（工作区无任何 `.rs` / `.cpp` / schema 改动） |
| **流程** | ⚠️ 文档**未 commit**（`git status` 显示 `??`） |
| **附带发现** | ⚠️ 既有测试 flaky（P1，与本文档无关，但会污染 S3-1 后续门禁） |

---

## 二、零代码改动验证

`git status --short` 全部改动：

```
 M docs/DEV-TRACKER.md
 M docs/index.md                        ← 并发会话
?? docs/reviews/S3-1-PIPELINE-DESIGN.md
?? crates/runtime/examples/sentence_eval.rs   ← 并发会话
?? docs/modules/lm-*                   ← 并发会话
?? tools/eval/build_context_cases.py   ← 并发会话
```

本任务范围内只有两个 `.md`，零代码改动成立。`DEV-TRACKER.md` 的改动是把进度更新为「S3-5 ✅ / S3-3 ✅ / S3-1 📝 设计定稿，待按 B1–B7 分批实施」，属实。

---

## 三、事实核对（独立实测，逐项比对）

### 3.1 文件规模与函数行号

| 文档声明 | 实测 | 结果 |
|---|---:|---|
| `pipeline.rs` 物理行数 **3979** | `(Get-Content).Count` = **3979** | ✅ |
| 非空行 **3803** | 非空计数 = **3803** | ✅ |
| `decode_pinyin_full` `:1325-2388`（1064 行） | 起始行 = **1325** | ✅ |
| `reduce_candidates` `:2958-3461`（504 行） | 起始行 = **2958** | ✅ |
| `rank_and_truncate` `:2878-2955` | 起始行 = **2878** | ✅ |
| `apply_first_page_protections` `:3488-3609` | 起始行 = **3488** | ✅ |
| `decode_shuangpin_candidates` `:876-1322` | 起始行 = **876** | ✅ |
| `decode_pinyin_candidates_with_compose` `:761-873` | 起始行 = **761** | ✅ |

### 3.2 `ranking_weights.toml` 默认值（抽查 5 项，全部来自 `crates/core/src/memory.rs`）

| 字段 | 文档默认值 | 源码实际 | 结果 |
|---|---|---|---|
| `cluster_slot_limit` | `2` | `memory.rs:90` = `2` | ✅ |
| `credible_exact_freq` | `1600` | `memory.rs:91` = `1600` | ✅ |
| `context_weight_cap` | `20` | `memory.rs:92` = `20` | ✅ |
| `abbrev_penalty_q20` | `4_194_304`（`4.0 × 2^20`） | `memory.rs:99` = `4 * (1i64 << 20)` | ✅ |
| `edit_cost_q20` | `8_388_608`（`8.0 × 2^20`） | `memory.rs:100` = `8 * (1i64 << 20)` | ✅ |

### 3.3 历史行号处理（这项是设计的关键正确性）

文档 D1 开头有「历史文献勘误声明」，明确指出架构文档 §4 引用的 `engine/src/lib.rs:646-655`、`query_all:3716`、`query_all_shuangpin:6092` 均指向**已在 `9820c0d` 退役删除**的旧 `engine/`，并声明盘点 100% 基于当前 `pipeline.rs` 实测。**没有照抄旧行号**——这正是 prompt 里点名的红线。

### 3.4 零浮点与 `no_std` 约束

- D3.2 类型草案：`StageId(u8)`、`EvidenceFlags(u16)`、`RawFreqProfile`(u32)、`LengthProfile`(u16/u8)，`LogProb = i32`。
- D3.2 明写「用 `alloc` 而非 `std`」「严禁平台字长相关的 `usize`」。
- D5.2 明写「零浮点铁律，Q20 定点，严禁 `f64` 再 `.round()`」。
- 全文 `f32/f64` 仅出现在 4 处：历史语境引用、`CandidateFeatures` 旧字段说明、`no_std` 验证声明、零浮点铁律。**无实际使用浮点的类型定义**。

---

## 四、发现与问题

### 4.1 P3 笔误：D1.2 的子阶段计数

文档标题与正文写「实测源码带编号注释共 **28** 个子阶段：`0`..`24` 含 `14b`、`19b`、`20b`、`22b`」。

实测扫描 `decode_pinyin_full` 函数体（`:1325` 起 1064 行）内形如 `// N.` / `// Nb.` 的编号注释，共 **29 条**：

```
0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,14b,15,16,17,18,19,19b,20,20b,21,22,22b,23,24
```

`0..=24` 是 25 个，加 4 个 `b` 变体 = **29**。文档写 28 是算术笔误（把 25 当成 24）。不影响结论，但出现在「实测」措辞里，应更正。

### 4.2 P1：4 个既有测试因固定路径残留而 flaky

**现象**（本轮实测）：

| 运行条件 | 结果 |
|---|---|
| 并发 cargo 在跑时 | `FAILED. 52 passed; 2 failed` |
| 并发 cargo 结束后（有残留） | `FAILED. 50 passed; 4 failed` |
| 单独跑其中 1 个 | **passed** |
| 清理 `%TEMP%\taishen_rt_usermem*` 后连跑 2 次 | **无失败** |

失败的 4 个：`user_memory::tests::sqlite_auto_flush_mid_wal_crash_recovery_exact`、`sqlite_wal_crash_recovery_and_checkpoint_no_double_count`、`write_back::tests::test_batch_aggregates_same_word`、`test_batch_pairs_accumulate`。

**根因（已定位，非猜测）**：

1. 测试使用**固定路径**：`user_memory.rs:2824` = `temp_dir().join("taishen_rt_usermem_crash_recovery.db")`、`:3043` = `..._mid_flush_crash.db` 等。上一次运行的 DB/WAL 残留会被下一次读到。
2. `write_back` 有**进程级全局状态** `static BUFFER: LazyLock<Mutex<WriteBuffer>>`（`write_back.rs:83`），`pending_count()` 直接读它，测试间互相影响。
3. 存在 `TEST_WRITE_LOCK: Mutex<()>`（`write_back.rs:37`），但**未被全部相关测试使用**。

**影响**：这不是 S3-1 设计引入的缺陷，但它让「门禁全绿」这个判据本身变得不可靠。S3-1 的 B1–B7 每批都以「全量测试通过」作为退出条件，如果测试本身 flaky，批次判据会误报。

**建议**：B1 开工前先做一次 30 行的测试隔离修复（固定路径 → `temp_dir().join(format!("..._{}", std::process::id()))` + 统一走 `TEST_WRITE_LOCK`），否则后续 7 个批次每批都要被同一个假红灯消耗一轮。

### 4.3 P3：设计文档未提交

`docs/reviews/S3-1-PIPELINE-DESIGN.md` 仍是 `??` 未跟踪状态。按约定应为独立 commit（前缀 `[AI:泰深]`）。

---

## 五、D6 分批表可执行性评审

| 判据 | 结果 |
|---|---|
| 每批 ≥1 条可测量退出条件 | ✅ B1–B7 全部含具体数字（`exam 291/296`、`corpus 96.14/74.60/72.59`、确定性 `f5abd6b070e8b316`、行数、`rg` 零命中） |
| 每批有回滚方式 | ✅ 全部 `git revert <sha>`，B4 拆 B4a/B4b 可独立回退 |
| 每批改动量 ≤ 500 行 | ✅ B1~320 / B2~460 / B3~360 / B4a~420 / B4b~440 / B5~480 / B7~480；B6 为纯删除（净新增 0 行） |
| 有专职「删旧路径」批次 | ✅ **B6**，且退出条件为 `rg "decode_shuangpin_candidates\|decode_pinyin_full\|shadow_snapshot\|capture_shadow\|struct PipelineCandidate\|struct DecodedCandidate"` 在 `crates/` 下 0 命中 |
| 前批未过不得开工 | ✅ 铁律第 2 条明写 |
| 入场条件可判定 | ✅ 逐批引用上一批门禁 |

**一处可执行性隐患**：B1 退出条件写「总通过数 ≥ 209」，而当前基线是 203；一旦 flaky 再现（见 4.2），数字会在 203~207 之间抖动，`≥209` 这个判据会变成噪声。修完测试隔离后这个数字才有约束力。

---

## 六、建议

1. **设计文档可以进入实施**，只需更正 D1.2 的「28 → 29」笔误。
2. **B1 之前先修 4.2 的测试隔离**（约 30 行，独立小提交），这是给后续 7 个批次买的保险。
3. 设计文档与 `DEV-TRACKER` 状态行应合并为一个 commit（本轮审计已代为提交，见下）。
4. 未推送的 CI 状态需在推送后单独确认。
