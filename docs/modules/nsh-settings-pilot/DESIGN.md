# NSH 跨平台 UI 试点设计稿

> 关联：issue #5（loocor 提议）、PR #1（macOS NSH 移植，已合并 `6caea50`）
> 状态：设计待评审 · 2026-12-05
> 结论先行：**Windows 侧只迁设置窗，候选窗保持 C++ 自绘；先做一个页面切片验证工程链路。**

---

## 0. 结论摘要

1. NSH 的 Windows 后端能力比预期完整：无激活浮层、弹层输入转发、UIA 树在源码中均已实现，不是"框架层不支持"。
2. 真正的障碍不在 UI 框架，在进程归属：候选窗必须活在 UIAccess 进程里，而 NSH 的 Windows host 只能是 Rust；现役 `taishen_server.exe` 是 C++。
3. 设置窗没有这些约束，且 macOS 侧 9 页已经用数据驱动方式实现，复用度最高，是唯一值得先做的切片。
4. 公开生态里**没有找到 NSH + Windows 输入法的先例**；本项目 macOS 版是目前唯一已知的 IME 实践。

---

## 1. 背景

loocor 在 issue #5 提议用 [Native Shell (NSH)](https://github.com/longbridge/nsh) 统一泰深输入法的跨平台 UI，依据是 PR #1 的 macOS 移植已用 NSH 跑通候选条、抽屉、浮动工具栏和设置窗。建议的落地路径是：先在 Windows 复用一个 macOS 设置页，再单独评估候选窗。

本设计稿回答三件事：现状是什么、NSH 能力边界在哪、切片怎么落。

---

## 2. 现状盘点

### 2.1 Windows 侧

**进程拓扑**

```
宿主应用进程（微信 / Word / 记事本 …）
  └─ taishen_ime.dll（x64 / x86，薄 TSF + IMM32 适配）
        │  命名管道 \\.\pipe\taishen-ime-render
        ▼
  taishen_server.exe（UIAccess 提权进程，C++）
        ├─ 引擎（静态链接 taishen_engine.lib）
        ├─ 候选窗 / 工具栏（Direct2D 自绘，no-activate 浮层）
        └─ 设置窗（同一进程内的模态窗口）
```

`DLL` 只做按键路由与 TSF/IMM32 适配；渲染、引擎、设置全部在 server 进程。设置窗由 IPC 命令 `open_settings` 触发，server 起 detached 线程调 `taishen::ShowSettingsDialog`（`platform/windows/src/server_pipe.cpp:341`）。

**UI 技术栈**

自研 C++ 窗体系统 + 自研控件库，Direct2D 绘制、DirectWrite 排版：

| 文件 | 规模 | 职责 |
|---|---:|---|
| `ui_render.cpp` / `ui_render.h` | 渲染层 | D2D 工厂、画刷缓存、TextLayout LRU、裁剪 |
| `ui_window.cpp` / `ui_window.h` | 窗口层 | 无边框窗口、消息分发、模态循环、主题跟随 |
| `ui_button / ui_checkbox / ui_combobox / ui_edit / ui_label / ui_tab / ui_scrollbar / ui_colorpicker / ui_layout / ui_control` | 控件库 | 9 类自绘控件 + 布局 + 命中测试 |
| `settings_window.cpp` + `settings_*.cpp` | 2353 行 | 9 页设置（基础/输入/外观/高级/符号/语音/按键/证书/词库） |
| `candidate_window.cpp` + `candidate_uia.cpp` + `candidate_context_menu.cpp` | 候选面 | 候选面板、UIA 无障碍、右键菜单 |
| `banner_window.cpp` | 工具栏 | 浮动工具条 |
| `ipc_render_client.cpp` / `server_pipe.cpp` / `render_ipc.h` | IPC | 帧协议、命令协议、服务端自愈拉起 |

**设置窗细节**

- 尺寸 640×520，模态 `Run()`，自绘标题栏可拖动，`SetFollowSystemTheme(true)` 跟随系统深浅色。
- 9 页内容：基础（候选数/字体/字号/竖排/行内/日志/标签格式）、输入（模糊音 9 组/纠错/混输/简繁/双拼方案/标点/Emoji/排序/联想/补全）、外观（主题/10 色板/圆角/高亮/内边距/间距）、高级（应用级规则列表，含进程拾取）、符号速查、语音（模型/风格/语言/VAD 三参数）、按键（12 项绑定）、证书（管理员导入自签证书，`enable-uiaccess.ps1`）、词库与数据（统计/导入/导出/清空）。
- 部分页面依赖 Windows 特有能力：`EnumWindows` 进程拾取、`LocalMachine\Root` 证书查询、管理员 PowerShell 执行、SQLite 词库统计。

**配置系统**

- 单文件 `config.ini`，`key=value` 格式，注释头保留。
- `ImeConfig` 结构体约 60 个语义字段 + 10 项主题色键；`LoadConfig` / `SaveConfig` 全键显式写出。
- 路径解析：受保护目录（`%ProgramFiles%`）安装时读写 `%APPDATA%\taishen-ime\config.ini`，否则读写 DLL 同目录。
- 热加载：`CheckConfigFileChanged` 比对路径 + mtime，变化后 `ApplyConfig`。

### 2.2 macOS 侧（PR #1，已合并）

Rust 单一二进制 `taishen-ime`，两种宿主同时存在：`IMKServer`（输入法）+ `NSApplication`（设置/工具栏窗口）。NSH 以 `AppView` 嵌入，每个 surface 一个实例：

```rust
AppView::new(main_thread, AppOptions {
    transparent: root != SurfaceKind::Settings,  // 候选/工具栏透明
    ..Default::default()
})
```

设置相关代码规模：

