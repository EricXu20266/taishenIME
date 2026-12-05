# 反面意见 · 全平台架构蓝图独立评审

> 评审对象：`docs/ARCHITECTURE-OMNIPLATFORM.md`（v1.0，2026-12-05）
> 参照：`docs/ARCHITECT-V4.md`、`docs/business-flow.md`、`engine/src/lib.rs`、
> `platform/windows/src/tsf_keyevent.cpp`、`platform/windows/src/imm32/imm32_ime.cpp`、
> `platform/macos/nsh/src/candidate_layout.rs`、`platform/macos/nsh/src/input_routing.rs`
> 评审前提：实现成本≈0；单一极度挑剔的产品负责人；十年生命周期；五平台。
> 评审人：反面意见。独立评审，不对该蓝图的结论负责。

---

## 一、一句话判决
**半人类架构。骨架是结构，路线图是安慰。**

判据先摆出来。如果"写代码不再稀缺"，一份架构文档的价值只由四件事决定：

1. **没有任何一条决策被实现两遍**（重复即缺陷，不是排期问题）；
2. **状态是值，不是进程**（可序列化、可快照、可迁移、可热替换）；
3. **每条接缝都是数据契约，且等价性可被机器证明**（不是"跑几天看看"）；
4. **没有迁移计划**——迁移计划存在的前提是"旧结构有存量价值"，而成本≈0 时旧结构的唯一价值是它记录的历史决策。

按这四条打分：

| 判据 | 蓝图表现 | 结论 |
|---|---|---|
| 决策唯一 | 契约里 `vk` 让键义继续分叉；标点表实际是两份 | ✗ |
| 状态为值 | `Engine` 是持有约 150 行字段的可变 struct；`Clock` 未注入 | ✗ |
| 接缝可证 | 有录放（真结构），但 Model 含度量导致断言不可达 | ◐ |
| 无需迁移 | 八个阶段 + 影子模式 + 双协议并存 | ✗ |

**为什么是"半"而不是"全人类"**：六层依赖方向、四通道、契约/行为/渲染三分、录放对拍——这些放在任何时代都成立，与成本假设无关，是真结构。它们占文档三分之一篇幅，质量不低。

**为什么不是"AI 架构"**：整份文档的诊断错位。它认为头号问题是"行为散落在平台层"，于是设计了一条"把行为搬进 L1"的路径（§八 S1）。但引擎早就是唯一语义源：`engine/src/lib.rs:1570` 的 `process_key(&mut self, ch: char)` 被 Windows 与 macOS 同时调用，`business-flow.md` 阶段 2 画的就是同一条 Rust 路径。真正各写一遍的不是引擎，是**适配层里的内容决策**（`tsf_keyevent.cpp:285` 的 `EvalEngineKeyEat` 对 `input_routing.rs:100` 的 `taishen_composition_key`）。

蓝图把"已经共享的"当成"待建的"，把"真正重复的"当成"翻译"。它在优化一条早已修好的接缝，同时给真正的接缝发了一张免检通行证。成本≈0 的架构应该做的恰好相反：**允许重构一切，因此不允许任何东西存在两份。**

---

## 二、结构 vs 谨慎：逐章判断
### 2.1 §一 公理：四条里两条不是公理，缺的那条最关键
- **公理 1 与公理 2 是同一件事的两个投影**（输出由共享层决定 ⇒ 各平台候选必然相同）。保留一条，另一条降为推论。
- **公理 3 是公理 1 的推论，被错写成独立公理。** 代价是实在的：它让人以为"翻译"是安全默认状态，而"翻译"在本项目里**从未被定义**。什么算翻译、什么算决策，没有判据。`tsf_keyevent.cpp` 的作者显然认为"中文模式下按 `,` 输出 `，`"属于翻译。这不是有人违规，是公理没给判据——也直接解释了为什么硬伤 2 能长期存在而不被视为问题。
- **公理 4 不是公理**，是流程纪律。它不能"由结构推导"，也不能被结构保证。放在"地基"位置，会让后面所有推导丧失严格性。
- **缺失的真公理：语义不得依赖度量。** 整份文档没有这句话。它的缺失直接导致硬伤 3——布局（度量派生的产物）被允许进入语义层，"第 3 个候选是谁"于是变成字体宽度的函数。

一条架构公理的检验标准是：**违反它会产生一个能编译、能运行、能通过测试，但语义错误的系统。** 按此标准，够格的只有"输出由共享层唯一决定"与"语义不得依赖度量"。

### 2.2 §二 六层：依赖表是真的，但漏掉了现存最大的一块契约
- **L2 独立成层 + "零业务依赖"是真结构**，且是本份文档最硬的一节。
- **但它没有描述它要替换的那个东西。** `engine/src/ffi.rs` 有 **2872 行、108 个 `pub extern`**，是今天各平台真正共用的 ABI 面。§四 的迁移映射（:242–252）逐条列了 `engine/`、`candidate_layout.rs`、`preferences.rs`、`settings_model.rs`、`settings_view.rs`、`candidate_window.cpp`、`settings_*.cpp`、`config_reader.h`、`tsf_*.cpp`——**没有一条提到 `ffi.rs`**。一份"契约先于实现"的文档，把现存最大的契约面留成空白，说明它是从"理想的层"往下看的，不是从"现有的面"往上收的。
- **L5 Product 是名义层。** "只依赖 L2、L0 只读"等于一个 API 客户端。画成一层会诱导人去守一个不存在的边界，也让"层"这个概念贬值。
- **L0 的"无依赖"与现状不符，且不可能成立。** `engine/Cargo.toml` 依赖 `rusqlite(bundled)` / `memmap2` / `serde_json`；`engine/src/log.rs:27`、`engine/src/mapped.rs:108` 里有 `#[cfg(windows)]`。也就是说蓝图画的 L0 今天就在违反 I4。这不是"修代码"的问题，是定义问题：**内核必然有平台分支**（日志落盘位置、映射刷新语义）。把不可能成立的条件写成不变量，结果是人去藏分支，不是人去消分支。

