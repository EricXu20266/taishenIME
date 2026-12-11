# NSH 设置窗迁移实施计划书

> **基线版本**：`feature/nsh-settings-pilot` @ `88c395c`（master `44a1964`）
> **依据文档**：[DESIGN.md](DESIGN.md) · [issue #5](https://github.com/EricXu20266/taishenIME/issues/5) · [PR #1](https://github.com/EricXu20266/taishenIME/pull/1)
> **本版定位**：Phase 0 已实测完成。本计划书把实测发现转成约束与任务，不排日期，节奏由门禁控制。
> **范围边界**：只迁设置窗。候选窗、工具栏、IPC、引擎一律不动。

---

## 〇、四条铁律

1. **输入路径零改动**
   新进程不参与按键、不持有 IME 状态、不碰命名管道。它崩溃时用户仍能正常打字。任何需要触碰 `taishen_ime.dll` / `taishen_server.exe` 输入链路的改动，一律出局。

2. **`config.ini` 单写者**
   新设置进程是唯一写入者，`taishen_server.exe` 只读 + mtime 热加载。这是关掉并发写风险的唯一手段，不接受"两边都写但小心一点"。

3. **默认值必须对拍**
   Rust 侧默认值与 C++ `ImeConfig` 逐键 diff。不一致就不许进下一道门禁。设置被重置是用户能立刻感知的事故。

4. **回退开关常驻**
   `settings_ui = legacy | nsh` 保留至少一个发布周期。新窗口出任何问题，用户改一个键就能回到旧实现，不需要等发版。

---

## 一、起点：Phase 0 实测快照

### 1.1 环境

| 项 | 值 |
|---|---|
| 系统 | Windows 10 19042 · 2560×1080 · 系统 DPI 96 |
| 工具链 | Rust 1.97 (stable-x86_64-pc-windows-msvc) · VS 18 BuildTools |
| LLVM | **未安装**（纯 Rust 模式不需要） |
| NSH | `rev = 98b97b1cca7ee1a316e22747458d11c112b44c47`（与 macOS 一致） |

### 1.2 实测数据

| 指标 | 实测 | 计划预算 | 余量 |
|---|---|---|---|
| 依赖拉取 | 634 s | 一次性成本 | — |
| 全量构建 | 226 s | < 25 min | 大 |
| 增量构建 | 2–3 s | < 60 s | 大 |
| 产物体积 | 14.3 MB | < 20 MB | 中 |
| 首帧（窗口句柄出现） | 81–109 ms | < 800 ms | 大 |
| 空闲内存（工作集） | 36.7–42.5 MB | < 120 MB | 大 |
| 中文渲染 | 三行正常，无缺字/方框/偏移 | 通过 | — |
| 100% DPI 布局 | 内容铺满，无溢出 | 通过 | — |

### 1.3 三个坑（已写进构建规范）

| 坑 | 现象 | 根因 | 处置 |
|---|---|---|---|
| cargo 拉不到依赖 | `cargo fetch` 静默卡死 600 s | cargo 默认用 libgit2，不读 git config 的 `http.proxy` | 设 `CARGO_NET_GIT_FETCH_WITH_CLI=true`；P1-0 把它写进 `.cargo/config.toml` |
| 构建失败显示成功 | 编译错误但 `exit=0` | `cargo build \| Tee-Object` 让 PowerShell 的 `$LASTEXITCODE` 变成 Tee 的退出码 | 构建脚本显式检查 `$LASTEXITCODE` |
| 长命令被判无输出 | 后台任务 600 s 被终止 | `\| Select-Object -Last N` 缓冲到进程结束才输出 | 改用 `Tee-Object` 逐行输出 |

### 1.4 一个未通过项

`desktop::window().default_size(px(640), px(520))` **不生效**。三次实测窗口恒为 993×519，与设置值无关。窗口模型 v2 下尺寸控制需要换 API（`WindowAttributes` 或平台窗口层）。这是 P1-1 的主任务。

### 1.5 一个待测项

150% / 200% DPI 未测。本机系统 DPI 固定 96，改缩放要重启会话。列为 G1 门禁的条件项。

---

## 二、范围

**做**

- 新增 `platform/windows/settings/` Rust crate，编译为 `taishen_settings.exe`
- 复用 macOS 的 `settings_view.rs`（数据驱动渲染器）与偏好元数据
- 新建 Windows 装配层：`config.ini` 读写、九页模型、平台服务
- `open_settings` 分流、`settings_ui` 开关、安装器与打包集成

**不做**

- 候选窗、工具栏、banner 的任何改动
- `taishen_server.exe` 的架构调整
- TSX / QuickJS（不启用 `js` feature）
- 第二种配置格式（仍然只有 `config.ini`）
- 跨进程 owner 模态（用单实例锁替代）
- macOS 侧代码重构（只复制，不改源）

---

## 三、工作包与依赖

| 包 | 内容 | 完成标志 |
|---|---|---|
| **P1** | 构建可复现 + 单页切片 | 模糊音页端到端生效，可回退 |
| **P2** | 九页补全 | 每页保存后 server 生效 |
| **P3** | 打包与发布 | 安装器含新 exe，回退开关实测可用 |
| **P4** | 候选窗探针（可选） | 产出改动面清单与延迟实测，不实现 |

```mermaid
flowchart LR
    P0["Phase 0 已完成<br/>构建/中文/性能"] --> P10["P1-0 构建可复现"]
    P10 --> P11["P1-1 窗口与生命周期"]
    P11 --> P12["P1-2 配置读写层"]
    P12 --> P13["P1-3 视图复用"]
    P13 --> P14["P1-4 模糊音页"]
    P14 --> G1{{"G1 切片门禁"}}
    G1 --> P21["P2-1..P2-6 六页"]
    G1 --> P27["P2-7 高级页（高风险）"]
    P21 --> P28["P2-8 词库"]
    P28 --> P29["P2-9 证书"]
    P27 --> G2{{"G2 九页门禁"}}
    P29 --> G2
    G2 --> P31["P3-1 安装器"]
    P31 --> P32["P3-2 体积与签名"]
    P32 --> G3{{"G3 发布门禁"}}
    G3 --> P4["P4 候选窗探针（可选）"]
```

**关键路径**：`P1-0 → P1-1 → P1-2 → P1-3 → P1-4 → G1 → P2-7 → G2 → P3 → G3`。高级页风险最高，排在其他页之后、词库页之前。

---

## 四、P1 切片

### P1-0 · 构建可复现

**目标**：任何人 clone 后一条命令能构建，不再依赖手工设环境变量。

**改点**

1. 仓库根 `.cargo/config.toml` 增加：
   ```toml
   [net]
   git-fetch-with-cli = true
   ```
   同时服务 `engine` 与 `platform/windows/settings` 两个 crate（cargo 从 cwd 向上查找）。
2. 新增 `platform/windows/settings/build.ps1`：显式检查 `$LASTEXITCODE`，失败即非零退出；输出接 `Write-Host` 而非 `Select-Object`。

**验证**：干净环境（删 `target`）从零构建一次，退出码为 0；故意写错一行代码，脚本退出码非 0。

### P1-1 · 窗口与生命周期

**目标**：解决 `default_size` 不生效，确定窗口尺寸与关闭行为。

**已知事实**：`.default_size(px(640), px(520))` 无效，实测恒为 993×519。

**任务**

1. 试 `WindowAttributes { default_size: Some(...), .. }` 路径（`desktop::window().attributes(...)`）。
2. 若仍无效，读 `nsh-platform-windows` 的 `app_window` 实现，定位尺寸来源；必要时用 `windows` crate 在窗口创建后 `SetWindowPos` 兜底，并在代码注释标注 `[WORKAROUND]` 与根治方向。
3. 单实例：命名互斥体 `Global\TaishenSettings`，已存在则置前已有窗口。
4. 关闭行为：`CloseMainWindow` → 退出进程；ESC 关闭。

**验收**：窗口稳定 640×520（DPI 96）/ 960×780（DPI 150%）；重复启动只出现一个窗口；关闭后进程退出无残留。

### P1-2 · 配置读写层

**目标**：Rust 侧读写 `config.ini`，与 C++ 完全兼容。

**任务**

1. `config/ini.rs`：按 `SaveConfig` 的键顺序与注释头输出；UTF-8；CRLF 与现有文件一致。
2. 路径解析复刻 `ResolveConfigPath` / `ResolveConfigWritePath`：`%ProgramFiles%` 安装时写 `%APPDATA%\taishen-ime\config.ini`；AppContainer 内拒绝写。
3. `config/bounds.rs`：范围夹取，逐项对齐 `settings_config_io.cpp` 的 `std::clamp`。
4. `config/keys.rs`：DESIGN.md §6.7 的映射表。
5. 默认值对拍脚本 `tools/verify_config_defaults.py`：分别 dump C++ 与 Rust 的全键默认值，逐行 diff。

**验收**：用旧设置窗保存一次 → 新进程读出的每个键与 C++ 一致；用新进程保存一次 → 旧设置窗与 server 读出的值一致；对拍脚本退出码 0。

### P1-3 · 视图与模型

**目标**：把 macOS 的渲染器搬过来，跑出一个空壳窗口。

**任务**

1. 复制 `settings_view.rs` → `view/mod.rs`，去掉 macOS 专属 import。
2. `surface_colors.rs` → `view/colors.rs`，深色/浅色两套常量。
3. `model/pages.rs`：装配 `Model { pages, current, sections, footer, status }`，先只装模糊音页。
4. 主题跟随：监听 `WM_SETTINGCHANGE`，切换 `AdaptiveColor`。

**验收**：空壳窗口显示九页导航 + 模糊音页 9 个开关；切换深浅色立即生效；切页无闪烁。

### P1-4 · 模糊音页与端到端

**目标**：改开关 → 保存 → server 热加载 → 打字生效。

**任务**

1. 模糊音页 9 个 `switch` + 总开关。
2. 保存写入 `config.ini`，`ApplyToEngine` 由 server 的 mtime 轮询接管。
3. `open_settings` 分流：读 `settings_ui`，`nsh` 时 `CreateProcess` 拉起新 exe；`legacy` 时走现有 C++ 窗。
4. `settings_ui` 默认值 `legacy`，验证通过后再翻。

**验收**：打开设置 → 勾选 `fuzzy_z_zh` → 保存 → 在记事本输入 `zhong` 出现 `z` 音候选；改回 `legacy` 后再打开是旧窗口。

---

## 五、P2 九页补全

按依赖与风险排序，不做并行（同一 crate，串行更省心）。

| 包 | 页面 | 控件 | 依赖服务 | 量级 | 验收 |
|---|---|---|---|---|---|
| P2-1 | 基础 | 数字 ×2、文本 ×3、开关 ×3 | 无 | S | 改字号保存 → 候选窗字号变化 |
| P2-2 | 外观 | 下拉 ×1、色块 ×10、数字 ×4 | 系统主题 | M | 跟随系统切深浅色，立即生效 |
| P2-3 | 输入 | 开关 ×19、下拉 ×2 | 无 | M | 开双拼 → 输入 `nihao` 出双拼候选 |
| P2-4 | 按键 | 开关 ×6、下拉 ×3 | 无 | S | 关 Ctrl+空格 → 按键不切中英 |
| P2-5 | 符号 | 静态表 | 无 | S | 内容与现有页逐条一致 |
| P2-6 | 语音 | 开关 ×1、标签 ×1、下拉 ×3、数字 ×3 | `probe_voice` | M | 改端口 → 状态标签跟着变 |
| P2-7 | 高级 | 应用行列表 + 进程拾取 | `visible_processes` | **L** | 添加 notepad.exe → 首次进入默认英文 |
| P2-8 | 词库 | 统计 ×3、路径 ×2、按钮 ×3 | `dict_stats` 等 | M | 导出文件可被 C++ 逻辑导入 |
| P2-9 | 证书 | 状态标签 + 按钮 ×2 | `cert_installed` / `run_cert_script` | M | 已导入时显示绿色已导入 |

### P2-7 高级页（风险最高）

7 个平行列表的合并规则必须与 C++ 完全一致，否则两套 UI 切换会丢行：

- 行来源：`app_ascii` / `app_cn` 决定 `mode`；`app_inline` / `app_no_inline` 决定 `inlineMode`；`app_self_draw` / `app_no_self_draw` 决定 `selfDraw`；`app_vim` 决定 `vimOn`。
- 冲突优先级：`app_inline` > `app_no_inline`；`app_self_draw` > `app_no_self_draw`；`app_ascii` > `app_cn`（同名时）。
- 进程名一律小写后写入，空行跳过。
- 拾取器用 `EnumWindows` + `GetWindowThreadProcessId` + `QueryFullProcessImageName`，只取有可见窗口且有标题的进程。

**验收**：准备一份含 20 个进程名的 `config.ini`（覆盖 7 个列表的交叉组合），旧 UI 打开→保存→新 UI 打开→保存→旧 UI 再打开，三次读出的 7 个列表逐项相同。

### P2-9 证书页（权限特殊）

- 只读查询 `LocalMachine\Root`，判断自签证书是否在受信任根。
- 导入动作**不整体提权**：用 `ShellExecuteW("runas")` 单独拉起 `tools\enable-uiaccess.ps1`，UAC 只弹一次，设置进程自身保持普通权限。
- 提权子进程结束后刷新状态标签。

**验收**：未导入时显示"未导入"+ 可点击；点导入弹出 UAC；取消 UAC 不崩溃、状态不变；导入成功后状态变为已导入。

---

## 六、P3 打包与发布

### P3-1 · 安装器集成

- `install/install.nsi`：新增 `taishen_settings.exe` 到安装清单与卸载清单。
- `package.ps1`：新增 Rust 构建步骤（Release、`default-features=false`），失败即中止打包。
- 产物校验：与现有五份二进制一起做 SHA256 清单。

**验收**：全新安装 → `%ProgramFiles%\TaishenIME` 下六份二进制齐全；卸载后无残留。

> **P3-1 实施完成（2026-12-11）**：`package.ps1` 增 settings 构建、`install.nsi` 增安装/卸载项、
> 签名清单纳入 taishen_settings.exe；产物六份二进制。

### P3-2 · 体积、签名与回退实测

- 记录安装包增量（预计 +14 MB，压缩后更小）。
- 新 exe 走与主程序相同的签名流程。
- **不需要** uiAccess manifest（它不是渲染进程）。
- 回退实测：`settings_ui=legacy` 后可正常打开旧窗口，且旧窗口保存的配置新进程能读。

**验收**：签名验证通过；安装包增量 < 20 MB；回退开关双向可用。

---

## 七、P4 候选窗探针（可选，不实现）

**前置**：P3 稳定运行一个发布周期。

**只回答一个问题**：把 NSH 放进 UIAccess 进程需要多大代价。

| 方案 | 做法 | 要评估的 |
|---|---|---|
| 3a | `taishen_server.exe` 整体改 Rust | IPC 协议、TSF 适配层、COM 注册的迁移量 |
| 3b | 新增第二个 UIAccess Rust 渲染进程 | 帧协议多一跳的延迟、双进程生命周期、双签名 |

**产出**：两条方案的改动面清单 + 延迟实测（候选窗弹出→可点、按键→候选刷新），不做代码。

---

## 八、门禁

| 门禁 | 通过条件 | 不通过处置 |
|---|---|---|
| **G1 切片** | 模糊音页端到端生效；`legacy` 回退可用；配置对拍脚本通过；DPI 96 下布局完整 | 停在 P1，不进入 P2 |
| **G2 九页** | 九页逐页验收通过；高级页三次往返不丢行；崩溃隔离实测（强杀设置进程后打字正常） | 该页回退到 `legacy`，其余页继续 |
| **G3 发布** | 安装/卸载/签名/回退四项通过；安装包增量 < 20 MB | 不发布，保留 `legacy` 默认 |
| **G4 探针** | 产出改动面清单与延迟数据 | 无产出则关闭 P4 |

**额外条件项**：150%/200% DPI 必须在 G2 前补齐实测（改系统缩放后复测），本机当前无法覆盖。

---

## 九、风险登记册

| # | 风险 | 等级 | 触发信号 | 缓解 |
|---|---|---|---|---|
| R1 | 窗口尺寸 API 摸不清 | 中 | P1-1 两次尝试仍无效 | 用 `SetWindowPos` 兜底，标 `[WORKAROUND]`，不阻塞后续 |
| R2 | 配置默认值漂移 | 高 | 对拍脚本出现 diff | 以 C++ `ImeConfig` 为准，修 Rust 侧 |
| R3 | 高级页丢行 | 高 | 三次往返比对不一致 | 先写 20 组交叉用例再实现 |
| R4 | 双套 UI 并存期维护成本 | 中 | 同一 bug 要改两处 | 发布一周期后删除旧设置窗，不做永久双轨 |
| R5 | NSH 版本演进破坏 API | 中 | 升级 `rev` 后编译失败 | 钉死 `rev`；升级单独成任务并跑完整门禁 |
| R6 | Windows 后端视觉缺陷 | 中 | 透明度/阴影/DPI 异常 | G1 覆盖；出问题回退 `legacy` |
| R7 | 打包体积增长 | 低 | 安装包增量 > 20 MB | 纯 Rust + strip；必要时裁剪 nsh-base 组件 |
| R8 | 证书页提权体验差 | 低 | 用户反复弹 UAC | 只对脚本调用提权，设置进程常驻普通权限 |

---

## 十、验收与回退

**工程验收（每包必过）**

1. `cargo build --release` 退出码 0（脚本显式检查）
2. `cargo clippy` 无 warning（若启用）
3. 配置对拍脚本退出码 0
4. 崩溃隔离：`Stop-Process -Name taishen_settings -Force` 后打字正常

**用户验收（G1/G2/G3 各一次）**

- 实机打开九页，逐页改一个值，保存后在记事本验证生效
- 切换 `legacy` / `nsh` 各一次
- 高 DPI 下看一遍布局

**回退路径**

| 层级 | 动作 | 影响面 |
|---|---|---|
| 用户级 | `config.ini` 改 `settings_ui=legacy` | 只影响本机设置窗口 |
| 发布级 | 安装器默认写 `legacy`，观察期后再翻 | 全体用户 |
| 代码级 | 保留 `platform/windows/settings/` 不删，仅停止调用 | 无 |

---

## 十一、ROI 与平台战略判断

### 11.1 评估框架

AI 辅助开发让"实现成本"不再是主要变量。一个 Windows 设置窗重写，以前按人天算，现在按小时算。所以人天估算在这个决策里没有意义。

真正决定取舍的是四项：

| 维度 | 问的问题 | 可量化指标 |
|---|---|---|
| 一致性收益 | 同一行为是否只定义一次、只修一次 | 同一 bug 需要改几处 |
| 运行时成本 | 用户为此多付什么 | 安装包体积、内存、首帧、常驻开销 |
| 框架风险 | 外部依赖会不会拖住产品 | 版本稳定性、升级成本、锁定程度 |
| 平台边界 | 哪些永远无法共享 | IME 集成层（TSF/IMM32/IMK/InputMethodService）必须原生 |

### 11.2 反向论点：共享的收益被 AI 同时削弱了

这一条必须写在前面，否则整个 ROI 会算歪。

AI 降低了重复实现的成本，也就降低了"共享一份实现"的收益。如果 Windows 设置窗从零重写只要半天，那么共享 UI 省下的不是五天，是半天的边际收益。

所以 NSH 的价值**不能建立在"少写代码"上**。它必须落在人无法并行的地方：

- 语义一致性：一个设置项只在一个地方定义范围、默认值、联动关系
- 缺陷收敛：一个 bug 只修一处，不会出现"Windows 修了 macOS 没修"
- 状态模型同源：候选排序、模糊音组合、双拼方案的语义只有一份
- 行为可预测：用户换平台不需要重新学

反过来，一项 UI 如果**重写成本低、且各平台本来就该长得不一样**，共享就是负收益。工具栏是典型例子：Windows 用户要贴着任务栏，macOS 用户要贴菜单栏，交互预期不同，强行统一只会两边都不顺手。

### 11.3 逐平台判断

| 平台 | 设置窗 | 候选窗 | 工具栏 | 关键约束 | 判断 |
|---|---|---|---|---|---|
| **Windows** | 高价值（九页同构） | 低价值（UIAccess + IPC，见 §4） | 低价值 | 候选窗必须活在 UIAccess 进程；NSH host 只能是 Rust | 设置窗做，候选窗只做探针 |
| **macOS** | 已完成（PR #1） | 已完成 | 已完成 | IMKServer 进程内，无 UIAccess 类约束，NSH 天生契合 | 维持 |
| **Linux** | 高价值（同一份视图直接跑） | 待定 | 低价值 | 取决于 IBus / Fcitx 的候选窗归属，未验证 | 设置窗可复用，候选窗需调研 |
| **iOS** | 中（可做，但用户很少打开输入法设置） | **不建议** | 无 | 键盘扩展内存预算通常 60–70 MB（业界实测值，Apple 未公开）；NSH 空窗已占 36–42 MB，加引擎与词库极易触限 | 不作为目标 |
| **Android** | 中 | **不建议** | 无 | InputMethodService 常驻，内存压力小；但键盘 UI 由系统容器约束，且输入法 UI 普遍自绘 | 不作为目标 |

**移动端的关键判断**：iOS 键盘扩展的内存上限是硬墙，不是优化能绕过的。NSH 的 36–42 MB 是空窗基线，加上泰深引擎、词库、语言模型，几乎没有余量。即便能跑，收益也只是"设置页共享"，而移动端用户几乎不打开输入法设置。

### 11.4 结论

| 目标 | 是否值得 | 理由 |
|---|---|---|
| 三桌面设置窗统一 | **值得** | 九页同构、语义单点定义、运行时成本可接受（+14.3 MB / 36–42 MB 仅存活时） |
| 三桌面候选窗统一 | **取决于 Windows 侧代价** | macOS 已完成；Windows 要先解决 UIAccess 进程归属，代价未量化前不该承诺 |
| 工具栏统一 | **不值得** | 各平台交互预期不同，共享收益低于差异成本 |
| iOS / Android | **不作为目标** | 内存墙 + 系统容器约束 + 用户几乎不打开设置 |

一句话结论：**NSH 的价值不是"少写代码"，是"同一个行为只有一个定义"。** 按这个标准筛，设置窗值得，候选窗待定，工具栏和移动端不该为了"统一"而统一。

### 11.5 运行时成本（实测）

| 项 | 数值 | 说明 |
|---|---|---|
| 安装包增量 | +14.3 MB（未压缩） | 仅新增一个 exe |
| 运行内存增量 | +36.7～42.5 MB | 仅设置进程存活时，关闭即释放 |
| 首帧 | 81–109 ms | 窗口句柄出现口径 |
| 首次构建 | 226 s + 634 s 依赖拉取 | 一次性 |
| 增量构建 | 2–3 s | 日常开发 |
| 新增代码量 | 约 1200–1500 行 Rust | 视图 440 行复用不自写 |
| 改动 C++ 侧 | 2 处（`open_settings` 分流、`settings_ui` 读取） | 极小 |
| 可删除 C++ | 约 4400 行（设置页 + 只用它的控件库） | 候选窗/工具栏只依赖 `ui_render` / `ui_window` / `ui_control` / `ui_layout` |

**不引入的长期成本**：无第二套配置格式、无 TSX 运行时、无 QuickJS、无 libclang 构建依赖。

**引入的长期成本**：NSH 是 0.8.x，钉 commit；每次升级需要重跑九页门禁。这是唯一无法通过工程手段消除的负担。

---

## 十二、命令速查

```powershell
# 构建
$env:CARGO_NET_GIT_FETCH_WITH_CLI = "true"   # P1-0 前的手工兜底
cargo build --release --manifest-path platform/windows/settings/Cargo.toml

# 验证配置默认值对拍
python tools/verify_config_defaults.py

# 回退
# config.ini 中改 settings_ui=legacy

# 崩溃隔离验证
Stop-Process -Name taishen_settings -Force
```

**提交约定**：每完成一个 P 包提交一次，message 前缀 `feat(nsh-settings): [AI:泰深]`，只提交本轮改动文件。

---

## 附：与本计划相关的既有文档

| 文档 | 关系 |
|---|---|
| [DESIGN.md](DESIGN.md) | 现状盘点、NSH 调研、键映射、九页设计、ADR |
| [../index.md](../index.md) | 文档索引 |
| [../ARCHITECT-V4.md](../ARCHITECT-V4.md) | 现有进程边界（本计划不改变它） |


