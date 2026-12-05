﻿# 泰深输入法 — 全平台工程管线架构（v1.1）

> **定位**：远景架构蓝图，不是当前实现说明。当前实现见 [ARCHITECT-V4.md](ARCHITECT-V4.md)。
> **前提**：AI 辅助开发让"写代码"不再是瓶颈，瓶颈变成**结构是否允许生长**。
> **核心命题**：统一语义，放开渲染。
> **独立评审**：[ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md](reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md)
> **状态**：v1.1 · 2026-12-05

---

## 〇、v1.1 修订记录

v1.0 经独立评审判定为「半人类架构：骨架是结构，路线图是安慰」。v1.1 采纳其中四条结构性修正，并承认一处诊断错误。

| # | v1.0 的问题 | v1.1 的修正 |
|---|---|---|
| R1 | **诊断错位**：把"已共享的"当成"待建的" | 引擎早就是唯一语义源（`engine/src/lib.rs:1570` 的 `process_key` 被 Win/Mac 同时调用）。真正重复的是**适配层的内容决策**（标点全角化、配对符号、数字小数点、vim 判定）。v1.1 把它列为头号问题 |
| R2 | **布局进语义层** | `candidate_layout.rs:219` 依赖字体度量闭包；`candidate_layout.rs:338-342` 让数字键映射取决于换行位置。v1.1 把布局拆成「语义网格 + 渲染几何」两段 |
| R3 | **契约装 Windows 方言** | `InputEvent` 的 `vk/scan/win` 换成 `SemanticEvent`；平台键码只存在于 `keymap` 数据表 |
| R4 | **内核被当作不变底座** | 内核必须变：`Engine` 从可变单体拆成「纯查询 kernel + 可序列化 State + 纯函数 reduce」。这是 v1.1 最大的结构变化 |

**承认的错误**：v1.0 说"L0 Kernel 无依赖、无需改动"。这条是假的，也是整份蓝图最像人类架构的地方——把一个正在演进的子系统默认成已完成的底座。

---

## 一、设计公理

公理要满足一个检验：**违反它，会得到一个能编译、能运行、能通过现有测试，但语义错误的系统。** 按这个标准，只有三条够格。

**A1 · 输出由共享层唯一决定**

同一初始状态、同一串语义事件，必须产出同一串候选、同一串上屏文本。凡是影响"输出什么文本"的逻辑，必须在共享层。呈现可以不同，语义不能不同（这是推论，不是独立公理）。

**A2 · 语义不得依赖度量**

字体宽度、DPI、屏幕尺寸、换行位置，一律不得进入确定性计算的输入。度量属于终端的单向投影，只影响画在哪，不影响画什么。

**A3 · 适配层只做翻译，不改变文本输出**

"翻译"的判据是：这一步是否改变了输出文本。改变文本的，属于语义，必须下沉。

以下不是公理，是流程纪律：契约先于实现、用例先于修复。它不能由结构推导，只能由人守。放在公理位置会让后面的推导丧失严格性（v1.0 的错误）。

---

## 二、结构

### 2.1 概念层（七层）

```
┌──────────────────────────────────────────────────────────────┐
│ L5  Product      设置 · 皮肤 · 语音 · 同步 · 更新              │
├──────────────────────────────────────────────────────────────┤
│ L4  Renderer     GridSpec + 真实度量 → 像素                    │
│                  D2D · NSH · SwiftUI · Compose                 │
├──────────────────────────────────────────────────────────────┤
│ L3  Adapter      原生事件 → SemanticEvent                     │
│                  Effect → 平台调用                             │
│                  TSF · IMM32 · IMK · IBus · IME · KBE         │
├──────────────────────────────────────────────────────────────┤
│ L2  Contract     SemanticEvent · PresentationFact · Command   │
│                  CandidateModel · GridSpec · KeyIntent        │
├──────────────────────────────────────────────────────────────┤
│ L1  Assemble     候选 stage 管线（纯函数）                     │
│     Scope        网格约束（无 measure）                        │
├──────────────────────────────────────────────────────────────┤
│ L0b State        可序列化状态 + reduce(State, Event) → Effects │
├──────────────────────────────────────────────────────────────┤
│ L0a Kernel       纯查询：切分 · 词典 · 排序 · LM · 学习记录    │
└──────────────────────────────────────────────────────────────┘
```

与 v1.0 的三处结构差异：

