# taishenIME — Project Agent Memory & Rules

> 本文件由 AI 代理在进入本项目工作区时自动加载。若工作区根目录存在本地项目宪法 `taishenIME.md`（已 gitignore），涉及打包发布、词库同步、候选质量回归或 git 推送前安全检查时，应先查阅 `taishenIME.md`。

## 本机部署与 Windows 隔离桌面约束（必须遵守）

在 Windows 上，AI 终端执行环境（例如 `run_command`）可能运行在隔离的隐藏桌面（`WinSta0\exebox-*`），而不是用户的交互桌面 `WinSta0\Default`。

1. **禁止保留隔离桌面拉起的 `taishen_server.exe`**
   - `install/install_latest.ps1` 末尾会执行 `Start-Process explorer.exe "<ProgramFiles>\TaishenIME\taishen_server.exe"`。
   - 若该脚本在非 `Default` 桌面执行，新启动的 `taishen_server.exe` 会运行在隐藏桌面里，却仍持有同一 Session 共享的命名管道 `\\.\pipe\taishen-ime-render`。
   - 结果：用户真实桌面（`WinSta0\Default`）上的宿主应用（如 Notepad++）会连上这个隐藏桌面里的服务端，`%LOCALAPPDATA%\TaishenIME\ime_debug.log` 里也会打印 `taishen_server: Show ... vis=1`，但候选窗实际绘制在不可见桌面里，用户屏幕上完全看不到候选窗。
2. **AI 执行本机部署后的标准收尾**
   - 运行 `install/install_latest.ps1` 后，先检查当前终端的桌面名（`GetThreadDesktop`）是否为 `Default`；若不是 `Default`，**必须立即结束脚本拉起的 `taishen_server.exe`**（`Stop-Process -Name taishen_server -Force`）并确认 `\\.\pipe\taishen-ime-render` 已释放。
   - 不要尝试从隔离桌面跨桌面启动服务。清掉误启进程后，告知用户在任意桌面应用中直接打字触发自愈（`platform/windows/src/ipc_render_client.cpp` 的 `EnsureServerRunning` 会从宿主进程在 `WinSta0\Default` 自动拉起新版 `taishen_server.exe`），或由用户在桌面手动启动 `C:\Program Files\TaishenIME\taishen_server.exe`。
3. **部署校验口径**
   - 校验 `C:\Program Files\TaishenIME` 下 `taishen_server.exe`、`taishen_ime.dll`、`taishen_ime_x86.dll`、`taishen_ime_imm32.ime`、`taishen_ime_imm32_x86.ime` 的版本号、Authenticode 签名与 `platform/windows/out` 的 SHA256 一致性，以及 x64 / x86（`WOW6432Node`）TSF CLSID 注册表路径。
   - 排查「输入有日志但看不到候选窗」时，优先检查 `taishen_server.exe` 的父进程与所属桌面是否落在非 `Default` 的隔离桌面。

## 并发开发与编译一致性（必须遵守）

`tsf_text_service.h`、`tsf_key_sink.h`、`banner_window.h` 这类公共头文件被多个 agent/会话并发修改时，**增量编译会留下类布局不一致**：部分 .cpp 仍按旧偏移访问成员，表现为成员字段莫名变成垃圾值（如 `std::string::capacity()` 读到 `855478`）、崩溃点随代码路径漂移、同一份代码在不同宿主进程表现不同。2026-12-03 任务管理器崩溃即由此引起，排查耗时 7 轮实机验证。

1. **触发条件**（命中任一即必须全量重编）
   - 公共头文件（`platform/windows/src/*.h`、`platform/windows/include/*.h`）在两次构建之间被改过
   - 工作区里有其他 agent/会话正在同时改代码（`git status` 出现非本会话的改动文件）
   - 部署后出现「字段值异常 / 崩溃点漂移 / 只在特定宿主崩溃」这类症状
2. **标准动作**
   - x64：`cmake --build platform\windows\build --clean-first`
   - x86：同样对 `platform\windows\build_x86` 执行
   - 重编后再运行 `install/install_latest.ps1`，并用 SHA256 核对 `platform\windows\out` 与 `C:\Program Files\TaishenIME` 一致
3. **症状与根因的对应**
   - 成员字段读到垃圾值 + 崩溃点随代码变动 → 优先怀疑布局不一致，而不是逻辑 bug
   - 崩溃模块为 `taishen_ime.dll`、异常 `0xC0000005`、偏移落在 CRT `memcpy` → 典型表现
4. **取证方法（仅排查期，定位后必须移除）**
   - WER 事件日志给出崩溃模块与偏移，`dumpbin /disasm` 只能确认落在哪个 CRT 函数
   - 需要真实调用栈时：在 DLL 内注册 `AddVectoredExceptionHandler`，用 `RtlCaptureStackBackTrace` 记录 RVA 写日志，再用 dbghelp（`SymFromAddr`）配合 `platform/windows/out/taishen_ime.pdb` 解析函数名
   - 探针定位期间不得打包发布；发布包必须是清理探针后的干净重编产物

## 项目关键约定速览

- **版本号单一真源**：根 `Cargo.toml` 的 `[workspace.package]` `version` 字段；`package.ps1`、`platform/windows/CMakeLists.txt`、`platform/macos/package.sh` 与 CI workflows 均自动读取。
- **词库边界**：本仓库只读消费 `resources/` 下的词库产物，词库修改统一在独立的 `taishen-dict` 仓库完成并单向同步，禁止直接手改 `resources/common_dict.txt`。
- **推送策略**：仅在用户明确指令时 `git push`；推送前遵守公共仓库脱敏与隐私检查（不入库 `*.db`/`*.tsv`/`*.log`/本机绝对路径/私密信息）。
- **并发改头文件必全量重编**：公共头文件被多会话并发修改后，增量编译会残留旧布局；部署与打包前先执行 `--clean-first`（详见上一节）。
- **Bug 修复必沉淀回归测试**：每个已修复的 Bug 必须形成常驻自动化测试用例并随修复入库（核心语义/状态机/过滤排序类 Bug 优先写属性测试锁定不变量）；重构与目录迁移时严禁静默丢弃既有回归测试集。
