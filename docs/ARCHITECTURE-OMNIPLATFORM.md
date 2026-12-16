# 泰深输入法 — 全平台工程管线架构（v1.4.2）

> **定位**：远景架构蓝图，不描述当前实现。当前实现见 [ARCHITECT-V4.md](ARCHITECT-V4.md)。
> **前提**：开发由 AI 主导，写代码不再是瓶颈。瓶颈变成两件事：**结构是否允许生长**，以及**结论能否由机器验证**。
> **核心命题**：统一语义，放开渲染。
> **独立评审**：[评审一](reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md) · [评审二](reviews/architecture_omniplatform_review2_2026_12_05.md) · [评审三](reviews/architecture_omniplatform_review3_2026_12_06.md) · [v1.3 复核](reviews/architecture_omniplatform_v1.3_check_2026_12_06.md)
> **实施计划**：[IMPLEMENTATION-PLAN-OMNIPLATFORM.md](IMPLEMENTATION-PLAN-OMNIPLATFORM.md)
> **状态**：v1.4.2 · 2026-12-15
> **分支与基线条注（区分历史与现状）**：本文档 v1.4.2 的修订基线为 HEAD `461de1e`（2026-12-15），成文于开发分支 `feature/omniplatform-p0-s0-s05`。该分支已于 2026-12-16 以 `--no-ff` 合并入 `master`（merge commit `e3efd42`）。文中「当前 / 已落地 / 待办」均指该基线时点的状态，属历史快照；后续演进以 `master` 现状为准，项目级当前进度见 IMPLEMENTATION-PLAN 的「未闭环项清单」。

---

## 〇、修订记录

### v1.4.1 → v1.4.2（全平台审计收口 F0–F8 + E1 + TD-5 · 与代码现实回填对齐）

S4/S6 收官后，全平台审计（FIX-PLAN-OMNIPLATFORM-2026-12-13）一次性完成 F0–F8、E1 与 TD-5（`c78fe16..461de1e`，39 个提交）。本次修订把架构文档回填到代码现实（HEAD `461de1e`，2026-12-15），消除文档与代码/既定拍板之间的全部硬矛盾。

| # | 演进 | 位置 |
|---|---|---|
| A1 | α 抽象扩至 17 项（新增 `symbol_prefix` VAR 0x20、`special_prefix` VAR 0x21，均从 buffer 派生）；`classify.toml` 27 条规则；ISA_VERSION = 2 | §2.4 |
| A2 | 页上限固定 9（F1 拍板）：`page_len` 0..=9、`digit_slots` 0..min(page_size, 9)，0 键只吞不选 | §2.4、§3.6、§3.10 |
| A3 | F3 边界：语义层下发权威 `digit_slots` 区间（快照透传 + server 直传 + 候选窗消费），编号样式（1./①）归渲染层 `label_format` | §3.6 |
| A4 | `InputEvent` 扩至 11 项（新增 `GlobalCandidateSelect`、`CommitWord`）；`KeyIntent` 扩至 27 项 | §3.1、§3.3 |
| A5 | `EditState` 保持 14 字段 postcard 线格式不变；新增 3 个 `#[serde(skip)]` 派生字段；`edit_state_hash` 收敛至 `EditState::feed_hash` 单源（C3） | §3.10 |
| A6 | 新增 `crates/classify_dag` 内部 crate：compiler 与 runtime 共用单一 DAG/Mealy/TSCG 编码器，零网络（C3） | §2.2、§2.3 |
| A7 | 发布策略改为「单真源、不混跑」：min_ipc_version = current_ipc_version = 6（F8）；N-1 双图降级退役（C3）；旧 DLL 握手直接 `version_mismatch`（Fail-Fast） | §7 |
| A8 | C1 结构门禁落地：服务端单函数语义命令 < 3、禁 effVk 分支 + ≥2 语义命令；白名单清零（E1） | §9 |
| A9 | V1 判降级（走 B 词典静态化，默认关闭）；V2a 实测收益不足（`spec_max_frames = 0` 默认关闭） | §10 |
| A10 | §11 server 语言分岔拍板方案 3（部分下沉）并落地完成 | §11 |
| A11 | schema 新增 `ini_layout.toml`（config.ini canonical 布局单一真源，F7）；`taishen_settings` 编译期穷举消费 `protocol::generated_settings` | §5.1、§5.3 |

### v1.4 → v1.4.1（终版复核 · 与现有代码逐行对照）

v1.4 的结构成立。把它和现有代码逐行对照后，发现 7 处契约和现实不符。这些必须在 S0 定契约之前修好。

| # | v1.4 的问题 | 证据 | v1.4.1 的修正 | 位置 |
|---|---|---|---|---|
| R33 | **K1 吞键判定依赖候选数量**：v1.4 说 `classify.bin` 不含词库，并要证明“`step.verdict` 与词库无关”，但空格、数字、翻页键是否被吞，取决于有没有候选 | `tsf_keyevent.cpp:316`、`:374-401`（`candidateCount > (vk - '1')`） | `EditState` 增加 `page_len`，由 `step` 写入并随状态推送；N7 改为“verdict 只取决于 α(state) 和按键”，词库只能通过 `step` 写入的状态字段间接影响吞键 | §3.4、§3.10、§9 |
| R34 | **K2 特殊输入模式没有建模** | `tsf_keyevent.cpp:276-282`、`:292-312`、`:321` | 增加 `special: SpecialMode`、`semicolon_active`、`in_compose` | §3.10 |
| R35 | **K3 吞键规则内部直接读取修饰键状态** | `GetKeyState` 出现在 `:289`、`:328`、`:352`、`:371`、`:374`；小键盘区分在 `:287-288` | 修饰键和小键盘标志一律由事件参数传入；keymap 增加 `keypad` 维度 | §3.3 |
| R36 | **K4 buffer 太紧，溢出语义也没定义** | `sentence-blind-500.tsv` 最长 54 个字符，48 字符以上的有 8 条 | 容量改为 128；溢出时自动上屏已经确定的最前一段 | §3.10 |
| R37 | **K5 `interp` 与 `protocol` 依赖漏项** | `interp` 需要解码 `EditState`/`SpecFrame`；`protocol` 的 `EditState` 使用 `heapless::Vec` 且契约含 `String`/`Vec` | `interp` 允许依赖 `postcard`（`no_std` + `alloc`）；`protocol` 允许依赖 `serde` + `heapless`（`no_std` + `alloc`） | §2.3、§9 C2 |
| R38 | **K6 语音走可配置的 HTTP 地址** | `voice.rs:9`、`:210` | runtime 只允许回环地址；新增 N12 | §3.11、§9 |
| R39 | **K7 迁移表漏了最大的文件** | `dictionary/mod.rs` 有 12,134 行 | 只读部分迁入 `dict`；`write_back.rs`、`user_io.rs` 迁入 runtime | §4 |
| R40 | `ModeFSM` 没有数据来源 | — | schema 增加 `classify.toml`（模式状态机和吞键规则） | §2.2、§5.1 |

### v1.3 → v1.4（v1.3 复核）

v1.3 正确吸收了评审三指出的六个缺陷，但新设计只写进了 §3.4、§3.6.1、§9、§10，§2、§4.1、§6、§7 仍是 v1.2 的原文，同一份文档里同时存在两套架构。另外，引入解释器（D2）和投机执行（D3）后出现了新的致命问题。v1.4 **重写全文**，正文里只保留一套架构。

| # | v1.3 的问题 | v1.4 的修正 | 位置 |
|---|---|---|---|
| R20 | **P0-4 “图”没有定义**：D2 已采纳，D1 仍待验证；完整解码图可能上百 MB，不可能塞进每个宿主进程；S0.5 要产出图，可标点 FST 要到 S2 才落地 | 拆成两张图：`classify.bin`（KB 级，推给 DLL）和 `decode.bin`（只在 server 端）。S0.5 只交付前者 | §2.4 |
| R21 | **P0-1 显示的候选 ≠ 选中的候选**：`EditState` 不存候选，选词时要重算；`MemoryDelta` 异步生效，两次计算之间列表可能已经变了 | 组合期间钉住 `memory_epoch`，`CandidateOp` 带 `rev`；delta 同步写入内存叠加层，写盘异步；新 epoch 只在组合边界生效 | §3.10 |
| R22 | **P0-2 投机帧被 DLL 消费后 server 不知道** | 新增独立类型 `SpecFrame`；DLL 消费后单向发 `Consumed`；server 直接采用预算好的结果，自身事件在其上 rebase；`epoch` 变化使缓存整体作废 | §3.8 |
| R23 | **P0-3 “出口处量化”消除不了浮点分歧**：`neural_lm.rs:11,271-280` 在 ARM64 上走 NEON FP16、其他平台走标量 kernel；engine 中有 291 处使用 `RandomState` 的 HashMap/HashSet | `rescore` 改为纯整数推理并要求跨 kernel 逐位一致；`core` 禁用 `RandomState`；排序使用确定的决胜键 | §3.7 |
| R24 | P1-1 §2 仍是 v1.2 的结构 | 重写分层、crate 和依赖表，新增 `interp`、`compiler`、`rescore` | §2 |
| R25 | P1-2 FFI 签名没跟着改 | DLL 侧 3 个入口（interp），server 侧 1 个入口 | §4.1 |
| R26 | P1-3 N7 证明的不是现在最大的风险 | 改为三方一致：`interp(classify.bin) ≡ classify_ref ≡ step.verdict`。图等价用每次构建的穷举验证，Kani 证明抽象可靠性和与词库无关 | §6、§9 |
| R27 | P1-4 N8 和在线学词互相冲突；V3 把用户显式操作写成了指标 | N8 只约束慢脑补丁、词库、图和模型的升级；新增 N10：用户显式操作永远优先 | §9 |
| R28 | P1-5 事件日志缺少隐私边界 | 契约新增 `ContextSignal.secure`；日志加密、30 天滚动、一键清除 | §3.11 |
| R29 | P1-6/7/9 三项验证违反纯本地前提，或测错了平台 | V2 改为以 Windows 为主测平台；V3 改为单机交替对照；V5 改为在容器 App 中运行 | §10 |
| R30 | P1-8 V1 缺少质量判据 | 加入 exam 不退化和语料反演判据；特征归第二遍重排，不进静态图 | §10 |
| R31 | P1-10 D6、D8 没有进入验证管线 | 验证扩为七层，打包校验链同步更新 | §6、§7 |
| R32 | P2 遗留问题 | 128 位哈希链、`EditState` 补模式位、Config 编译进图、版本扩为六件套、旧指令集回退 | 各节 |

### v1.2 → v1.3（评审三）