1. **L0 拆成两层**。`kernel` 是纯查询（无状态）；`state` 是可序列化的状态与纯函数 reducer。v1.0 把两者混在 `Engine` 一个可变 struct 里，副作用（`record_domain_hit`、`learn`）直接长在 `select_candidate` 内部（`engine/src/lib.rs:2052` 起），状态因此不可快照、不可回放。
2. **布局从 L1 移出**。L1 只产出 `GridSpec`（槽位、编号、截断标志），L4 用真实字体度量求几何。
3. **L1 拆成 assemble 与 scope**。候选装配是流水线，网格是另一件事，混在一起会让 stage 顺序变成隐式依赖。

### 2.2 crate 视图（用于落地）

```
crates/
  contract/    纯数据 + 纯函数判据（serde）；event / fact / intent / keymap / verdict / command / model / grid / version
  kernel/      纯查询：query(&dict, &Normalized, &QueryCtx) -> Vec<Candidate>；不含 State
  state/       state.rs（Serialize + Deserialize）+ reduce.rs：fn reduce(&State, SemanticEvent) -> (State, Vec<Effect>)
  assemble/    stages/*.rs（每 stage 纯函数）+ pipeline.rs（显式 stage 列表与依赖声明）
  scope/       fn grid(&State, &CandidateView, &DisplayBudget) -> GridSpec；不含 measure
  keymap/      数据：pc-us / pc-jis / mac-us / android / ios 五份 toml → 生成常量表
  punctuation/ 数据：table.toml，(key, shift) → 输出，五平台共享一份
  platform/    win-tsf  win-imm32  mac-imk  linux-ibus  linux-fcitx  android-ime  ios-kbd
  render/      win-d2d  mac-nsh  linux-nsh  android-compose  ios-swiftui
  trace/       全链路 span（开发期全量，生产期采样）
  corpus/      回放语料
```

### 2.3 依赖规则（CI 强制）

| 层 | 允许依赖 | 禁止依赖 |
|---|---|---|
| `kernel` | 基础库、存储 | `state`、任何上层 |
| `state` | `kernel`、`contract` | 平台层、渲染层 |
| `assemble` | `kernel`、`contract`、`state` | 平台层、渲染层 |
| `scope` | `contract`、`state` | 渲染库、任何字体/图形 crate |
| `contract` | 仅 `serde` | 其他一切 |
| `platform-*` | `contract`、`state`、`assemble`、`scope`、平台 SDK | 渲染层 |
| `render-*` | `contract`（含 `GridSpec`）、渲染库 | `kernel`、`state`、`assemble`、平台层 |
| `trace` | `contract` | 业务层 |
| `product-*` | `contract`、配置读写 | 平台层、渲染层 |

三条硬结构，比 v1.0 的六层更具体：

**H1 · `contract` 不出现平台键码常量，也不出现像素。**
**H2 · `kernel` 不出现 `State`。** 内核是纯查询函数，不知道用户在打什么。
**H3 · `scope` 不出现 `measure`。** 网格是语义，几何是渲染。

v1.0 允许 `L3 Adapter` 依赖 `L0 Kernel`，这是业务回流适配层的合法通道，v1.1 已删除。同理删除 `L5 → L0 只读`。

**关于 kernel 的平台分支**：v1.0 写"L0 无依赖"是不成立的——`engine/src/log.rs`、`engine/src/mapped.rs` 里有 `#[cfg(windows)]`，日志落盘路径与映射刷新语义本来就不同。v1.1 改为：**kernel 允许平台分支，但不许依赖上层**。把不可能成立的条件写成不变量，结果是人去藏分支。

---

## 三、两条输入通道

v1.0 把"影响确定性"的输入（按键）和"不影响确定性"的输入（光标矩形）塞进同一个 `InputEvent`，是分类错误。后果是回放必须先做投影，而投影规则无人定义。

v1.1 从类型上分开。

### 3.1 通道 A · SemanticEvent（进入确定性函数）

```rust
pub enum SemanticEvent {
    Insert { ch: char, caps: CapsMode },   // 字符已由 keymap 决定
    Delete { unit: DelUnit },              // Char | Syllable | Segment
    Move   { dir: Dir, unit: MoveUnit },   // Char | Syllable | Token
    Select { at: SelectAt },               // Number(u8) | Offset(i32) | Edge(RowEdge)
    Toggle { what: Toggle },               // Ascii | Traditional | FullWidth | Punct
    Commit { how: CommitHow },             // Candidate | Preedit | Raw
    Cancel,
    Focus  { gained: bool },               // 只影响清理，不影响文本
    Tick   { at_ms: u64 },                 // 注入时钟，禁止 Instant::now
}
```

