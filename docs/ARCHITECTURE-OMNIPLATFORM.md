# 泰深输入法 — 全平台工程管线架构（v1.0）

> **定位**：远景架构蓝图，不是当前实现说明。当前实现见 [ARCHITECT-V4.md](ARCHITECT-V4.md)。
> **前提**：AI 辅助开发让"写代码"不再是瓶颈，瓶颈变成**结构是否允许生长**。
> **核心命题**：统一语义，放开渲染。
> **状态**：设计稿 · 2026-12-05

---

## 一、设计公理

这四条是整份架构的地基，后续所有结构都可以由它们推导出来。违反任一条，架构就退化成堆砌。

**公理 1 · 输入法是确定性函数**

同一个初始状态，同一串按键，必须产出同一串候选和同一个上屏结果。凡是影响"输出什么文本"的逻辑，必须在共享层，不允许散落在平台适配层。

**公理 2 · 呈现可以不同，语义不能不同**

Windows 候选窗可以是 D2D，macOS 可以是 NSH，移动端可以是原生。但"第 3 个候选是什么词、翻页后第 1 个是什么词"必须处处相同。

**公理 3 · 平台适配层只做翻译，不做决策**

适配层的职责只有两件：把平台事件翻译成契约事件，把契约命令翻译成平台调用。一旦适配层开始写 `if` 判断业务，说明逻辑该下沉。

**公理 4 · 契约先于实现，用例先于修复**

任何行为变更，先改契约或用例，再改实现。没有用例的行为变更不允许合入。

---

## 二、六层结构

```
┌─────────────────────────────────────────────────────────────┐
│ L5  Product      设置 · 皮肤 · 语音 · 同步 · 更新             │
├─────────────────────────────────────────────────────────────┤
│ L4  Renderer     模型 → 像素                                  │
│                  NSH（桌面设置/候选）· D2D（Win 候选）         │
│                  SwiftUI（iOS）· Compose（Android）           │
├─────────────────────────────────────────────────────────────┤
│ L3  Adapter      平台事件 → InputEvent                        │
│                  Command → 平台调用                            │
│                  TSF/IMM32 · IMK · IBus/Fcitx · IME · KBE    │
├─────────────────────────────────────────────────────────────┤
│ L2  Contract     模型 · 事件 · 命令（可序列化，零业务依赖）    │
├─────────────────────────────────────────────────────────────┤
│ L1  Behavior     输入状态机 · 组合/翻页/选择/上屏语义          │
│                  候选装配 · 布局计算 · 设置装配               │
├─────────────────────────────────────────────────────────────┤
│ L0  Kernel       切分 · 词典 · 排序 · 上下文 · LM · 学习      │
└─────────────────────────────────────────────────────────────┘
```

### 依赖规则（硬约束，CI 校验）

| 层 | 允许依赖 | 禁止依赖 |
|---|---|---|
| L0 Kernel | 无（只允许基础库） | 任何上层 |
| L1 Behavior | L0、L2 | L3、L4、L5 |
| L2 Contract | 仅 `serde` | 其他一切 |
| L3 Adapter | L0、L1、L2、平台 SDK | L4、L5 |
| L4 Renderer | L2、渲染库 | L0、L1、L3 |
| L5 Product | L2、L0（只读） | L3、L4 |

**最关键的一条**：`L4 Renderer` 不得依赖 `L0 Kernel`。渲染端不能问引擎"这个候选为什么排第一"，它只能消费 `CandidateModel`。这条约束保证渲染可替换、可单测、可跨平台复用。

**第二关键**：`L2 Contract` 零业务依赖。它只有数据结构和序列化，不含任何判断逻辑。契约层一旦长出 `if`，它就会变成第二个业务层。

---

## 三、四条通道

层与层之间只有四个方向的流动，全部可序列化、可录放。

```
平台 ──InputEvent──▶ Behavior
渲染 ──UserAction──▶ Behavior
Behavior ──Command──▶ 平台
Behavior ──Model────▶ 渲染
```