评审三换了一个问法：不问结构是否干净，而问输入法在数学上是什么。答案是**噪声信道解码器**：

$$
\hat{W} = \arg\max_W \; P(O \mid W) \cdot P(W \mid C, M)
$$

全拼、双拼、九宫格、模糊音、纠错、触控偏移和语音，都是信道模型 `P(O|W)` 的不同实现；词频、bigram、神经 LM 和用户记忆，是语言模型的因子。27 阶段之所以脆弱，是因为在用过程式代码模拟乘法交换律。

| # | 缺陷 | 修正 |
|---|---|---|
| R12 | F1 `classify` 只在编译期同源 | DLL 只放冻结的解释器，语义以数据形式下发 |
| R13 | F2 DLL 的状态从哪来没有定义 | server 单向推送 `next_state`，DLL 只缓存 |
| R14 | F3 `size_of` 量不到堆上溢出的部分 | `heapless::Vec` 定容 |
| R15 | F4 `HostTransaction` 没有定义单位 | 统一按字素簇计数 |
| R16 | F5 浮点导致跨平台排序不一致 | `LogProb = i32` |
| R17 | F6 `InputEvent` 混入方言且有冗余 | 删除 `Phase`、`VoiceStream`；`TouchCluster` → `Touch` |
| R18–19 | D1–D8 | 采纳 D2/D4/D5/D6/D8；D1/D3/D7 进入验证清单 |

### v1.1 → v1.2（评审二）

| # | 缺陷 | 修正 |
|---|---|---|
| R5 | `EditState` 和 `UserMemory` 没拆开（致命） | `EditState` ≤ 2KB；`UserMemory` 改为只读视图加 `MemoryDelta` |
| R6 | `GridSpec` 用二维网格绕开度量依赖（致命） | 一维逻辑页加 `digit_slots` |
| R7 | `Verdict::eat` 放在 protocol 里 | 移入 core，和 `step` 同源 |
| R8 | 标点被当成无状态表 | 改为 Mealy 状态机 |
| R9 | 平台层直接依赖 4 个业务 crate | 只经过唯一 Facade |
| R10 | 宿主操作是松散的命令流 | 改为 `HostTransaction` 原子事务 |
| R11 | 用测试证明“无 IO” | 改为 `#![no_std]` |

### v1.0 → v1.1（评审一）

R1 诊断错位（真正重复的是适配层的内容决策）· R2 布局进入语义层 · R3 契约里混入 Windows 方言 · R4 内核被当作不变的底座。

**仍然保留的两处判断**：六阶段演进保留（理由是用户机器上旧 DLL 的物理约束，与人手无关）；桌面候选窗是否统一到 NSH，取决于 §11 的分岔。

---

## 一、设计公理

公理必须通过一个检验：**违反它，会得到一个能编译、能运行、能通过现有测试，但语义错误的系统。**

**A1 · 输出由共享层唯一决定**
在相同的 `Provenance`（§3.8）下，同一初始状态加同一串语义事件，必须产出同一串候选和同一串上屏文本。呈现可以不同，语义不能不同。

**A2 · 语义不得依赖度量**
字体宽度、DPI、屏幕尺寸、换行位置，一律不得作为确定性计算的输入。移动端触点使用**规范布局坐标**（schema 中定义的归一化坐标系），渲染端负责把它映射到像素，所以 A2 在触控场景下同样成立。

**A3 · 适配层只做翻译，不改变文本输出**
判断标准是：这一步是否改变了输出文本。会改变文本的逻辑属于语义层，必须下沉。

**A4 · 语义在运行期同源（v1.4 新增）**
同一时刻在同一台机器上，吞键判定和状态转移必须来自同一份语义。只在编译期同源不够：Windows 热升级无法卸载 DLL，混跑是常态。

**关于“契约先于实现”**：这不是靠人遵守的纪律，而是代码生成的唯一来源。schema 不生成代码，下游就编译不过（§5）。

---

## 二、结构

### 2.1 概念分层（判断职责归属的工具，不是 crate 边界）

```
┌────────────────────────────────────────────────────────────────────┐
│ L5  Presentation  renderers + product（设置/皮肤/语音 UI）           │
├────────────────────────────────────────────────────────────────────┤
│ L4  Host          adapters（TSF/IMM32/IMK/IBus/IME/KBE）            │
│                   + interp（冻结解释器，嵌在宿主侧）                 │
│                   + runtime（会话、IPC、UserMemory、EventLog、门禁）  │
├────────────────────────────────────────────────────────────────────┤
│ L3  Core          唯一确定性内核（no_std）                          │
│                   fsm（classify_ref / step）· codec · pipeline      │
│                   + rescore（整数神经重排，允许架构分支，须逐位一致）│
├────────────────────────────────────────────────────────────────────┤
│ L2  Protocol      纯数据契约（no_std + alloc，仅 serde + heapless）  │
├────────────────────────────────────────────────────────────────────┤
│ L1  Knowledge     dict：只读 LexiconSnapshot（mmap / 裁剪包）       │
├────────────────────────────────────────────────────────────────────┤
│ L0  Assets        schema（唯一真源）+ compiler（离线编译两张图）    │
└────────────────────────────────────────────────────────────────────┘
```

### 2.2 crate 结构

```
crates/
  schema/     声明式资产，无运行时代码
              settings · protocol · keymaps/* · layouts/* · classify · punct_fst
              channels/*（信道模型）· ranking_weights · objective
  protocol/   零逻辑纯数据契约，#![no_std] + alloc，仅 serde + heapless
  dict/       只读知识层 LexiconSnapshot；允许平台分支（mmap/日志）
  core/       #![no_std] + alloc 唯一确定性内核
              公开：classify_ref（参考实现）· step
              封闭：fst · codec · pipeline · fsm
  rescore/    #![no_std] 整数神经重排；允许 cfg(target_arch) kernel，
              但所有 kernel 必须逐位一致（N5）
  compiler/   离线工具：schema + config → classify.bin；（V1 通过后）→ decode.bin
              含翻译验证器（穷举等价，§6.2）；不进入任何运行时产物
  classify_dag/ 内部共享 crate（v1.4.2，C3）：classify.bin 的 DAG/Mealy/TSCG
              二进制编码单一真源，compiler 与 runtime 共用，消除双副本漂移；
              零网络依赖，纳入 N12_NO_NET_CRATES
  interp/     #![no_std] 冻结解释器，静态链接进 DLL / .ime / 移动端适配器
              公开：load · key · spec_match（§4.1）；指令集即十年 ABI
  runtime/    SessionMap · UserMemory（叠加层 + WAL）· EventLog · 投机调度
              · 反事实门禁 · 慢脑优化器 · IPC server（桌面）/ 进程内直调（移动）
  trace/      全链路 span（开发期全量，生产期采样，secure 字段零采集）
```

`platform/*` 和 `render/*` 只是外壳，不算核心 crate。

### 2.3 依赖规则与唯一 Facade

| crate | 允许依赖 | 禁止依赖 |
|---|---|---|
| `schema` | 无 | 运行时代码 |
| `protocol` | `serde`、`heapless`（`no_std` + `alloc`，v1.4.1） | 其他一切 |
| `dict` | `protocol`、存储/映射库 | `core`、`runtime`、平台层 |
| `rescore` | `protocol` | `std`、`dict` 以外的知识源、`core` |
| `core` | `protocol`、`dict`、`rescore`、`alloc` | `std` 的 fs/time/net/thread、`RandomState`、平台层、渲染层 |
| `interp` | `protocol`、`postcard`（`no_std` + `alloc`，`key` 路径零分配，v1.4.1） | `core`、`dict`、`rescore`、`std`，以及除分配器外的其他一切 |
| `compiler` | 一切（离线） | 被任何运行时 crate 依赖 |
| `classify_dag` | `protocol`、`core_engine`（内部共享，v1.4.2） | 网络、宿主依赖 |
| `runtime` | `protocol`、`core`、`dict`、`interp`（生成 SpecFrame 校验）、`classify_dag`、平台 SDK | 渲染层 |
| `platform-*` | `protocol`、`interp`、`runtime` 客户端、平台 SDK | `core`、`dict`、`rescore`、渲染层 |
| `render-*` | `protocol`、渲染库 | `core`、`dict`、`interp`、`runtime` |

**平台分支的归属**：`dict` 允许平台分支（日志落盘和 mmap 刷新的语义本来就不同）；`rescore` 允许**架构**分支，但必须证明逐位一致；`core` 和 `interp` 一律不允许。

**唯一 Facade**：平台适配器只能通过两条路径接触语义。

1. **宿主侧**：`interp` 执行 `classify.bin`，并查找投机帧（零词库、微秒级、不走 IPC）。
2. **runtime**：`step` 客户端，一次调用返回一个 `StepOutput`。

不允许“平台层先调 pipeline，再调 fsm，再调 grid”这种编排。编排逻辑只在 runtime 里写一次。

**硬结构**

- **H1** · `protocol` 里不出现平台键码，也不出现像素。
- **H2** · `dict` 里不出现 `EditState`。
- **H3** · `core` 里不出现度量。
- **H4** · DLL（以及所有宿主侧适配器）里不出现语义逻辑，只有 `interp` 加数据。

### 2.4 两张图（v1.4 修正 R20）

| 图 | 内容 | 规模 | 位置 | 生命周期 |
|---|---|---|---|---|
| **`classify.bin`** | `K ∘ P ∘ ModeFSM`：键位 → 意图（`keymaps`）、标点/配对 Mealy 机（`punct_fst`）、模式状态机与吞键规则（`classify.toml`），**加上编译进去的相关配置位**。不含词库：凡是依赖候选的规则，都只读 `EditState.page_len` 这类由 `step` 写好的状态字段 | KB 级 | server 通过管道推给每个宿主 DLL；连接建立、设置变更或升级时重新推送 | 按内容哈希命名，宿主内只读 |
| **`decode.bin`** | `S ∘ L ∘ G`：音节信道、词典、n-gram（D1） | 由 V1 测量 | **只在 server 端** mmap，不进入宿主进程 | 按内容哈希命名，经门禁切换 |

