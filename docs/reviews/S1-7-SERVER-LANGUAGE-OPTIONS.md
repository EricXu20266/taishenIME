# S1-7 架构 §11 评估材料：Windows `taishen_server.exe` 语言分岔（待决策）

> 对应文档：[ARCHITECTURE-OMNIPLATFORM.md](../ARCHITECTURE-OMNIPLATFORM.md) §11 · [IMPLEMENTATION-PLAN-OMNIPLATFORM.md](../IMPLEMENTATION-PLAN-OMNIPLATFORM.md) §10.2（第 310 行）
> 统计基线：分支 `feature/omniplatform-p0-s0-s05`，S1-6 退役旧 Engine + S1-7 迁出 `engine/` 后实测源码行数（2026-12-08）
> **性质说明**：本文提供代码规模、职责边界、接口搬迁面与三方案量化对比材料。**结论已于 2026-12-08 由负责人拍板：采用方案 3「部分下沉」**（详见文末结论行），执行另立 WP。

---

## 一、Windows 平台层与 macOS NSH 代码规模实测

对 `platform/windows/{src,include}` 全量 103 个文件（零遗漏）与 `platform/windows/test/`、`platform/macos/nsh/src/` 逐文件统计如下：

| 模块分组 | 文件数 | 代码行数 | 归属目标 | 是否随 server 语言变更而搬迁 |
|---|---:|---:|---|---|
| **TSF 薄壳层**（`tsf_*.cpp/h`, `dllmain`, `display_attributes`, `langbar_item`, `ipc_render_client`, `interp_host.h` 等） | 23 | 9,508 | `taishen_ime*.dll` | **否**（COM/TSF 适配留在薄 DLL，边界已冻结为命名管道 + `interp.lib`） |
| **IMM32 兼容层**（`imm32_ime.cpp`, `imm32_ipc.{cpp,h}`） | 3 | 1,624 | `taishen_ime_imm32*.ime` | **否**（IMM32 导出留在薄 `.ime`） |
| **DLL ↔ Server 共享基础层**（`render_ipc.h` 1,732、`config_reader.*` 1,446、`app_state.*` 424、`debug_log.*` 158、`dpi_util.*` 70 等） | 12 | 4,053 | 薄 DLL 与 Server 共用 | **部分需双端对齐**：薄 DLL 仍用 C++，若 server 改 Rust，IPC 线协议（1,732 行）与 `config.ini` 读写（1,589 行）需在 Rust 侧维护对等实现或由 `xtask codegen` 生成 |
| **Server ↔ Rust 桥接层**（`runtime_bridge.cpp` **889**、`runtime_bridge.h` 280、`postcard_codec.h` 311） | 3 | 1,480 | `taishen_server.exe` + C++ tests | **若改 Rust 可直接删除**（进程内直调 `runtime::RuntimeHost`，零 C FFI、零 postcard 往返） |
| **Server 核心调度与 IPC**（`taishen_server.cpp` 867、`server_pipe.cpp` 702、`server_keyinput.cpp` 627、`server_toolbar_menu.*` 533、`server_runtime.cpp` 391、`server_menu.cpp` 310、`server_state.h` 229、`server_reconvert.*` 68） | 10 | 3,727 | `taishen_server.exe` | **是**（整块重写为 Rust） |
| **Server 候选窗 / 工具栏 / UIA 渲染**（`candidate_window.*` 1,314、`candidate_context_menu.*` 902、`banner_window.*` 855、`candidate_uia.*` 737、`theme.*` 93） | 10 | 3,901 | `taishen_server.exe` | **是**（涉及 D2D/DirectWrite、无失焦浮层、`ZBID_UIACCESS` 与 COM UIA Provider） |
| **Server 设置中心与自研 D2D 控件库**（9 页设置 + `process_picker` 10 文件 2,929 行；`ui_*.{cpp,h}` 28 文件 4,200 行） | 38 | 7,129 | `taishen_server.exe` | **视方案而定**（可整块改 Rust/NSH，也可像 `nsh-settings-pilot` 拆独立设置进程） |
| **Server 语音采集与管理**（`voice_manager.*` 563、`audio_capture.*` 288） | 4 | 851 | `taishen_server.exe` | **是**（WASAPI `IMMDevice`/`IAudioClient` 采集 + VAD 调度；HTTP/N12 校验已在 `crates/runtime`） |
| **小计：`platform/windows/{src,include}`** | **103** | **32,273** | — | 其中 thin DLL 专有 **11,132 行**，共享 **4,053 行**，server 专有 **17,088 行** |
| **Windows C++ 集成测试**（`platform/windows/test/*.cpp`） | 16 | 6,636 | CTest（x64 14 + x86 2） | 涉及 `runtime_bridge`/UI/server 的测试需随迁或转为 Rust 集成测试 |
| **对照：macOS NSH 完整实现**（`platform/macos/nsh/src/*.rs`） | 20 | 6,173 | `TaishenIME.app` | 已进程内直调 `runtime::RuntimeHost::global()`，零 C FFI |