这是确定性函数的全部输入。类型里没有任何平台键码、没有任何像素、没有任何时间源。

### 3.2 通道 B · PresentationFact（只影响摆放）

```rust
pub struct PresentationFact {
    pub caret: CaretRect,          // 光标矩形
    pub screen: ScreenBox,         // 可用屏幕区域
    pub dpi_scale: f32,
    pub host_writes_preedit: bool, // 宿主是否自己渲染组合串
}
```

它不进入 `reduce`，只进入 `scope::grid` 与渲染层。类型上分开，不靠注释分开。

### 3.3 KeyIntent 与 keymap

平台层不认识 `VK_*`，只查表：

```rust
// 生成物，来自 keymap/*.toml
pub fn intent_for(layout: LayoutId, code: u32, mods: Mods, caps: CapsMode) -> Option<KeyIntent>;

pub enum KeyIntent {
    Char(char),            // 已含全角化、配对符号的最终字符
    Backspace, Delete, MoveLeft, MoveRight,
    PagePrev, PageNext, SelectDigit(u8),
    ToggleAscii, ToggleTraditional, ToggleFullWidth, TogglePunct,
    CommitRaw, Cancel, VimEscape,
}
```

**平台键码只活在生成表里，不进契约。** Windows 的 `VK_*`、macOS 的 `0x31`、Android 的 `KEYCODE_*` 都是 keymap 的输入，不是 `SemanticEvent` 的字段。

### 3.4 Verdict（吞键判定，纯函数）

```rust
pub enum Verdict { Eat, Pass }
pub fn eat(intent: &KeyIntent, phase: Phase, state: &StateView) -> Verdict;
```

放 `contract`，纯函数、无 IO。这是"这个键要不要吞"的唯一实现，替代今天的两份：`platform/windows/src/tsf_keyevent.cpp:285` 的 `EvalEngineKeyEat` 与 `platform/macos/nsh/src/input_routing.rs:100` 的 `taishen_composition_key`。

### 3.5 通道 C · Effect（行为 → 平台/渲染/存储）

v1.0 的 `Command` 把三件事混在一起：给宿主的调用、给渲染的模型、给存储的副作用。v1.1 拆成 `Effect`：

```rust
pub enum Effect {
    Host(HostCommand),       // 组合串、上屏、光标、模式
    Render(RenderCommand),   // 候选、工具栏、提示
    Persist(PersistCommand), // 学词、写盘、统计
    Schedule { at_ms: u64, event: SemanticEvent },  // 延时事件（连击、长按）
}
```

**关键变化**：副作用从 reducer 内部流出，变成返回值。今天 `select_candidate()`（`engine/src/lib.rs:2052`）在返回候选的同时调 `learn()` 和 `record_domain_hit()`，`State` 因此不是值。改成 `Effect::Persist` 之后，`reduce` 是纯函数，`State` 可快照、可回放、可迁移。

### 3.6 通道 D · Model（行为 → 渲染）

```rust
pub struct CandidateModel {
    pub revision: u64,               // 单调递增，渲染端据此丢过期帧
    pub preedit: Option<Preedit>,
    pub items: Vec<CandidateItem>,
    pub page: Page,
    pub highlight: usize,
    pub grid: GridSpec,              // 取代 v1.0 的 LayoutHint
    pub badges: Badges,
}

pub struct CandidateItem {
    pub text: String,
    pub comment: Option<String>,
    pub label: String,               // "1." / "①"，行为层决定，渲染端不算
    pub kind: CandidateKind,
}

pub struct GridSpec {
    pub orientation: Orientation,
    pub slots_per_row: u8,
    pub max_rows: u8,
    pub max_visible: usize,
    pub expanded: bool,
    pub numbered: Range<usize>,      // 数字键选谁：语义决定
    pub slots: Vec<Slot>,            // index / label / truncated
}

pub struct Slot { pub index: usize, pub label: String, pub truncated: bool }
```

**`GridSpec` 是 A2 公理的结构解**。`numbered` 与 `slots` 在 L1 定死，L4 只能照着摆、只能决定像素坐标：