- **`classify.bin` 不依赖 D1**。它只描述“这个键在当前模式下吞不吞、产出什么意图”。输入是 α(state) × 按键，空间有限，可以穷举验证（§6.2）。
- **α 抽象（v1.4.2）**：共 17 项，权威清单为 `crates/schema/classify.toml` 的 `alpha_fields`，双向门禁 `tools/check_alpha.py`——`mode` 6 项（ascii · ascii_punct · full_width · traditional · vim_app · secure）· `special` · `semicolon_active` · `in_compose` · buffer 是否为空 · `cursor` 是否在末尾 · `page_len`（0..=9，F1 页上限固定 9）· `punct` 3 项子状态（double_quote_open · single_quote_open · after_digit）· `symbol_prefix`（图 VAR 0x20，buffer 首字符为 v 派生，F1）· `special_prefix`（图 VAR 0x21，buffer 为单字符 R/U/c 派生，TD-5）。后两项均从 buffer 派生，不进线格式、不进 `edit_state_hash`。`classify.toml` 现行 27 条规则，ISA_VERSION = 2。现有 C++ 规则读取的 7 个字段（`tsf_keyevent.cpp:276-282`）全部被覆盖。
- **V1 通过之前不存在 `decode.bin`**：`core` 的解码路径就是把现有管线迁成三段（§8 S3），信道 `S` 先做成 FST。
- **配置编译进 `classify.bin`**，所以 classify 的签名里不再需要 `&Config`；`Provenance.config` 也由图哈希间接覆盖。设置变更时 `compiler` 重新生成并推送，耗时为毫秒级。
- **宿主进程的内存预算**：每个加载了输入法的进程只多出 `interp`（几十 KB）、`classify.bin`（KB 级）和投机帧缓存（≤ 64KB）。

---

## 三、输入、输出与状态契约

### 3.1 InputEvent（平台 → 语义）

```rust
#[non_exhaustive]
pub enum InputEvent {
    Key { intent: KeyIntent },                        // 意图由 classify.bin 的 K 层翻译
    Touch { x: u16, y: u16, layout: LayoutId },       // 规范布局坐标 0..=65535
    PreeditTap { rev: u64, grapheme_index: u16 },     // rev 不匹配 → 丢弃
    CandidateOp { rev: u64, index: u16, op: CandidateOpKind }, // Click | Pin | Demote | Delete
    LatticeInput(InputLattice),                       // 全拼/双拼/T9/语音统一走格
    SurroundingSync { before: String, after: String },
    ContextUpdate(ContextSignal),                     // 含 secure 位，见 §3.11
    Focus { gained: bool, process: ProcessId },
    Tick { at_ms: u64 },                              // 时间只能从这里进入
    GlobalCandidateSelect { rev: u64, index: u32 },  // F6：跨页全局候选点击，core 按 index 定位
    CommitWord { pinyin: String, word: String },     // F6：外部词条直接提交，组合中拒绝
}
```

- 现行共 **11 项**（v1.4.2 实装清点，对照 `crates/protocol/src/lib.rs`）。
- `InputEvent` 里不含“拼音”“候选”这类概念，也不含平台键码。
- **`rev`（v1.4）**：凡是指向“屏幕上某样东西”的事件，都必须带上所指画面的 `revision`。用户点击的是已经过期的候选窗时，该事件被丢弃，不会选到别的词。
- 已删除的字段：`Phase`（Test 阶段就是 classify）、`VoiceStream`（语音统一走 Lattice）、`TouchCluster`（预先量化会丢掉触点位置）。
- 为移动端提前预留字段的成本几乎为零，做到第 4 个平台时再返工契约层的成本很高。所有字段都标 `#[non_exhaustive]`，适配器根据 `Capabilities` 决定产生哪些。

### 3.2 PresentationFact（只影响摆放）

```rust
pub struct PresentationFact {
    pub caret: CaretRect,
    pub screen: ScreenBox,
    pub dpi_scale: f32,
    pub host_writes_preedit: bool,
}
```

不进入 `step`，只交给渲染层。靠类型分开，不靠注释分开。

### 3.3 KeyIntent

```rust
#[non_exhaustive]
pub enum KeyIntent {
    Char(char),                 // 已含全角化、配对符号的最终字符
    Backspace, Delete, MoveLeft, MoveRight, MoveHome, MoveEnd,
    PagePrev, PageNext, CandidatePrev, CandidateNext,
    SelectDigit(u8), Confirm,
    ToggleAscii, ToggleTraditional, ToggleFullWidth, TogglePunct,
    CommitRaw, Cancel, VimEscape,
    DeleteCandidate, SelectEdgeLeft, SelectEdgeRight,
    PunctPair { open: char, close: char, caret_delta: i8 }, // 标点/配对 Mealy 输出
    BackspaceSyllable, MoveSyllableLeft, MoveSyllableRight, // F4c 音节边界
}
```

以上为实装核心意图（v1.4.2 清点共 **27 项**，对照 `crates/protocol/src/lib.rs`），完整集合由 `schema/keymaps/*.toml` 与 `classify.toml` 生成。平台键码（`VK_*`、macOS `0x31`、`KEYCODE_*`）只存在于 `schema/keymaps/*.toml`，编译后进入 `classify.bin` 的 K 层。适配器把原始的 `(code, mods, caps)` 交给 `interp`，拿回 `KeyIntent`。

**修饰键与小键盘（v1.4.1）**：`mods` 必须包含 Ctrl / Alt / Shift / Win 的完整状态，以及**小键盘标志**（区分主键盘 `+` 和小键盘 `+`，见 `tsf_keyevent.cpp:287-288`、`:183-189`）。吞键规则**禁止在内部读取平台全局按键状态**。今天 `EvalEngineKeyEat` 中 5 处 `GetKeyState`（`:289`、`:328`、`:352`、`:371`、`:374`）就是反例。keymap 的键因此是 `(code, keypad, mods)` 三元组。

### 3.4 classify：运行期同源（A4）

**为什么不能静态链接**：Windows 热升级无法卸载已加载的 DLL（`ARCHITECT-V4.md:122-125`）。如果把语义静态链接进 DLL，混跑窗口里吞键判定来自旧版、状态转移来自新版，双脑分裂原样保留。

**解法**：DLL 里只放一个**冻结的解释器**，语义全部在 `classify.bin` 里。

```rust
// interp —— 指令集冻结；语义全在数据里
pub fn key(
    graph: &ClassifyGraph,        // load() 校验 ISA 版本与内容哈希后的只读视图
    state: &EditState,            // server 推送的最新状态，DLL 只缓存
    code: u32, mods: Mods, caps: CapsMode,
) -> (KeyVerdict, Option<KeyIntent>);

pub enum KeyVerdict { Pass, Eat, EatAndStep }

// core —— 参考实现，仅供 compiler 翻译验证与 Kani 证明，不进宿主
pub fn classify_ref(cfg: &Config, state: &EditState, event: &InputEvent) -> KeyVerdict;
```

**三条约束**

1. **语义升级替换的是图，不是代码。** 图按内容哈希命名，旧 DLL 也能加载新版图（前提是指令集兼容，见 §7）。
2. **DLL 不自己维护状态。** 状态只能来自 server 推送的 `next_state` 或命中的 `SpecFrame.next_state`，DLL 自己从不推演。今天 `tsf_keyevent.cpp:285` 的 `EvalEngineKeyEat` 和 `:427` 的 `RemoteEngineMirror` 一起删除。
3. **三方一致（N7）**：`interp(classify.bin) ≡ classify_ref ≡ step.verdict`。
4. **verdict 只取决于 α(state) 和按键（v1.4.1）**。词库确实会影响吞键（没有候选时，空格和数字键会被放行），但只能通过 `step` 事先写入 `EditState` 的字段（`page_len`、`in_compose`）起作用。所以判定本身不需要查词库。

**TSF 时序**

```mermaid
sequenceDiagram
    participant H as 宿主
    participant D as DLL（interp）
    participant S as server（runtime）
    H->>D: OnTestKeyDown(code, mods)
    D->>D: interp::key(classify.bin, cached_state)
    D-->>H: Eat / Pass
    H->>D: OnKeyDown
    alt 投机帧命中
        D->>D: spec_match(state_hash, epoch, intent)
        D->>H: RequestEditSession → 执行 host_tx（原子）
        D--)S: Consumed { base_hash, intent }（单向异步）
        S->>S: 采用预算结果 · 应用 delta · 刷新候选窗
    else 未命中
        D->>S: Step { event, base_hash }
        S-->>D: StepOutput（含 next_state、新一批 SpecFrame）
        D->>H: RequestEditSession → 执行 host_tx（原子）
    end
```

### 3.5 Effect（语义 → 世界）

```rust
pub enum Effect {
    HostTx(HostTransaction),
    Render(RenderCommand),
    Memory(MemoryDelta),
    Schedule { at_ms: u64, event: InputEvent },
}

pub struct HostTransaction {
    pub delete_before_caret: u16,   // 单位：字素簇
    pub commit_text: Option<String>,
    pub preedit: Option<Preedit>,
    pub caret_delta: i16,           // 单位：字素簇
}
```

**为什么用字素簇**：TSF 的 ACP 位置和 Android 的 `deleteSurroundingText` 都按 UTF-16 code unit 计数，iOS 的 `deleteBackward` 一次删一个用户可见字符。遇到 emoji、组合字符或扩展区汉字时，同一个“删 1 个”在三个平台上删掉的内容不同。所以协议层统一用字素簇，由适配器换算成宿主单位。

**为什么必须是原子事务**：Windows 沉浸式宿主禁止使用 `TF_ES_SYNC`（`ARCHITECT-V4.md:131-141`）。如果拆成多条命令，排队时会和下一次按键交错执行。一个事务必须在一次编辑会话回调里执行完。

```rust
pub enum MemoryDelta {
    LearnWord { word: String, weight: u16 },
    RecordDomainHit { domain: u8, word: String },
    LearnContextPair { prev: String, next: String },
    PinWord { word: String }, DemoteWord { word: String }, DeleteUserWord { word: String },
}
```

学词不直接写盘，只产出增量。增量什么时候生效，由 §3.10 的 epoch 规则决定。

### 3.6 PresentationModel 与 GridSpec

```rust
pub struct PresentationModel {
    pub revision: u64,              // 单调递增；渲染端丢弃过期帧；事件以此回指
    pub preedit: Option<Preedit>,
    pub items: Vec<CandidateItem>,
    pub highlight: usize,
    pub grid: GridSpec,
    pub badges: Badges,
    pub inline_prediction: Option<InlineGhost>,
}

pub struct CandidateItem {
    pub text: String,
    pub comment: Option<String>,
    pub label: String,              // 语义层生成默认编号 "1.".."9."；样式（1./①）由渲染层按 label_format 呈现（F3 边界）
    pub kind: CandidateKind,
}

pub struct GridSpec {
    pub orientation: Orientation,
    pub expanded: bool,
    pub page_size: u8,
    pub page_index: u16,
    pub digit_slots: Range<usize>,  // 页内 0..min(page_size, 9)（F1：固定 9 槽，0 键只吞不选）
}
```

语义层只决定**一维逻辑页**：当前是第几页、页内有哪几条、数字键对应哪个下标。二维折行、是否截断、在哪里截断，全部由渲染端按真实宽度决定。按「3」选中谁，只由 `digit_slots` 决定，与折行、字号、屏幕都无关。

