# CHANGELOG 2026-12-17

## 修复三项真机反馈（TSF 切换卡死 / 组词选字不一致 / WOW 附带数字）

### ① 切换回微软输入法后 ctfmon 空转卡死

- 根因：`CTextService::OnChange` 在 `ITfCompartmentEventSink` 回调内同步回写另一个
  Compartment（`SetValue`）并同步刷新语言栏（`OnUpdate`/RemoveItem/AddItem），切换输入法时
  两个 TIP 的 OnChange 互相触发，ctfmon 空转占满 CPU。
- 修复（`platform/windows/src/tsf_contracts.cpp` / `tsf_langbar.cpp` / `tsf_text_service.h`）：
  OnChange 改为只更新内部状态，不写 Compartment；语言栏刷新延后到宿主通知窗消息
  （`ScheduleRefreshLangBarItem`）；`ApplyExternalAsciiMode` 增 `refreshLangBar` 开关。

### ② 组词选择字词与候选屏不一致（翻页选字）

- 根因 a：增量组词只记录缓冲消耗字符数，冻结/上屏文本按拼音切片重算 top1，
  用户翻页选中的非首位候选被丢弃。
- 根因 b：`query_candidates` 组词分支 `char_first = frozen_chars == 0`，冻结一段后关闭
  「当前音节单字优先」，组词候选首位退化为整词。
- 修复（`crates/protocol/src/lib.rs`、`crates/core/src/step.rs`、`crates/runtime/src/speculative.rs`）：
  - `EditState` 增 `compose_text` / `compose_text_lens`（`#[serde(skip)]`，不进 14 字段
    postcard 线格式与 state hash，保持 interp/ClassifySync 线格式兼容），按用户选中候选
    原文保存已冻结段；
  - `resolve_compose_prefix` 优先读保存文本；Backspace/溢出/清空同步裁剪；
  - 组词分支固定 `char_first = true`（恢复旧引擎单字优先口径）；
  - 组词态禁用投机帧，避免 skip 字段过 SpecFrame 丢失。
- 回归：`crates/runtime/tests/compose_selection_consistency.rs`。

### ③ WOW 游戏内上屏附带候选序号

- 根因：与 ②b 同源（回归 BUG-2026-11-16-02）——组词首位整词被数字 1 选中后组词提前结束、
  缓冲清空，后续数字键判 Pass 透传进游戏文本。
- 修复：随 ② 一并解决，待真机复测确认。

### ④ 数字后小数点未保半角（`1.25` → `1。25`）

- 根因：`after_digit` 由 `core::step` 经 `SurroundingSync` 维护，而上报点在 `eb8708d`
  被前移到 `OnTestKeyDown` 并删掉 `HandleRemoteKeyDown` 的产品路径上报——宿主不走
  测试阶段或该次上报未成功时 `after_digit` 恒 false，随后的 `.` 被裁成全角 `。`。
- 修复：`tsf_key_sink.cpp` `HandleRemoteKeyDown` 三处透传出口 + `imm32_ime.cpp`
  `ImeToAsciiEx` Pass 分支补幂等 `ReportSurroundingPassthrough` 兜底；
  `ipc_render_client.h` 在 `afterDigit` 变化时写 `[PUNCT]` 强制日志（低频）；
  `test_render_ipc` 新增 F5-7（EditStateCache → 上报 → 本地图判半角 `.`）。

### 验证

- Rust：workspace 全量测试通过（含 weight_opt 26 passed，单独复跑 274.9s 全绿）；
  `compiler -- classify` 穷举等价 100%（174,973,440 点）。
- C++：x64 `--clean-first` + x86 全量重编通过；ctest 6/6 通过
  （`test_q31_contracts|test_punctuation|test_step_event|test_ascii_mode|test_candidate_window|test_render_ipc`）。
- 补充验证（④）：x64/x86 再次 `--clean-first` 全量重编通过；x64 ctest 17/17（排除需交互桌面
  的 `test_settings_dialog`）、x86 ctest 2/2，含 `F5-7` 三条断言 PASS。
- `tools/check-structure.ps1`：PASS（含 check_alpha）。
- 文档：`docs/bugs/BUG_2026-12-17.md`。