### 3.1 InputEvent（平台 → 行为）

```rust
pub enum InputEvent {
    Key {
        vk: u32,
        scan: u32,
        mods: Modifiers,       // ctrl/shift/alt/win/caps
        pressed: bool,
        repeat: u32,
    },
    Focus { gained: bool, process: ProcessId },
    Caret { rect: Rect, height: u32 },      // 用于定位候选窗，不含语义
    CompositionCancelled,
    Timer { kind: TimerKind, elapsed_ms: u64 },
    CompositionUpdate { text: String },     // 某些宿主会改写组合串
}

pub struct Modifiers {
    pub ctrl: bool, pub shift: bool, pub alt: bool, pub win: bool, pub caps: bool,
}
```

`InputEvent` 不含"拼音"「候选」这类概念。它只描述平台上发生了什么。

### 3.2 UserAction（渲染 → 行为）

```rust
pub enum UserAction {
    Candidate(CandidateAction),
    Settings(SettingsAction),
    Toolbar(ToolbarAction),
}

pub enum CandidateAction {
    Select { index: usize },
    Hover { index: Option<usize> },
    Page { delta: i32 },
    Expand,          // 展开多行
    Collapse,
}

pub enum SettingsAction {
    Open { page: Option<usize> },
    Change { key: SettingsKey, value: Value },
    Command { command: SettingsCommand },   // 导入/导出/默认值/预设
    Navigate { page: usize },
}
```

**点击用候选下标，不用像素坐标**。渲染端知道像素，语义层只需要"用户点了第几个"。这条规则让渲染实现互不干扰。

### 3.3 Command（行为 → 平台）

```rust
pub enum Command {
    Composition {
        text: String,
        caret: usize,
        segments: Vec<CompositionSegment>,  // 每个音节的起止，供宿主下划线
        style: CompositionStyle,
    },
    Commit { text: String, cursor_after: usize },
    Candidates(Visibility),
    Mode { ascii: bool, traditional: bool, fullwidth: bool },
    Notify { level: Level, message: String },
    Focus { target: FocusTarget },
}

pub enum Visibility {
    Show(CandidateModel),
    Update { revision: u64, patch: CandidatePatch },
    Hide,
}
```

`CandidatePatch` 是为延迟敏感场景准备的增量更新：只传变化的字段，避免整模型重传。是否启用由适配层能力声明决定。

### 3.4 Model（行为 → 渲染）

```rust
pub struct CandidateModel {
    pub revision: u64,                 // 单调递增；渲染端据此丢弃过期帧
    pub preedit: Option<Preedit>,
    pub items: Vec<CandidateItem>,
    pub page: Page,
    pub highlight: usize,
    pub layout: LayoutHint,
    pub badges: Badges,
}

pub struct CandidateItem {
    pub text: String,
    pub comment: Option<String>,
    pub label: String,                 // "1." / "①"，由行为层决定，渲染端不算
    pub kind: CandidateKind,           // Word | Sentence | Emoji | English | Symbol
}

pub struct LayoutHint {
    pub orientation: Orientation,      // Horizontal | Vertical
    pub max_visible: usize,
    pub item_width_hint: u32,
    pub anchor: Anchor,                // Caret | Fixed | Follow
}

pub struct Page { pub current: u32, pub total: u32, pub size: u32 }

pub struct Badges { pub ascii: bool, pub traditional: bool, pub fullwidth: bool }
```

`SettingsModel` 沿用当前 macOS 实现的结构（`pages / sections / rows / footer / status`），补两处：

- `Row` 增加 `key: SettingsKey`，让渲染端与配置键一一对应
- 增加 `revision`，与候选模型同一套过期丢弃机制

`ToolbarModel` 保持最小：`{ revision, mode, items: Vec<ToolbarItem>, anchor, orientation }`。

---

## 四、仓库结构