- 按「3」选谁 → 由 `numbered` 决定，与字体宽度无关
- 换行在哪 → 由 `slots_per_row` 决定，与度量无关
- 长候选是否截断 → 由 `Slot.truncated` 决定，截断策略是语义决策

v1.0 的 `item_width_hint` 删除：它是 L1 对度量的猜测，而真实宽度是渲染端测出来的，两者不可能同时是权威。

`SettingsModel` 保留 v1.0 结构，补两处：`Row` 增加 `key: SettingsKey`；整体增加 `revision`。

`ToolbarModel` 保持最小：`{ revision, mode, items, anchor, orientation }`。

### 3.7 能力位

平台差异不写 `if platform == X`，只查能力位：

```rust
pub struct Capabilities {
    pub incremental_candidates: bool,   // 支持增量更新而非整模型
    pub composition_style: CompositionStyleMask,
    pub caret_rect: bool,               // 能拿到光标矩形
    pub uia: bool,                      // 有无障碍树
    pub mode_badge: bool,               // 宿主自己能显示中英状态
    pub candidate_window: CandidateWindowOwnership,  // 自绘 | 宿主 | 可选
    pub layout: LayoutId,               // 键盘布局，用于查 keymap
}
```

`Capabilities` 是 `contract` 里的数据，不是平台层的 trait。新增平台时只填一份能力位，不改共享层。

---

## 四、目录与迁移映射

目录结构见 §2.2。这里是**现有代码往哪去**。

### 4.1 迁移映射（v1.1 补全）

| 现状 | 目标 | 动作 | 备注 |
|---|---|---|---|
| `engine/src/ffi.rs`（2705 行，108 个 `pub extern`） | `contract` + `platform` | **拆**：FFI 面收敛为 `SemanticEvent` / `Effect` 的 C ABI 编解码 | v1.0 完全漏掉，这是今天各平台真正共用的最大契约面 |
| `engine/src/lib.rs` 的 `Engine`（可变单体） | `state` + `kernel` | **拆**：纯查询下沉 `kernel`，状态与 reduce 留 `state`，副作用转 `Effect` | v1.1 最大改动 |
| `engine/src/lib.rs:1570` `process_key(ch)` | `state` | 保留字符入口，包在 `SemanticEvent::Insert` 内 | 字符入口不是问题，没有 `KeyIntent` 才是 |
| `platform/windows/src/tsf_keyevent.cpp`（1023 行） | `platform/win-tsf` + `keymap` + `punctuation` | 标点/配对/小键盘/数字小数点全部下沉为数据表 | v1.0 的最大盲区 |
| `platform/macos/nsh/src/punctuation.rs`、`input_routing.rs` | `punctuation` + `keymap` | 与 Windows 合并成一份表 | 现在同一业务两份实现 |
| `platform/macos/nsh/src/candidate_layout.rs`（466 行） | 拆成 `scope` + `render/mac-nsh` | 网格语义进 `scope`，字体度量留渲染 | `:219` 的 `measure` 是渲染资源 |
| `platform/macos/nsh/src/settings_view.rs` | `render/mac-nsh`（或共享 NSH 组件） | 直接复用 | — |
| `platform/macos/nsh/src/preferences.rs` | `contract` + `schema` | 元数据从 schema 生成 | — |
| `platform/windows/src/candidate_window.cpp` | `render/win-d2d` | 保留渲染，数据改吃 `CandidateModel` | — |
| `platform/windows/src/settings_*.cpp` | 退场 | 由 NSH 消费 `SettingsModel` | — |
| `platform/windows/include/config_reader.h` | `product` | 保留读端，写端迁到共享配置层 | — |

### 4.2 `candidate_layout.rs` 的拆法（示例）

现状：

```rust
fn layout(input: Input, measure: impl Fn(i32, &str) -> f32) -> (Size, Navigation, Model)
```

拆分后：

```rust
// scope：纯语义，无 measure
fn grid(state: &State, view: &CandidateView, budget: &DisplayBudget) -> GridSpec;

// render/mac-nsh：只做几何
fn geometry(grid: &GridSpec, measure: impl Fn(&str) -> f32) -> (Size, Vec<Rect>);
```

`DisplayBudget` 承载"最多几行、屏幕多高"这类约束，但它来自 `PresentationFact`，不进 `reduce`。