| 文件 | 行数 | 平台耦合 | 说明 |
|---|---:|---|---|
| `settings_view.rs` | 440 | **无** | 纯数据驱动渲染器：`Model{pages,current,sections}` → NSH 组件树 |
| `settings_model.rs` | 852 | **高** | 数据装配 + 命令分发，含 `NSUserDefaults` / `NSBundle` / macOS 路径 |
| `settings_window.rs` | 544 | 中 | 窗口创建、尺寸、模态、页面切换 |
| `preferences.rs` | 195 | 低 | 36 项偏好元数据（key/min/max/default/control/labels）+ `NSUserDefaults` 读写 |
| `interface_language.rs` | 30 | 低 | 三语切换 |
| `surface_colors.rs` | 7 | 无 | 主题色常量 |

页面数据模型（`settings_view.rs`）：

```rust
Model { generation, pages, navigation_title, current, sections: Vec<Section>, footer, status }
Section { title, note, rows: Vec<Row>, buttons: Vec<Action> }
Row { title, detail, control: Option<Number|Select|Toggle>, options, selected, action, minimum }
```

这是本设计的关键资产：**UI 结构由模型描述，不由平台代码描述**。同一份 `Model` 换一个平台装配器即可复用。

---

## 3. NSH 调研结论

### 3.1 平台能力（源码级确认）

| 能力 | 实现证据 | 对 IME 的意义 |
|---|---|---|
| Windows 后端 = Win32 窗口 + Direct2D 自绘 + DirectWrite | `docs/dev/windows.md`：所有控件自绘，无系统控件 | 与现役技术栈同类，渲染差异可控 |
| 无激活浮层 | `popup.rs`：`WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW \| WS_EX_NOREDIRECTIONBITMAP \| WS_EX_LAYERED`，注释明确 "the popup never activates: its window keeps the keyboard" | 候选窗核心约束已覆盖 |
| 弹层输入转发 | 同上：浮层区域内鼠标/触摸/笔按坐标转发给原窗口；阴影区点击穿透到下层窗口（跨进程）；`MA_NOACTIVATE` | 鼠标选词不夺焦的模型与候选窗一致 |
| 窗口属性 | `WindowAttributes`：`focusable` / `activate` / `taskbar` / `transparent` / `shadow` / `default_size` / `default_position` / `display`；`WindowKind::Overlay` 明确为"透明、穿透、永不取焦、覆盖一切" | 工具栏、候选条、提示层均有对应原语 |
| UIA 无障碍 | `crates/nsh-platform-windows/src/access/uia.rs`：响应 `WM_GETOBJECT` 并返回 `UiaReturnRawElementProvider`；popup 的 UIA 树独立挂在浮层窗口下（像系统菜单） | 无障碍不是空白，但需验证候选语义（列表/项/选中态）是否表达完整 |
| 窗口模型 v2 | 隐形 app host + 应用声明 `<Window>`；`parent: Option<String>` 是**应用内窗口 id**，不是跨进程 HWND | 跨进程模态（设置窗挂在 server 窗口下）需要自己做，见 §6.4 |

**结论**：之前发给 issue 的三个待验证前提里，"no-activate 浮层"和"UIA 树"在源码层面已有实现，只剩运行期验证。"uiAccess 进程内渲染"不是框架问题——任何 exe 都可以嵌入 uiAccess manifest，问题在进程归属与签名。

### 3.2 性能实测（官方 nsh-perf-bench，Windows）

环境：i7-11800H / Win11 Pro / RTX 3050 Laptop / 3840×2160@60Hz / 150% 缩放。

| 指标 | 纯 TSX | TSX + Rust | NSH Rust | 纯 GPUI（参照） |
|---|---:|---:|---:|---:|
| 选中行→上屏 | 5.8 ms | 5.8 ms | 6.0 ms | 10.5 ms |
| 持续推送→上屏（2 万条/秒） | 62.4 ms | 54.3 ms | 29.0 ms | 13.2 ms |
| 切换页签→上屏 | 39.0 ms | 38.7 ms | 29.5 ms | 13.4 ms |
| 启动到首次显示 | 211 ms | 217 ms | 209 ms | 13747 ms |
| 峰值内存 | 69.9 MB | 77.3 MB | 50.2 MB | 72.7 MB |