```
taishenIME/
├── core/                         # Rust workspace
│   ├── kernel/                   # L0：现有 engine 迁入
│   │   ├── pinyin/  dictionary/  context/  lm/  learning/
│   ├── contract/                 # L2：模型/事件/命令。零依赖，只许 serde
│   │   ├── candidate.rs  settings.rs  toolbar.rs
│   │   ├── event.rs      command.rs  value.rs
│   │   └── version.rs            # CONTRACT_VERSION
│   ├── behavior/                 # L1：状态机与装配
│   │   ├── input/                # 按键 → 编辑状态 → 候选请求
│   │   ├── candidate/            # 候选装配、翻页、布局计算
│   │   ├── settings/             # 设置装配、校验、预设
│   │   └── config/               # config.ini 读写（跨平台共享）
│   ├── schema/                   # 单一来源：设置项与能力的定义
│   │   └── settings.toml
│   ├── ui/                       # L4 的共享部分：NSH 组件
│   │   ├── settings_view/  candidate_view/  toolbar_view/
│   │   └── theme/
│   └── replay/                   # 录放与一致性断言（dev-only）
│       ├── recorder/  player/  assert/
├── platform/
│   ├── windows/                  # L3 + L4 原生部分
│   │   ├── adapter/              # tsf / imm32 / ipc（翻译层）
│   │   ├── render/               # D2D 候选窗、工具栏、UIA
│   │   └── host/                 # server 进程与生命周期
│   ├── macos/                    # L3 IMK + L4 NSH
│   ├── linux/                    # 规划：IBus/Fcitx + NSH
│   ├── ios/                      # 规划：KeyboardExtension + SwiftUI
│   └── android/                  # 规划：InputMethodService + Compose
├── resources/                    # 词库产物（不变）
├── tools/                        # schema 代码生成、契约检查
├── docs/
└── sessions/                     # 录制会话产出（gitignore）
```

**与现状的迁移映射**

| 现状 | 目标层 | 动作 |
|---|---|---|
| `engine/` | `core/kernel` | 直接迁入，加 crate 前缀 |
| `platform/macos/nsh/src/candidate_layout.rs` | `core/behavior/candidate` | 提升为共享，macOS 改为调用 |
| `platform/macos/nsh/src/preferences.rs` | `core/schema` | 元数据改为从 schema 生成 |
| `platform/macos/nsh/src/settings_model.rs` | `core/behavior/settings` | 平台部分（NSUserDefaults）留 macOS |
| `platform/macos/nsh/src/settings_view.rs` | `core/ui/settings_view` | 直接迁入 |
| `platform/windows/src/candidate_window.cpp` | `platform/windows/render` | 保留渲染，数据改吃 `CandidateModel` |
| `platform/windows/src/settings_*.cpp` | 逐步退场 | 设置窗改由 NSH 消费 `SettingsModel` |
| `platform/windows/include/config_reader.h` | `core/behavior/config` + schema | 结构体由 schema 校验，C++ 侧保留读端 |
| `platform/windows/src/tsf_*.cpp` | `platform/windows/adapter` | 只做事件翻译与命令执行 |

---

## 五、Schema：单一来源

设置项现在有三份定义：C++ `ImeConfig` 结构体、`config_reader.cpp` 的解析、macOS `preferences.rs` 的元数据。三份必然漂移。

统一到一份 `core/schema/settings.toml`：

```toml
[[setting]]
key         = "candidate_count"
type        = "int"
range       = [1, 20]
default     = 7
page        = "basic"
control     = "number"
i18n        = "settings.candidate_count"
apply       = "engine"          # engine | ui | restart | next_input
```

`apply` 是关键字段：它声明这个设置改动后需要走哪条生效路径。这条信息目前在三个平台各写一遍，且经常漏。

**生成的产物**

| 目标 | 文件 | 用途 |
|---|---|---|
| Rust | `core/contract/src/settings_key.rs` | 枚举 + 类型 + 范围校验 |
| C++ | `platform/windows/include/config_schema.h` | 常量表 + 默认值 + 范围 |
| 文档 | `docs/reference/settings-schema.md` | 设置项清单（人读） |
| JSON | `schema/settings.schema.json` | CI 校验与外部工具 |
| 测试 | `core/behavior/tests/schema_defaults.rs` | 默认值与范围对拍 |