**这一步做完，"按 3 选谁"与字体宽度彻底解耦。** 现在 `candidate_layout.rs:338-342` 把 `numbered` 设成当前行的下标区间，展开后换行位置一变，同一个数字键选中的词就变。

---

## 五、Schema：单一来源

设置项今天有三份定义：C++ `ImeConfig` 结构体、`config_reader.cpp` 的解析、macOS `preferences.rs` 的元数据。三份必然漂移。

统一到 `core/schema/settings.toml`：

```toml
[[setting]]
key         = "candidate_count"
type        = "int"
range       = [1, 20]
default     = 7
page        = "basic"
control     = "number"
i18n        = "settings.candidate_count"
```

**v1.1 修正**：v1.0 在这里加了 `apply = "engine" | "ui" | "restart"`，那是行为声明，不是元数据。写进 schema 会让 schema 长出 `if`，违反它自己"契约零逻辑"的规则。`apply` 移到 `assemble` 的 effect 表：

```rust
// assemble/effects.rs
pub fn effects_for(key: SettingsKey) -> &'static [EffectTarget]; // Engine | Ui | Restart | NextInput
```

**生成的产物**

| 目标 | 文件 | 用途 |
|---|---|---|
| Rust | `contract/src/settings_key.rs` | 枚举 + 类型 + 范围校验 |
| 文档 | `docs/reference/settings-schema.md` | 设置项清单（人读） |
| JSON | `schema/settings.schema.json` | CI 校验与外部工具 |
| 测试 | `assemble/tests/schema_defaults.rs` | 默认值与范围对拍 |

**v1.1 修正**：v1.0 还生成 `platform/windows/include/config_schema.h`，但同一份文档说 Windows 设置窗要退场。给一个要退场的消费者生成头文件，是给自己造一份必须跟着变的死代码。等 C++ 设置窗真正删除后，schema 只生成 Rust 侧。

**CI 检查**：`cargo run -p xtask -- gen-schema` 后 `git diff --exit-code`。

---

## 六、一致性管线

### 6.1 录制

```jsonl
{"seq":0,"kind":"semantic","data":{"Insert":{"ch":"z","caps":"lower"}}}
{"seq":1,"kind":"effect","data":{"Host":{"Composition":{"text":"z","caret":1}}}}
{"seq":2,"kind":"model","data":{"revision":2,"items":[{"text":"中","label":"1."}],"grid":{"numbered":[0,7],"slots_per_row":7}}}
```

三条都要录：

- `SemanticEvent`：输入
- `Effect`：对外部世界的影响
- `Model`：用户实际看到的东西

只录 Effect 不够——候选内容与顺序才是用户感知的。

### 6.2 回放

```rust
let mut h = Harness::new(Clock::Manual, Capabilities::windows());
for r in session {
    match r {
        Semantic(e) => h.feed(e),
        Effect(x)   => assert_eq!(h.take_effects(), x),
        Model(m)    => assert_eq!(h.model_normalized(), normalize(m)),
    }
}
```

三条硬要求不变：时钟注入、规范化比较、失败给上下文。

### 6.3 跨平台一致性

同一份 session 在三个平台跑，断言 `Outcome` 逐条相同：

```powershell
cargo test -p state --test replay -- --corpus corpus/2026-12/*.jsonl
```

**能力差异不算不一致**：`Capabilities` 不同的平台，`Effects` 允许不同（比如宿主自己渲染组合串时不发 `Host` 组合指令），但 `Outcome`（候选序列、网格、编号、上屏文本）必须完全相同。

### 6.4 渲染一致性：改为槽位断言

v1.0 要求渲染端导出布局树。v1.1 取消这个做法，原因是它验证的是"两个渲染实现恰好算出相近的几何"，而真正需要保证的是**槽位序列一致**。

断言对象改为：

```
GridSpec.slots == 渲染端实际绘制的槽位（index / label / 顺序）
```

渲染端只需上报"我画了哪些槽位、什么顺序"，不报像素。这样 D2D 与 NSH 的字体差异不会让断言失败，而真正的一致性（谁在第几个位置）得到了验证。

---

## 七、构建与发布

### 7.1 Workspace

```
cargo build --release -p contract -p kernel -p state -p assemble -p scope
cargo build --release -p platform-win-tsf
```

平台 crate 用 `#[cfg(target_os)]` 隔离。任何机器都能 `cargo check --workspace`。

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
| 契约版本 | `CONTRACT_VERSION` | 模型/事件/命令字段变更递增 |
| 词库版本 | `resources/VERSION.json` | 词库同步递增 |

