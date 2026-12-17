# 独立审计 · 2026-12-17 · 8dbdde1 / 7fcfb6f / bca8d66

> 审计方式：独立 code-auditor 只读审计（两路：8dbdde1+7fcfb6f / bca8d66）+ 主身回验与修正
> 审计对象：`8dbdde1`（三 bug 修复）、`7fcfb6f`（文档）、`bca8d66`（小数点半角兜底）

## 一、结论

- 两路审计均**无 P0**。
- 8dbdde1 的 **P1×3 + P2×5**；bca8d66 的 **P1×1（测试空洞）+ P2×4**。
- 主身回验后：真修 5 项 + 加注释 2 项 + 补验证 1 项；记录不修若干（见下）。

## 二、8dbdde1 / 7fcfb6f

### P1-1 `compose_chars_empty` 被一并固定为 true（`crates/core/src/step.rs:1829-1838`）

- 审计建议：恢复 `frozen_chars == 0`，或注明有意。
- **主身回验推翻了「恢复」建议**：`crates/core/src/pipeline/filter.rs:446` 的单字提权条件是
  `char_first && chars_empty`，若恢第二个参数为 `frozen_chars == 0`，冻结一段后单字提权失效，
  即 bug ② 的修复失效。副作用是 `recall_post.rs:366` 在组词态也跳过整句召回——属逐字组词的
  有意语义。
- 处置：**行为不变，补注释明确为什么**（`step.rs`）。

### P1-2 外部 CONVERSION 变更后 OPENCLOSE 不再同步（`tsf_contracts.cpp:640,654`）

- 审计：OnChange 两分支 `syncOpenClose/syncConv=false` 后不再写回，外部改 CONVERSION 后
  OPENCLOSE 保持旧值，直到下次 OnSetFocus。
- 处置：**OnChange 两分支登记 `m_pendingCompartmentSync = true`**，交由既有延迟消费点
  （OnSetFocus / OnKeyDown）在 TSF 回调之外 `SyncCompartmentsFromState` 回写；不增加回调内写入。

### P1-3 残余的 TSF 回调内同步刷新语言栏（`tsf_focus_caret.cpp:499`、`tsf_contracts.cpp:726`）

- 处置：`OnSetFocus` 的 `appRes.ascii_changed` 分支与 `OnInputScopeResolved` 改为
  `ScheduleRefreshLangBarItem()`（通知窗消息循环执行）。

### P2（记录，不修）

- `lens`/`stack` 失配（`step.rs:2716-2728`）：仅反序列化/手工构造态可达；生产路径 `EditState`
  只经 step 修改，三字段同步；失配走旧回退，不 panic。
- `feed_hash` 不含 `compose_text` 而 `PartialEq` 含：设计如此，当前无回灌路径（组词态已禁投机帧）。
- 新回归测试健壮性（`compose_selection_consistency.rs`）：索引未用 `get()`、字典缺失即 return；
  记录为后续加固项。
- `COMPOSE_TEXT_CAPACITY` 未进 `protocol.toml` 单一真源；编译期 2048 断言兜底。
- 验证证据自述性：本次已实测补跑 exam（见下）。

## 三、bca8d66

### P1-1 F5-7 未覆盖新增调用点、未测幂等语义

- 处置：F5-7 追加幂等断言（数字二次上报保持 `true`；非数字上报清 `0`），注释说明
  `OnKeyDown`/`ImeToAsciiEx` 调用点无自动化覆盖、依赖真机 `[PUNCT]` 日志。

### P2 已修

- 每个透传数字多付 2 次同步 IPC → `ReportSurroundingPassthrough` 在数字分支
  `afterDigit == true` 时直接短路（重复上报不改变状态）。
- `ReportSurroundingPassthrough` 增加 `IsSecure()` 早退（IMM32 路径原无 secure 防护）。
- `ForceLog` 前向声明补注释（须链接 `debug_log.cpp`）。

### P2 记录，不修

- `hard backoff`/词库未就绪早退分支不上报：该窗口内同步 IPC 本身多半失败，注释为已知缺口。
- IMM32 无 secure 防护（既有，已由上面的早退覆盖）。

### 已核清的疑点

- 幂等性：数字分支优先于 `else if (afterDigit)`，同键二次上报发同一数字不会误清。
- `ImeToAsciiEx` 的 `verdict` 作用域正确（同块），`else if` 接在 `EatAndStep` 判断后。
- `StepEvent` 默认 `sid=0` 非根因：server 侧所有 runtime 调用统一 sid=0。
- 根因仍为条件性：若真机宿主其实调用了 OnTestKeyDown，需由 `[PUNCT]` 日志再定位。

## 四、补跑验证

- **候选质量回归（项目宪法要求，前一轮遗漏）**：
  `cargo run --release -p runtime --example exam -- --cases tools/eval/exam-cases.tsv`
  → **291/296（98.3%）**，L1 101/101、L2 60/60、L3 12/14、L4 70/72、L5 59/60、
  已知缺陷 11/11 —— 与 `docs/baseline/latest/baseline.md`（2026-12-12，v0.2.4）逐级一致，无回归。
- C++ x64/x86 `--clean-first` 重编 + ctest + `check-structure`（见 changelog 回填）。