**F3 实际边界（v1.4.2）**：语义层（core）权威生成 `digit_slots` 区间，经 `SessionSnapshot` postcard 末尾追加 + server 原子直传透传给候选窗（槽位数据不过 DLL、无往返），候选窗按三级优先级消费服务端槽位区间。编号样式（`1.`/`①`，`label_format`）归渲染层，由 `candidate_format.h` 的 `FormatLabel` 按样式生成。core 改槽位规则时渲染自动跟随，不再脱节。

### 3.7 排序空间与数值确定性（v1.4 修正 R23）

```rust
/// 1/1024 nat 的定点对数概率；排序空间唯一的数值类型
pub type LogProb = i32;

/// 完整的确定性决胜键：分数相同时依次比较
pub struct RankKey { pub score: LogProb, pub len: u8, pub entry_id: u32 }
```

**为什么“出口处量化”不够**：`engine/src/neural_lm.rs:11` 写明 ARM64 走 NEON FP16，其他平台走标量 kernel，`:271-280` 在运行时按 `target_arch` 选择。不同 kernel 的累加顺序不同，浮点值本来就不同；量化只是把分歧挪到量化边界上，出现概率降低，但没有消除。

**v1.4 的四条规则**

1. **`rescore` 只做整数推理**：INT8 × INT8 用 i32 累加，再用整数移位重新量化。整数加法满足结合律，NEON、AVX 和标量 kernel 可以做到逐位相同。FP16 路径退出排序空间。
2. **跨 kernel 逐位一致是构建门禁**（N5）：同一批输入在每个 kernel 上的输出逐字节比对。
3. **`core` 禁用 `RandomState`**：现有 engine 有 291 处 `HashMap/HashSet`，迁入 `core` 时一律换成 `BTreeMap` 或固定种子的哈希；并且禁止让迭代顺序影响输出（lint 加审查）。
4. **排序只用 `RankKey` 的全序比较**。现有 10 处 `sort_by(partial_cmp)` 一并清除。

### 3.8 StepOutput、SpecFrame 与 Provenance（v1.4 修正 R22）

```rust
pub type Hash128 = [u8; 16];

pub struct StepOutput {
    pub host_tx: Option<HostTransaction>,
    pub view: PresentationModel,
    pub memory: Vec<MemoryDelta>,
    pub next_state: EditState,
    pub state_hash: u64,
    pub epoch: u32,                  // 会话纪元；server 端任何自发状态变化都会递增
    pub provenance: Provenance,
    pub speculative: Vec<SpecFrame>, // 按能力位开启（D3，V2 决定默认值）
}

/// 投机帧：独立类型，不递归，不携带 memory delta 与渲染模型
pub struct SpecFrame {
    pub base_hash: u64,              // 只适用于这个状态
    pub epoch: u32,
    pub intent: KeyIntent,
    pub verdict: KeyVerdict,
    pub host_tx: Option<HostTransaction>,
    pub next_state: EditState,
    pub next_hash: u64,
}

pub struct Provenance {
    pub lexicon: Hash128,
    pub memory: Hash128,             // 哈希链：H(n+1) = H(H(n) ‖ delta)，增量计算，不扫描全量
    pub classify_graph: Hash128,     // 已涵盖与吞键相关的配置
    pub decode: Hash128,             // decode.bin 或现有管线的版本哈希
    pub models: Hash128,             // rescore 权重
    pub config: Hash128,             // 其余影响排序的配置
}
```

**投机帧的生命周期**

1. 每次 `step` 完成后，runtime 利用按键间隙，为最可能的 k 个下一键预先计算 `step`，**在 server 端保留完整结果**（包括 memory delta 和 view），只把精简后的 `SpecFrame` 推给 DLL。
2. DLL 命中后：在同一个回调里执行 `host_tx`，缓存 `next_state` 和 `next_hash`，然后**单向异步**发出 `Consumed { base_hash, intent }`。
3. server 收到 `Consumed` 后：直接采用之前保留的完整结果，**不重新计算**；应用 delta、刷新候选窗，再为新状态生成下一批 SpecFrame。
4. **冲突时以宿主文档里已经发生的事实为准**：如果 server 在此期间因 `Tick`/`Focus` 等自发事件递增了 epoch，就以帧的 `next_state` 为基础，把自己待处理的事件 rebase 上去（`step` 是纯函数，rebase 一定成立），然后推送新状态。
5. DLL 发现 epoch 不一致时，整批投机帧作废。
6. **Key 事件的 `step` 不依赖时间和线程调度**（N9）：时间只能通过 `Tick` 进入，memory 版本由 epoch 钉住。否则预先算好的帧在实际使用时可能已经过期。

**Windows 的边界**：候选窗由 `taishen_server.exe` 绘制，所以命中投机帧后，候选窗仍然要靠 `Consumed` 触发刷新。“零 IPC”只对宿主文档的编辑成立，这正好就是关键路径上需要省掉的那一段。

### 3.9 Capabilities

```rust
pub struct Capabilities {
    pub incremental_candidates: bool,
    pub composition_style: CompositionStyleMask,
    pub caret_rect: bool,
    pub uia: bool,
    pub mode_badge: bool,
    pub candidate_window: CandidateWindowOwnership,
    pub layout: LayoutId,
    pub touch_input: bool,
    pub surrounding_text: bool,
    pub runtime_in_process: bool,   // v1.4：移动端为 true，投机执行默认关闭
    pub interp_isa: u16,            // v1.4：宿主侧解释器指令集版本
}
```

平台差异只通过能力位判断，不写 `if platform == X`。

### 3.10 EditState、UserMemory 与 epoch（v1.4 修正 R21）

| 对象 | 生命周期 | 大小 | 所有权 | 是否序列化 |
|---|---|---|---|---|
| `LexiconSnapshot` | 进程级，只读 | 数十 MB（mmap） | `dict` | 否 |
| `UserMemoryView` | 按 epoch 只读 | 数 MB | `runtime` | 否（WAL 单独落盘） |
| `EditState` | 会话级 | **≤ 2KB（类型保证）** | runtime 的 SessionMap，DLL 缓存副本 | 是 |

```rust
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct EditState {
    pub buffer: heapless::Vec<char, 128>,      // v1.4.1 K4：64 → 128；溢出语义见下
    pub cursor: u8,
    pub compose_stack: heapless::Vec<u8, 16>,
    pub mode: ModeBits,                        // ascii · ascii_punct · full_width · traditional · vim_app · secure
    pub special: SpecialMode,                  // v1.4.1 K2：None | Calculator | NumberUpper | Unicode
    pub semicolon_active: bool,                // v1.4.1 K2：双拼分号编码键当前有效
    pub in_compose: bool,                      // v1.4.1 K2：组词态（部分上屏后继续编辑）
    pub page_len: u8,                          // v1.4.1 K1：当前页候选数 0..=9（F1 页上限固定 9），由 step 写入
    pub punct: PunctState,                     // 引号奇偶 + 尾随数字子状态
    pub rolling_cjk: heapless::Vec<char, 32>,  // 32 字滚动上文
    pub page_cursor: u16,
    pub memory_epoch: u64,                     // 本次组合钉住的 memory 版本
    pub view_rev: u64,                         // 当前展示的 PresentationModel.revision
    pub last_ts_ms: u64,                       // 只由 Tick 写入
    // ── v1.4.2：3 个派生/编排态字段，#[serde(skip)] 不进线格式（14 字段 postcard 不变），
    //    也不进 edit_state_hash（serde(skip) 字段进哈希会破坏 SpecFrame 序列化自洽）──
    #[serde(skip)]
    pub symbol_prefix: bool,                  // F1：buffer 首字符为 v（规则 20 收窄判据）
    #[serde(skip)]
    pub lattice_active: bool,                 // F6：语音候选态；决策 B1：投机预测器只服务拼音候选态
    #[serde(skip)]
    pub special_prefix: bool,                 // TD-5：buffer 为单字符 R/U/c（特殊模式桥梁，解除前缀死锁）
}
```

**哈希单源（v1.4.2，C3）**：`edit_state_hash` 收敛至 `EditState::feed_hash`（`crates/protocol/src/lib.rs`）单源方法，core 与 runtime 均委托它，消除双副本漂移（F2 曾因只改 core 漏 host 触发回归）。

**容量与溢出（v1.4.1 K4）**

- `sentence-blind-500.tsv` 中最长的拼音串为 54 个字符，48 字符以上的有 8 条；不分词连续打一整句，很容易超过 64。容量改为 128（512B）。改后 `EditState` 的总大小约 0.8KB，仍远低于 2KB。
- **溢出语义由 `core` 定义，并且是确定性的**：buffer 已满时如果还有新的字母键，先把**已经确定的最前一段**（组词栈里已选定的部分；没有已选定部分时，取首选候选覆盖的最长前缀）自动上屏，腾出空间后再接受这个键。这条规则作为 `HostTransaction` 的一部分原子执行。
- 属性测试覆盖：任意长度的输入都不会丢键，也不会 panic；溢出时上屏的文本，和用户在溢出点手动选定同一段前缀得到的结果逐字相同。

**epoch 规则（修正“显示的候选 ≠ 选中的候选”）**

1. `step` 产出的 `MemoryDelta` 由 runtime **同步**写入内存叠加层（微秒级），写入 WAL 是异步的。
2. 叠加层是多版本的。`step` 只能看到 `state.memory_epoch` 那个版本的视图。
3. **epoch 只在组合边界前进**：上屏、取消、失焦。组合进行中，候选列表只由 `(buffer, 钉住的视图)` 决定，所以屏幕上的第 3 个永远就是按 3 选中的那个。
4. memory 的版本因此由事件序列唯一决定，与后台线程的执行时机无关。A1 在真实使用中也成立。

```rust
pub trait MemoryView {
    fn epoch(&self) -> u64;
    fn lookup_phrase(&self, code: &str) -> Option<&str>;
    fn context_prior(&self, prev: &str) -> &[(String, u32)];
    fn is_pinned(&self, word: &str) -> bool;
    fn is_demoted(&self, word: &str) -> bool;
}
```

**为什么必须拆**：`Engine`（`lib.rs:665-706`）里混装着 `phrase_map`、`context_map`、`context_prior`、`pin_words`，规模在几十万到百万级。如果整体当作值返回，单次按键就会击穿 16ms，在 iOS 48MB 的内存上限下必然被系统杀掉。拆开之后，按键主路径只碰 2KB 的 `EditState`。iOS 进程被杀后可以用 2KB 恢复组合状态；桌面切换应用丢上下文的问题，也由 SessionMap 按进程/窗口托管来解决。