**CI 检查**：`cargo run -p xtask -- gen-schema` 后 `git diff --exit-code`。生成物不一致即失败。这条规则保证"schema 改了但没重新生成"不会漏过去。

**能力位**

平台差异不允许写 `if platform == Windows`，只允许查能力位：

```rust
pub struct Capabilities {
    pub incremental_candidates: bool,   // 支持增量更新而非整模型
    pub composition_style: CompositionStyleMask,
    pub caret_rect: bool,               // 能拿到光标矩形
    pub uia: bool,                      // 有无障碍树
    pub mode_badge: bool,               // 宿主自己能显示中英状态
    pub candidate_window: CandidateWindowOwnership,  // 自绘 | 宿主 | 可选
}
```

行为层按能力位裁剪输出，不按平台名分支。新增平台时只实现能力位，不改共享层。

---

## 六、一致性管线

这是整套架构能不能成立的关键。没有它，"统一语义"只是一句口号。

### 6.1 录制

```jsonl
{"seq":0,"kind":"event","data":{"Key":{"vk":72,"mods":{"shift":false},"pressed":true}}}
{"seq":1,"kind":"command","data":{"Composition":{"text":"z","caret":1,"segments":[]}}}
{"seq":2,"kind":"command","data":{"Candidates":"Show"}}
{"seq":3,"kind":"model","data":{"revision":3,"items":[{"text":"中","label":"1."}],"page":{"current":1,"total":3,"size":7}}}
```

录制发生在真实平台（Windows 适配层 / macOS 适配层各录一份），产出 `sessions/<日期>/<用例>.jsonl`。

**录制必须包含模型**。只录 Command 不够——候选内容与顺序才是用户直接感知的东西。

### 6.2 回放

```rust
let mut harness = Harness::new(Clock::Manual, Capabilities::windows());
for record in session {
    match record {
        Event(e) => harness.feed(e),
        Command(c) => assert_eq!(harness.last_command(), c),
        Model(m) => assert_eq!(harness.last_model_normalized(), normalize(m)),
    }
}
```

三条硬要求：

1. **时钟注入**：所有与时间相关的逻辑（长按 Shift 切中英、连击判定、定时提交）必须走 `Clock` trait。否则回放必然抖动。
2. **规范化比较**：模型序列化成字段有序、浮点定精度的 JSON 再比。不允许比较内存结构。
3. **失败给上下文**：不一致时输出差异点 + 前后 5 条记录 + 当前编辑状态。否则回放失败等于没失败。

### 6.3 跨平台一致性

同一份 session 在三个平台的行为层跑：

```powershell
cargo test -p behavior --test replay -- --session sessions/2026-12-05/*.jsonl
```

断言：Command 序列与 Model 序列逐条相同。平台适配层的能力差异通过 `Capabilities` 声明，行为层据此调整的输出也算在断言范围内（即：同一能力集下必须完全一致）。

**这一步是整个架构的价值兑现点**。做不到，说明行为层还有平台分支。

### 6.4 渲染一致性（结构比对，不是像素）

渲染端导出布局树：

```json
{"role":"candidate_window","rect":[0,0,240,40],"children":[
  {"role":"item","index":0,"rect":[0,0,60,40],"text":"中"},
  {"role":"item","index":1,"rect":[60,0,120,40],"text":"国"}]}
```

比对规则：

- 结构必须相同（元素层级、顺序、角色）
- 相对位置允许 ±2 px
- 文本内容必须完全相同
- 不做像素 diff（字体栅格化差异不可避免）

这条管线能在 Windows D2D 与 macOS NSH 两个完全不同的渲染栈之间，验证"同模型同布局"。

---

## 七、构建与发布管线

### 7.1 Workspace

```
cargo build --release -p kernel -p behavior -p contract
cargo build --release -p platform-windows-adapter
```