### 2.3 §三 四通道：真结构，但输入通道装的是 Windows 方言
**硬伤 1 的完整展开。**

§3.1 的 `InputEvent::Key { vk, scan, win }` 是 Win32 词汇。`input_routing.rs:17–20` 的常量表证明 macOS 传的是 Apple 虚拟键码：

```rust
const SPACE: u16 = 0x31;
const ESCAPE: u16 = 0x35;
pub(crate) const RETURN: u16 = 0x24;
```

同一契约字段在两个平台装两套不相交的数值空间。后果是链条式的：

1. L1 消费 `vk` 就必须写 `if vk == 0x31`；
2. 这直接违反 I4「行为层不含平台名分支」；
3. 而 I4 的校验方式是 `grep -r "cfg(target_os"`——**数字比较不会被 grep 到**；
4. 于是门禁通过，违规保留。

这不是"不变量没写好"，是**不变量与它要防的东西之间不存在检测关系**。这种情况下门禁的功能从"阻止"退化为"仪式"。

更根本的问题在起点。`lib.rs:1570`：

```rust
pub fn process_key(&mut self, ch: char) -> bool
```

引擎收的是**字符**。"这个物理键产生哪个字符、这个字符要不要吞"永远发生在平台层。因此：

- 公理 1 写的是**结论**（同一串按键产出同一串候选），没写**起点**（字符从哪来）；
- 确定性函数的第一项输入不在契约里，这个函数就不封闭；
- 而"字符从哪来"恰恰是两份实现分歧最大的地方。

契约本应表达**文本编辑意图**——插入哪个字符、删一个音节还是一个字符、光标左移一个音节——而不是"哪个键被按下"。这个抽象在代码里已被证明可行：`process_key(ch)` 就是它，只是没人把它提升为契约，于是每个平台各自发明一层 `ShouldEatKey` / `taishen_composition_key` 来填补空缺。**空缺不是被遗漏的，是被两份实现各填了一半。**

另有两处分类错误：

- **`Caret { rect, height }` 与 `Key` 同处一个 enum。** `Caret` 不影响输出文本（§3.1 自己写"不含语义"），却能改变 `CandidateModel`（`anchor`）。于是"可回放"必须打折：比较前要先做投影，而投影规则没人定义。**影响确定性的输入与不影响确定性的输入，必须在类型上分开**，不能靠注释分开。
- **`Modifiers { win: bool }` 是平台名进了契约。** macOS 叫 command、iOS 没有对应物。契约字段出现平台名比 `if platform` 更难发现，因为它长得像数据。

### 2.4 §3.4 Model：`LayoutHint` 是硬伤 3 的入口，而且是语义污染
**硬伤 3 的完整展开。**

§3.4 定义 `LayoutHint { item_width_hint }`，§四 把 `candidate_layout.rs` 提升为 `core/behavior/candidate`，§6.4 要求渲染端导出布局树。三者互相矛盾：

- `item_width_hint` 是 L1 给的宽度；
- 布局树是 L4 算的宽度；
- 两者不可能同时是权威。

真实的代码形状在 `candidate_layout.rs:219`：

```rust
fn layout(input: Input, measure: impl Fn(i32, &str) -> f32) -> (Size, Navigation, Model)
```

宽度来自 `measure(0, &input.candidates[index])`（:264），最终落到 `:447` 的 `sizeWithAttributes`。**字体度量是渲染器的独占资源。** L1 拿不到，也不该拿。

把布局放进 L1 只有两个结局：L1 持一份假度量表（伪抽象，跨平台必错，且错得安静），或 L1 依赖渲染库（违反 §二 自己的依赖表）。没有第三种。

**但这个错误比"位置放错"严重得多，因为它污染的是语义。** 现存证据：

- `candidate_layout.rs:338–342`：展开态下 `navigation.numbered` 被设为**当前行的下标区间**；
- `input_session.rs:517`：`surface.candidates.numbered(action.value)` 把数字键翻译成候选下标。

合起来读：**macOS 上展开候选后按"3"选中第几个候选，取决于字体宽度决定的换行位置。** 换个字号、换个候选文本、换台机器，同一个键选中不同的词。这是对公理 2 的直接违反——而蓝图把这段代码明确列为"提升为共享"（:245）。把这段提升到 L1，等于把"字体影响选词"写进全平台规范。

同一处还有 `taishen_candidate_move`（:109）的 `adjacent`（:67）用 rows 做上下移动——**导航语义也是度量派生的**。

正确切法：**L1 输出「网格约束」（orientation / slots_per_row / max_rows / max_visible / expanded / numbered_range / 每个 slot 的 index+label+是否截断），L4 用真实度量求几何，且不得重排、不得改编号、不得改截断。** 一致性用槽位断言验，而不是用布局树验。这样"第 3 个候选是谁"与字体无关，§6.3 的 100% 断言才可能成立。

### 2.5 §五 schema：真结构，长歪了两个地方
- 单一来源 + 生成 + `git diff --exit-code` 是真结构，也是全份文档最无争议的一节。
- **歪点一：`apply = "engine" | "ui" | "restart" | "next_input"` 是行为，被塞进了元数据。** 它声明"改动后走哪条生效路径"，是一条 effect 声明。写进 schema 会让 schema 长出 `if`——违反它自己 §二「契约层一旦长出 `if`，就变成第二个业务层」。正确位置是 behavior 的 effect 表。
- **歪点二：产物表里生成 `platform/windows/include/config_schema.h`**，而 §四 迁移映射同一份文档里说 Windows 设置窗"逐步退场"（:250）。给一个要退场的消费者生成头文件，是给自己造一份必须随 schema 变动的死代码。

