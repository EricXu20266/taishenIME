# CHANGELOG 2026-12-26

## 切回微软输入法进入非常规模式（P0-2 回归修复）

2026-12-01（`accb077`）修过的「切回其他输入法后进入特殊输入状态」在 2026-12-17
（`8dbdde1`）OnChange 防重入重构后回归。三处修复：

- **OnChange 延迟同步落点**：`tsf_langbar.cpp` / `tsf_text_service.h` 新增
  `ScheduleCompartmentSync()` + 通知窗消息 `kMsgSyncCompartments (WM_APP + 43)`，
  `OnChange` 登记 `m_pendingCompartmentSync` 后 PostMessage，在消息循环（TSF 回调链之外）
  执行 `SyncCompartmentsFromState("OnChangeDeferred")` —— 保持防 ctfmon 重入，又让
  切换输入法（无按键/焦点回调）路径上的 OPENCLOSE/CONVERSION 失配能被同步拉正。
- **lastWritten 登记补齐**：`WriteCompartmentInt` 在「值已相等」提前返回分支同样调用
  `MarkLastWritten`，避免 Deactivate 快照恢复因「从未写入」而跳过。
- **无快照清空恢复**：`ResetCompartmentIfValue()` 新增；`UninitCompartments` 在首次激活
  原值为空（`VT_EMPTY`）且当前值仍等于泰深最后写入值时，把 Compartment 清回 `VT_EMPTY`
  （`DeactivateReset`），不把泰深状态留给下一个输入法。
- **回归测试**：`platform/windows/test/test_q31_contracts.cpp` 新增
  `TestStep6SwitchRoundTripCompartments`（微软 → 泰深 → 微软 两场景，锁死本 Bug）。

### 文档

- `docs/bugs/BUG_2026-12-26.md`

### 验证

- 先证伪回归测试：临时 `git stash` 回退三个源码文件 → `test_q31_contracts.exe` STEP6
  失败 5 项（`STEP6A 延迟同步后一致` / `Deactivate 恢复快照` / `STEP6B 同步 0/0` /
  `无快照清空`×2）；恢复修复后 STEP6 通过。
- C++ x64 `--clean-first` 全量重编通过；x64 ctest 17/17（排除需交互桌面的
  `test_settings_dialog`）。x86 `--clean-first` 全量重编通过。
- 本修复只触及 TSF 平台层 C++（Rust 核心未改，无需重跑 cargo）。