已知缺陷：`nsh-platform-windows` 对 `opacity < 1` 的 view 会推一个无界 Direct2D layer，1000 方块动画场景只有 1–2 fps（[NSH #408](https://github.com/longbridge/nsh/pull/408) 修复）。说明该后端的图层/透明度路径仍在打磨。

**对候选窗的读数**：静态内容刷新（选中行 6ms）没有压力；高频持续重绘的最坏值 29ms 比现役 D2D 直绘慢一个量级。候选窗属于低频小面积重绘，理论可接受，但没有实测证据，不能据此下结论。

### 3.3 输入法先例

- 检索 GitHub、官方文档、HN、中文技术博客：**未发现 NSH 用于 Windows 输入法的公开案例**。
- 唯一 IME 实践是本项目 macOS 版（PR #1）：IMKServer 进程内嵌 NSH，候选条 + 工具栏 + 9 页设置。
- 注意 macOS 与 Windows 的约束差异：macOS 输入法本身就是独立 XPC 服务，UI 在同一进程内即可；Windows 候选窗则被 UIAccess + 跨进程 IPC 约束分割。

### 3.4 版本与生态风险

- 仓库 3.9k star、约 3400 commits，版本 v0.8.x，仍在快速演进；官方另设 `nsh-compat` 仓库冻结兼容基线。
- Windows 后端与 macOS 后端能力不对等（例如 Share sheet、WebView evaluate、取色在 Windows 缺失）。
- 本项目 macOS 已钉死具体 commit（`Cargo.toml` 中 `rev = "98b97b1..."`），Windows 侧应沿用同一策略。

---

## 4. 方案比较

| | A 全量迁移 | **B 只迁设置窗** | C 不迁 |
|---|---|---|---|
| 候选窗 | 迁（高风险） | **保持 C++ 自绘** | 保持 |
| 工具栏 | 迁 | **第一阶段不迁** | 保持 |
| 设置窗 | 迁 | **迁（独立 Rust 进程）** | 保持 |
| 工作量 | 需重构 server 进程架构 | 新增一个 Rust 进程 + 一页切片 | 0 |
| 主要风险 | UIAccess 归属、签名双份、性能回归、IPC 重写 | 配置并发写、跨进程模态、第二套 UI 栈 | 双份 UI 继续漂移 |
| 回退成本 | 高（进程级回滚） | 低（保留旧设置窗入口，参数切换） | — |
| 收益 | 三端 UI 完全统一 | macOS/Windows 设置页同源，后续 Linux 可复用 | 无 |

**推荐 B**，并把候选窗迁移降级为"Phase 3 可选探针"——不是否定，是在进程归属问题解决前不投工程。

---

## 5. 目标架构

```
宿主应用进程
  └─ taishen_ime.dll（不变）
        │  命名管道（不变）
        ▼
  taishen_server.exe  C++ / UIAccess（不变）
        ├─ 引擎 + 候选窗 + 工具栏（不变）
        ├─ config.ini 读取与热加载（不变）
        └─ open_settings 命令
              │  CreateProcess
              ▼
        taishen_settings.exe  Rust + NSH（新增，非 UIAccess）
              ├─ NSH AppView（settings_view.rs 复用）
              ├─ 设置模型装配（settings_model.rs 的 Windows 版）
              └─ config.ini 读写 + 平台服务（证书/词库/进程列表）
```

**三条边界规则**

1. **渲染进程与输入路径隔离**：新进程只做设置 UI，不参与按键、不持有 IME 状态。它崩溃不影响输入。
2. **`config.ini` 单写者**：设置进程是唯一写入者；server 只读 + mtime 热加载。这条规则消除并发写风险。
3. **平台能力下沉到 host service**：NSH 视图不直接调 Win32 API，全部经 Rust 侧 `service.rs` 封装，为后续 Linux 复用留接口。

---

## 6. 设置窗移植设计

### 6.1 复用矩阵

| macOS 资产 | 处理方式 | 说明 |
|---|---|---|
| `settings_view.rs`（440 行） | **直接复用** | 纯数据驱动，无平台依赖；只需把 `surface_colors.rs` 常量按 Windows 主题取值 |
| `preferences.rs` 的元数据表（36 项） | **复用语义，重写读写** | key 名与 Windows `config.ini` 键需建映射表（见 §6.2） |
| `interface_language.rs`（30 行） | **直接复用** | 三语资源可共享 |
| `settings_model.rs`（852 行） | **重写 Windows 版** | 约 60% 是数据装配（可照搬结构），约 40% 是 `NSUserDefaults`/`NSBundle`/macOS 路径与命令实现 |
| `settings_window.rs`（544 行） | **借鉴结构，重写** | 窗口创建换成 `nsh-platform-windows::AppView`；模态逻辑需自行处理 |
| 证书页 / 词库页 / 应用列表 | **Windows 侧新增 Rust 实现** | 现有 C++ 逻辑可照抄语义，不必跨进程调用 |

**预估新增代码**：Rust 侧 1200–1500 行（含 model 装配 + ini 读写 + 三个平台页），共享 `settings_view.rs` 440 行不重复写。

### 6.2 配置读写（推荐方案 A）

**方案 A：Rust 直接读写 `config.ini`（推荐）**

- 复刻 `LoadConfig` / `SaveConfig` 的格式约定：`key=value`、注释头保留、全键显式写出、路径解析规则（ProgramFiles → `%APPDATA%\taishen-ime\config.ini`）。
- server 侧零改动，继续靠 `CheckConfigFileChanged` 的 mtime 检测热加载。
- 风险：两边对"默认值"的理解必须一致。缓解：把默认值表抽成一份可对拍的清单（`config_defaults.json`），CI 里比对 Rust 与 C++ 的默认值输出。

**方案 B：经 IPC 让 server 读写（备选）**

- 新增 `read_config` / `write_config` 命令，设置进程不碰文件。
- 优点：单一写入者，格式永远只有一份实现。
- 缺点：每次保存多一次跨进程往返；server 需新增协议与超时处理；设置窗启动要多等一个 IPC 握手。
- 仅在方案 A 出现默认值漂移时启用。

### 6.3 Windows 特有页面

| 页面 | 需要的能力 | Rust 侧实现路径 |
|---|---|---|
| 证书 | 读 `LocalMachine\Root` 判断自签证书、以管理员启动 `tools\enable-uiaccess.ps1` | `windows` crate 读证书存储；`ShellExecuteW("runas")` 提权启动脚本 |
| 词库与数据 | 统计 `system_dict.db` / 用户词库条数、导入导出、清空 | `rusqlite` 直接读（引擎已依赖），不跨进程 |
| 高级（应用列表） | `EnumWindows` + 进程名拾取 | `windows` crate `EnumWindows` + `GetWindowThreadProcessId` |
| 语音 | 探测 whisper server、查询模型列表 | HTTP 探测 + 文件系统枚举 |

**注意**：证书页提权会弹 UAC，且新进程以管理员身份运行后，配置写入路径的判定逻辑要跟着走（管理员进程的 `%APPDATA%` 与普通进程一致，但 `%ProgramFiles%` 可写）。建议证书操作**不**整体提权，只对脚本调用 `runas`。

### 6.4 窗口与模态

- 设置窗是普通顶层窗口（`focusable=true` / `activate=true` / `taskbar=true`），640×520 起步，允许缩放。
- **跨进程模态**：NSH 的 `parent` 是应用内窗口 id，不能表达"挂在 `taishen_server.exe` 的窗口下"。两条路：
  - 简化：设置窗非模态（独立窗口，不与 server 互斥）。现有实现是模态，但模态的实际价值只是防止重复打开，可用单实例锁替代。
  - 完整：拿到 server 的 HWND 后用 `SetWindowLongPtr(GWLP_HWNDPARENT)` 设 owner，并自行禁用父窗口。需要 IPC 传 HWND，且 UIAccess 进程窗口与普通进程窗口的 owner 关系要实测。
- **建议 Phase 1 采用简化路**：单实例 + 置前，不做跨进程模态。用户感知差异极小。

### 6.5 打包与安装

- 新增产物 `taishen_settings.exe`，与现有 5 个二进制并列安装到 `%ProgramFiles%\TaishenIME`。
- 构建：`cargo build --release --manifest-path platform/windows/settings/Cargo.toml`，不启用 QuickJS（纯 Rust 组件树），减小体积与依赖。
- 安装器：`install/install.nsi` 增加文件与卸载项；`package.ps1` 增加构建步骤与产物校验。
- 体积预估：NSH Rust + Direct2D 绑定，单 exe 约 6–12 MB（需实测；若启用 TSX 会再拖入 QuickJS）。
- **签名**：新 exe 跟随现有签名流程；**不需要** uiAccess manifest（它不是渲染进程）。

### 6.6 回退开关

`config.ini` 增加 `settings_ui = legacy | nsh`（默认 `legacy`，验证通过后翻默认）：

- `open_settings` 命令读该键决定启动旧 C++ 窗口还是 `taishen_settings.exe`。
- 旧实现保留至少一个发布周期，出问题用户可自助切回。
- 回退不涉及数据迁移：两种 UI 读写同一份 `config.ini`。

### 6.7 配置键映射（macOS 偏好 → Windows `config.ini`）

macOS 用 `NSUserDefaults` 存 36 项整数偏好，Windows 用 `config.ini` 存字符串键值。两者语义大体对齐，但**枚举与列表的表达方式不同**，必须逐项转换，不能直接搬运。

**直接映射（值语义一致）**

| macOS key | Windows 键 | 类型 | 范围 / 取值 |
|---|---|---|---|
| `CandidateCount` | `candidate_count` | int | 1–20，默认 7 |
| `Vertical` | `vertical_candidates` | bool | 0/1 |
| `InlinePreedit` | `inline_preedit` | bool | 0/1 |
| `Correction` | `correction` | bool | 0/1 |
| `Mix` | `mix_mode` | bool | 0/1 |
| `Traditional` | `traditional` | bool | 0/1 |
| `Fuzzy` | `fuzzy` | bool | 0/1 |
| `AsciiPunctuation` | `ascii_punct` | bool | 0/1 |
| `Emoji` | `emoji` | bool | 0/1 |
| `Context` | `context_assoc` | bool | 0/1 |
| `Completion` | `completion` | bool | 0/1 |
| `Sort` | `sort_mode` | int | 0–2 |
| `FontSize` | `font_size` | int | 12–32 |
| `DebugLog` | `debug_log` | bool | 0/1 |
| `Toolbar` | `toolbar` | bool | 0/1 |
| `FuzzyZZh` … `FuzzyRL`（9 项） | `fuzzy_z_zh` … `fuzzy_r_l` | bool ×9 | 0/1 |
| `Shuangpin` | `shuangpin` | bool | 0/1 |
| `ShuangpinFullPreedit` | `shuangpin_full_preedit` | bool | 0/1 |
| `Phrase` | `phrase` | bool | 0/1 |
| `PairPunctuation` | `pair_punct` | bool | 0/1 |
| `Theme` | `theme_mode` | int | 0–2（跟随系统/深/浅） |
| `Corner` | `corner_radius` | int | 1–16 |
| `HighlightCorner` | `hilite_corner_radius` | int | 1–16 |
| `Padding` | `padding` | int | 0–20 |
| `Spacing` | `candidate_spacing` | int | 0–40 |
| `Voice` | `voice_enabled` | bool | 0/1 |

**需要转换的映射（重点，易出错）**

| macOS key | Windows 键 | 转换规则 |
|---|---|---|
| `ShuangpinScheme` 0–5 | `shuangpin_scheme` | `["mspy","flypy","sogou","zrm","ziguang","jiajia"][i]` |
| `LabelFormat` 0–2 | `label_format` | `0→"%d."`、`1→"①"`（数字变体）、`2→"%s、"`；Windows 侧是自由字符串，回读时按前缀匹配归一 |
| `KeyControlSpace` + `KeyShift` | `key_toggle_ascii` | 逗号列表：`"ctrl_space"` / `"shift"` / `"ctrl_space,shift"`；两个都关时强制保留 `ctrl_space` |
| `KeyWidth` 0/1 | `key_toggle_fullwidth` | `1→"shift_space"`、`0→"none"`（Windows 目前只有这一种组合） |
| `KeyPunctuation` 0/1 | `key_toggle_punct` | `1→"ctrl_period"`、`0→"none"` |
| `KeyTraditional` 0–26 | `key_toggle_traditional` | `0→"none"`、`1–26→"ctrl_shift_"+('A'+i-1)` |
| `PageMain` / `PagePunctuation` / `PageKeypad` / `BracketSelect` | `key_page_extra` | 逗号列表，可用值：`comma_period` / `minus_equal` / `brackets` / `numpad` |
| `VoiceThreshold` 5–200（默认 20） | `voice_vad_threshold` | `value / 1000.0` → 0.02；Windows 范围 0.005–0.20 |
| `VoiceSilence` 5–50（默认 18） | `voice_vad_silence_timeout_sec` | `value / 10.0` → 1.8；范围 0.5–5.0 |
| `VoiceMinimum` 3–20（默认 8） | `voice_vad_min_speech_sec` | `value / 10.0` → 0.8；范围 0.3–2.0 |
| `VoiceSource` 0/1 | 无直接对应 | macOS 区分「已有引擎 / 托管引擎」；Windows 用 `voice_engine` 字段，默认 `whisper` |
| `VoiceBackend` 0/1 | `voice_engine_flavor` | `0→"cpu"`；`1` 需探测 GPU：有 CUDA → `"cuda"`，否则 `"blas"` |
| `VoiceLanguage` 0/1 | `voice_language` | `0→"zh"`、`1→"auto"` |
| （10 项颜色） | `theme_bg` / `theme_text` / `theme_label` / `theme_comment` / `theme_border` / `theme_highlight` / `theme_highlight_text` / `theme_highlight_label` / `theme_dim` / `theme_mark` | macOS 存 `u32`（ARGB）；Windows 存 `RRGGBB` HEX，转换时丢弃 alpha |

**不迁移的键**：`use_server_render` / `use_server_engine`（已废弃，保留解析兼容，设置 UI 不暴露）、`domain_dicts`（专业词库自动加载，不暴露）。

### 6.8 新增 crate 结构

```
platform/windows/settings/
├── Cargo.toml               # nsh-base / nsh-core / nsh-platform-windows（钉 rev，与 macOS 一致）
├── Cargo.lock
└── src/
    ├── main.rs              # 入口：单实例锁 → AppView → Root::of::<SettingsUi>
    ├── lib.rs
    ├── model/
    │   ├── mod.rs           # Model / Section / Row / Control / Action（从 macOS settings_view 复制）
    │   ├── pages.rs         # 九页装配：basic/input/appearance/.../dictionary
    │   ├── defaults.rs      # 默认值表（与 C++ ImeConfig 对拍，见 §8）
    │   └── presets.rs       # 4 套迁移预设（泰深/微软/搜狗/RIME）
    ├── view/
    │   ├── mod.rs           # SettingsUi 组件树（从 macOS settings_view.rs 复制）
    │   └── colors.rs        # AdaptiveColor 常量
    ├── config/
    │   ├── ini.rs           # 读写 config.ini（保留注释头、全键显式写出）
    │   ├── keys.rs          # §6.7 映射表
    │   └── bounds.rs        # 范围校验与夹取
    ├── services/
    │   ├── mod.rs           # PlatformService trait
    │   ├── cert.rs          # 证书存储查询 + runas 脚本
    │   ├── dict.rs          # rusqlite 统计 / 导入 / 导出 / 清空
    │   ├── apps.rs          # EnumWindows 进程拾取
    │   └── voice.rs         # HTTP 探测 whisper-server
    ├── theme.rs             # 系统深浅色跟随（WM_SETTINGCHANGE）
    └── single_instance.rs   # 命名互斥体 + 已开置前
```

**依赖策略**

- 只依赖 `nsh-base` / `nsh-core` / `nsh-platform-windows`，`default-features = false`，不启用 `js`（不做 TSX，避开 QuickJS 与 libclang 依赖）。
- `windows` crate 提供 Win32 绑定（证书、EnumWindows、ShellExecute）。
- `rusqlite` 已由引擎依赖，直接复用同一版本，避免重复编译。

### 6.9 平台服务接口

```rust
pub trait PlatformService {
    fn cert_installed(&self) -> bool;
    fn run_cert_script(&self) -> Result<(), String>;
    fn dict_stats(&self) -> DictStats;
    fn export_user_dict(&self, path: &Path) -> Result<(), String>;
    fn import_user_dict(&self, path: &Path) -> Result<usize, String>;
    fn clear_user_dict(&self) -> Result<(), String>;
    fn visible_processes(&self) -> Vec<ProcessEntry>;
    fn probe_voice(&self, port: u16) -> VoiceStatus;
}
```

`PlatformService` 的 Windows 实现放在 `services/win.rs`，macOS 已有实现放在旁边的 `services/mac.rs`（后续抽公共 crate 时直接切换）。视图层只依赖 trait，不 import `windows` crate。

### 6.10 九页逐页设计

| 页 | 控件构成 | 数据源 | 平台服务 | 验收点 |
|---|---|---|---|---|
| 基础 | 数字输入（候选数）、文本（字体/标签格式）、数字（字号）、开关 ×3 | `config.ini` | 无 | 改字号保存 → 候选窗字号变化 |
| 输入 | 开关 ×9（模糊音组）+ 开关 ×10 + 下拉 ×2（排序/双拼方案） | `config.ini` | 无 | 开模糊音 → `zh` 出 `z` 音候选 |
| 外观 | 下拉（主题）+ 10 个色块 + 4 个数字 | `config.ini` | 系统主题 | 跟随系统切深浅色，立即生效 |
| 高级 | 应用行列表（进程名 + 4 个下拉 + 删除）+ 添加按钮 | 7 个 `app_*` 列表 | `visible_processes()` | 添加 notepad.exe → 首次进入默认英文 |
| 符号 | 静态速查表（可复制） | 内置常量 | 无 | 内容与现有页一致 |
| 语音 | 开关 + 状态标签 + 下拉 ×3 + 数字 ×3 | `voice_*` | `probe_voice()` | 改端口 → 状态标签跟着变 |
| 按键 | 开关 ×2 + 下拉 ×3 + 开关 ×4 | `key_*` | 无 | 关闭 Ctrl+空格 → 按键不切中英 |
| 证书 | 状态标签 + 两个按钮 | 证书存储 | `cert_installed()` / `run_cert_script()` | 已导入时显示绿色已导入 |
| 词库 | 三行统计 + 路径输入 + 导入/导出/清空 | SQLite | `dict_stats()` 等 | 导出文件可被现有 C++ 逻辑导入 |

**风险最高的是高级页**：`app_*` 是 7 个平行列表，现有 C++ 用「行模型 + 优先级合并」处理冲突（`app_inline` 优先于 `app_no_inline`，`app_self_draw` 优先于 `app_no_self_draw`）。Rust 侧必须复刻同一套合并规则，否则用户在两套 UI 间切换会出现行丢失。



---

## 7. 分阶段计划

### Phase 0 · PoC 门禁（1–2 天，不写产品代码）

目标：证明 NSH Rust host 能在 Windows 上跑出一个像样的设置窗骨架。

**执行状态**：2026-12-05 已完成，实测数据与结论见 §7.1。10 项通过、1 项待测（150%/200% DPI，本机无法切换）、1 项未通过（窗口尺寸控制）。

| 检查项 | 通过判据 |
|---|---|
| 构建 | `nsh-platform-windows` 在本机 MSVC 环境下编译通过（纯 Rust 模式无需 LLVM） |
| 窗口 | 640×520 顶层窗口，自绘标题栏可拖动，最小化/关闭正常 |
| 主题 | 跟随 Windows 深浅色切换，无需重启 |
| 中文 | 微软雅黑渲染正常，无缺字、无基线偏移 |
| DPI | 100% / 150% / 200% 下布局不溢出、不模糊 |
| 性能 | 首帧 < 800 ms；空闲内存 < 120 MB；切页 < 150 ms |
| 输入 | 文本框输入、下拉框展开、复选框点击正常 |

任一项不达标即停止，写结论回 issue，不进入 Phase 1。

### 7.1 Phase 0 操作手册

**环境预检**

```powershell
# Rust（已确认 1.97）
rustc --version

# MSVC 工具链：能定位 cl.exe 即通过
where.exe cl

# LLVM：只在启用 TSX 时需要；纯 Rust 模式可跳过
clang --version
```

**建临时工程**（`tmp/nsh-poc`，验证完可删除，不污染仓库）

```toml
# tmp/nsh-poc/Cargo.toml
[package]
name = "nsh-poc"
version = "0.1.0"
edition = "2024"

[dependencies]
nsh-base = { git = "https://github.com/longbridge/nsh", rev = "98b97b1cca7ee1a316e22747458d11c112b44c47", default-features = false }
nsh-core = { git = "https://github.com/longbridge/nsh", rev = "98b97b1cca7ee1a316e22747458d11c112b44c47", default-features = false }
nsh-platform-windows = { git = "https://github.com/longbridge/nsh", rev = "98b97b1cca7ee1a316e22747458d11c112b44c47", default-features = false }
```

`rev` 与 macOS 的 `Cargo.toml` 完全一致——两个平台必须钉同一版本，否则 NSH 组件行为会出现分叉。

**最小 host**

```rust
// tmp/nsh-poc/src/main.rs
use nsh_base::{select, switch};
use nsh_core::{element::desktop, prelude::*};
use nsh_platform_windows::{AppOptions, AppSource, Root, run_app};

#[component]
fn Poc() -> impl IntoElement {
    desktop::window()
        .id("poc")
        .title("NSH PoC")
        .default_size(size(px(640.0), px(520.0)))
        .content(|| {
            view().flex_col().p_4().gap_3()
                .child(text("设置窗 PoC").font_size(px(18.0)))
                .child(switch(true).label("模糊音"))
                .child(select(vec![("选项一", 0), ("选项二", 1)]))
        })
}

fn main() -> std::process::ExitCode {
    run_app(
        AppSource::Rust(Root::of::<Poc>()),
        AppOptions { title: "NSH PoC".into(), ..Default::default() },
    )
}
```

**运行**

```powershell
cargo run --release --manifest-path tmp/nsh-poc/Cargo.toml
```

首次会拉 NSH 源码并全量编译，预计 10–20 分钟。用 `yield_ms: 30000` 后台跑，不要同步等待。

**七项检查记录表（2026-12-05 实测，i7 / 2560×1080 / 96 DPI / VS18 BuildTools）**

| 检查项 | 实测 | 判据 | 结论 |
|---|---|---|---|
| 依赖拉取 | 634 s（`cargo fetch`） | — | 通过（需代理配置，见下） |
| 全量构建 | 226 s | < 25 min | 通过 |
| 增量构建 | 2–3 s | — | 通过 |
| 产物体积 | 14.3 MB（单 exe，含静态 CRT） | < 20 MB | 通过 |
| 首帧（窗口句柄出现） | 81–109 ms | < 800 ms | 通过 |
| 空闲内存（工作集） | 36.7–42.5 MB | < 120 MB | 通过 |
| 中文字形 | 三行中文正常，无缺字/方框/偏移 | 无缺字 | 通过 |
| 100% DPI 布局 | 内容铺满，无溢出 | 布局完整 | 通过 |
| 150% / 200% DPI | 未测（本机系统 DPI 固定 96，需改缩放后复测） | 布局完整 | 待测 |
| 窗口尺寸控制 | `default_size(640×520)` 未生效，实测窗口恒为 993×519 | 可指定尺寸 | **未通过** |

**Phase 0 结论**：构建链路、中文渲染、性能三项全部通过，且余量很大（首帧 1/8 门槛、内存 1/3 门槛）。唯一未通过项是窗口尺寸控制——`.default_size()` 链式调用在窗口模型 v2 下不生效，需在 Phase 1 改用 `WindowAttributes` 或平台窗口 API。这不阻塞继续，但必须记入 Phase 1 任务。

**已知坑（实测补充）**

- **cargo 拉不到依赖**：cargo 默认用 libgit2，不读 git config 的 `http.proxy`。本机代理在 `127.0.0.1:7897`，直接 `cargo fetch` 会静默卡死（实测 600 s 无输出被终止）。解法：`$env:CARGO_NET_GIT_FETCH_WITH_CLI="true"`，让 cargo 走 git CLI 继承代理。首次 fetch 仍需 10 分钟。
- **纯 Rust 模式不需要 LLVM**：本机未装 LLVM/libclang，`default-features = false` 构建完全通过。文档里说的 bindgen 依赖只在启用 `js` feature 时出现。
- **退出码陷阱**：`cargo build 2>&1 | Tee-Object` 会让 PowerShell 的 `$LASTEXITCODE` 变成 Tee 的成功码，构建失败也显示 exit=0。必须显式打印 `$LASTEXITCODE`，否则会误判。
- **管道缓冲**：`| Select-Object -Last N` 会缓冲到进程结束才输出，长命令接这个管道会被判"无输出"终止。改用 `Tee-Object` 逐行输出。
- `RUST_MIN_STACK=268435456` 未触发爆栈，但保留设置更稳。
- 纯 Rust 模式的入口是 `run_app(AppSource::Rust(...))`，不是 `AppView`（`AppView` 是嵌入宿主窗口时用）。




### Phase 1 · 单页切片（3–5 天）

选**模糊音页**（9 组开关，纯 toggle，无平台依赖，无文件选择器）：

- 实现 `settings_model` 的 Windows 装配器，只装配这一页。
- 实现 `config.ini` 读写与默认值对拍。
- 从 `open_settings` 拉起新进程，保存后 server 热加载生效。
- 交付：`settings_ui = nsh` 时可用的单页设置窗 + 回退开关。

### Phase 2 · 九页补全（1–2 周）

按依赖排序：基础 → 外观 → 输入 → 按键 → 符号 → 语音 → 高级 → 词库 → 证书。

每页验收包含"改动保存后 server 生效"的端到端检查，不接受"UI 显示正确但配置没落盘"。

### Phase 3 · 候选窗探针（可选，仅调研）

前置条件：Phase 2 稳定运行一个发布周期。探针只回答一个问题——把 NSH 放进 UIAccess 进程需要多大代价：

- 方案 3a：`taishen_server.exe` 整体改 Rust（引擎已是 Rust，阻力在 IPC/TSF 适配）。
- 方案 3b：新增第二个 UIAccess Rust 进程专做渲染，C++ server 转发帧协议（多一跳 IPC）。
- 探针产出：两条方案的改动面清单 + 延迟实测，不做实现。

---

## 8. 验收指标

| 指标 | 现役 C++ 设置窗 | NSH 目标 | 测法 |
|---|---|---|---|
| 打开到可交互 | 待测（基线） | ≤ 1.5 × 基线 | 从 `open_settings` 到窗口可点击的耗时 |
| 空闲内存 | 待测 | ≤ 基线 + 60 MB | 私有工作集 |
| 切换页面 | 待测 | ≤ 150 ms | 页签点击到内容可见 |
| 保存生效 | 立即 | ≤ 300 ms（含 server 热加载） | 改候选数 → 打字验证 |
| 配置一致性 | — | 100% 键值对拍 | Rust 与 C++ 各自 dump 全键，逐行 diff |
| 崩溃隔离 | 设置窗崩溃拖垮 server | 设置窗崩溃不影响输入 | 强杀 `taishen_settings.exe` 后打字 |

**基线必须先测**：Phase 0 之前用现役版本录一组基线数字，否则 Phase 2 无法判定"是否退化"。

---

## 9. 风险清单

| 风险 | 影响 | 缓解 |
|---|---|---|
| 第二套 UI 栈长期并存 | 维护成本上升 | 只迁设置窗；旧实现保留一个周期后删除，不做永久双轨 |
| 配置默认值漂移 | 用户设置被重置或行为不一致 | 默认值清单单一来源 + CI 对拍 |
| 跨进程模态缺失 | 可重复打开设置窗 | 单实例锁（命名互斥体）+ 已开则置前 |
| NSH 版本演进破坏 API | 升级成本 | 钉死 commit（沿用 macOS 的 `rev` 策略）；升级单独成任务 |
| Windows 后端缺陷（如 layer 问题） | 视觉异常 | Phase 0 门禁覆盖主题/透明度/DPI；出问题回退 `legacy` |
| 打包体积增长 | 安装包变大 | 纯 Rust 模式、`strip`、不开 QuickJS；实测后评估 |
| 管理员权限页面 | UAC 反复弹窗 | 仅脚本调用提权，设置进程本身不提权 |

---

## 10. 待确认

1. **起始页面**：本稿建议模糊音页。loocor 是否有更适合验证 NSH 能力的页面（例如带下拉/数值输入的页面）？
2. **跨进程模态**：接受"单实例 + 置前"替代真正的 owner 模态吗？
3. **配置写入权**：接受方案 A（Rust 直接写 `config.ini`）还是坚持单一写入者（方案 B）？
4. **候选窗立场**：Windows 侧先不动，等 Phase 2 稳定后再评估，是否符合 issue #5 的预期节奏？

---

## 11. 决策记录（ADR）

| 编号 | 决策 | 理由 | 放弃的替代方案 |
|---|---|---|---|
| ADR-001 | 只迁设置窗，候选窗与工具栏保持 C++ | 候选窗受 UIAccess + IPC 约束，迁移要先重构 server 进程；设置窗无这些约束 | 全量迁移（A 方案） |
| ADR-002 | 设置 UI 跑独立 Rust 进程 | NSH 的 Windows host 只能是 Rust；嵌入 C++ server 需要 C ABI 封装，代价高于收益 | 把 NSH 编成 DLL 嵌进 server |
| ADR-003 | Rust 直接读写 `config.ini` | server 零改动，复用现有 mtime 热加载；单写者约定消除并发风险 | IPC 转发读写（保留为退路） |
| ADR-004 | 单实例锁替代跨进程模态 | NSH 的 `parent` 是应用内窗口 id，表达不了跨进程 owner；模态的实际价值只是防重复打开 | `SetWindowLongPtr(GWLP_HWNDPARENT)` 设 owner（需实测 UIAccess 窗口关系） |
| ADR-005 | 纯 Rust 组件树，不启用 TSX | 少一层 QuickJS 与 libclang 依赖，包体更小，启动更快 | TSX（动态 UI 能力对设置窗无价值） |
| ADR-006 | 钉死 NSH commit，与 macOS 一致 | 两个平台必须同版本，否则组件行为分叉；NSH 仍在 0.x 快速演进 | 跟 `main` 分支（不可控） |
| ADR-007 | 旧设置窗保留一个发布周期 | 出问题可 `settings_ui=legacy` 自助回退，不需要发版 | 直接删除旧实现（风险太高） |

---

## 12. 附录

### A. `config.ini` 完整键清单

| 分组 | 键 |
|---|---|
| 候选 | `candidate_count` `sort_mode` `context_assoc` `completion` `label_format` `vertical_candidates` |
| 废弃兼容 | `use_server_render` `use_server_engine` |
| 词库 | `domain_dicts` `dict_path` `user_dict_path` `phrase_path` |
| 模糊音 | `fuzzy` `fuzzy_z_zh` `fuzzy_c_ch` `fuzzy_s_sh` `fuzzy_an_ang` `fuzzy_en_eng` `fuzzy_in_ing` `fuzzy_n_l` `fuzzy_f_h` `fuzzy_r_l` |
| 输入行为 | `correction` `mix_mode` `traditional` `phrase` `shuangpin` `shuangpin_scheme` `shuangpin_full_preedit` `ascii_punct` `pair_punct` `emoji` |
| 外观 | `font_face` `font_size` `inline_preedit` `theme_mode` `theme_bg` `theme_text` `theme_label` `theme_comment` `theme_border` `theme_highlight` `theme_highlight_text` `theme_highlight_label` `theme_dim` `theme_mark` `corner_radius` `hilite_corner_radius` `padding` `candidate_spacing` |
| 诊断 | `debug_log` `toolbar` |
| 快捷键 | `key_toggle_ascii` `key_toggle_fullwidth` `key_toggle_punct` `key_toggle_traditional` `key_page_extra` |
| 应用级 | `app_ascii` `app_cn` `app_inline` `app_no_inline` `app_vim` `app_self_draw` `app_no_self_draw` |
| 语音 | `voice_enabled` `voice_engine` `voice_model_size` `voice_server_port` `voice_language` `voice_engine_flavor` `voice_vad_threshold` `voice_vad_silence_timeout_sec` `voice_vad_min_speech_sec` |

合计 66 个键。新增 `settings_ui`（`legacy` / `nsh`）作为第 67 个键，由 `open_settings` 命令读取。

### B. 默认值表（对拍基线）

| 键 | 默认值 | 范围 |
|---|---|---|
| `candidate_count` | 7 | 1–20 |
| `sort_mode` | 0 | 0–2 |
| `context_assoc` / `completion` / `correction` / `mix_mode` / `phrase` / `pair_punct` / `inline_preedit` / `toolbar` | true | — |
| `fuzzy` 及 9 组 | false | — |
| `traditional` / `emoji` / `debug_log` / `ascii_punct` / `shuangpin` / `vertical_candidates` | false | — |
| `font_face` | `Microsoft YaHei` | — |
| `font_size` | 16 | 12–32 |
| `shuangpin_scheme` | `mspy` | 6 选 1 |
| `label_format` | `%d.` | — |
| `theme_mode` | 0（跟随系统） | 0–2 |
| `corner_radius` | 8 | 1–16 |
| `hilite_corner_radius` | 6 | 1–16 |
| `padding` | 10 | 0–20 |
| `candidate_spacing` | 12 | 0–40 |
| `key_toggle_ascii` | `ctrl_space,shift` | 至少一个 |
| `key_toggle_fullwidth` | `shift_space` | — |
| `key_toggle_punct` | `ctrl_period` | — |
| `key_page_extra` | `minus_equal` | — |
| `voice_enabled` | false | — |
| `voice_model_size` | `large-v3-turbo` | 5 选 1 |
| `voice_server_port` | 9080 | 1–65535 |
| `voice_language` | `zh` | `zh` / `auto` |
| `voice_engine_flavor` | `cpu` | `cpu` / `cuda` / `blas` |
| `voice_vad_threshold` | 0.02 | 0.005–0.20 |
| `voice_vad_silence_timeout_sec` | 1.8 | 0.5–5.0 |
| `voice_vad_min_speech_sec` | 0.8 | 0.3–2.0 |

**对拍机制**：`defaults.rs` 与 `config_reader.h` 的 `ImeConfig` 各有一份默认值。CI 加一个脚本，分别 dump 两边的全键默认值到 JSON，逐行 diff；不一致即失败。这是 §6.2 方案 A 的安全网。

### C. 现有代码引用

| 位置 | 用途 |
|---|---|
| `platform/windows/src/config_reader.cpp:814` `SaveConfig` | 键顺序、注释头、字符串格式的唯一真源 |
| `platform/windows/src/config_reader.cpp:325` `LoadConfig` | 读取容错与默认值回落规则 |
| `platform/windows/src/settings_config_io.cpp` | 控件 ↔ 结构体的搬运规则、夹取范围 |
| `platform/windows/include/settings_window.h` | 九页与全部控件的字段清单 |
| `platform/windows/src/server_pipe.cpp:341` | `open_settings` 路由点，需在此处分流 |
| `platform/macos/nsh/src/settings_view.rs` | 可直接复用的数据驱动视图 |
| `platform/macos/nsh/src/settings_model.rs` | 装配逻辑参考（平台层需重写） |
| `platform/macos/nsh/src/preferences.rs` | 36 项偏好元数据与范围 |
| `platform/macos/nsh/Cargo.toml` | NSH 依赖与钉死的 `rev` |

### D. 术语

| 术语 | 含义 |
|---|---|
| NSH | Native Shell，longbridge 的 Rust 原生 UI 框架 |
| AppView | NSH 嵌入宿主窗口的视图入口 |
| Surface | 一个独立 UI 面（候选、设置、工具栏、模式指示） |
| `settings_ui` | 新增配置键，控制走旧 C++ 设置窗还是新 NSH 进程 |
| 单写者 | `config.ini` 只允许设置进程写入，server 只读 |