**keymap 与 punctuation 版本独立于契约版本**：改键位不升契约版本，改 `KeyIntent` 类型才升。

### 7.4 打包校验链

```
schema 生成检查 → 契约快照 → 回放测试 → 结构不变量 → 平台构建 → 产物哈希 → 安装器
```

回放排在平台构建之前，它最快且最能暴露行为回归。

---

## 八、演进

v1.0 的 S1 用"影子模式跑七天、不一致率 < 0.1%"作为门禁。v1.1 删除这个做法：**一个函数是否纯，是类型和依赖图的问题，不是跑几天的问题。** 影子模式解决的是"不敢一次切换"的心理问题，不是正确性问题。

| 阶段 | 目标 | 门禁 |
|---|---|---|
| **S0 契约与不变量** | `contract` crate 落地；四条不变量脚本进 CI | 依赖图检查零违规；契约快照稳定 |
| **S1 内核纯函数化** | `Engine` 拆成 `kernel` + `state`；`State` 可 serde 往返；副作用转 `Effect`；`Clock` 注入 | `reduce` 属性测试通过；`State` 往返后行为不变 |
| **S2 键位与标点数据化** | `keymap` + `punctuation` 表生成；Windows/macOS 各删一份实现 | 全键位穷举：每组合至多一个 `KeyIntent`；两份实现删除 |
| **S3 装配 stage 化** | 候选装配拆成显式 stage 管线 | stage 顺序与依赖声明一致；输出与现状逐条对拍 |
| **S4 网格与渲染** | `scope::grid` 产出 `GridSpec`；Windows D2D 与 macOS NSH 消费 | 跨平台槽位序列 100% 一致 |
| **S5 平台补齐** | Linux / Android / iOS 适配器 | 各自 keymap + 能力位；`Outcome` 与桌面一致 |

**S1 是最大的一次结构变化**，也是 v1.0 完全漏掉的一步。它没有"渐进"版本：`State` 要么是值，要么不是。

**S4 是价值兑现点**。做完之后，"Windows 和 macOS 候选不一致"从根上消失。

---

## 九、结构不变量（可机器证明）

v1.0 有八条，其中两条无法被检测（数字比较不会被 `grep cfg(target_os)` 抓到）。v1.1 收敛为四条，每条都能被工具判定。

| # | 不变量 | 证明方式 |
|---|---|---|
| **N1** | 确定性函数无度量输入 | `contract` / `state` / `assemble` / `scope` 的依赖图里不出现字体/图形 crate；这些 crate 中不存在宽度类型的 `f32` 字段 |
| **N2** | 语义无平台词汇 | `contract` 源码不出现 `vk` / `scan` / `keycode` / `win` / `cmd`（编译期禁用标识符 + grep，两者同时） |
| **N3** | 同一 `(keymap, State, 事件序列)` 产出同一 `Outcome` | 属性测试：随机事件序列 × 全部 keymap，断言 `reduce` 纯函数（同输入同输出、无 IO） |
| **N4** | 状态可往返 | `serde_json::from_str(to_string(&s)) == s`，且往返后 `reduce` 继续产出相同 `Outcome` |

补充三条工程约束（不是不变量，但同样进 CI）：

| # | 约束 | 校验 |
|---|---|---|
| C1 | 平台适配层单平台 ≤ 3000 行（不含渲染） | 行数统计脚本 |
| C2 | `contract` 只依赖 `serde` | `cargo tree -p contract` |
| C3 | 平台间不通过文件/注册表共享状态 | 适配层禁止直接读写 `config.ini` |

N3 与 N4 合起来就是"回放"的全部内容，不需要阶段、不需要影子、不需要阈值。

---

## 十、与现有架构的关系

这份蓝图**不推翻** V4 进程边界（`ARCHITECT-V4.md`：薄 TSF DLL + 单一 server 进程）。

- 进程拓扑不变：DLL 薄壳 + server 承载引擎与渲染
- 变化的是 server 内部：从"引擎 + 一堆 C++ UI 逻辑"变成"kernel + state + assemble + scope + adapter + render"
- IPC 协议从"渲染帧指令"逐步变成 `Effect` 流，版本区间机制保留

**兼容策略**：开发分支一次到位；发布保留一个版本的协议兼容窗口（不是因为架构需要，是因为用户机器上有存量版本）。