> 注：任务书提及 `runtime_bridge.cpp` 为 817 行，本轮实测为 **889 行**（S1-6 后期补齐了完整请求/响应编解码），共覆盖 `kReq*` 42/48 变体与 `kResp*` 14/15 变体。

---

## 二、`taishen_server.exe` 职责边界与核心 Windows 平台依赖

`taishen_server.exe` 当前是**单一 `uiAccess="true"` 提权进程**（S1-6 实测体积约 `6.0 MB`，运行时峰值私有内存 ~`22 MB`），承担以下 6 项职责：

1. **会话托管与单入口桥接**：静态链接 `runtime.lib`，通过唯一 C ABI `taishen_step` 驱动 `RuntimeHost`（所有解码、用户记忆 WAL、神经 LM、N12 回环语音传输均已在 Rust 内完成，C++ 侧不再含候选算法）。
2. **命名管道通信（`server_pipe.cpp` + `render_ipc.h`）**：承载 `\\.\pipe\taishen-ime-render`（IPC v4，兼容 v2–v4），服务任意数量 32/64 位及 AppContainer 宿主进程中的薄 DLL（TSF / IMM32）。
3. **高 Z-Band 无失焦候选渲染（`candidate_window.cpp` + `ui_window.cpp` + `ui_render.cpp`）**：
   - 使用 Direct2D + DirectWrite 自绘横/竖排候选窗、右键菜单（`candidate_context_menu.cpp`）、浮动状态工具条（`banner_window.cpp`）与系统菜单（`server_menu.cpp`）。
   - **关键 Windows 特有机制**：`ui_window.cpp:112-124` 动态解析并调用 `user32!CreateWindowInBand(..., ZBID_UIACCESS)` + `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`，确保候选窗与菜单能覆盖 Win11 任务栏搜索（`SearchApp`）、开始菜单与 UWP AppContainer 宿主；普通 `CreateWindowEx` 会停在 `ZBID_DESKTOP` 被任务栏搜索遮挡。
4. **焦点防抖与无障碍 COM 契约**：
   - `taishen_server.cpp` 调用 `IUIAutomation` 读取焦点元素矩形，识别切页时 TSF 返回的过期选区坐标（`BUG_2026-12-04`）。
   - `candidate_uia.cpp`（737 行）实现 `IRawElementProviderSimple` / `IRawElementProviderFragment` / `IRawElementProviderFragmentRoot`，向屏幕阅读器暴露候选列表无障碍树。
5. **系统运维与原生能力**：
   - `server_runtime.cpp` 挂接 `MiniDumpWriteDump` 崩溃转储；
   - `audio_capture.cpp` 调用 WASAPI（`IMMDevice` / `IAudioClient` / `avrt`）采集 16kHz PCM；
   - `settings_cert_page.cpp` 调用 `CertOpenStore` 查询 `LocalMachine\Root` 证书并调用提权脚本；
   - `process_picker.cpp` 调用 `EnumWindows` 做桌面窗口拾取。
6. **9 页模态设置中心**：当前挂在 server 进程 detached 线程中运行（2,929 行页面代码 + 4,200 行自研 D2D 控件库），通过 `config.ini` 持久化并即时触发 `ApplyConfig`。

### 若将 `taishen_server.exe` 从 C++ 改为 Rust 的精确搬迁面