### 3.11 ContextSignal 与隐私边界（v1.4 修正 R28）

```rust
pub struct ContextSignal {
    pub app_class: AppClass,       // 终端 / IDE / 聊天 / 文档 / 浏览器 / 未知
    pub field: FieldKind,          // 普通 / 邮箱 / URL / 数字 / 搜索
    pub code_zone: bool,           // 代码区（非注释/字符串）
    pub secure: bool,              // 密码 / PIN / 安全输入
}
```

`secure = true` 时，以下行为由 runtime **统一强制执行**，适配器无权放开：

| 路径 | 行为 |
|---|---|
| 吞键 | 按 ASCII 直通（沿用 `tsf_contracts.h:25` `IsAsciiRequiredInputScope` 的判据）；同步写入 `EditState.mode.secure`，且适配器本地检测到安全框时直接 Pass（纵深防御，不等 server 往返） |
| EventLog | 不记录 |
| 学习 | 丢弃所有 `MemoryDelta` |
| 投机 | 不生成 SpecFrame |
| trace | 只保留计数，不采集内容 |
| SurroundingSync | 不保留 |

**EventLog（D5 的数据源）**

- 只记录 `(事件, 展示的候选, 最终选择, 选择耗时)`，按会话分块，**静态加密**（密钥放在 DPAPI / Keychain / Android Keystore）。
- 默认滚动保留 30 天；设置里提供一键清除；**从不离开设备**。只有用户主动操作时，才导出为文件。
- iOS 的日志放在 App Group 共享容器里，供容器 App 回放（V5）。

**网络边界（v1.4.1 K6，N12）**

现有的语音转写（`voice.rs:9`、`:210`）会 POST 到一个**可以配置的** whisper-server 地址。这意味着只要换一个地址，用户的语音就会离开本机，违反纯本地前提。

- runtime 在发起连接前**校验目标地址**：只允许回环地址（`127.0.0.1`、`::1`、解析结果为回环的 `localhost`），其他地址一律拒绝，并在设置页明确提示原因。
- 语音在 runtime 一侧作为 `InputLattice` 的生产者存在，**不进入 `core`**。长期目标是把 ASR 放进进程内（量化后的 Whisper / SenseVoice），彻底去掉 socket。
- `core`、`dict`、`interp` 在编译期就没有网络能力（N3）；runtime 是全系统**唯一**允许打开 socket 的地方，而且只能连接回环地址和自己的 IPC。

---

## 四、迁移映射

| 现状 | 目标 | 动作 |
|---|---|---|
| `engine/src/ffi.rs`（2,872 行 / 108 个 `pub extern`） | `interp`（宿主侧）+ `runtime`（server 侧） | 收敛为 3 + 1 个入口，见 §4.1 |
| `engine/src/lib.rs` 的 `Engine`（10,617 行） | `dict` + `core` + `runtime` | 按 §3.10 拆成三类生命周期 |
| `dictionary/mod.rs`（12,134 行，全仓库最大）、`dictionary/mapped.rs`（2,620 行） | 只读查询 → `dict`；`write_back.rs`、`user_io.rs` → runtime 的 `UserMemory` | v1.4.1 K7：按“只读 / 可写”拆开，`dict` 中不得留下任何写方法（H2） |
| `voice.rs`（可配置 HTTP） | runtime 的语音格生产者 | 只允许回环地址（N12） |
| `query_all`（`:3716`）和 `query_all_shuangpin`（`:6092`） | `core::codec` + `core::pipeline` | 双拼降为信道 `S` 的一种，下游共享 |
| `lib.rs:646-655` 的 5 个 side-table | `core::pipeline` | 合并为单一 `CandidateRecord`（含 `ScoreTrace`） |
| `neural_lm.rs`（NEON FP16 / 标量 kernel） | `rescore` | 改为纯整数推理；跨 kernel 逐位一致 |
| engine 中的 291 处 `HashMap/HashSet` | `core` 中改为确定性容器 | 禁用 `RandomState`；迭代顺序不得影响输出 |
| `tsf_keyevent.cpp:285` `EvalEngineKeyEat`、`:427` `RemoteEngineMirror` | `schema/classify.toml` → `classify.bin`；参考实现 `core::classify_ref` | 删除；原有 7 个快照字段（`:276-282`）由 α(state) 覆盖，内部的 `GetKeyState` 改为事件参数 |
| `tsf_keyevent.cpp`（1,023 行）中的标点/配对/小键盘/小数点/Vim 逻辑 | `schema/punct_fst.toml` → `classify.bin` | 下沉 |
| `punctuation.rs`、`input_routing.rs` | 同上 | 与 Windows 合并（10 对 vs 6 对的漂移随之消失） |
| `tsf_keyevent.cpp:22,88,93,98` 的全局静态变量 | `EditState.mode` + 编译进图的配置位 | 适配层零业务状态 |
| `candidate_layout.rs`（466 行） | `core`（一维页）+ `render/mac-nsh` | 删除 `:338-342` 的按行编号 |
| `settings_view.rs` | `render/desktop-nsh` | 直接复用 |
| `preferences.rs`、C++ `ImeConfig`、`config_reader.cpp` | `schema/settings.toml` | 三份定义合并为一份生成物 |
| `lib.rs:724-726` `ranking_v2` / `shadow_snapshot` | 删除 | 双轨逃生舱 |

### 4.1 FFI 入口（写死签名）

```rust
// ── 宿主侧：crates/interp（静态链接进 DLL / .ime / 移动端适配器；指令集冻结）──

/// 校验 ISA 版本与内容哈希，返回只读图句柄；失败返回 null
pub extern "C" fn taishen_interp_load(
    graph_ptr: *const u8, graph_len: usize,
) -> *const ClassifyGraph;

/// 吞键判定 + 意图翻译；0 = Pass, 1 = Eat, 2 = EatAndStep
pub extern "C" fn taishen_interp_key(
    graph: *const ClassifyGraph,
    state_ptr: *const u8, state_len: usize,
    code: u32, mods: u32, caps: u32,
    intent_out: *mut u8, intent_cap: usize, intent_len: *mut usize,
) -> u8;

/// 在缓存的投机帧中查找；命中返回下标，未命中或 epoch 不符返回 -1
pub extern "C" fn taishen_interp_spec_match(
    frames_ptr: *const u8, frames_len: usize,
    state_hash: u64, epoch: u32,
    intent_ptr: *const u8, intent_len: usize,
) -> i32;

// ── server 侧：crates/runtime ──

/// 单帧请求、单帧应答（postcard 编码）；无隐式状态
pub extern "C" fn taishen_step(
    runtime: *mut RuntimeHandle,
    req_ptr: *const u8, req_len: usize,
    out_ptr: *mut *mut u8, out_len: *mut usize,
) -> i32;
```

108 个细粒度函数的问题不在于数量多，而在于**隐式状态**：调用方先读 `candidate_count`、再读 `candidate`，两步之间状态可能已经变了（`business-flow.md:262` 的警告就是这么来的）。帧式入口没有中间状态可以暴露。

### 4.2 迁移原则

不采用“先保留旧实现，再慢慢对齐”。理由与人手无关：**双轨每多存在一天，状态空间就多一倍，隐蔽的分叉也随之增加**，10 对 vs 6 对已经证明了这一点。开发分支上的一段逻辑，要么迁完，要么不动。唯一的例外是 §7 为旧 DLL 保留的进程级兼容窗口。

---

## 五、Schema 与代码生成

### 5.1 声明式资产

```
crates/schema/
  settings.toml          设置项：key / type / range / default / page / control / i18n
  protocol.toml          契约版本、字段表、兼容区间
  keymaps/*.toml         平台键码 → KeyIntent（键为 code × keypad × mods）
  layouts/*.toml         移动端规范布局几何（归一化坐标）
  classify.toml          模式状态机与吞键规则（ModeFSM，只读 α(state)）（v1.4.1）
  punct_fst.toml         标点/配对/小数点/Vim 的 Mealy 机
  channels/*.toml        信道模型：全拼/双拼方案/T9/模糊音/纠错/触控偏移
  ranking_weights.toml   排序权重（外置，可差分回放）
  objective.toml         价值权衡：KSPC · 遗憾率 · 位置稳定性的权重（产品负责人拍板）
  ini_layout.toml        config.ini canonical 布局单一真源（v1.4.2 F7）：节/键序/默认值，
                         settings 进程与 server 共用，退出手写第四份设置表
```

`xtask codegen` 生成 Rust 强类型、C++ 常量、文档表和 JSON Schema，CI 运行 `git diff --exit-code`。`compiler` 读取 `keymaps + classify + punct_fst + settings` 生成 `classify.bin`。

### 5.2 标点是 Mealy 状态机，不是查找表

| 逻辑 | 现状位置 | 为什么不是纯映射 |
|---|---|---|
| 中文引号奇偶翻转 | `punctuation.rs:55-72` | 要记住上次输出的是开引号还是闭引号 |
| 数字后小数点保持半角 | `tsf_keyevent.cpp:37-62` | 要记住上一个上屏字符是不是数字 |
| 成对符号光标左移 1 格 | `tsf_keyevent.cpp:122-135` | 需要配对表和插入位置 |
| 小键盘 `+`/`*` 补 Shift | `tsf_keyevent.cpp:183-189` | 需要键位上下文 |
| Vim 模式 `Esc`/`Ctrl+[` | `tsf_keyevent.cpp:229-237` | 需要应用级模式 |

```toml
[[transition]]
from = "QuoteDoubleOpen"
on   = "quote_double"
out  = "”"
to   = "QuoteDoubleClosed"

[[transition]]
from = "AfterDigit"
on   = "period"
out  = "."
to   = "AfterDigit"
```

`compiler` 在编译期做三项检查：**全状态穷举**（每个 `(state, key)` 都有唯一定义）、**可达性**（没有死状态）、**冲突**（同一输入不能有两个输出）。检查通过后，结果编入 `classify.bin` 的 P 层，五个平台共用同一台自动机。

### 5.3 设置项生成

设置项今天有三份定义，必然会漂移。统一到 `settings.toml` 后，生成 Rust 强类型 `Settings` 和校验器。`apply`（设置改动走哪条生效路径）属于行为，不属于 schema，放在 runtime 的 effect 表里。凡是影响吞键的设置项，变更时都会触发 `classify.bin` 重新编译并推送。

**v1.4.2 现状**：`taishen_settings`（`platform/windows/settings/`，独立 Rust crate）编译期穷举消费 `protocol::generated_settings::{SettingKey, SettingType}`（xtask 从 `settings.toml` 生成），设置进程已退出手写第四份设置表（F7）。

---

## 六、一致性与验证管线

