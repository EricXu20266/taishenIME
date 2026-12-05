# CHANGELOG 2026-12-05

## C++ 单文件行数棘轮清账（BUG-2026-12-05-02）

### 背景

`tools/check-structure.ps1` 里的 `$legacyRatchetCaps` 是「历史大文件按当前行数锁死、只减不增」的棘轮。三个文件在后续功能合入中持续增长，但每次都没有把新行数写回表，从某个提交起就超过冻结上限，`ci-verify` 的架构边界检查因此失败：

```
taishen_server.cpp   2523   （棘轮 1744）
settings_window.cpp  1820   （棘轮 1715）
imm32_ime.cpp        1461   （棘轮 1438）
```

### 改动

三个文件全部拆分到 1200 行以下，棘轮表整体移除，行数统一按硬上限判定。

| 文件 | 前 | 后 | 拆出单元 |
|---|---|---|---|
| `taishen_server.cpp` | 2523 | 813 | `server_state.h` · `server_menu.cpp` 315 · `server_runtime.cpp` 391 · `server_keyinput.cpp` 413 · `server_pipe.cpp` 626 |
| `settings_window.cpp` | 1820 | 782 | `settings_usability.cpp` · `settings_pages_symbol.cpp` · `settings_config_io.cpp` · `settings_cert_page.cpp` |
| `imm32_ime.cpp` | 1461 | 957 | `imm32_ipc.h` · `imm32_ipc.cpp` 522 |

接口边界处理：

- `ServerState`、`PendingContextMenu`、`WM_APP_*` 消息号与定时器常量集中到 `server_state.h`，相关实现从匿名命名空间提升为 `taishen::server` 具名命名空间；`g_state` 留在 `taishen_server.cpp`（仅该单元引用）。
- `taishen_server.cpp` 保留 UI 线程消息窗过程、配置应用、引擎初始化与 `wWinMain`；`server_pipe.cpp` 承担命名管道收发与连接生命周期，`server_keyinput.cpp` 承担按键语义与候选响应组装。
- `imm32_ime.cpp` 的运行态（`g_remote` / `g_ipcMutex` / 组合串 / TRANSMSGLIST 队列）保持全局作用域，定义落在 `imm32_ipc.cpp`，主文件按 `extern` 访问；**导出函数与 `DllMain` 一律留在主文件**，`.def` 按名导出不受影响。
- 两个 CMake 源文件列表同步更新（`IMM32_SOURCES`、`taishen_server` 目标）。

### 验证

| 检查 | 结果 |
|---|---|
| `pwsh -NoProfile -File tools/check-structure.ps1` | 退出码 0（超 1000 行仅剩 config_reader 1142 / candidate_window 1114 / tsf_keyevent 1023，均在硬上限内） |
| x64 `--clean-first` 全量重编 | 18 个目标全部 Built |
| x86 `--clean-first` 全量重编 | 4 个目标全部 Built（含 `taishen_ime_imm32` 32 位） |
| `ctest` x64（排除 gui） | 14/14 passed |
| `ctest` x86 | 2/2 passed |
| `biome check` | 仅 biome.json schema 迁移 info，与本次改动无关 |

注：x86 全量重编前需确认 `engine/target/i686-pc-windows-msvc/release/taishen_engine.lib` 不早于 `engine/src` 源码，否则 CMake 在配置阶段直接 FATAL_ERROR。