平台 crate 用 `#[cfg(target_os)]` 隔离，非目标平台编空 crate。这样任何一台机器都能 `cargo check --workspace`，不会因为交叉平台代码缺失而跳过检查。

### 7.2 产物矩阵

| 平台 | 产物 | 最小支持 |
|---|---|---|
| Windows | `taishen_ime.dll` / `_x86` · `taishen_ime_imm32.ime` · `taishen_server.exe` · `taishen_settings.exe` | Win10 1809 |
| macOS | `TaishenIME.app` | macOS 14 |
| Linux | `taishen-linux` + IBus/Fcitx5 插件 | 待定 |
| iOS | Keyboard Extension | iOS 15 |
| Android | IME APK | API 26 |

### 7.3 版本三件套

| 版本 | 载体 | 变更规则 |
|---|---|---|
| 产品版本 | `VERSION` | 发版递增 |
| 契约版本 | `CONTRACT_VERSION` | 任何模型/事件/命令字段变更递增 |
| 词库版本 | `resources/VERSION.json` | 词库同步递增 |

适配层声明兼容区间（如 `CONTRACT 3..=5`），契约版本超出区间时启动即拒绝，不给"看起来能跑但行为错乱"的机会。这条规则从现有 `render_ipc.h` 的版本区间校验继承。

### 7.4 打包校验链

```
schema 生成检查 → contract 版本检查 → 回放测试 → 平台构建 → 产物哈希 → 安装器
```

任一步失败即中止。**回放测试排在平台构建之前**，因为它最快、最能暴露行为回归。

---

## 八、演进阶段

| 阶段 | 目标 | 门禁 |
|---|---|---|
| **S0 底座** | `contract` / `schema` / `replay` 三个 crate 落地；现有 Windows 行为录 50 个会话 | 回放逐条通过；schema 生成物与 C++ 默认值一致 |
| **S1 行为下沉** | Rust 行为层与 C++ 并行跑（影子模式），输出不一致只记日志不生效 | 影子里程碑：连续 7 天不一致率 < 0.1% |
| **S2 设置窗** | NSH 接 `SettingsModel`，九页 | 九页端到端 + 崩溃隔离 |
| **S3 候选窗** | Windows D2D 与 macOS NSH 都吃 `CandidateModel` | 跨平台候选序列与布局树一致率 100% |
| **S4 工具栏** | 接 `ToolbarModel` | 状态同步无延迟 |
| **S5 Linux** | 适配器 + NSH 渲染 | 与 Windows 回放一致 |
| **S6 移动端** | 适配器 + 原生渲染，共享模型 | 设置页与桌面同构；候选逻辑一致 |

**S1 是整个路线最险的一步**。用影子模式而不是直接替换：Rust 行为层先在旁边算，结果只比对不生效。C++ 继续担纲，直到不一致率压到阈值以下。这是大型逻辑迁移的标准手法，比"一次性切换"安全一个数量级。

**S3 是价值拐点**。做完这一步，"Windows 和 macOS 候选不一致"这类问题从根上消失，剩下的只是外观差异。

---

## 九、结构不变量

这些是 CI 要守的底线，不是建议。

| # | 不变量 | 校验方式 |
|---|---|---|
| I1 | `contract` crate 只依赖 `serde` | `cargo tree -p contract` 检查 |
| I2 | `ui` / `render` 不依赖 `kernel` | `cargo tree` 反向依赖检查 |
| I3 | 平台适配层单平台不超过 3000 行（不含渲染） | `tokei` / 行数统计脚本 |
| I4 | 行为层不含平台名分支 | `grep -r "cfg(target_os"` 只允许出现在适配层 |
| I5 | 所有时间逻辑走 `Clock` trait | 行为层禁止直接调 `Instant::now` |
| I6 | 契约字段只增不改；删字段必须升大版本 | 契约快照 diff |
| I7 | 平台间不通过文件/注册表共享状态 | 适配层禁止直接读写 `config.ini` |
| I8 | 行为变更必须先有回放用例 | PR 检查：行为层改动的 diff 必须伴随 `sessions/` 变更 |