---

## 十一、反模式清单

| 反模式 | 为什么错 | 正确做法 |
|---|---|---|
| 渲染端自己算候选顺序或数字键映射 | 语义泄漏到呈现层，跨平台必然不一致 | `GridSpec.numbered` 与 `items` 顺序由 L1 给 |
| 适配层决定输出文本（全角标点、配对符号、数字小数点） | 同一决策多份实现，键空间还不同 | `punctuation` 数据表 + `keymap` 生成 |
| 共享层写 `if platform == X` | 每加一个平台就要改共享层 | 能力位 |
| 语义层接收字体度量 | 换字号换机器就换选词结果 | `GridSpec` 只给槽位，几何留给渲染 |
| reducer 内部直接写盘/学词 | `State` 不是值，不可快照不可回放 | `Effect::Persist` |
| 时间逻辑直接调系统时钟 | 回放无法复现 | `SemanticEvent::Tick` |
| 用截图做渲染一致性 | 字体差异导致永远失败 | 槽位断言 |
| 契约里放带逻辑的 `impl` | 契约层长出行为 | 打回 |
| 给即将退场的消费者生成代码 | 造一份必须跟着变的死代码 | 等退场后再生成 |

---

## 十二、第一块砖

S0 不写产品功能，只铺底座。三件事：

**S0-1 · 建 `contract` crate**

- 只依赖 `serde` + `serde_json`
- 定义 `SemanticEvent` / `PresentationFact` / `KeyIntent` / `Verdict` / `Effect` / `CandidateModel` / `GridSpec` / `SettingsModel` / `ToolbarModel` / `Capabilities`
- 加 `CONTRACT_VERSION` 与契约快照测试

**S0-2 · 建不变量脚本**

- `tools/check-structure.ps1`：N1 依赖图、N2 禁用标识符、C1 行数、C2 依赖集、C3 配置访问
- 挂进 CI，先全部红，再看它一条条转绿

**S0-3 · 录 50 个真实会话**

- 适配层加录制开关（`TAISHEN_RECORD=1`）
- 覆盖：纯拼音、简拼、双拼、模糊音、标点、翻页、展开候选、长句、应用级英文、vim
- 录的是 `SemanticEvent`（若键位表还没做，先录 `(code, mods, caps)` 再离线转换）

**S0 完成判据**：契约快照稳定；N2 在 `contract` 上零违规；50 个会话可被解析与重放（此时断言允许只比对 `SemanticEvent` 回放一致性）。

S0 之后进入 S1，动内核。

---

## 附：文档关系

| 文档 | 关系 |
|---|---|
| [ARCHITECT.md](ARCHITECT.md) | 当前架构骨架 |
| [ARCHITECT-V4.md](ARCHITECT-V4.md) | 进程边界（本蓝图不改它） |
| [reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md](reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md) | 独立评审，v1.1 的修正来源 |
| [modules/nsh-settings-pilot/DESIGN.md](modules/nsh-settings-pilot/DESIGN.md) | 设置窗试点（本蓝图的第一块落地） |
| [modules/nsh-settings-pilot/PLAN.md](modules/nsh-settings-pilot/PLAN.md) | 设置窗实施计划 |
| [business-flow.md](business-flow.md) | 现有数据流（S1 后由 state/assemble 接管） |

### v1.0 → v1.1 结构差异速查

| 维度 | v1.0 | v1.1 |
|---|---|---|
| 层数 | 6 层（L0 单层） | 7 层（L0 拆 kernel + state） |
| 确定性输入 | `InputEvent`（含 vk/scan/win + Caret 混在一起） | `SemanticEvent` 与 `PresentationFact` 分离 |
| 布局归属 | L1（需要字体度量） | `scope` 出 `GridSpec`，几何归 L4 |
| 候选模型 | `LayoutHint.item_width_hint` | `GridSpec.numbered/slots` |
| 副作用 | 长在 reducer 内部 | `Effect` 返回值 |
| 时钟 | `Clock` trait 建议 | `SemanticEvent::Tick` 强制 |
| 键位 | 平台层各写一份 | `keymap` 数据表生成 |
| 不变量 | 8 条（2 条不可检测） | 4 条可机器证明 + 3 条工程约束 |
| 迁移方式 | 影子模式跑七天 | 类型与依赖图证明纯度 |
| 渲染一致性 | 布局树比对 | 槽位断言 |