### 2.6 §六 一致性管线：真结构，但被 §3.4 拆掉一条腿
- 录制必须含 Model（:322）是对的，理由也对（候选内容与顺序才是用户感知）。但 Model 里含 `layout`，于是"同一能力集下逐条相同"（:351）在实现上不可达：两个平台的 hint 必然不同。要么删 hint，要么这条断言永远红。**CI 里永远红的断言等于没有断言。**
- `Clock` 注入（:339 / I5）是真结构，也是全份文档唯一一条"不做就无法验证"的约束。它当前的违反状态是具体的：`lib.rs` 里有 `Instant::now()`（滚动上下文 `context_timeout_secs`），意味着"上屏后 120 秒内才有上下文联想"这个行为对回放不可复现。
- 6.4 布局树比像素（这点没有争议），但要求五平台各写一个布局树导出器，等于用测试接口给渲染层加五份必须维护的代码。它是**人的安全感**，不是系统正确性：真正的正确性断言是槽位（见 2.4），槽位在 Model 层就能断言，不需要渲染端配合。

### 2.7 §七 构建发布：版本三件套是真结构，"拒绝启动"是危险
- 契约版本 + 适配层声明兼容区间是对的。
- **"契约版本超出区间时启动即拒绝"（:405）在输入法上是不可接受的。** Windows 上"启动"发生在宿主进程内加载的 TSF DLL 里；被拒绝的后果是**用户打不了字**，而旧 DLL 无法从已加载的宿主卸载。`ARCHITECT-V4.md` §五 V4 已经把这条论证过：旧 DLL + 新 server 混跑是升级后的必然常态，因此主协议**冻结 `v=3`**、只加可选字段、用 `SkipValue` 忽略未知键。蓝图的"拒绝"与 V4 的"冻结 + 忽略未知"是两条相反的规则，而蓝图在 §十 声称"不推翻 V4"。这是文档内部的事实冲突，不是风格差异。
- 正确方向：**永不拒绝。** 不可理解的部分退化为 passthrough（不吞键、不接管），把"看起来能跑但行为错乱"换成"看起来不能跑但能打字"。输入法的失败模式必须是**退让**，不是**拒绝**。

### 2.8 §八 演进阶段：这一章整体是把人的谨慎包装了一遍
- **S0 的"50 个会话回放全绿"**——回放是结构，50 这个数字是仪式。确定性函数的验证判据是**覆盖**（哪些 key×state 组合被走过），不是条数。50 条可以全绿而完全漏掉"数字后标点"这条路径（`tsf_keyevent.cpp:22` 的 `g_lastCommitEndsWithDigit` 状态机）。用条数当门禁，等于用"我相信够了"替代"我知道走过了"。
- **S1 影子模式 + "连续 7 天不一致率 < 0.1%"——三重错：**
  - **(a) 对象错。** 没有第二个行为实现可供影子。C++ 侧要影子的不是"行为层"，是 `EvalEngineKeyEat` 那套判断；它和 Rust 行为层不是同一抽象层，逐条比较没有意义。
  - **(b) 判据错。** 确定性函数用**统计阈值**验证，实质是把"我没想清楚哪些用例"换成"跑几天看看"。0.1% 不一致率对一个每键都必须正确的系统，等于每 1000 键错 1 次。
  - **(c) 副作用错。** 影子跑会执行 `learn()` / `record_domain_hit()`（`business-flow.md:80–81`、`:248`），双跑即双写用户词库与领域热度。用户可感知的行为在影子期已经被改变。**影子模式在这套代码里不是只读的**，这条足以单独否决它。
- **S3 "价值拐点：候选不一致从根上消失"**——这个收益今天已经存在（两平台同一 `query_all`）。真正的不一致在标点表（`MapFullWidthPunct` 对 `punctuation.rs`）和布局，不在候选顺序。S3 做完，不一致不会消失，只会从"候选不同"变成"候选窗长得不一样"。
- **分期本身的结构代价，§十 自己承认了**："S0–S3 期间两套协议并存"。两套协议并存不是过渡，是**两套语义并存**，而这份架构的全部价值就是"只有一套语义"。分期换来的不是安全，是一个必须先被删除才能生效的中间态。

### 2.9 §九 结构不变量：三条是结构，三条是代理指标，两条是纪律
| # | 实质 | 判断 |
|---|---|---|
| I1 | 依赖方向 | 真结构 |
| I2 | 渲染不依赖内核 | 真结构 |
| I7 | 平台间不共享状态 | 真结构 |
| I4 | 行为层无平台分支 | 真结构，但**校验方式与目标不匹配**（`grep cfg(target_os` 抓不到 `vk == 0x31`） |
| I5 | 时间走 `Clock` | 真结构，且是回放的前提 |
| I6 | 契约只增不改 | 真结构，但"删字段必须升大版本"与"永不拒绝"冲突（见 2.7） |
| I3 | 适配层 ≤ 3000 行 | **代理指标**，见下 |
| I8 | 行为变更必须有回放用例 | **流程纪律**，不是可证明的结构属性 |

**I3 是本案最典型的"人的安全感"。** 行数与"平台层是否重新长出业务"没有因果关系。`tsf_keyevent.cpp` 1023 行、`candidate_layout.rs` 466 行、`input_session.rs` 930 行——全都在 3000 行以下，而它们正是本份文档要解决的重复业务所在。**这条不变量对本案的头号问题完全无效**，且会诱导人去合并判断、压缩写法来"达标"——即用降低可读性换取一个假指标。

I4 的判据也应重写，不能只靠 grep：应该是"适配层之外不出现平台键码常量"，而这句话只有在**键码不进契约**（见 §四）之后才能被机器检查。

### 2.10 §十一 反模式清单：缺了本案的第一条
表里 8 条，全部是"渲染端越界"和"共享层写平台名"。**没有一条是"适配层决定输出什么文本"。**

而现状正是如此：