### 6.1 断言对象

```rust
pub struct Outcome {
    pub composition: Option<Composition>,
    pub commit: Option<CommitOp>,
    pub candidates: Vec<CandidateItem>,   // 已排序、已编号
    pub grid: GridSpec,
}
```

回放只断言 `Outcome` 逐条相同，不比较中间产物、像素或布局树。

### 6.2 七层验证

| 层 | 手段 | 证明 / 覆盖 | 运行位置 |
|---|---|---|---|
| **纯净度** | `core` / `interp` 使用 `#![no_std]` | IO 和时钟在编译期就不存在 | 编译器 |
| **图正确性** | **翻译验证**：在抽象状态空间 α(state) × 全部按键上，穷举比对 `interp(classify.bin)` 与 `classify_ref` | N7 前半段；每次构建都跑，秒级 | CI |
| **数值一致性** | `rescore` 各 kernel 逐位比对；五平台 `Outcome` 比对 | N5、§6.3 | CI |
| **有界证明** | Kani：① α 抽象可靠（α 相同 ⇒ verdict 相同）；② `step.verdict` 仅取决于 α(state) 与按键（非确定性词库桩证明词库不直接改变当前步 verdict）；③ 解释器执行任意合法图都不会 panic，并且一定终止（ISA v1 无回跳 DAG 从结构上保证终止，Kani 证明零 panic 与边界安全） | N7 后半段 | CI（夜间） |
| **确定性** | 属性测试：随机事件序列 × 全部 keymap；`Provenance` 回放逐位复现 | N6、N9 | CI |
| **质量基线** | `exam-cases.tsv` 意图基线（硬约束）+ **语料反演**（D6：文本 → 按键序列 → 解码 → 比对原文） | Top-1/Top-3、KSPC、字准确率 | CI |
| **升级门禁** | **反事实回放**（D5）：在用户本机上用最近 30 天历史回放，判断新版本是否退化 | N8 | 用户设备 |

- “录 50 个会话”只用作调试手段，不作为验收门禁。
- “与旧 27 阶段逐条对拍”已删除，否则会把历史 bug 固化成标准答案。
- `exam-cases.tsv` 是**产品负责人的意图声明**，在优化中作为硬约束，不会被语料统计覆盖。

### 6.3 跨平台一致性

在相同的 `Provenance` 下，同一 `(keymap, EditState, 事件序列)` 在五个平台上运行，`Outcome` 必须完全相同。`Capabilities` 不同时，`HostTransaction` 的形态可以不同，但候选序列、`digit_slots` 和上屏文本必须一致。

### 6.4 渲染一致性

渲染端上报“画了哪些槽位、按什么顺序、每个槽位的文本”，与 `digit_slots` + `items` 比对，不比较像素、布局树或宽度。

---

## 七、构建与发布

```
cargo build -p schema -p protocol -p dict -p rescore -p core -p interp -p runtime -p trace
cargo run   -p compiler -- classify   # → classify.bin + 翻译验证报告
cargo build -p platform-win-tsf -p platform-win-imm32
```

**产物矩阵**

| 平台 | 产物 | 最小支持 |
|---|---|---|
| Windows | `taishen_ime.dll` / `_x86` · `.ime` · `taishen_server.exe` · `taishen_settings.exe` | Win10 1809 |
| macOS | `TaishenIME.app` | macOS 14 |
| Linux | `taishen-daemon` + IBus/Fcitx5 插件 | 待定 |
| iOS | Keyboard Extension + 容器 App（负责回放与设置） | iOS 15 |
| Android | IME APK | API 26 |

**版本六件套**

| 版本 | 载体 | 变更规则 |
|---|---|---|
| 产品 | `VERSION` | 发版时递增 |
| 契约 | `protocol.toml` | 任何字段变更都递增 |
| **指令集（ISA）** | `interp` | **极少变更**；现行 ISA_VERSION = 2。N-1 双图降级已退役（C3）：server 只编译并下发当前 ISA 单一真源图 |
| 键位/标点/吞键配置 | `classify.bin` 内容哈希 | 自动产生，不需要升级契约版本 |
| 词库 | `resources/VERSION.json` | 词库同步时递增 |
| 解码/模型 | `decode` / `models` 哈希 | 经门禁切换 |

**发布与兼容策略（v1.4.2 拍板：单真源、不混跑）**

1. `min_ipc_version = current_ipc_version = 6`（F8）。发版要求 DLL 与 server **同版本升级**，不再维护混跑矩阵。
2. 旧版本 DLL（IPC v2/v3/v5）握手时 server 直接返回 `version_mismatch`，客户端干净透传不吞键（Fail-Fast），**不设协议翻译层**——旧协议的词汇绝不进入 `protocol` 或 `core`。
3. N-1 双图降级已退役（C3）：server 只编译并下发当前 ISA 单一真源图；客户端 ISA 失配时维持既有同步 IPC 回退行为。
4. 保留熔断规则：server 失联/卡死时，首键经非阻塞 `PeekNamedPipe` 立即感知并 **Pass**（实测 0.03ms），永不吞键（沿用 `ARCHITECT-V4.md` 的熔断规则）。

**打包校验链**：schema 零 diff → 契约快照 → `no_std` 纯净度 → `clippy` 禁用规则（`RandomState` / `partial_cmp`）→ **classify 图翻译验证** → **rescore 逐位一致** → 属性测试与 Provenance 回放（含 N11/N12）→ exam 基线 + **语料反演** → Kani（夜间结果 ≤ 24h）→ 平台构建 → 产物哈希。

---

## 八、演进

评审二主张一次性原子重构，**不采纳**，理由与人手无关：**用户机器上跑着旧版 DLL**，覆盖安装后混跑是常态。开发可以一次到位，发布不能。划分阶段是为了让每个版本都能发布，不是为了让每一步都变小。

| 阶段 | 目标 | 门禁 |
|---|---|---|
| **S0 契约、生成与裁判** | `schema`（含 `classify.toml`）+ `protocol` 落地（含 `rev`、`epoch`、`SpecFrame`、`ContextSignal.secure`、`page_len`、`special`、`buffer: 128`）；codegen 零 diff；不变量与裁判三件套（exam / 语料反演 / 事件流录制）进 CI | 依赖图零违规；契约快照稳定；`RandomState` lint 生效；基线留痕 |
| **S0.5 解释器与 classify.bin v1** | 冻结 `interp` ISA v1；`compiler` 产出第一版 `classify.bin`（α(state) + `classify.toml` 现有吞键规则）；DLL 改为“解释器 + 图”；删除 `EvalEngineKeyEat` / `RemoteEngineMirror` | ISA 文档冻结（通过 S2 `punct_fst` 草案试编）；翻译验证穷举通过；旧 ISA 回退路径实测通过 |
| **S1 内核分层与数值确定性** | `Engine` 与 `dictionary/mod.rs` 拆三件；`EditState` 定容与溢出语义；memory epoch；`rescore` 整数化；决胜键；`voice.rs` 迁入 runtime 并加回环校验；`core` 开 `no_std` | N4/N5/N6/N9/N12；跨 kernel 逐位一致；exam 与语料反演不退化 |
| **S2 键位与标点 FST** | 五平台 keymap + `punct_fst` **编入 `classify.bin`**；两份旧实现删除 | **DLL 二进制哈希在 S1 和 S2 两个版本之间不变**（D2 的实证）；全状态穷举无冲突 |
| **S3 管线图化与门禁** | 27 阶段 → 信道 FST + 召回 → 打分（`ScoreTrace`）→ 过滤；按 V1 结果决定是否引入 `decode.bin`；EventLog + 反事实门禁 + 慢脑 v0 + `objective.toml` 上线 | 每个候选分数都可归因；exam + 语料反演不退化；N8/N10/N11 通过；V1、V5 结论落档 |
| **S4 网格、渲染与投机** | `GridSpec` 一维页；渲染消费 `digit_slots`；Windows 投机帧按 V2 结论启用 | 跨平台槽位序列 100% 一致；V2 结论落档 |
| **S5 平台补齐** | Linux / Android / iOS | 各自 keymap、layout、能力位；`Outcome` 一致 |

- **S0.5 是整个演进的支点**：从这一步开始，后续所有语义升级都不再受旧 DLL 约束，§7 的混跑问题从根上消失。
- **S1 是最大的一次结构变化**，也是唯一没有渐进版本的一步：`EditState` 要么是 2KB 的值，要么不是。
- **S3 是质量拐点**：`ScoreTrace` 和语料反演让排序从“修一个坏例”变成可度量的优化问题。

---

## 九、结构不变量

| # | 不变量 | 证明方式 |
|---|---|---|
| **N1** | `core` 没有度量输入 | 依赖图中没有字体/图形 crate |
| **N2** | `protocol` 没有平台词汇 | 禁用标识符（`vk`/`scan`/`keycode`/`win`/`cmd`）检查 |
| **N3** | `core` 和 `interp` 没有 IO | `#![no_std]`：`fs`/`time`/`net`/`thread` 在编译期不存在 |
| **N4** | `EditState` 可往返，且 ≤ 2KB，buffer 溢出不丢键 | `heapless` 定容（`buffer: 128`）+ `const_assert!(size_of ≤ 2048)` + 编码后长度 ≤ 2048 + serde 往返相等 + 溢出属性测试 |
| **N5** | 排序空间只有整数，`rescore` 跨 kernel 逐位一致，平分时有确定的决胜顺序 | `core` 禁止 `f32/f64` 和 `RandomState`；kernel 逐位比对门禁；排序只用 `RankKey` |
| **N6** | 每个 `Outcome` 都可由 `Provenance` + 事件切片逐位复现 | CI 回放 + 哈希比对 |
| **N7** | `interp(classify.bin) ≡ classify_ref ≡ step.verdict` | 翻译验证（穷举 α(state) × 按键）+ Kani（α 抽象可靠、verdict 仅由 α(state) 与按键决定、解释器零 panic） |
| **N8** | 慢脑权重补丁、词库、`decode`、模型的升级都必须经过反事实门禁 | `GatedUpgrade` 只能由门禁构造函数产出；**用户操作和在线学词不受此约束** |
| **N9** | Key 事件的 `step` 结果与时间和线程调度无关 | 时间只能通过 `Tick` 进入；memory 视图由 `memory_epoch` 钉住；属性测试注入随机调度 |
| **N10** | 用户的显式操作（pin / demote / delete）永远优先于任何自动策略（D7 反射锁定、慢脑补丁） | 类型约束：自动策略的输出不得覆写用户标记 |
| **N11** | `secure` 字段不记录日志、不学习、不投机、不采集 trace | runtime 的单一入口检查 + 适配器本地纵深直通 + 属性测试 |
| **N12** | 除本机回环和自身 IPC 外无任何网络出站（含语音转写等本地服务，v1.4.1） | runtime 唯一连接入口校验（只允许 `127.0.0.1` / `::1` / 回环 `localhost`）+ `core`/`dict`/`interp` 编译期 `no_std` 物理禁用网络 |