| 搬迁类别 | 涉及文件与行数 | 迁往 Rust 后的处置与难点 |
|---|---|---|
| **直接消除（净减负）** | `runtime_bridge.{cpp,h}` + `postcard_codec.h`（1,480 行） | **全部删除**，进程内直调 `runtime::RuntimeHost`；同时消除 `wire.rs` ↔ C++ 42/14 判别值手工维护风险 |
| **必须重写（协议与主循环）** | `taishen_server.cpp` + `server_*.{cpp,h}`（3,727 行）+ `render_ipc.h` 服务端解码（对应 C++ 1,732 行）+ `config_reader`（1,446 行） | `CreateNamedPipe` 服务端、IUIAutomation 焦点检测、`MiniDumpWriteDump`、`config.ini` 读写与薄 DLL 的 IPC v4 帧格式必须与 C++ 薄 DLL 逐字节兼容（需 `xtask` 生成双端结构体或共享契约） |
| **高风险重写（候选渲染 + 无障碍 + ZBID）** | `candidate_window.*`、`candidate_context_menu.*`、`banner_window.*`、`candidate_uia.*`、`theme.*`（3,901 行）+ `ui_window`/`ui_render` 底层（1,427 行） | 两条子路线：① **走 NSH 统一桌面渲染**：参考 `docs/modules/nsh-settings-pilot/PLAN.md` 实测，NSH Windows 当前单 exe 14.3 MB、空闲工作集 36.7–42.5 MB、首帧 81–109 ms、全量编译 226 s，且 `nsh-platform-windows` 默认 `CreateWindowEx` **未接入 `CreateWindowInBand(ZBID_UIACCESS)`**、`default_size` 存在待修缺陷、150%/200% DPI 未验、候选窗热路径延迟未实测；② **Rust 直调 `windows` crate 写 D2D/DWrite + `CreateWindowInBand` + COM UIA**：行为可控但失去"统一桌面渲染"收益，等同于把 5,300 行成熟 C++ Win32/D2D 代码用 Rust `unsafe` 翻译一遍 |
| **可独立解耦（设置中心 + 控件库）** | `settings_*.{cpp,h}` + `process_picker.*` + 控件库（~5,700 行，不含 `ui_window`/`ui_render`） | 如 `nsh-settings-pilot` 已论证，设置窗不走输入热路径、不需要 `uiAccess`，可优先独立拆分为 `taishen_settings.exe`（复用 macOS `settings_view.rs` 460 行），与 server 语言正交 |
| **中等重写（语音采集）** | `audio_capture.*` + `voice_manager.*`（851 行） | `voice_manager` 状态机迁 Rust 极轻；WASAPI 采集可用 `windows` crate 或 `cpal` 替代（约 300–400 行） |
| **测试同步迁移** | `platform/windows/test/` 中依赖 server/UI/bridge 的 CTest（约 10 个套件） | 需转为 Rust 测试或保持 CTest 跨进程黑盒验证 |

---

## 三、三方案量化对比（结论留待负责人拍板）

> 对应关系：方案 1 = 架构 §11 **选项 A**；方案 2 = 架构 §11 **选项 B**；方案 3 = **渐进混合（部分下沉）**。

| 评估维度 | 方案 1：维持现状（选项 A：C++ server 嵌 Rust `runtime.lib`） | 方案 2：全量改 Rust（选项 B：Rust server + 统一 NSH 桌面渲染） | 方案 3：部分下沉（C++ 保留热路径候选窗/ZBID/UIA，设置窗独立 Rust/NSH + 契约与纯逻辑下沉 Rust） |
|---|---|---|---|
| **架构定位** | 薄 DLL（C++ + `interp`）→ 命名管道 → C++ server（内嵌 `runtime.lib` + D2D 渲染） | 薄 DLL（C++ + `interp`）→ 命名管道 → 纯 Rust server（直调 `runtime` + NSH 候选/工具栏/设置） | 薄 DLL（C++ + `interp`）→ 命名管道 → 瘦身后的 C++ server（仅保留管道/候选窗/ZBID/UIA/音频）+ 独立 Rust/NSH `taishen_settings.exe` + `xtask` 生成 wire/IPC 头文件 |
| **新增/重写代码量** | **~200 行**（仅补 `xtask` 生成 `wire.rs` → C++ 判别值头文件，消除手工漂移） | **~8,000–12,000 行 Rust**（重写 15,600 行 C++ server 职责 + 补 NSH `ZBID_UIACCESS`/候选热路径/UIA/WASAPI/IPC 服务端），净删 ~17,088 行 C++ | **~2,500–4,000 行 Rust**（独立设置窗复用 macOS `settings_view.rs` + `xtask` 生成 wire/IPC 契约 + 可选下沉 `voice_manager` 状态机），净删 ~5,500–6,500 行 C++ 设置页与自研控件 |
| **TSF / IMM32 薄 DLL 改动** | **0 行**（11,132 行不变） | **0 行**（或极小 IPC 调整，11,132 行 COM/TSF 不变） | **0 行**（11,132 行不变） |
| **FFI 与线协议维护面** | 保持全仓 FFI = 4（`taishen_step` 1 个）；需长期维护 `runtime_bridge.cpp`（889 行）与 `postcard_codec.h`（311 行），可用 `xtask codegen` 消除变体错位风险 | **FFI 降至 3 个**（仅薄 DLL 的 `interp` 3 入口），server 侧零 C FFI / 零 `runtime_bridge`；但新增 **C++ 薄 DLL ↔ Rust server** 跨语言二进制 IPC 帧对齐成本（`render_ipc.h` 1,732 行） | 保持 FFI = 4，通过 `xtask codegen` 同步 `wire.rs` 判别值；`taishen_settings.exe` 与 server 经 `config.ini`（单写者）解耦，零新增输入链路 IPC |
| **桌面渲染一致性（Win / Mac）** | 双轨长期并存（Win D2D C++ vs Mac NSH Rust），每次新增外观/设置项需改两套 UI | **完全统一**（候选条/工具栏/设置窗共用 NSH 视图模型） | **设置窗统一，候选窗分轨**（高变动 9 页设置与 macOS 共享数据驱动模型；低变动候选条保持 Win 原生 D2D） |
| **运行时资源与延迟风险** | **最低**（已实测稳定：`taishen_server.exe` 6.0 MB，峰值内存 ~22 MB，输入热路径 0 帧回退风险，`ZBID_UIACCESS` 与 UIA 已过真机验证） | **高**：NSH Windows Phase 0 实测单 exe **14.3 MB**（+138%）、空闲工作集 **36.7–42.5 MB**（超现有内存门禁 22.91 MB 约 1.6–1.9×）、全量构建 **226 s**；需额外验证 `CreateWindowInBand(ZBID_UIACCESS)`、任务栏搜索覆盖、高 DPI 与首帧延迟 | **低–中**：输入热路径（候选窗、ZBID、UIA、内存 22 MB）**零退化**；NSH 的体积/内存开销仅在用户打开设置窗时按需产生，关闭即释放，且保留 `settings_ui = legacy \| nsh` 回退开关 |
| **对 S2–S5 主线节奏的影响** | **零阻塞**，可立即进入 S2（`punct_fst`）与 S3（管线图化） | **显著阻塞**（估计需单独 1–2 个大阶段验证 NSH 候选窗/ZBID/UIA 并冒 AppContainer/任务栏搜索回归风险） | **基本不阻塞**：S2–S3 主线不受影响，设置窗迁移可按 `nsh-settings-pilot/PLAN.md` 独立并行推进 |
| **核心取舍总结** | 稳健、最小改动、不阻断 S2；代价是 C++ 设置中心与候选窗双轨维护长期存在 | 长期架构最统一、零 server 侧 C FFI；代价是重写面大、ZBID/UIA/内存预算存在实质工程风险 | 兼顾热路径稳定（保留已验证的 ZBID/UIA/22MB 候选窗）与最大复用收益（剥离 7,129 行最重的 C++ 设置窗/控件库）；代价是短期内仍保留精简版 C++ server（~9,000 行）与双进程打包 |