| 位置 | 在决定什么 |
|---|---|
| `tsf_keyevent.cpp:196` `MapFullWidthPunct` | 按 `,` 出 `，` 还是 `《`；`Shift+6` 出 `……`；`Shift+4` 出 `¥` |
| `tsf_keyevent.cpp:22` `g_lastCommitEndsWithDigit` | 数字后的 `.` 是半角还是全角——一个跨键状态机，活在 DLL 全局变量里 |
| `tsf_keyevent.cpp:122` `ExpandPairPunct` | 开符号要不要补闭符号、光标要不要居中 |
| `tsf_keyevent.cpp:103` `ToFullWidth` | 全角化的字符映射 |
| `tsf_keyevent.cpp:229` `IsVimModeKey` | Esc / Ctrl+[ 的语义 |
| `tsf_keyevent.cpp:285` `EvalEngineKeyEat` | 每个键吞不吞（含 `inputMode`、`hasPinyin`、`candidateCount` 的组合判断） |
| `punctuation.rs`（全 91 行） | 同一张标点表，macOS 版 |
| `input_session.rs:549` | 同一套数字后小数点判定，macOS 版 |

两件事必须说清：

1. **这不是"翻译"。** 这些是内容决策：决定最终写进用户文档的是哪个字符。
2. **两边连键空间都不同。** C++ 按 `vk + shift` 查表；macOS 先把字符按 shift 归一成 `<` `>` `?` 再查表（`punctuation.rs:14–29`）。两边表项也不等价：C++ 表里 `'2' '3' '5' '7' '8'` 有 `@ # % & *` 的显式分支，`punctuation.rs` 没有对应项，直接透传。

**反模式清单漏掉头号反模式，意味着 CI 也不会检查它。** 这是整份蓝图最严重的结构性遗漏：它把自己的诊断盲区固化成了规则集。

---

## 三、约束分类：物理 / 生态 / 历史选择
蓝图的通病是把三类约束混在一句话里，于是"不能改"和"不想改"获得同等地位。分开列。

### 3.1 物理约束（不可谈判，架构必须从它推导）
| # | 约束 | 证据 |
|---|---|---|
| P1 | TSF 的收键与文本写入只能在宿主进程内 | `ITfKeyEventSink` / `ITfContext`；`ARCHITECT-V4.md` §二 |
| P2 | 沉浸式宿主上不得用同步编辑会话 | `ARCHITECT-V4.md` §六（22 秒卡顿实测） |
| P3 | AppContainer 内进程拉起的子进程仍在容器内 | `ARCHITECT-V4.md` §五 V1 |
| P4 | 已加载的 DLL 无法从运行中的宿主卸载 | `ARCHITECT-V4.md` §五 V4 |
| P5 | 字体度量只在渲染进程可得 | `candidate_layout.rs:447` `sizeWithAttributes` |
| P6 | macOS 只能拿到 Apple 虚拟键码与 `characters`，没有 `win` 键 | `input_routing.rs:17–35` |
| P7 | 五套渲染栈互不兼容（D2D/DWrite、AppKit/CoreText、Skia、SwiftUI、Compose） | 平台目录实况 |
| P8 | 32/64 位宿主共存，通道必须位数无关 | `ARCHITECT-V4.md` §三 |
| P9 | iOS 键盘扩展的内存与生命周期预算远小于桌面进程，且可被系统随时杀死 | 平台事实 |
| P10 | 光标屏幕矩形需宿主上下文，且受多屏/DPI 影响 | `ARCHITECT-V4.md` §二 |

P5 与 P10 是两条被蓝图同时违反的物理约束：P5 让它把布局放进 L1（硬伤 3），P10 让它把 `Caret` 塞进确定性通道（§2.3）。

### 3.2 生态约束（必须遵守，但可以在结构上绕开）
| # | 约束 | 绕法 |
|---|---|---|
| E1 | TSF 需注册 `ITfCandidateListUIElement` 供宿主/游戏读候选 | 由渲染端从 `CandidateModel` 生成，不由行为层生成 |
| E2 | IMM32 老游戏只认 `.ime` 与 `ImeToAsciiEx` | 复用同一 server，壳只做协议转换（现状已如此） |
| E3 | Windows 安装 = 注册表键盘布局 + 文件落地 + 签名；`uiAccess` 需 Program Files | 部署问题，不进架构 |
| E4 | macOS 需 IMK bundle，用户手动添加输入源 | 同上 |
| E5 | Linux 生态分裂（IBus / Fcitx5） | 两个适配器，一个渲染 |
| E6 | Android `InputMethodService` 生命周期与 `commitText` 语义 | 适配层，`Command::Commit` 直接映射 |
| E7 | 用户习惯的对标基线（rime-ice `half_shape`、微软拼音按键页） | 这是**数据**，应进 schema，不应进 C++ 函数体 |

E7 值得单独说：`tsf_keyevent.cpp:196` 的注释直接写着"对齐 half_shape"、`"默认值与微软拼音「按键」页一致"`。**对标结论是数据，现在被写成了代码。** 这是 H5 的成因。

### 3.3 历史选择（该砸掉的，以及砸掉之后的后果）
| # | 历史选择 | 该不该砸 | 砸掉后的后果 |
|---|---|---|---|
| H1 | `vk` / `scan` / `win` 进契约（历史：Windows 先写） | **砸** | `tsf_keyevent.cpp` 1023 行里约 700 行消失；`EvalEngineKeyEat` 与 `taishen_composition_key` 合并为一份；`input_routing.rs` 的 21 个键码常量变成生成 keymap 的一部分 |
| H2 | 布局与度量耦合，并反向定义语义（历史：macOS 先写 NSH） | **砸** | 展开态按数字选词的行为会改变（现在受字体影响）。这是**修复**，但会打破现有肌肉记忆；必须同时把自适应宽度改成定宽槽位 |
| H3 | `Engine` 单体 10617 行，状态机 + 查询 + 五张并行 side-table 同处一 struct（`lib.rs:607`） | **砸** | `reset()`（:3428）的语义要重定义为"回到初始 state"；`candidate_src` / `candidate_meta` / `candidate_features` / `candidate_cluster` / `candidate_sentence_spans` 必须并成 `Vec<Candidate>` 的字段。现在是靠"严格等长"维持一致性——`lib.rs:138` 的注释自己承认了这个脆弱性 |
| H4 | `config.ini` 作为跨平台配置载体（历史：Windows 先做） | **砸载体，留 schema** | `config_reader.h` 304 行退场；macOS 的 `NSUserDefaults` 与 ini 的映射改由 schema 单向生成 |
| H5 | 标点表两份，且键空间不同 | **砸** | 首次对齐会暴露现有输出差异（`@ # % & *` 在 macOS 侧目前是透传）。差异暴露是收益 |
| H6 | 页大小在 Engine（`page_size` 字段），展开行数在渲染器（`candidate_layout.rs:341` 硬编码 `6`） | **砸** | 网格参数单点决定；`max_pages` / `page_size` / `expanded` / `max_rows` 全部进网格约束 |
| H7 | `sessions/` 作为录制目录名 | **改名** | 现在 `sessions/` 下已有 179 个会话目录（agent 工具链产物）。蓝图的 `sessions/<日期>/*.jsonl` 会与它直接冲突，命名空间被占用 |

H1–H3 是关键路径。它们各自独立，但砸 H1 时若不砸 H3，`process_key(ch)` 仍会把"字符 → 状态"的规则留在单体里；砸 H3 时若不砸 H1，`Vec<Candidate>` 的结构再清晰也救不了键义分叉。**这三条必须同时成立，才构成一个可推导的结构，否则只是把同一堆东西搬了位置。**

---

## 四、最终状态：今天从零开始，成本为零，这套系统应该长这样
不分阶段，不给"之后可以"。这是终态。

### 4.1 层与 crate
```
crates/
  contract/    纯数据 + 纯函数判据（serde）；event / fact / intent / keymap / verdict / command / model / grid / version
  kernel/      切分 / 词典 / 排序 / LM / 学习；只有纯查询 fn query(&dict,&Normalized,&QueryCtx) -> Vec<Candidate>，不含 State
  state/       state.rs（Serialize + Deserialize 的 State）+ reduce.rs：fn reduce(&State, SemanticEvent) -> (State, Vec<Effect>)
  assemble/    stage 管线：stages/*.rs（每 stage 纯函数）+ pipeline.rs（显式 stage 列表 + 依赖声明）
  scope/       fn grid(&State, &CandidateView, &DisplayBudget) -> GridSpec（不含 measure）
  keymap/      数据：pc-us / pc-jis / mac-us / android / ios 五份 toml → 五份生成常量表
  punctuation/ 数据：table.toml，(key, shift) → 输出，五平台共享一份
  platform/    win-tsf  win-imm32  mac-imk  linux-ibus  linux-fcitx  android-ime  ios-kbd
  render/      win-d2d  mac-nsh  linux-nsh  android-compose  ios-swiftui
  trace/       全链路 span（dev + 生产采样）
  corpus/      回放语料（改名，避开 sessions/）
```

三条硬结构：

1. **`contract` 不出现任何平台键码常量，也不出现任何像素。**
2. **`kernel` 不出现 `State`。** 内核是纯查询函数，不知道用户在打什么。
3. **`scope` 不出现 `measure`。** 网格是语义，几何是渲染。

### 4.2 契约（关键字段，不是全部）
```rust
// 通道 A：语义输入 —— 唯一进入确定性函数的通道
pub enum SemanticEvent {
    Insert { ch: char, caps: CapsMode },   // 字符已由 keymap 决定
    Delete { unit: DelUnit },              // Char | Syllable | Segment
    Move   { dir: Dir, unit: MoveUnit },   // Char | Syllable | Token
    Select { at: SelectAt },               // Number(u8) | Offset(i32) | Edge(RowEdge)
    Toggle { what: Toggle },               // Ascii | Traditional | FullWidth | Punct
    Commit { how: CommitHow },             // Candidate | Preedit | Raw
    Cancel,
    Focus  { gained: bool },               // 只影响清理，不影响文本
    Tick   { at_ms: u64 },                 // 注入时钟，非 Instant::now
}
// 通道 B：呈现事实 —— 不进确定性函数，只影响摆放
pub struct PresentationFact { pub caret: CaretRect, pub screen: ScreenBox, pub dpi_scale: f32, pub host_writes_preedit: bool }
pub enum Verdict { Eat, Pass }             // fn eat(intent, phase, state_view) -> Verdict，纯函数

pub struct Outcome {                       // reduce 的输出
    pub composition: Option<Composition>,  // 含 segments
    pub commit: Option<CommitOp>,          // 含 caret_after
    pub grid: GridSpec,
    pub candidates: Vec<CandidateItem>,    // 已排序、已编号、已决定截断
}
pub struct GridSpec {
    pub orientation: Orientation, pub slots_per_row: u8, pub max_rows: u8,
    pub max_visible: usize, pub expanded: bool,
    pub numbered: Range<usize>,            // 数字键映射区间，由语义决定，不由换行决定
    pub slots: Vec<Slot>,                  // index / label / truncated
}
```

`GridSpec` 是硬伤 3 的结构解：**`numbered` 与 `slots` 在 L1 就定死，L4 只能照着摆。** 于是"按 3 选谁"跨平台相同、跨字号相同、跨 DPI 相同，而且不需要渲染端导出布局树来证明。

### 4.3 数据流（一条，无分支）
```
① OS 事件（平台原生键码 + 修饰 + characters）
        │
② adapter：查 keymap（编译产物）→ TextIntent；eat(intent, phase, state_view) → Verdict（纯函数，在 contract）
        │  Pass → 交还宿主，输入法不介入
③ reduce(State, SemanticEvent) → (State', Vec<Effect>)   ← 纯函数，State 可序列化
        │  kernel::query 纯查询 ／ assemble::pipeline 显式 stage ／ scope::grid 只算网格
④ Effect 分流：HostEffect → adapter 执行（组合串/上屏/光标） ／ RenderEffect → render 消费
⑤ render：measure(model.slots, 真实字体) → geometry → pixels（可截断、可换行，不得重排、不得改编号）
```

**度量只在第 ⑤ 步出现，且它的输出不回流。** 这是整份架构的正确性来源：确定性函数的所有输入在第 ③ 步之前闭合，度量属于终端的单向投影。

### 4.4 可机器证明的四条不变量（替代蓝图 §九 的十条）
| # | 不变量 | 证明方式 |
|---|---|---|
| N1 | 确定性函数无度量输入 | `contract` / `state` / `assemble` / `scope` 的依赖图里不出现任何字体/图形 crate（`cargo tree` + 类型检查：这些 crate 里不存在 `f32` 宽度字段） |
| N2 | 语义无平台词汇 | `contract` 源码里不出现 `vk` / `scan` / `keycode` / `win` / `cmd`（编译期禁用标识符 + grep，二者同时） |
| N3 | 同一 `(keymap, State, 事件序列)` 产出同一 `Outcome` | 属性测试：随机事件序列 × 全部 keymap，断言 `reduce` 是纯函数（同输入同输出，无 IO） |
| N4 | 状态可往返 | `serde_json::from_str(to_string(&s)) == s`，且 `reduce` 在往返后继续产出相同 `Outcome` |

N3 与 N4 合起来就是"回放"的全部内容，不需要阶段、不需要影子、不需要阈值。**一个函数是否纯，是类型和依赖图的问题，不是跑七天的问题。**

---

## 五、三个疯狂但有依据的设计
### 5.1 设计一：键位是**签名数据**，不是代码
**(a) 解决什么真实问题**
今天"Shift+6 出 `……`"这条决策存在三处：`tsf_keyevent.cpp:196` 的 `MapFullWidthPunct`、`punctuation.rs` 的 match、`config.ini` 里 `key_*` 开关经 `config_reader.h` 注入 `g_keyBindings`。同一个用户偏好要在三处改，且三处的键空间不同（`vk+shift` / `char` / 配置键名）。用户想改一个键位，需要等一次发版。

**(b) 为什么现在没这么做**
不是技术限制。五平台都能提供"物理键码 + 修饰 + characters"三元组（P6 已证明 macOS 可以，Windows 的 `ToUnicodeEx` 也可以）。真正的原因是**习惯**：键位映射被当作"平台细节"，于是天然落在适配层；而适配层是 C++/Swift/Java 三种语言，共享一份数据看起来"不自然"。实际上它是本项目最适合数据化的东西——纯查表、无状态、可穷举验证。

**(c) 成立的前提**
- keymap 必须能被**穷举验证**：枚举全部 `(key, mods, caps)`，断言"每个物理组合至多产出一个意图，且没有意图不可达"。这是几百行的测试，不是研究项目。
- keymap 版本独立于 `CONTRACT_VERSION`：改键位不升契约版本，改意图类型才升。
- 一份 `table.toml` 生成五份常量表，CI 校验生成物 diff（§五 schema 的机制直接复用）。

**收益的量级**：`tsf_keyevent.cpp` 从 1023 行降到百行量级，`input_routing.rs` 的 21 个 `const SPACE: u16 = 0x31;` 全部消失，`imm32_ime.cpp` 里对 `NormalizeKeypad` / `MapFullWidthPunctForKey` 的调用点变成同一次查表。

### 5.2 设计二：状态机是**事件日志 + 快照**，进程只是缓存
**(a) 解决什么真实问题**
今天的输入法状态散在四个互不相识的地方：`Engine` 的 150 行字段（`lib.rs:607`）、`tsf_keyevent.cpp:22` 的全局 `g_lastCommitEndsWithDigit`、`punctuation.rs:9` 通过 `&mut bool` 传进传出的引号开闭状态、macOS `NSUserDefaults` 里的偏好。后果不是理论上的：

- iOS 键盘扩展被系统杀掉，组合态全部丢失，用户回来看到空 preedit；
- Windows 每个宿主进程一份 Engine（`ARCHITECT-V4.md` §十 收益 3 承认了这点），切应用会丢上下文；
- 崩溃恢复只能靠 `reset()`，等于丢弃用户已输入的拼音；
- 录制是一条旁路（§6.1 要额外写 recorder），而旁路永远会和主路漂移。

**(b) 为什么现在没这么做**
纯习惯。`State` 里没有任何不可序列化的东西（`Vec<String>`、`String`、`HashMap`、`bool`、`u32`），唯一的障碍是**副作用长在 reducer 内部**：`select_candidate()`（:2052）会在返回候选的同时调 `learn()` 和 `record_domain_hit()`（`business-flow.md:80–81`）。把 `learn()` 挪成 `Effect::Learn{..}`，`State` 立刻变成值。这不是重构难题，是没人把它当值看。

**(c) 成立的前提**
- 所有副作用（学词、写盘、发 IPC、计时）必须以 `Effect` 形式离开 reducer；
- 时钟必须注入（`Tick{at_ms}`），即 I5 从"建议"变成"类型要求"；
- 快照策略要定：每 N 个事件一份，payload 只保留 `State`，不保留派生候选（候选可重算）。

**(附带的强收益)** 事件日志就是录放语料。§6.1 的 recorder/player 两个 crate 直接消失——录制是主路径的副产品，回放是重放日志。**一份基础设施，两个功能，零额外代码。**

### 5.3 设计三：候选窗放弃"自适应宽度"，改**定宽字模槽**
**(a) 解决什么真实问题**
硬伤 3 的根不是"布局放错层"，是**布局与语义之间有反馈回路**：换行决定数字键映射（`candidate_layout.rs:338–342` + `input_session.rs:517`），上下键移动决定行结构（`:67` `adjacent`），而行结构由字体宽度决定。只要回路存在，"同一串按键产出同一串候选"就永远只能在"同一字体、同一字号、同一 DPI"下成立。

**(b) 为什么现在没这么做**
`candidate_layout.rs` 用 466 行做自适应宽度、按内容换行、分页、footer 折叠——因为它继承了 AppKit 的"宽度由内容决定"直觉。这是**习惯**，不是技术限制：中文候选窗的候选长度分布集中（2–4 字为主），定宽槽的浪费很小；微软拼音的候选窗在视觉上就接近定宽。定宽的代价只是"极长候选要截断"，而截断规则本来就是语义决策（谁被截、截在哪个字之后），本应属于 L1。

**(c) 成立的前提**
- 产品负责人接受"候选可能被截断"（这是唯一真正的取舍，必须由人拍，不能由架构偷渡）；
- 截断策略（尾部省略 / 中段省略 / 字号降级 / 换行展开）作为 `GridSpec` 的显式字段，而不是渲染端的自由裁量；
- 定宽槽在竖排（vertical）模式下退化为"每行一槽"，规则同源。

**收益**：跨平台候选窗的**槽位序列**可以做到逐条相同，而"逐条相同"是可断言的；`±2px` 容差（§6.4）不再需要，因为不存在"两份独立的宽度计算"可以偏差。**一致性从"尽力对齐"变成"结构上不可能不一致"。**

---

## 六、对蓝图的修改建议（diff 级）
### M1 · §二 依赖表：删掉 L1 的"布局计算"
```diff
 | L1 Behavior | L0、L2 | L3、L4、L5 |
-|             | 输入状态机 · 组合/翻页/选择/上屏语义 · 候选装配 · 布局计算 · 设置装配 |
+|             | 输入状态机 · 组合/翻页/选择/上屏语义 · 候选装配 · 网格约束 · 设置装配 |
+| L4 Renderer | L2、网格约束、渲染库 | L0、L1、L3 |
```

理由：`candidate_layout.rs:447` 的 `sizeWithAttributes` 是 P5 的直接体现。L1 拿不到字体，给它"布局"只会生产伪抽象。

### M2 · §3.1 `InputEvent`：删 `vk` / `scan` / `win`，拆成两条通道
```diff
-pub enum InputEvent {
-    Key { vk: u32, scan: u32, mods: Modifiers, pressed: bool, repeat: u32 },
-    Caret { rect: Rect, height: u32 },
-    ...
-}
-pub struct Modifiers { .. pub win: bool .. }
+// 通道 A：语义输入（进入确定性函数）
+pub enum SemanticEvent {
+    Insert { ch: char, caps: CapsMode },  Delete { unit: DelUnit },
+    Move { dir: Dir, unit: MoveUnit },    Select { at: SelectAt },
+    Toggle { what: Toggle },              Commit { how: CommitHow },
+    Cancel, Focus { gained: bool },       Tick { at_ms: u64 },
+}
+// 通道 B：呈现事实（不进确定性函数，只影响摆放）
+pub struct PresentationFact { pub caret: CaretRect, pub screen: ScreenBox, pub dpi_scale: f32, pub host_writes_preedit: bool }
```

理由：`lib.rs:1570` 收 `char`；`input_routing.rs:17–20` 与 Win32 VK 不相交。`Caret` 与 `Key` 同类是分类错误（§2.3）。

### M3 · §3.4 删 `LayoutHint`，换 `GridSpec`
```diff
-pub struct LayoutHint {
-    pub orientation: Orientation, pub max_visible: usize,
-    pub item_width_hint: u32, pub anchor: Anchor,
-}
+pub struct GridSpec {
+    pub orientation: Orientation, pub slots_per_row: u8, pub max_rows: u8,
+    pub max_visible: usize, pub expanded: bool,
+    pub numbered: Range<usize>,   // 数字键选谁，语义决定
+    pub slots: Vec<Slot>,         // index / label / truncated
+}
```

`item_width_hint` 必删：它是 L1 对度量的猜测，而 `candidate_layout.rs:264` 的宽度是测出来的。`anchor` 移到 `PresentationFact`（它依赖 `Caret`，是呈现事实）。

### M4 · §6.3/§6.4：断言对象从"布局树"改成"槽位 + Outcome"
```diff
-断言：Command 序列与 Model 序列逐条相同
+断言：同一 (keymap, State, 事件序列) 下，Outcome 逐字段相同：
+      composition / commit / grid(numbered, slots.index, slots.label, slots.truncated) / candidates
+不比较：任何像素、任何宽度、任何 anchor
-渲染端导出布局树，相对位置允许 ±2px
+渲染端只断言两件事：① 每个 slot 被画出且顺序不变 ② 文本未被改写
```

理由：跨渲染栈的 ±2px 在 200% DPI 下等于 1 逻辑像素，必然常红；而常红的断言会被 `#[ignore]`，接着被删除。

### M5 · §7.3：删"启动即拒绝"
```diff
-适配层声明兼容区间（如 CONTRACT 3..=5），契约版本超出区间时启动即拒绝
+适配层声明兼容区间。超出区间时**降级为 passthrough**：不接管任何键，交还宿主。
+server 侧按连接版本向下兼容（沿用 ARCHITECT-V4 §五 V4 的 SkipValue 与主版本冻结）。
```

理由：P4 已证明旧 DLL 不可卸载；`ARCHITECT-V4.md` §五 V4 已定"冻结 v=3 + 可选字段"，蓝图 §十 又声明不推翻 V4，两条规则直接冲突。

### M6 · §9 I3：删行数上限，换成结构判定
```diff
-| I3 | 平台适配层单平台不超过 3000 行（不含渲染） | tokei 行数统计 |
+| I3 | 适配层之外不出现平台键码常量、不出现标点/全角映射表 | 编译期禁用标识符 + 源码树 grep + keymap 生成物 diff |
```

理由：`tsf_keyevent.cpp` 1023 行、`input_session.rs` 930 行，都在限内，却正是问题所在。行数不度量"有没有重复决策"。

### M7 · §11 反模式：补两条（都在本案的第一位）
```
| 适配层决定输出哪个字符（标点全角化、配对补全、数字后半角、全角化） | 同一套内容决策各平台重写，键空间不同，必然漂移 | 进 punctuation 数据表 + 语义层 |
| 契约字段携带平台键码或平台修饰键名 | 一个字段装多套数值空间，消费方被迫 if vk == | keymap 编译产物，语义层只见意图 |
```

### M8 · §4 目录：`sessions/` 改名，`core/ui` 移出 core
```diff
-└── sessions/                     # 录制会话产出（gitignore）
+└── corpus/                       # 回放语料（gitignore）
```

理由：`sessions/` 下有 179 个现有目录（agent 工具链产物），命名空间已被占用。另：`core/ui/` 装的是依赖 `nsh-*`（git 依赖，`platform/macos/nsh/Cargo.toml` 可见）的组件，放进 `core/` 会让 `cargo check --workspace` 在非 macOS 上失败，与 §7.1"任何机器都能 `cargo check --workspace`"直接矛盾。改为 `render/nsh/`。

### M9 · §4 迁移映射：`engine/` 不能"直接迁入" `core/kernel`
```diff
-| `engine/` | `core/kernel` | 直接迁入，加 crate 前缀 |
+| `engine/src/lib.rs:607` `Engine` | `state/` | 拆：`State`（可 serde）+ `reduce` + `Effect` |
+| `engine/src/lib.rs:3716` `query_all` | `assemble/pipeline` | 27 步隐式顺序改为显式 stage 列表 |
+| `engine/src/{pinyin,dictionary,ranking,sentence,lm}` | `core/kernel` | 纯查询，去掉 `State` 依赖 |
+| `engine/src/ffi.rs`（2872 行 / 108 导出） | 删除 | 由 `contract` + 各平台适配层替代 |
```

理由：`process_key`（:1570）、`select_candidate`（:2052）、`reset`（:3428）、`backspace`（:3447）都是 L1 语义，今天住在 engine 里。"直接迁入 kernel"会把状态机塞进 L0，而 L0 被定义为"无依赖、只做切分/词典/排序"。这是迁移映射表里唯一一条会**制造**新结构债的条目。

### M10 · §8：把 §八 整章删除，换成"验收判据"
不保留任何阶段。理由：成本≈0 时分期的唯一产物是"并存"，而 §十 已经承认要"两套协议并存"。**并存期是唯一会让这套架构失败的东西**——它让"统一语义"在最需要验证的时刻不成立。

替代：一张终态验收表（见 §4.4 的 N1–N4），四条全绿即完成。没有中间态可交付，因此没有中间态可放弃。

---

## 七、真正的风险：蓝图里哪些"大胆"是危险的
蓝图的胆子用错了地方。它在**该大胆的地方谨慎**（不敢删 `vk`、不敢删布局、不敢取消分期），在**不该大胆的地方大胆**。后者逐条列：

| # | 蓝图的大胆之处 | 为什么危险 |
|---|---|---|
| R1 | §6.4 跨渲染栈 ±2px 布局一致性 | D2D 与 AppKit 的行高、基线、字距不可对齐；2px 在 200% DPI 下是 1 逻辑像素。这条断言会长期红，被放宽到 ±8px，然后被删除。**危险不在它错，而在它训练团队忽略 CI 的红**——这是最贵的代价 |
| R2 | §7.2 移动端"共享模型" | `engine` 依赖 `rusqlite(bundled)` + `memmap2` + 37 万词条。iOS 扩展的内存预算与桌面差一个量级（P9），且切走即回收。原样搬过去会得到"能编译、能启动、在真机上被系统杀掉"的产物。移动端要的是**同一份语义、不同的数据规模**：契约共享，数据管线分开。S6 只写"共享模型"，把最贵的那部分留成空白 |
| R3 | §5 能力位 | 6 个字段 = 64 种组合，每平台真实只有 1 种，其余 63 种永不测。I4 抓不到它——它是布尔字段不是平台名。能力位必要，但须两条：只允许影响**输出形态**，不得影响**候选内容与顺序**；每个位必须有"全 false / 全 true"两个测试配置 |
| R4 | §3.3 `CandidatePatch` 增量更新 | 候选 9 条、帧 ≤64KB、本机管道 0.1–0.3ms。在这个量级做增量，换来 revision 竞态、丢帧恢复、patch 与全量一致性三类 bug。**这是"看起来工程化"的复杂度**，而输入法最不能承受"候选窗偶发显示上一帧的一条" |
| R5 | I6 + §7.3 的组合 | "只增不改" + "超版本拒绝启动"，而拒绝启动又被 P4 禁掉 ⇒ 契约只能单调膨胀。十年后 `CandidateModel` 带 30 个废弃字段，各平台容忍度不同。**契约的强项是"能删"**：双写一个版本周期、解码侧宽容、写侧只出新字段 |
| R6 | §八 分期本身（最危险） | 不是因为它慢，而是因为**分期定义了"完成"**：S0/S1/S3 绿了，人会认为架构成立。但 S1/S3 的判据（不一致率、布局树一致率）在**架构错误**的前提下也能通过——只要两边跑同一份错代码。**用一致性当验收，会让"两边一样错"变成成功** |

**最后一句，说给产品负责人**：这份蓝图值得做的那 40%（契约、行为层、网格约束、录放）恰好是它排在 S0–S3 之后、并用影子模式和双协议包裹起来的部分；它排在前面、写得最漂亮的那 60%（六层图、四通道、Schema、能力位）里，有一半是给人看的。**如果成本真的≈0，那么"先做完再验证"和"边做边验证"的差别只是后者更慢；而"分阶段"在这个项目里的唯一确定效果，是让最终结构永远差一个阶段。**