> **N9 组合期钉住的唯一显式例外（F6 拍板口径）**：仅限 N10 用户主权显式操作——候选窗显式右键「置顶/降权/删词」与 `Ctrl+Delete` 删词。此类操作必须**立即**重钉 `memory_epoch` 并刷新当前候选窗（用户体验上点完必须立即有反应）。任何**非显式**记忆写入（在线学词、自动策略等）在组合期内绝不改变 `session.state.memory_epoch`（回归单测锁死）。实现见 `runtime/src/host.rs::apply_memory_op_and_refresh` 与 `step_event` 的 `had_delete_user_word` 分支。

**工程约束**

| # | 约束 | 校验 |
|---|---|---|
| C1 | 平台适配层没有业务状态，没有标点/排序分支。已落地结构规则（F8）：服务端同一函数 `taishen::rt::` 语义命令 < 3；禁 `switch(effVk)` / `effVk ==` 分支 + ≥2 语义命令；客户端 `tsf_key_sink` / `imm32_ime` 仅保留 effVk 模式切换路由链（无引擎语义命令） | `tools/check_structure.py` 结构门禁；`C1_STRUCTURAL_WHITELIST = {}`（E1 清零，测试模拟壳迁出至 `platform/windows/test/legacy_keyevent_harness`） |
| C2 | `protocol` 只依赖 `serde` 和 `heapless`（`no_std` + `alloc`，v1.4.1） | `cargo tree` |
| C3 | 平台之间不通过文件或注册表共享状态 | 禁止适配层直接读写配置 |
| C4 | `core` 只公开 `classify_ref` 和 `step`；`interp` 只公开 `load` / `key` / `spec_match` | `cargo public-api` diff |

---

## 十、待验证清单

已采纳：D2（解释器 + 数据下发）、D4（内容寻址）、D5（反事实门禁）、D6（语料反演）、D8（Kani）。需要数据才能决定：D1（WFST 整图化）、D3（投机执行）、D7（反射锁定）。另外两项是对已采纳设计的可行性验证：V4（Kani 的适用范围）、V5（回放成本）。

**所有验证都遵守纯本地前提**：只使用本机数据，不做任何回传；需要汇总时，只能由用户主动导出文件。

### V1 · WFST 图规模与质量（D1）

**方法**
1. 用 `system_dict.db` 的 37 万词构造 `L`，用 bigram 构造 `G`，用现有双拼/全拼规则构造 `S`。
2. 用 `rustfst` 离线组合，并做确定化和最小化，记录每一步的状态数、弧数和文件大小。
3. 第二遍用 `rescore` 重排（神经 LM 和手工特征都在这一遍，不进入静态图）。
4. 在同一台机器上比较“单次解码耗时”和“质量”。

**判据**（全部满足才算通过）
- `decode.bin` ≤ 100MB；mmap 后常驻内存 ≤ 现有词库的 1.5 倍
- 单次解码 P99 ≤ 现有管线的 1.2 倍
- **exam 基线不退化**
- **语料反演的 Top-1 字准确率 ≥ 现有管线**

**不通过则**：只对 `S`（音节信道）做 FST，`L∘G` 保持现有结构迁入 `core::pipeline`。

**V1 实测结论（2026-12-10，`docs/reviews/VERIFY-V1-2026-12-10.md`，判定：降级）**
- 判降级，执行上方「不通过则」分支。用户 2026-12-10 拍板**走 B（词典层静态化）**（`docs/reviews/VERIFY-V1-B-2026-12-10.md`）：D0–E1 六批实施完成，`decode.bin` 27.49 MiB、开启组峰值 56.05 MB、exam/corpus/确定性哈希零漂移。
- **默认关闭**（`TAISHEN_DECODE_BIN` 未设置时行为与现状完全一致），是否转正为默认由产品决定。

### V2 · 投机执行（D3）

**V2a · Windows（主测平台，收益所在）**
- 方法：在 AppContainer 宿主（任务栏搜索、UWP 应用）和普通宿主（Notepad++、浏览器）中，分别以 k = 0 / 4 / 8 对照；开关是调试设置项。
- 判据：命中率 ≥ 60%；TSF `OnKeyDown` 到 `host_tx` 执行完毕的 P99 改善 ≥ 30%；`Consumed` 积压 P99 ≤ 1 帧；server 平均 CPU 增量 ≤ 单核 1%。
- 不通过则：只在 AppContainer 宿主中开启，或者整体关闭。

**V2a 实测结论（2026-12-11，S4-2 落地时实测，判定：收益不足）**
- 投机帧实现落在「DLL 命中 → 仍一次 IPC 往返，server 端零重算」，收益 = 单次 `step` 耗时（不同于 §3.8 原意的「省整个往返」）。
- 预测覆盖不到字母键，收益不足。**默认关闭**：`spec_max_frames = 0`（`crates/runtime/src/host.rs`），开启与否待后续按 V2a 判据重估。

**V2b · 移动端（默认关闭）**
- 移动端的 runtime 在进程内运行（`runtime_in_process = true`），本来就没有 IPC 可以省。
- 只有当进程内 `step` 的 P99 超过 8ms 时才测。测法：开关是调试设置项（iOS/Android 无法设置环境变量），在真机上记录延迟和每小时耗电。
- 判据：P99 改善 ≥ 30%，且耗电增量 ≤ 3%/小时。

### V3 · 反射锁定（D7）

**这是产品决策，不是技术决策**，而且受纯本地约束，不能做多用户对照实验。

**方法**
1. 本机记录选择耗时（只保存聚合统计）。
2. **单机交替对照**：按天交替开关锁定（耗时 < 300ms 且方差小的 `(编码 → 位置)`），连续四周。
3. 只用本地指标比较锁定日和对照日的 KSPC 与遗憾率；结果只展示给用户本人。
4. 第一批样本是产品负责人自己的设备；其他用户如果愿意，可以主动导出聚合报告。

**判据**
- 锁定日的 KSPC 比对照日低 ≥ 5%
- 显式操作优先是不变量（N10），**不作为指标**；违反 N10 等于构建失败

**不通过则**：D7 只记录选择耗时（供慢脑作为特征使用），不锁定位置。

### V4 · Kani 的适用范围（D8）

**方法**
1. α 抽象可靠性：buffer ≤ 4，覆盖全部 KeyIntent。
2. `step.verdict` 仅取决于 α(state) 与按键：使用非确定性词库桩，证明词库不能在同一步内直接改变 verdict（只能通过 `step` 写入的 `EditState` 字段间接影响下一次吞键），buffer ≤ 4。
3. 解释器执行任意合法图都不会 panic 且无越界（ISA v1 无回跳 DAG 从结构上保证终止）：图规模 ≤ 64 个状态。

（classify 图的等价性由每次构建的翻译验证负责，不依赖 Kani。）

**判据**：单条属性 ≤ 30 分钟；失败时必须给出真实反例，而不是超出范围导致的 inconclusive。

**不通过则**：Kani 只用于 `interp` 和 `punct`，其余两项退回属性测试加翻译验证。

### V5 · 反事实回放成本（D5）

**方法**
- 桌面：用 30 天的真实日志（约 20–50 万次 `step`），在 runtime 的后台线程中回放。
- iOS：在**容器 App** 里用 `BGProcessingTask`（充电加空闲时）回放 App Group 中的日志。**键盘扩展不能执行后台任务**。
- Android：用 WorkManager，约束条件为充电加空闲。

**判据（原始）**
- 桌面 ≤ 60 秒，并且在低优先级线程中运行，对按键延迟没有可测量的影响
- 移动端在一次后台任务窗口内（≤ 5 分钟）完成，没有被系统终止，内存峰值记录在案

**V5 实测结论（2026-12-11，`docs/reviews/VERIFY-V5-2026-12-11.md`，判定：降级）**
- 20 万步回放实测 **29.5 分钟**（8.84 ms/步，八个会话块 8.01–10.06 ms），超原始判据 29.5 倍；50 万步外推 73.7 分钟。
- 成本 99.95% 在 `step_event` 计算（神经 LM 重排 + 候选生成 + 快照构建），解包仅 0.86 s／167.9 MiB → 优化 I/O 或解密无意义。
- 低优先级后台线程对前台保护有效：P50/P99 仅 **1.22–1.23×**（< 1.5× 阈值），后台自身被拖慢 1.14×。
- 原始「≤ 60 秒」隐含 0.12–0.3 ms/步，与实测差 30–70 倍，属规划期未验证的成本假设；即便对真实短词日志打 3 折，判据 1 仍失败。

**判据修订（降级后，待产品确认后生效）**
- 桌面：D5 门禁改为**计划性后台维护任务**（升级前 / 夜间 / 空闲触发），不再要求 60 s 窗口；硬判据改为「前台 P50/P99 ≤ 1.5× 且后台任务可跑完」，并加「增量优先」——只回放上次门禁以来的新增日志，全量回放作为发布前一次性动作。
- 移动端：维持 ≤ 5 分钟窗口，但必须抽样或分片。按桌面 8.84 ms/步、移动端 2–4× 估算，5 分钟仅容 8 500–16 000 步，30 天全量在单窗口内不可行。

**不通过则**：移动端改为抽样最近 7 天，或者按会话分片、在多个窗口内断点续跑。

### 验证结果的归宿

每项验证完成后写一份 `docs/reviews/VERIFY-V{n}-{日期}.md`，结论只有三种：**通过**（进入对应阶段）、**降级**（执行“不通过则”分支并更新本节）、**否决**（从路线图移除并记录原因）。**不允许“结果不理想但先上”。**

---

## 十一、分岔决策（已拍板）：server 语言归属

| 选项 | 做法 | 后果 |
|---|---|---|
| **A** | Windows 上仍用 C++ 的 `taishen_server.exe`，把 Rust 的 runtime 作为静态库嵌入 | 候选窗保持 D2D，桌面渲染长期双轨 |
| **B** | `taishen_server.exe` 改为 Rust（runtime 就是它） | 候选窗可以用 NSH，桌面渲染统一 |
| **C** | 先做 S0–S1，语言到那时再定 | 推迟决策 |