I3 的 3000 行是防"平台层重新长出业务"的堤坝。超标不是罪，是信号——说明有逻辑该下沉。

---

## 十、与现有架构的关系

这份蓝图**不推翻** V4 进程边界（`ARCHITECT-V4.md`：薄 TSF DLL + 单一 server 进程）。

- 进程拓扑不变：DLL 薄壳 + server 承载引擎与渲染
- 变化的是 server 内部的分层：现在的"引擎 + 一堆 C++ UI 逻辑"变成"kernel + behavior + adapter + render"
- IPC 协议从"渲染帧指令"逐步变成"Command 流"，但版本区间机制保留

**兼容策略**：S0–S3 期间两套协议并存，`Capabilities` 声明走哪条。新协议稳定后再摘旧协议。

---

## 十一、反模式清单

写在这里，供后续评审对照。命中任一条即打回。

| 反模式 | 为什么错 | 正确做法 |
|---|---|---|
| 渲染端自己算候选宽度或顺序 | 语义泄漏到呈现层，跨平台必然不一致 | 行为层给 `item_width_hint` 与 `items` 顺序 |
| 适配层拼候选文本（加序号、加括号） | 同上；序号规则各平台会漂 | `CandidateItem.label` 由行为层给 |
| 共享层写 `if platform == X` | 每加一个平台就要改共享层 | 加能力位 |
| 适配层直接读 `config.ini` | 配置语义分裂，校验规则重复 | 走 `core/behavior/config` |
| 时间逻辑直接调系统时钟 | 回放无法复现 | 注入 `Clock` |
| 用截图做渲染一致性 | 字体差异导致永远失败 | 比布局树 |
| 为省事把业务判断放进渲染 | 渲染层变第二业务层 | 打回 |
| 契约里放 `impl` 方法带逻辑 | 契约层长出行为 | 打回 |

---

## 十二、第一块砖（S0 的具体落点）

S0 不写任何产品功能，只铺底座。四件事，按序做：

**S0-1 · 建 contract crate**

- 建 `core/contract/`，只依赖 `serde` + `serde_json`
- 定义 `InputEvent` / `Command` / `UserAction` / `CandidateModel` / `SettingsModel` / `ToolbarModel` / `Capabilities`
- 加 `CONTRACT_VERSION`
- 加契约快照测试（序列化结果固定，改字段必须更新快照）

**S0-2 · 建 schema 与生成器**

- `core/schema/settings.toml` 录入现有 66 个键
- `xtask gen-schema` 生成 Rust 枚举、C++ 头、文档表
- CI 加生成物 diff 检查

**S0-3 · 建 replay 骨架 + 录制 Windows**

- 适配层加录制开关（环境变量 `TAISHEN_RECORD=1`）
- 录制 50 个真实会话：纯拼音、简拼、双拼、模糊音、标点、翻页、长句、应用级英文、vim 模式、语音
- 回放断言跑通

**S0-4 · 写结构校验脚本**

- `tools/check-structure.ps1`：依赖方向、平台分支、行数上限、时间调用
- 挂进 CI

**S0 完成判据**：50 个会话回放全绿；schema 生成物与 C++ 默认值对拍通过；结构校验零违规。

S0 之后才允许动任何产品代码。

---

## 附：文档关系

| 文档 | 关系 |
|---|---|
| [ARCHITECT.md](ARCHITECT.md) | 当前架构骨架 |
| [ARCHITECT-V4.md](ARCHITECT-V4.md) | 进程边界（本蓝图不改它） |
| [modules/nsh-settings-pilot/DESIGN.md](modules/nsh-settings-pilot/DESIGN.md) | 设置窗试点（本蓝图的第一步落地） |
| [modules/nsh-settings-pilot/PLAN.md](modules/nsh-settings-pilot/PLAN.md) | 设置窗实施计划 |
| [business-flow.md](business-flow.md) | 现有数据流（S1 后逐步由 behavior 层接管） |


