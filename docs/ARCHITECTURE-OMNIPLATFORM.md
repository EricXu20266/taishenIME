﻿# 泰深输入法 — 全平台工程管线架构（v1.3）

> **定位**：远景架构蓝图，不是当前实现说明。当前实现见 [ARCHITECT-V4.md](ARCHITECT-V4.md)。
> **前提**：AI 辅助开发让"写代码"不再是瓶颈，瓶颈变成**结构是否允许生长**。
> **核心命题**：统一语义，放开渲染。
> **独立评审**：[评审一](reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md) · [评审二](reviews/architecture_omniplatform_review2_2026_12_05.md) · [评审三](reviews/architecture_omniplatform_review3_2026_12_06.md)
> **状态**：v1.3 · 2026-12-06

---

## 〇、修订记录

### v1.2 → v1.3（评审三）

评审三换了一个问法：不问"结构是否干净"，问"输入法在数学上是什么"。答案是**噪声信道解码器**。v1.3 吸收它指出的六个确定性缺陷，并把三个待验证设计写成可执行的验证清单（§10）。

| # | v1.2 的问题 | v1.3 的修正 |
|---|---|---|
| R12 | **F1 `classify` 只在编译期同源** | v1.2 让 classify 静态链接进 DLL，同时承认热升级无法卸载 DLL——混跑窗口里吞键用旧版、状态转移用新版，双脑分裂原样保留。改为：DLL 只放冻结解释器，语义作为数据（图）下发 |
| R13 | **F2 classify 需要 `EditState`，状态来源未定义** | `EditState` 在 runtime 的 SessionMap，runtime 在另一进程。DLL 要么自维护镜像（= 今天的 `RemoteEngineMirror`），要么每次 IPC。改为：`StepOutput` 带 `next_state` + `state_hash` 单向推送，DLL 只缓存 |
| R14 | **F3 `size_of ≤ 2048` 量不到堆溢出** | `SmallVec` 超内联容量后数据在堆上，断言永远通过。改为 `heapless::Vec` 定容 + 编码后长度断言 |
| R15 | **F4 `HostTransaction` 单位未定义** | `delete_before_caret: u16` 在 TSF 是 UTF-16 code unit、iOS 是字素簇，emoji 上行为不同。改为协议层统一字素簇，适配器换算 |
| R16 | **F5 浮点导致跨平台排序不一致** | `neural_lm.rs` 10 处 / `dictionary/mod.rs` 9 处 / `sentence.rs` 4 处 `ln/exp/powf`，不同平台末几位不同 → 接近的候选会翻转排序。改为定点对数概率 `LogProb = i32`（1/1024 nat） |
| R17 | **F6 `InputEvent` 方言与冗余** | 删 `Phase`（Test 阶段本就是 classify）；删 `VoiceStream`（统一走 `LatticeInput`）；`TouchCluster`（预量化成 4 字母，丢掉触点位置）→ `Touch { x, y, layout }` |
| R18 | **D4/D5/D6/D8 未纳入** | 内容寻址确定性（`Provenance`）、反事实回放门禁、语料反演生成考题、Kani 有界证明，写入 §10 与路线图 |
| R19 | **D1/D3/D7 无验证计划** | WFST 图规模、投机执行耗电、反射锁定的产品风险，写成可执行的验证清单（§10），不空转 |

### v1.0 → v1.1（评审一）

| # | v1.0 的问题 | v1.1 的修正 |
|---|---|---|
| R1 | **诊断错位**：把"已共享的"当成"待建的" | 引擎早就是唯一语义源（`engine/src/lib.rs:1570` 的 `process_key` 被 Win/Mac 同时调用）。真正重复的是**适配层的内容决策** |
| R2 | **布局进语义层** | `candidate_layout.rs:219` 依赖字体度量闭包；`:338-342` 让数字键映射取决于换行位置 |
| R3 | **契约装 Windows 方言** | `vk/scan/win` 换成 `SemanticEvent`，平台键码只存在于 `keymap` 数据表 |
| R4 | **内核被当作不变底座** | `Engine` 拆成"纯查询 + 状态 + reduce" |

### v1.1 → v1.2（评审二）

评审二比评审一更锋利，判定仍是「半人类架构」，但找出了 v1.1 没看到的五个硬伤，其中两个是致命的。

| # | v1.1 的问题 | v1.2 的修正 |
|---|---|---|
| R5 | **`EditState` 与 `UserMemory` 没拆开（致命）**：v1.1 说"State 可 serde 往返"，却没定义 State 的边界。现有 `Engine` 里装着 `phrase_map`、`context_map`、`context_prior`、`pin_words`——几十万到百万级用户记忆。塞进值返回的 State，单次按键深拷贝就击穿 16ms，iOS 48MB 红线上直接 Jetsam | `EditState` ≤ 2KB（会话级瞬时态）；`UserMemory` 是只读视图 + `MemoryDelta` 异步落盘。见 §3.8 |
| R6 | **`GridSpec` 用二维网格解度量依赖（致命）**：`slots_per_row: 7` 是盲猜——宽屏留白，窄屏或大字号下候选被截成两个字。二维网格本身就需要宽度 | `GridSpec` 收敛为一维逻辑页 + 页内数字绑定 `digit_slots`。**彻底放弃对二维折行与截断的管辖权**，那归渲染端。见 §3.6 |
| R7 | **`Verdict::eat` 放进 protocol 是自己打脸**：protocol 的规则是零逻辑，且 `eat` 与 `step` 分成两个函数必然漂移 | 移入 `core::classify`，与 `step` 共用同一状态机的无副作用试算。见 §3.4 |
| R8 | **`punctuation` 被当成无状态表**：引号奇偶翻转、数字后小数点保半角、配对符号光标左移都是有状态逻辑；且 Windows 已有 10 对配对符、macOS 只有 6 对 | 改为 Mealy 有限状态机（`punct_fst.toml`），编译期穷举校验后生成转移表。见 §5.2 |
| R9 | **平台适配层依赖 4 个业务 crate，编排泄漏**：7 个适配器各写一遍"reduce → assemble → grid" | 平台只依赖 `runtime` 的单一 Facade；`core` 内部模块不对外暴露。见 §2.3 |
| R10 | **`Effect::Host` 是松散命令流**：成对标点上屏 + 清组合串 + 光标左移若发三条独立命令，在 TSF 异步编辑会话中会与下一次按键交错 | 改为 `HostTransaction` 原子事务，单次编辑会话回调内执行完毕。见 §3.5 |
| R11 | **N3 靠属性测试证明"无 IO"，证明不了** | `core` 启用 `#![no_std] + alloc`，编译器充当守门员；属性测试只负责确定性。见 §9 |