**已拍板（2026-12-08）：方案 3「部分下沉」，并已落地完成。** 拍板口径「统一语义，不同渲染」：候选窗/工具栏/UIA/WASAPI 留 C++（`ZBID_UIACCESS`、UIA Provider、输入热路径均已真机验证）；9 页设置中心与自研 D2D 控件库拆为独立 `taishen_settings.exe`（Rust/NSH，`platform/windows/settings/`），编译期穷举消费 `protocol::generated_settings`（F7 设置真源统一）。方案 B（全 Rust + NSH 统一渲染）被否：它追求「统一渲染」而非「统一语义」，需自行补 `CreateWindowInBand(ZBID_UIACCESS)`，且空闲工作集 36.7–42.5 MB（超内存门禁 1.6–1.9×）、体积 +138%。执行拆解与验收见实施计划书 §10.3（S6-1…S6-4 全部完成）。

---

## 十二、反模式清单

| 反模式 | 为什么错 | 正确做法 |
|---|---|---|
| 渲染端计算候选顺序或数字键映射 | 语义泄漏到呈现层 | `digit_slots` 和 `items` 由 `core` 给出 |
| 语义层决定二维折行或截断 | 需要宽度，语义层拿不到 | 只给一维逻辑页，折行归渲染端 |
| 适配层决定输出文本 | 多份实现必然漂移 | `punct_fst` → `classify.bin` |
| 共享层写 `if platform == X` | 每加一个平台就要改共享层 | 用能力位 |
| `EditState` 里装用户记忆 | 2KB 变成数十 MB | `UserMemoryView` 加 epoch |
| reducer 内部写盘或学词 | 状态不再是值 | 用 `Memory` effect |
| 直接调用系统时钟 | 回放无法复现，投机帧会过期 | `InputEvent::Tick` |
| 宿主操作拆成多条命令 | 异步编辑会话中会交错 | `HostTransaction` |
| **把语义静态链接进 DLL** | 热升级混跑时语义分裂成两套 | `interp` + `classify.bin` |
| **吞键规则内部调用 `GetKeyState` 读全局状态** | 依赖平台隐藏状态，无法在无窗口环境复现，跨平台分叉 | 修饰键和小键盘标志一律作为事件参数传入 |
| **DLL 自己维护状态镜像** | `RemoteEngineMirror` 的翻版 | 只缓存 server 推送的状态 |
| **投机帧被本地消费后不回报** | server 和 DLL 状态分叉 | `Consumed` + rebase |
| **异步应用记忆后重算选词** | 屏幕上的第 3 个和按 3 选中的不一致 | 钉住 `memory_epoch`，事件带 `rev` |
| **浮点进入排序，或指望量化消除分歧** | 恰好落在量化边界上的值仍会翻转 | 整数推理 + 逐位一致 |
| **用哈希表迭代顺序决定输出** | 每个进程的随机种子不同 | 确定性容器 + `RankKey` |
| **`secure` 字段进入日志或学习** | 隐私事故 | N11 统一拦截 |
| **允许语音或扩展配置任意远程 HTTP 地址** | 改一个配置就击穿纯本地边界 | runtime 强制仅允许本机回环地址（N12） |
| **用多用户对照实验验证纯本地功能** | 需要回传数据，违反前提 | 单机交替对照 |
| 用截图或布局树验证一致性 | 字体差异会让比对永远失败 | 槽位断言 |
| 为灰度保留双轨开关 | 每多存在一天，状态空间就多一倍 | 单轨，靠门禁守住质量 |

---

## 十三、第一块砖

详细工作包、并行泳道与机器门禁见 [IMPLEMENTATION-PLAN-OMNIPLATFORM.md](IMPLEMENTATION-PLAN-OMNIPLATFORM.md)。

**P0 · 开工准备**
- 仓库根目录新建 workspace，`engine` 作为成员，依赖表不变且 exam 与语料反演不退化（产物 SHA256 记录留档）
- 冻结基线（`tools/baseline/2026-12/`）：exam、`sentence-blind-500`、article、单键延迟、内存峰值、双进程差异

**S0-1 · schema 与 codegen**
- `settings.toml` 录入现有的 66 个键，并标注哪些键影响吞键（决定是否编译进 `classify.bin`）
- `protocol.toml`、`keymaps/*`（含 `keypad` 维度）、`classify.toml`（现有吞键规则声明化）、`punct_fst.toml`（骨架）、`layouts/*`（先只放占位）
- `xtask codegen` 生成 Rust 强类型和 C++ 常量；CI 检查零 diff

**S0-2 · protocol crate**
- `#![no_std]` + `alloc`，仅依赖 `serde` 和 `heapless`（C2）
- 定义 `InputEvent`（含 `rev`）、`EditState`（`heapless`、`buffer: 128`、`mode` 含 `secure`、`special`、`semicolon_active`、`in_compose`、`page_len`、`memory_epoch`、`view_rev`）、`PresentationModel`、`GridSpec`、`HostTransaction`（字素簇）、`MemoryDelta`、`StepOutput`、`SpecFrame`、`Provenance`、`ContextSignal`（`secure`）、`Capabilities`、`KeyIntent`、`LogProb`、`RankKey`
- 契约快照；N4 的三条断言

**S0-3 · 不变量与裁判三件套**
- `tools/check-structure.ps1`：依赖图（§2.3 全表）、N2 禁用标识符、C1 禁止业务符号清单、C2 依赖集、C4 公开 API；`clippy.toml` 禁用 `RandomState` / `partial_cmp`
- 裁判三件套进 CI：`exam-cases.tsv`（当前基线：非缺陷组 279/292，L1 92/96 / L2 59/63 / L3 13/13 / L4 66/75 / L5 58/60）、`tools/corpus_invert` 语料反演基线、开发期事件流录制
- 先把已知红项逐条登记，再看它一条条清零

**S0.5-1 · 解释器**
- 写出 `docs/modules/interp/ISA-v1.md`（无回跳 DAG + Mealy 转移表，并用 S2 的 `punct_fst` 草案试编确认表达力），评审后冻结
- `compiler classify` 产出 v1 图，翻译验证器接入 CI
- 实测旧 ISA 回退路径：同步 IPC，50ms 超时后 Pass

**S0 完成判据**：codegen 零 diff；`protocol` 通过 N2、N4、C2；裁判三件套在 CI 留痕；红项清单已登记。

---

## 附：文档关系

| 文档 | 关系 |
|---|---|
| [IMPLEMENTATION-PLAN-OMNIPLATFORM.md](IMPLEMENTATION-PLAN-OMNIPLATFORM.md) | 全平台架构实施计划书（工作包、泳道、门禁与验证排期） |
| [ARCHITECT.md](ARCHITECT.md) | 当前架构骨架 |
| [ARCHITECT-V4.md](ARCHITECT-V4.md) | 进程边界与熔断规则（§7 回退、§11 语言归属） |
| [reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md](reviews/ARCHITECTURE-OMNIPLATFORM-REVIEW-2026-12-05.md) | 评审一 → v1.1 |
| [reviews/architecture_omniplatform_review2_2026_12_05.md](reviews/architecture_omniplatform_review2_2026_12_05.md) | 评审二 → v1.2 |
| [reviews/architecture_omniplatform_review3_2026_12_06.md](reviews/architecture_omniplatform_review3_2026_12_06.md) | 评审三 → v1.3 |
| [reviews/architecture_omniplatform_v1.3_check_2026_12_06.md](reviews/architecture_omniplatform_v1.3_check_2026_12_06.md) | v1.3 复核 → v1.4 |
| [modules/nsh-settings-pilot/DESIGN.md](modules/nsh-settings-pilot/DESIGN.md) | 设置窗试点 |
| [business-flow.md](business-flow.md) | 现有数据流（S3 之后由 `core::pipeline` 接管） |

### v1.4 → v1.4.1 差异速查

| 维度 | v1.4 | v1.4.1 |
|---|---|---|
| 吞键与词库关系（K1） | 宣称 `step.verdict` 与词库无关 | `EditState` 增 `page_len`；verdict 仅由 α(state) 与按键决定，词库只能通过 `step` 写入的状态字段间接影响 |
| 特殊模式与安全位（K2） | 未建模计算器/大写/Unicode/分号键/组词态；`ModeBits` 无 `secure` | 补齐 `special`、`semicolon_active`、`in_compose` 与 `mode.secure`（适配层纵深直通） |
| 修饰键与小键盘（K3） | 未显式禁止规则内读 `GetKeyState` | 修饰键和小键盘标志全由事件参数传入；keymap 改为 `(code, keypad, mods)` |
| buffer 容量与溢出（K4） | 容量 64，未定义溢出行为 | 容量改为 128；确定性溢出语义：自动上屏最前已确定段 |
| `interp` / `protocol` 依赖（K5） | `interp` 缺 `postcard`；`protocol` 声称仅依赖 `serde` | `interp` 允许 `postcard`（`no_std` + `alloc`，`key` 零分配）；`protocol` 允许 `serde` + `heapless`（C2 同步修正） |
| 语音网络边界（K6） | 未覆盖 `voice.rs` 可配置 HTTP | 新增 N12：runtime 唯一出站校验，只允许回环地址 |
| 词库迁移与 `ModeFSM` 源（K7） | 迁移表漏 `dictionary/mod.rs`；`ModeFSM` 无 schema 文件 | 补齐 `dictionary/mod.rs` 拆分项，schema 新增 `classify.toml` |

### v1.3 → v1.4 差异速查

| 维度 | v1.3 | v1.4 |
|---|---|---|
| 正文一致性 | §2/§4/§6/§7 仍是 v1.2 原文 | 全文只有一套架构 |
| 图 | 未定义 | `classify.bin`（宿主侧，KB 级）+ `decode.bin`（server 侧，取决于 V1） |
| FFI | 2 个入口，签名过期 | 宿主侧 3 个（interp）+ server 侧 1 个 |
| 选词一致性 | 记忆异步生效，重算后可能选错 | `memory_epoch` 钉住视图，事件带 `rev` |
| 投机帧 | 递归嵌套在 `StepOutput` 里，消费后不回报 | `SpecFrame` + `Consumed` + rebase + `epoch` |
| 数值确定性 | 出口处量化 | 整数 `rescore` + 逐位一致 + `RankKey` + 禁用 `RandomState` |
| N7 | `classify ≡ step` | 三方一致：翻译验证 + Kani |
| 门禁范围 | 任何升级 | 只限慢脑补丁/词库/模型；用户操作永远优先（N10） |
| 隐私 | 未定义 | `secure` 六路拦截；日志加密、30 天滚动、一键清除（N11） |
| 验证 | 五项，其中三项与前提冲突 | 全部满足纯本地前提；V2 以 Windows 为主测平台；V1 增加质量判据 |
| 版本 | 四件套 | 六件套（增加 ISA 和图/模型哈希），N-1 兼容 |
| 公理 | A1–A3 | 增加 A4：语义在运行期同源 |