---

## 四、建议拍板前需明确的 3 个输入问题（供负责人决策）

1. **内存与安装包体积预算**：当前 `collect_baseline.py` 的峰值私有内存门禁为 `<= old + 3.0 MB`（当前约 `22.91 MB`），若采纳方案 2（NSH 常驻候选窗服务，Phase 0 实测空闲工作集 36.7–42.5 MB），是否愿意显式放宽常驻进程内存上限与安装包体积？
2. **Win11 任务栏搜索 / AppContainer 覆盖优先级**：若采纳方案 2，是否接受在 `nsh-platform-windows` 上游或 fork 中维护 `CreateWindowInBand(ZBID_UIACCESS)` 与输入法 UIA Provider 补丁？
3. **S2/S3 排期优先级**：当前是优先推进全平台语义主线（S2 标点 FST → S3 三段管线），还是优先收敛 Windows/macOS UI 技术栈？

> **结论状态：已拍板（2026-12-08，负责人 Eric）——采用方案 3「部分下沉」。**
>
> 判定依据不是工作量，而是本次结构调整的核心「统一语义，不同渲染」：
> 方案 2 追求的是「统一渲染」（把 Windows 拽到 NSH），反而抹掉「不同渲染」，且需自行补 `CreateWindowInBand(ZBID_UIACCESS)`、空闲工作集 36.7–42.5 MB（超内存门禁约 1.6–1.9×）、体积 +138%，会阻塞 S2/S3 一至两个大阶段；
> 方案 1 符合核心但停滞，7,129 行 C++ 设置中心与自研 D2D 控件库永久双轨；
> 方案 3 按**渲染能力需求**分层而非按技术栈洁癖切片——保留已验证的 C++ 候选窗/工具栏/UIA/WASAPI 与 `ZBID_UIACCESS`（「不同渲染」边界不破），将 9 页设置中心与自研控件库（约 5,700 行）拆为独立 `taishen_settings.exe`（不在输入热路径、不需 `uiAccess`、与 macOS `settings_view.rs` 同构），并以 `xtask` 生成 `wire`/`IPC` 契约头文件消除手工判别值漂移。
>
> **注意区分**：设置窗下沉属于「解耦进程职责」，不是「统一渲染」；渲染仍按平台最优选择。
> 后续执行另立 WP，不在 S1-7 范围内。