**v1.2 保留 v1.1 的两处判断，不采纳评审二的两个主张**，理由写在各节：

- 六阶段演进保留（不是为安抚人手，是为用户机器上的在线升级）。但「输出与现状逐条对拍」改为「`exam-cases.tsv` 意图基线不退化」。
- 桌面候选窗暂不强制统一到 NSH。这取决于 `taishen-runtime` 是否落成 Rust daemon——它把"server 改语言"从探针变成主干，属于独立决策。见 §10。

---

## 一、设计公理

公理要满足一个检验：**违反它，会得到一个能编译、能运行、能通过现有测试，但语义错误的系统。**

**A1 · 输出由共享层唯一决定**

同一初始状态、同一串语义事件，必须产出同一串候选、同一串上屏文本。呈现可以不同，语义不能不同（这是推论，不是独立公理）。

**A2 · 语义不得依赖度量**

字体宽度、DPI、屏幕尺寸、换行位置，一律不得进入确定性计算的输入。度量属于终端的单向投影，只影响画在哪，不影响画什么。

**A3 · 适配层只做翻译，不改变文本输出**

"翻译"的判据是：这一步是否改变了输出文本。改变文本的，属于语义，必须下沉。

**关于"契约先于实现"**：v1.1 把它降级为"只能由人守的流程纪律"。评审二正确指出，在 AI 架构里它不是纪律，而是**编译期代码生成的唯一源头**——schema 不生成，`contract` 就编不过。v1.2 把它从公理移到 §5 的机制里，不再靠人守。

---

## 二、结构

### 2.1 概念分层（七层，用于判断职责归属）

这是**判断工具**，不是 crate 边界。任何一条逻辑落在哪一层，用这张图定位。

```
┌──────────────────────────────────────────────────────────────┐
│ L5  Presentation  renderers + product（设置/皮肤/语音/同步）    │
├──────────────────────────────────────────────────────────────┤
│ L4  Host          adapters（TSF/IMM32/IMK/IBus/IME/KBE）      │
│                   + runtime（会话托管、IPC、UserMemory WAL）   │
├──────────────────────────────────────────────────────────────┤
│ L3  Core          唯一确定性内核                              │
│                   fst（标点/配对状态机）· codec（输入→音节格）  │
│                   pipeline（召回→打分→过滤）· fsm（classify/step）│
├──────────────────────────────────────────────────────────────┤
│ L2  Protocol      纯数据契约（no_std，仅 serde，零逻辑）       │
├──────────────────────────────────────────────────────────────┤
│ L1  Knowledge     dict：只读 LexiconSnapshot（mmap / 裁剪包）  │
├──────────────────────────────────────────────────────────────┤
│ L0  Assets        schema：编译期唯一真源（无运行时代码）        │
└──────────────────────────────────────────────────────────────┘
```

### 2.2 crate 六件套（落地边界）

评审二指出 v1.1 的 11 个 crate 会让编排逻辑在适配层重复。v1.2 收敛到六个核心 crate：

```
crates/
  schema/     声明式资产，无运行时代码
              settings.toml · protocol.toml · keymaps/{win,mac,linux,android,ios}.toml
              punct_fst.toml · ranking_weights.toml
              → xtask codegen 生成 Rust/C++ 的强类型契约、查表自动机、校验器

  protocol/   零逻辑纯数据契约，`#![no_std]`，仅 serde
              InputEvent · EditState · PresentationModel · HostTransaction
              MemoryDelta · Capabilities · GridSpec · KeyIntent

  dict/       只读知识层，`LexiconSnapshot` trait
              mmap 实现（桌面）· 裁剪/量化实现（移动端 48MB 预算）
              硬不变量：无会话态、无写入方法、无时钟调用

  core/       `#![no_std] + alloc` 唯一确定性内核，对外只暴露两个函数
              内部封闭：fst · codec · pipeline · fsm
              classify(&Config, &EditState, &InputEvent) -> KeyVerdict
              step(&dyn LexiconSnapshot, &dyn MemoryView, &Config,
                   &EditState, &InputEvent) -> StepOutput

  runtime/    宿主运行时：SessionMap<EditState> · UserMemory + WAL
              定时器轮 · 追踪采集 · IPC server（桌面）
              移动端进程内直调，不单独起进程

  trace/      全链路 span（开发期全量，生产期采样）
```

`platform/*` 与 `render/*` 不在核心 crate 里，它们是壳。

### 2.3 依赖规则与唯一 Facade

| crate / 层 | 允许依赖 | 禁止依赖 |
|---|---|---|
| `schema` | 无（纯数据 + 生成器） | 运行时代码 |
| `protocol` | 仅 `serde`（`no_std`） | 其他一切 |
| `dict` | `protocol`、存储/映射库 | `core`、`runtime`、平台层 |
| `core` | `protocol`、`dict`、`alloc` | `std` 的 fs/time/net/thread、平台层、渲染层 |
| `runtime` | `protocol`、`core`、`dict`、平台 SDK | 渲染层 |
| `platform-*` | `protocol`、`runtime` 客户端、平台 SDK | `dict`、`core::pipeline`、`core::codec`、渲染层 |
| `render-*` | `protocol`（含 `GridSpec`）、渲染库 | `dict`、`core`（全部）、`runtime` |

**唯一 Facade 规则（v1.2 新增，回应 R9）**

`core` 内部四个模块（`fst` / `codec` / `pipeline` / `fsm`）**不对平台层暴露独立入口**。平台适配器只能通过两条路径接触语义：

1. 本地 `core::classify`（零词库、微秒级，供 TSF `OnTestKeyDown` / IMM32 `ImeProcessKey` 预判）
2. `runtime` 的 `step` 客户端（一次调用返回 `StepOutput`）

不允许"平台层先调 pipeline 再调 fsm 再调 grid"这种编排。编排只在 `runtime` 里写一次。

**三条硬结构**

- **H1 · `protocol` 不出现平台键码常量，也不出现像素。**
- **H2 · `dict` 不出现 `EditState`。** 词库不知道用户在打什么。
- **H3 · `core` 不出现 `measure`。** 度量是渲染资源。

**关于 `dict` 的平台分支**：`engine/src/log.rs`、`engine/src/mapped.rs` 里有 `#[cfg(windows)]`，日志落盘与映射刷新语义本来就不同。v1.2 明确：**`dict` 允许平台分支，`core` 不允许**。把不可能成立的条件写成不变量，结果是人去藏分支。

---

## 三、输入、输出与状态契约

### 3.1 InputEvent（平台 → 语义）

```rust
#[non_exhaustive]
pub enum InputEvent {
    // ── 桌面 ──
    Key { intent: KeyIntent },                 // v1.3：删 Phase，Test 阶段即 classify
    // ── 移动端 ──
    Touch { x: u16, y: u16, layout: LayoutId },// v1.3：规范布局坐标，不再预量化成字母
    PreeditTap { grapheme_index: u16 },        // 点击组合串定位光标（字素簇下标）
    CandidateOp { index: usize, op: CandidateOpKind }, // Click | Pin | Demote | Delete
    // ── 共用 ──
    LatticeInput(InputLattice),                // 全拼/双拼/T9/语音统一走格，v1.3 删 VoiceStream
    SurroundingSync { before: String, after: String },
    ContextUpdate(ContextSignal),
    Focus { gained: bool, process: ProcessId },
    Tick { at_ms: u64 },                       // 注入时钟，禁止 Instant::now
}
```

`InputEvent` 不含"拼音""候选"这类概念，也不含平台键码——`KeyIntent` 已经在 `keymap` 里翻译完成。

**v1.3 的三处删除理由（F6）**

- 删 `Phase`：TSF 的 `TestKeyDown` 本就该调 `classify`，`Commit` 阶段直接调 `step`。把协议方言写进契约，等于让所有平台背负 Windows 的两阶段模型。
- 删 `VoiceStream { text }`：把语音压成纯文本会丢掉置信度与备选音节。统一走 `LatticeInput`，语音只是一个带概率的格。
- `TouchCluster` → `Touch { x, y, layout }`：在适配器里预先把触点量化成 4 个字母，丢掉的是触点位置这个最关键的信息。按键似然应该交给信道模型算，坐标用**规范布局坐标系**（`schema/layouts/*.toml` 定义的归一化单位正方形），语义层不依赖设备度量。

**为什么现在就把移动端事件写进来**：契约版本化，后加字段要升版本；提前留字段成本近零，而做到第 4 个平台时返工整个契约层的成本极高。字段标 `#[non_exhaustive]`，适配器按 `Capabilities` 决定是否产生。

### 3.2 PresentationFact（只影响摆放）

```rust
pub struct PresentationFact {
    pub caret: CaretRect,
    pub screen: ScreenBox,
    pub dpi_scale: f32,
    pub host_writes_preedit: bool,
}
```

不进入 `step`，只进入渲染层。类型上分开，不靠注释分开。

### 3.3 KeyIntent 与 keymap

平台层不认识 `VK_*`，只查表（生成物）：

```rust
pub fn intent_for(layout: LayoutId, code: u32, mods: Mods, caps: CapsMode) -> Option<KeyIntent>;

pub enum KeyIntent {
    Char(char),                 // 已含全角化、配对符号的最终字符
    Backspace, Delete, MoveLeft, MoveRight,
    PagePrev, PageNext, SelectDigit(u8),
    ToggleAscii, ToggleTraditional, ToggleFullWidth, TogglePunct,
    CommitRaw, Cancel, VimEscape,
}
```

**平台键码只活在生成表里。** Windows `VK_*`、macOS `0x31`、Android `KEYCODE_*` 都是 keymap 的输入，不进 `protocol`。

### 3.4 classify 与运行期同源（v1.3 修正 F1/F2）

v1.2 说"`classify` 静态链接进 DLL"，这是错的。Windows 热升级无法卸载已加载的 DLL（`ARCHITECT-V4.md:122-125`），覆盖安装后"旧 DLL + 新 server"混跑是常态。静态链接只做到编译期同源，运行期仍会分裂成两套：吞键判定来自旧版、状态转移来自新版。

**"同源"必须在运行期成立。** v1.3 的解法：DLL 里不放语义，放一个**冻结的极小解释器**（几十 KB），执行 server 下发编译好的图与预计算帧。

```rust
// interp：指令集冻结，语义全在数据里
pub fn classify(
    interp: &Interpreter, graph: &[u8],
    state: &EditState, event: &InputEvent,
) -> KeyVerdict;

pub enum KeyVerdict { Eat, Pass, EatAndStep }
```

三个约束：

1. **语义升级换的是图，不是代码。** 图按内容哈希命名，旧 DLL 也能加载新版图。
2. **DLL 不自维护状态。** 每次 `step` 返回的 `StepOutput` 带 `next_state` 与 `state_hash`，server 单向推送，DLL 只缓存、只执行。这根治了 `tsf_keyevent.cpp:427` 的 `RemoteEngineMirror`——它是今天双脑分裂的根源。
3. **真正需要兼容十年的 ABI 是指令集，不是 108 个 FFI 函数。**

**边界**：指令集版本化，不承诺"参数十年不变"。旧解释器执行旧图，新解释器执行新旧图，兼容方向单向。

### 3.5 Effect（语义 → 世界）

```rust
pub enum Effect {
    HostTx(HostTransaction),   // 原子事务，见下
    Render(RenderCommand),     // 候选、工具栏、提示
    Memory(MemoryDelta),       // 增量学习，禁止整表覆写
    Schedule { at_ms: u64, event: InputEvent },
}

pub struct HostTransaction {
    pub delete_before_caret: u16,   // 单位：字素簇（v1.3 F4）
    pub commit_text: Option<String>,
    pub preedit: Option<Preedit>,
    pub caret_delta: i16,           // 单位：字素簇
}
```

**为什么单位是字素簇（F4）**：Windows TSF 的 ACP 位置是 UTF-16 code unit，Android `deleteSurroundingText` 也是 UTF-16，iOS `deleteBackward` 一次删一个用户可见字符（≈ 字素簇）。遇到 emoji、组合字符、扩展区汉字（代理对）时，同一个 `delete_before_caret: 1` 在三个平台删掉的内容不同，直接违反 A1。协议层统一字素簇，适配器负责换算成宿主单位。

**为什么必须是原子事务（R10）**：`ARCHITECT-V4.md:131-141` 已实测证明 Windows 沉浸式宿主禁止 `TF_ES_SYNC`。若"成对标点上屏 + 清组合串 + 光标左移"发三条独立命令，在异步 `RequestEditSession` 排队期间撞上用户下一次按键，两条事件的宿主操作会交错，字插到错位光标里。一个事务 = 一次编辑会话回调内执行完毕。

`MemoryDelta` 取代 v1.1 的 `Persist`：

```rust
pub enum MemoryDelta {
    LearnWord { word: String, weight: u16 },
    RecordDomainHit { domain: u8, word: String },
    LearnContextPair { prev: String, next: String },
    PinWord { word: String }, DemoteWord { word: String }, DeleteUserWord { word: String },
}
```

学词不再"写盘"，而是"产出增量"，由 `runtime` 后台异步落 WAL。reducer 因此不碰 IO。

### 3.6 PresentationModel 与 GridSpec（v1.2 修正 R6）

```rust
pub struct PresentationModel {
    pub revision: u64,              // 单调递增，渲染端据此丢过期帧
    pub preedit: Option<Preedit>,
    pub items: Vec<CandidateItem>,
    pub highlight: usize,
    pub grid: GridSpec,
    pub badges: Badges,
    pub inline_prediction: Option<InlineGhost>,  // 高置信行内预测，渲染端按能力决定是否画
}

pub struct CandidateItem {
    pub text: String,
    pub comment: Option<String>,
    pub label: String,              // "1." / "①"，语义层决定
    pub kind: CandidateKind,
}

pub struct GridSpec {
    pub orientation: Orientation,   // Horizontal | Vertical，由配置决定
    pub expanded: bool,
    pub page_size: u8,              // 每页候选数（配置）
    pub page_index: u16,
    pub digit_slots: Range<usize>,  // 数字键绑定：页内 0..min(page_size, 10)
}
```

**v1.1 的二维网格错在哪**：`slots_per_row: 7` 在不知道字号和屏幕宽度时是盲猜。宽屏右半边大片留白，手机窄屏或无障碍大字号下每个候选被截成两个字。二维折行无法在不看度量的情况下决定。

**v1.2 的正解**：语义层只决定**一维逻辑页**——第几页、页内哪几条、数字键对应哪个下标。二维折行、是否截断、截在哪个字之后，全部交给渲染端按真实宽度决定。

于是：

- 按「3」选谁 → 由 `digit_slots` 决定，与折行无关、与字号无关、与屏幕无关
- 一页放不下怎么办 → 渲染端滚动或缩小，语义不变
- 长候选被截断 → 渲染端的视觉处理，不影响上屏文本

v1.1 的 `slots_per_row` / `max_rows` / `slots` / `Slot.truncated` 全部删除。

### 3.6.1 排序空间与 StepOutput（v1.3 修正 F5/D3/D4）

**定点对数概率（F5）**

```rust
/// 1/1024 nat 单位的定点对数概率，排序空间唯一数值类型
pub type LogProb = i32;
```

`neural_lm.rs` 10 处、`dictionary/mod.rs` 9 处、`sentence.rs` 4 处 `ln/exp/powf`。各平台的 libm 实现末几位可能不同，两个分数接近的候选会在一个平台排第 2、另一个平台排第 3——跨平台一致性断言就会时好时坏。

解法：`core` 的排序空间只有 `LogProb`，浮点只允许出现在 `rescore` 模块内部，出口处量化。对数域里乘法变加法，数学等价，工程上消除浮点分歧。

**StepOutput（F2/D3/D4）**

```rust
pub struct StepOutput {
    pub host_tx: Option<HostTransaction>,
    pub view: PresentationModel,
    pub memory: Vec<MemoryDelta>,
    pub next_state: EditState,                      // F2：推给 DLL，取代本地推演
    pub provenance: Provenance,                     // D4：四个内容哈希
    pub speculative: Vec<(KeyIntent, StepOutput)>,  // D3：投机帧，按能力位开启
}

pub struct Provenance {
    pub lexicon: u64, pub memory: u64, pub config: u64, pub graph: u64,
}
```

### 3.7 Capabilities

```rust
pub struct Capabilities {
    pub incremental_candidates: bool,
    pub composition_style: CompositionStyleMask,
    pub caret_rect: bool,
    pub uia: bool,
    pub mode_badge: bool,
    pub candidate_window: CandidateWindowOwnership,
    pub layout: LayoutId,
    pub touch_input: bool,          // v1.2：移动端多义键
    pub surrounding_text: bool,     // v1.2：宿主能提供前后文
}
```

平台差异只查能力位，不写 `if platform == X`。

### 3.8 EditState 与 UserMemory 的边界（v1.2 修正 R5，最关键的修正）

v1.1 说"State 可序列化、N4 要求 serde 往返"，却没定义 State 的边界。现有 `Engine`（`engine/src/lib.rs:665-706`）里混装着 `phrase_map`、`context_map`、`context_prior`、`pin_words`、`sentence_learn_staging`——这些是几十万到百万级的用户记忆。若整体当作值返回并序列化，单次按键深拷贝直接击穿 16ms，iOS 48MB 红线上必然被 Jetsam 杀掉。

**v1.2 的切法：按生命周期拆成三类**

| 对象 | 生命周期 | 大小 | 所有权 | 是否序列化 |
|---|---|---|---|---|
| `LexiconSnapshot` | 进程级只读 | 数十 MB（mmap） | `dict` | 否 |
| `UserMemoryView` | 用户级只读 | 数 MB | `runtime` | 否（WAL 独立落盘） |
| `EditState` | **会话级** | **≤ 2KB** | `runtime` 的 SessionMap | **是** |

```rust
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct EditState {
    pub buffer: heapless::Vec<char, 64>,       // v1.3 F3：定容，size_of 即真实上限
    pub cursor: u8,
    pub compose_stack: heapless::Vec<u8, 16>,
    pub punct: PunctState,                     // 引号奇偶 + 尾随数字子状态
    pub rolling_cjk: heapless::Vec<char, 32>,  // 16 字滚动上文
    pub page_cursor: u16,
    pub last_ts_ms: u64,
}
```

**为什么不能用 `SmallVec`（F3）**：超过内联容量后数据在堆上，`size_of` 只统计栈上的部分，`≤ 2048` 的断言永远会通过。`heapless::Vec` 的容量是类型的一部分——超容量在编译期或测试中直接暴露，`size_of` 就是真实上限。另加一条编码后长度断言：`postcard::to_slice(&state).len() <= 2048`。

`UserMemory` 只暴露只读视图，更新走 `MemoryDelta`：

```rust
pub trait MemoryView {
    fn lookup_phrase(&self, code: &str) -> Option<&str>;
    fn context_prior(&self, prev: &str) -> &[(String, u32)];
    fn is_pinned(&self, word: &str) -> bool;
    fn is_demoted(&self, word: &str) -> bool;
}
```

**为什么这条是致命的**：不拆的话，"状态可快照、可回放、可迁移"这个卖点会在第一次真实输入时变成延迟灾难。拆开之后：

- 按键主路径只碰 `EditState`（2KB 拷贝，微秒级）
- 学词走 `MemoryDelta` 队列，异步落盘
- iOS 被杀进程后，重建 `EditState` 只需 2KB，用户组合态可恢复
- 桌面切应用丢上下文的问题也一并解决（SessionMap 按进程/窗口托管）

**这条修正是 v1.2 最大的收益，也是评审二最有价值的一条。**

---

## 四、迁移映射

| 现状 | 目标 | 动作 |
|---|---|---|
| `engine/src/ffi.rs`（2,705 行 / 108 个 `pub extern`） | `protocol` + `runtime` | **收敛为 2 个二进制帧入口**，见 §4.1 |
| `engine/src/lib.rs` 的 `Engine`（10,617 行） | `dict` + `core` + `runtime` | 按 §3.8 拆三类生命周期 |
| `query_all`（`:3716`）与 `query_all_shuangpin`（`:6092`） | `core::codec` + `core::pipeline` | 双拼降级为前端 codec，下游召回排序共享 |
| `lib.rs:646-655` 的 5 个 side-table | `core::pipeline` | 合并为单一 `CandidateRecord`（含 `ScoreTrace`） |
| `tsf_keyevent.cpp`（1,023 行） | `schema/punct_fst.toml` + `platform/win-tsf` | 标点/配对/小键盘/小数点/Vim 全部下沉 |
| `punctuation.rs`、`input_routing.rs` | 同上 | 与 Windows 合并（现在 10 对 vs 6 对已漂移） |
| `tsf_keyevent.cpp:22,88,93,98` 的全局静态 | `EditState` + `Config` | 适配层零业务状态 |
| `candidate_layout.rs`（466 行） | `core::scope`（一维页）+ `render/mac-nsh` | `:338-342` 的按行编号删除 |
| `settings_view.rs` | `render/desktop-nsh` | 直接复用 |
| `preferences.rs` | `schema/settings.toml` | 元数据改为生成 |
| `settings_*.cpp` | 退场 | 由 NSH 消费 `PresentationModel` |
| `lib.rs:724-726` `ranking_v2` / `shadow_snapshot` | 删除 | 双轨逃生舱 |

### 4.1 FFI 收敛为两个入口（写死签名）

```rust
// crates/ffi/src/lib.rs —— postcard 编码，无隐式状态
pub extern "C" fn taishen_classify(
    state_ptr: *const u8, state_len: usize,
    event_ptr: *const u8, event_len: usize,
) -> u8;   // 0 = Pass, 1 = Eat, 2 = EatAndStep

pub extern "C" fn taishen_step(
    runtime: *mut RuntimeHandle,
    req_ptr: *const u8, req_len: usize,
    out_ptr: *mut *mut u8, out_len: *mut usize,
) -> i32;  // 单帧 StepOutput：HostTransaction + PresentationModel + MemoryDelta[]
```

108 个细粒度函数的问题不是"函数多"，是**隐式状态**：调用方要先读 `candidate_count` 再读 `candidate`，两步之间状态可能变（`business-flow.md:262` 的警告就是这么来的）。两个帧入口没有中间态可暴露。

### 4.2 迁移原则

不按"先保留旧实现再慢慢对齐"。理由不是人手，是**双轨每多活一天，多一倍状态空间与隐蔽分叉**——配对符号表 10 对 vs 6 对已经证明了。

开发分支上一段逻辑要么迁完、要么不动。唯一例外是 §10 的进程级兼容窗口，那是给用户机器上的旧 DLL 用的。

---

## 五、Schema 与代码生成

### 5.1 五份声明式资产

```
crates/schema/
  settings.toml         设置项：key / type / range / default / page / control / i18n
  protocol.toml         契约版本、字段表、兼容区间
  keymaps/{win,mac,linux,android,ios}.toml
  punct_fst.toml        标点/配对/小数点/Vim 的 Mealy 状态机
  ranking_weights.toml  排序权重（外置，可差分回放）
```

`xtask codegen` 生成 Rust 强类型、C++ 查表常量、文档表、JSON Schema。CI 跑 `git diff --exit-code`。

**"契约先于实现"从纪律变成机制**：schema 不改、生成物不更新，`core` 编不过。

### 5.2 标点不是查表，是 Mealy 状态机（R8）

| 逻辑 | 现状位置 | 为什么不是纯映射 |
|---|---|---|
| 中文引号奇偶翻转 | `punctuation.rs:55-72` | 要记住上次输出的是开引号还是闭引号 |
| 数字后小数点保半角 | `tsf_keyevent.cpp:37-62` | 要记住上一个上屏字符是不是数字 |
| 成对符号光标左移 1 格 | `tsf_keyevent.cpp:122-135` | 需要配对表与插入位置 |
| 小键盘 `+`/`*` 补 Shift | `tsf_keyevent.cpp:183-189` | 需要键位上下文 |
| Vim 模式 `Esc`/`Ctrl+[` | `tsf_keyevent.cpp:229-237` | 需要应用级模式 |

`punct_fst.toml` 声明为一台机器：

```toml
[[state]]
name = "QuoteDoubleOpen"
on = { key = "quote_double" }
→ { out = "”", next = "QuoteDoubleClosed" }

[[state]]
name = "AfterDigit"
on = { key = "period" }
→ { out = ".", next = "AfterDigit" }
```

`xtask` 编译期做三件事：**全状态穷举**（每个 `(state, key)` 唯一定义）、**可达性检查**（无死状态）、**冲突检查**（同输入不能有两个输出）。通过后生成 `const` 转移表编入 `core`。

五平台共用一台自动机，两份实现同时删除。

### 5.3 设置项生成

设置项今天有三份定义（C++ `ImeConfig`、`config_reader.cpp`、macOS `preferences.rs`），必然漂移。统一到 `settings.toml` 后生成 Rust 强类型 `Settings` 与校验器。

`apply`（改设置走哪条生效路径）不属于 schema——它是行为，放 `runtime` 的 effect 表。否则 schema 会长出 `if`。

---

## 六、一致性管线

### 6.1 断言对象

```rust
pub struct Outcome {
    pub composition: Option<Composition>,
    pub commit: Option<CommitOp>,
    pub candidates: Vec<CandidateItem>,   // 已排序、已编号
    pub grid: GridSpec,                   // 一维页 + digit_slots
}
```

回放断言 `Outcome` 逐条相同。不比中间产物、不比像素、不比布局树。

### 6.2 三层验证

| 层 | 手段 | 覆盖 |
|---|---|---|
| **确定性** | Property-based testing：随机事件序列 × 全部 keymap | 状态机不变量 |
| **纯净度** | `core` 编译期 `#![no_std] + alloc` | IO 违规 |
| **质量基线** | `exam-cases.tsv` 的 Top-1/Top-3 不退化 + 语料差分抽检 | 打字体验 |

**"录 50 个会话"降为调试手段，不作为验收门禁**（评审二：那是人类 QA 的抽样安全感）。

**"与旧 27 阶段逐条对拍"删除**（会把历史 bug 固化成黄金标准）。改为 `exam-cases.tsv` 的意图级基线不退化——它测"输入这串拼音，前三个候选对不对"，不是"第 23 阶段是否调了 apply_demote"。

### 6.3 跨平台一致性

同一 `(keymap, EditState, 事件序列)` 在五平台跑，`Outcome` 完全相同。`Capabilities` 不同允许 `HostTransaction` 形态不同（宿主自渲染组合串时不发 `preedit`），但候选序列、`digit_slots`、上屏文本必须一致。

### 6.4 渲染一致性

渲染端上报"画了哪些槽位、什么顺序、每个槽位的文本"，与 `digit_slots` + `items` 比对。不比像素、不比布局树、不比宽度。

---

## 七、构建与发布

```
cargo build -p schema -p protocol -p dict -p core -p runtime -p trace
cargo build -p platform-win-tsf -p platform-win-imm32
```

`protocol` 与 `core` 设 `default-features = false` + `#![no_std]`，`alloc` 显式开启。

**产物矩阵**

| 平台 | 产物 | 最小支持 |
|---|---|---|
| Windows | `taishen_ime.dll` / `_x86` · `.ime` · `taishen_server.exe` · `taishen_settings.exe` | Win10 1809 |
| macOS | `TaishenIME.app` | macOS 14 |
| Linux | `taishen-daemon` + IBus/Fcitx5 插件 | 待定 |
| iOS | Keyboard Extension | iOS 15 |
| Android | IME APK | API 26 |

**版本四件套**

| 版本 | 载体 | 变更规则 |
|---|---|---|
| 产品 | `VERSION` | 发版递增 |
| 契约 | `protocol.toml` | 任何字段变更递增 |
| 键位/标点 | `keymaps/*.toml` / `punct_fst.toml` | 改键位不升契约版本 |
| 词库 | `resources/VERSION.json` | 词库同步递增 |

热升级时旧 DLL 的 `v2/v3` 帧由 `runtime` 实现层翻译，**绝不让旧词汇渗透进 `protocol` 或 `core`**。

**打包校验链**：schema 零 diff → 契约快照 → core 编译期纯净度 → 属性测试 → exam 基线 → 平台构建 → 产物哈希。

---

## 八、演进

评审二主张取消六阶段、一次原子重构。**v1.2 不采纳**，理由不是人手：

**用户机器上跑着旧版 DLL。** Windows 热升级无法卸载已加载的 DLL（`ARCHITECT-V4.md:122-125`），覆盖安装后"旧 DLL + 新 Server"混跑是常态。开发可以一次到位，发布不能——这是物理约束。

阶段划分的目的是让每个版本都可发布，不是让每一步都小。

| 阶段 | 目标 | 门禁 |
|---|---|---|
| **S0 契约与生成** | `schema` + `protocol` 落地；codegen 零 diff；不变量进 CI | 依赖图零违规；契约快照稳定 |
| **S0.5 冻结解释器**（三审建议） | `interp` crate 与指令集 v1；`compiler` 产出第一版图；DLL 改为"解释器 + 图" | 指令集文档冻结；旧解释器能加载新旧图；图哈希可复现 |
| **S1 内核分层** | `Engine` 拆三件；`EditState` ≤ 2KB；`core` 开 `no_std` | 大小断言；按键路径编译期零 IO；exam 基线不退化 |
| **S2 键位与标点 FST** | 五平台 keymap + `punct_fst`；两份实现删除 | 全状态穷举无冲突；配对符一致；exam 基线不退化 |
| **S3 管线三段化** | 27 阶段 → 召回 → 打分（`ScoreTrace`）→ 过滤 | 每个候选分数可归因；exam 基线不退化 |
| **S4 网格与渲染** | `GridSpec` 一维页；渲染消费 `digit_slots` | 跨平台槽位序列 100% |
| **S5 平台补齐** | Linux / Android / iOS | 各自 keymap + 能力位；`Outcome` 一致 |

**S1 是最大的一次结构变化，也是唯一没有渐进版本的一步**：`EditState` 要么是 2KB 的值，要么不是。

**S3 是质量拐点**：`ScoreTrace` 让每次排序改动可差分归因，把玄学调参变成可量化工程。

---

## 九、结构不变量

| # | 不变量 | 证明方式 |
|---|---|---|
| **N1** | `core` 无度量输入 | 依赖图无字体/图形 crate；无宽度类型 `f32` 字段 |
| **N2** | `protocol` 无平台词汇 | 源码无 `vk`/`scan`/`keycode`/`win`/`cmd`（禁用标识符 + grep） |
| **N3** | `core` 无 IO | **`#![no_std] + alloc`**：`fs`/`time`/`net`/`thread` 编译期不存在 |
| **N4** | `EditState` 可往返且 ≤ 2KB | serde 往返相等 + `const_assert!(size_of ≤ 2048)` + 编码后长度 ≤ 2048（F3） |
| **N5** | 排序空间不出现浮点 | `core` 中 `f32/f64` 只允许出现在 `rescore` 模块，出口处量化成 `LogProb`（F5） |
| **N6** | 每个 `Outcome` 可由 `Provenance` + 事件切片逐位复现 | CI 回放 + 四个哈希比对（D4） |
| **N7** | `classify(s, e) == step(s, e).verdict` | Kani 有界证明（D8），范围见 §10 V4 |
| **N8** | 任何权重或图的升级都经过反事实回放门禁 | `GatedGraph` 只能由门禁构造函数产出（D5） |

工程约束：

| # | 约束 | 校验 |
|---|---|---|
| C1 | 平台适配层无业务状态、无标点/排序分支 | AST / 符号检查（不是行数 KPI） |
| C2 | `protocol` 只依赖 `serde` | `cargo tree` |
| C3 | 平台间不通过文件/注册表共享状态 | 适配层禁止直接读写配置 |
| C4 | `core` 只暴露 `classify` 与 `step` | `cargo public-api` diff |

v1.1 的 C1（单平台 ≤ 3000 行）删除。行数不代表洁净度——300 行业务泄漏比 3000 行 COM 样板致命。

---

## 十、三审待验证清单

评审三的八个设计里，五个已采纳（D2 解释器数据下发、D4 内容寻址、D5 反事实门禁、D6 语料反演、D8 Kani）。三个需要数据才能决定：D1（WFST 整图化）、D3（投机执行）、D7（反射锁定）。

这一节把它们写成可执行任务——**"待验证"不允许变成"永不验证"**。每个都有方法、判据、不通过时的降级方案。

### V1 · WFST 图规模（对应 D1）

**问题**：`K∘P∘S∘L∘G` 组合成静态图后，37 万词 + 27 阶段特征的图有多大？可能达数百 MB。

**方法**

1. 取现有 `system_dict.db` 的 37 万词，构造 `L`（音节→词）与 `G`（bigram 语言模型）
2. 用 `rustfst` 离线组合，记录组合前/后的状态数、弧数、文件大小
3. 确定化 + 最小化后再测一次
4. 同机测"单次解码耗时 vs 现有 27 阶段"

**判据**

- 图文件 ≤ 100MB（可分发）
- 单次解码 P99 ≤ 现有管线的 1.2 倍
- mmap 后常驻内存 ≤ 现有词库的 1.5 倍

**不通过则**：D1 降级——只对 `S`（音节信道）做 FST，`L∘G` 保持现有结构。

### V2 · 投机执行耗电（对应 D3）

**问题**：桌面接电 k=8 没事，移动端电池供电时是否值得开？

**方法**

1. Android/iOS 真机，`TAISHEN_SPECULATIVE=k` 对照（0 / 2 / 8）
2. 记录命中率、平均 IPC 次数、每小时耗电增量、按键延迟 P99

**判据**

- 命中率 ≥ 60%（否则预计算是浪费）
- 延迟 P99 改善 ≥ 30%
- 耗电增量 ≤ 3%/小时

**不通过则**：移动端默认关闭，桌面默认开启。

### V3 · 反射锁定的产品风险（对应 D7）

**问题**：锁定"已形成反射的（编码→位置）绑定"，可能让用户觉得"怎么改都改不过来"。这是产品决策，不是技术决策。

**方法**

1. 小范围实验：记录选择耗时，对 < 300ms 且方差小的位置实施锁定
2. 收集两周内"手动调整失败"反馈（用户 pin/demote 后仍被移回）
3. 对比锁定组与对照组的 KSPC、遗憾率

**判据**

- 锁定组 KSPC 下降 ≥ 5%（说明手感真变好）
- 手动调整失败率 ≤ 1%（否则锁定变成禁锢）

**不通过则**：D7 只做"记录选择耗时"，不做"锁定位置"。

### V4 · Kani 证明的可行性（对应 D8）

**问题**：`core` 的状态空间（buffer ≤ 8、全部 `KeyIntent`）是否在 Kani 的有界范围内可证明？

**方法**

1. 先证最小属性：`punct` 转换器全函数 + 确定
2. 再证 `classify ≡ step.verdict`（buffer ≤ 4）
3. 记录证明耗时与内存

**判据**

- 单条属性 ≤ 30 分钟
- 失败必须是真实反例，不是超界导致的 inconclusive

**不通过则**：Kani 只用于 `punct` 与 `interp` 这类小状态空间，`classify ≡ step` 退回属性测试。

### V5 · 反事实回放成本（对应 D5）

**问题**：用最近 30 天历史做反事实回放，桌面几秒到几十秒，移动端是否可行？

**方法**

1. 真实 30 天日志（约 20–50 万次 `step`）在 iPhone 上回放
2. 记录耗时、内存峰值、耗电

**判据**

- 后台回放 ≤ 5 分钟（用户无感）
- 内存峰值 ≤ 30MB

**不通过则**：移动端降级为抽样 7 天，或只在充电 + 空闲时回放。

### 验证结果的归宿

每项验证完成后写一份 `docs/reviews/VERIFY-V{n}-{日期}.md`，结论只有三种：

- **通过** → 对应设计进入下一阶段
- **降级** → 按上面的"不通过则"分支执行，同时更新本节
- **否决** → 从路线图移除，并记录原因

不允许"结果不理想但先上"。

---

## 十一、一个待定的分岔：server 要不要改成 Rust

`runtime` 这个 crate 天然就是一个 Rust daemon。这带出一个必须由产品负责人拍的问题：

| 选项 | 做法 | 后果 |
|---|---|---|
| **A** | Windows 上仍是 C++ `taishen_server.exe`，Rust 静态库嵌进去 | 候选窗保持 D2D；桌面渲染长期双轨 |
| **B** | `taishen_server.exe` 改 Rust（`runtime` 就是它） | 候选窗可用 NSH，桌面渲染统一；但 TSF/COM 边界要重做，这是全项目最大的一次重构 |
| **C** | 先做 S0/S1，语言留到那时再定 | 推迟决策；`EditState` 拆分与 `core` 纯函数化无论选哪条都要做 |

**推荐 C**。S0/S1 是 B 的前置条件，做了不浪费；A 与 B 的差异只在 TSF 那层的搬迁成本，等内核边界稳定后评估会准得多。

v1.1 说"候选窗必须留 C++ 因为 NSH host 只能是 Rust"——这个结论在 A 下成立，在 B 下不成立。它取决于这个分岔，不取决于 NSH。

---

## 十二、反模式清单

| 反模式 | 为什么错 | 正确做法 |
|---|---|---|
| 渲染端算候选顺序或数字键映射 | 语义泄漏到呈现层 | `digit_slots` 与 `items` 由 `core` 给 |
| 语义层决定二维折行或截断 | 需要宽度，L1 拿不到 | 一维逻辑页；折行归渲染 |
| 适配层决定输出文本 | 多份实现必然漂移（10 对 vs 6 对已发生） | `punct_fst` 状态机 |
| 共享层写 `if platform == X` | 每加平台就改共享层 | 能力位 |
| `EditState` 里装用户记忆 | 2KB 变数十 MB，延迟与内存双爆 | `UserMemory` 只读视图 |
| reducer 内部写盘/学词 | 状态不是值 | `Memory` effect |
| 时间逻辑直接调系统时钟 | 回放无法复现 | `InputEvent::Tick` |
| 宿主操作拆成多条命令 | 异步编辑会话中会交错 | `HostTransaction` 原子事务 |
| `eat` 与 `step` 分成两个函数 | 两份条件树必然漂移 | 同源无副作用试算 |
| 用截图或布局树验一致性 | 字体差异导致永远失败 | 槽位断言 |
| 为灰度保留双轨开关 | 每多一天多一倍状态空间 | 单轨，靠 exam 基线守质量 |

---

## 十三、第一块砖

**S0-1 · schema 与 codegen**

- `settings.toml` 录入现有 66 个键
- `protocol.toml` 定义版本、字段表、兼容区间
- `keymaps/*` 五份 + `punct_fst.toml`
- `xtask codegen` 生成 Rust 强类型与 C++ 查表常量；CI 检查零 diff

**S0-2 · protocol crate**

- `#![no_std]`，只依赖 serde
- 定义 `InputEvent` / `EditState` / `PresentationModel` / `GridSpec` / `HostTransaction` / `MemoryDelta` / `Capabilities` / `KeyIntent`
- 契约快照 + `const_assert!(size_of::<EditState>() <= 2048)`

**S0-3 · 不变量与基线**

- `tools/check-structure.ps1`：N1 依赖图、N2 禁用标识符、C1 AST 检查、C2 依赖集、C4 公开 API
- `exam-cases.tsv` 接入 CI（当前基线：非缺陷组 279/292，L1 92/96 / L2 59/63 / L3 13/13 / L4 66/75 / L5 58/60）
- 先全红，再看它一条条转绿

**S0 完成判据**：codegen 零 diff；`protocol` 通过 N2；`EditState` 大小断言通过；exam 基线在 CI 留痕。

---

## 附：文档关系

| 文档 | 关系 |
|---|---|
| [ARCHITECT.md](ARCHITECT.md) | 当前架构骨架 |
| [ARCHITECT-V4.md](ARCHITECT-V4.md) | 进程边界（§10 讨论其语言归属） |
| [reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md](reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md) | 评审一，v1.1 来源 |
| [reviews/architecture_omniplatform_review2_2026_12_05.md](reviews/architecture_omniplatform_review2_2026_12_05.md) | 评审二，v1.2 来源 |
| [modules/nsh-settings-pilot/DESIGN.md](modules/nsh-settings-pilot/DESIGN.md) | 设置窗试点 |
| [modules/nsh-settings-pilot/PLAN.md](modules/nsh-settings-pilot/PLAN.md) | 设置窗实施计划 |
| [business-flow.md](business-flow.md) | 现有数据流（S3 后由 `core::pipeline` 接管） |

### v1.1 → v1.2 差异速查

| 维度 | v1.1 | v1.2 |
|---|---|---|
| crate 数 | 11 个 | 6 个（schema/protocol/dict/core/runtime/trace） |
| 状态边界 | `State` 未定义 | `EditState` ≤ 2KB + `UserMemory` 只读 |
| 网格 | 二维 `slots_per_row` + `Slots` | 一维页 + `digit_slots` |
| 吞键判定 | `contract` 里的 `eat()` | `core::classify`，与 `step` 同源 |
| 标点 | 无状态表 | Mealy FST，编译期穷举 |
| 宿主操作 | `Effect::Host` 命令流 | `HostTransaction` 原子事务 |
| 纯净度证明 | 属性测试 | `#![no_std]` 编译期 |
| 平台依赖 | 4 个业务 crate | 单一 `runtime` Facade |
| 迁移门禁 | 与现状逐条对拍 | exam 意图基线不退化 |
| server 语言 | 隐含 C++ | 显式待定分岔（推荐 C） |

### v1.2 → v1.3 差异速查

| 维度 | v1.2 | v1.3 |
|---|---|---|
| 同源保证 | 编译期静态链接 | 运行期：解释器 + 数据图（F1/F2） |
| DLL 状态 | 未定义 | `next_state` 单向推送（F2） |
| 状态容器 | `SmallVec`（堆溢出） | `heapless::Vec` 定容（F3） |
| 删除单位 | 未定义 | 字素簇（F4） |
| 排序数值 | 浮点 | `LogProb = i32` 定点（F5） |
| 输入事件 | `Phase` / `VoiceStream` / `TouchCluster` | 删除或换形（F6） |
| 确定性定义 | 同一初始状态 | 以 `Provenance` 四哈希为条件（D4） |
| 升级门禁 | exam 基线 | 反事实回放（D5）+ exam 作为意图声明 |
| 验证 | 属性测试 | + Kani（D8）、语料反演（D6） |
| 未定项 | 无 | D1/D3/D7 五个验证任务（§十） |



