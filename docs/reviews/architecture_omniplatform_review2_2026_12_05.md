\# 架构评审：A`RCHITECTURE-OMNIPLATFORM.md（`v1.1）

> **评审对象**：`docs/ARCHITECTURE-OMNIPLATFORM.md`（v1.1）
> **对照基线**：`docs/ARCHITECT-V4.md`、`docs/business-flow.md`、`engine/src/lib.rs`（10,617 行）、`engine/src/ffi.rs`（2,872 行 / 108 个 `pub extern`）、`platform/windows/src/tsf_keyevent.cpp`、`platform/windows/src/imm32/imm32_ime.cpp`、`platform/macos/nsh/src/candidate_layout.rs`、`platform/macos/nsh/src/input_routing.rs`、`platform/macos/nsh/src/punctuation.rs`
> **评审前提**：实现成本 ≈ 0；单一极度挑剔的产品负责人；目标寿命 10 年、覆盖 5 平台（Windows / macOS / Linux / Android / iOS）。不考虑人月、维护人力、渐进安全感。

## 一、一句话判决

**半人类架构（类型边界已跨进 AI 架构，但资产保卫心智、抽象粒度与演进路径仍停留在人类改良主义）。**

依据如下：

1. **v1.1 做对了四件硬核的事，证明它不是纯人类架构**：分离确定性通道 `SemanticEvent` 与呈现通道 `PresentationFact`（§三.1–3.2）；把 `Engine` 的副作用外置为 `Effect` 并强制注入时钟 `Tick`（§三.5、§三.1）；用 `Capabilities` 数据位消灭平台 `if` 分支（§三.7）；把渲染一致性从像素比对收敛为槽位断言（§六.4）。这些是真正面向机器验证的结构决策。

2. **但它依然在为"保住现有 2 万行沉没成本"做结构妥协**：§四.1 保留 `candidate_window.cpp`（Direct2D 自绘）与 `config_reader.h` 读端，同时引入 NSH 渲染 macOS 与设置窗，等于主动接受两套桌面渲染栈并存；§八 删掉了 v1.0 的"影子模式跑 7 天"，却换壳保留了 `S0→S5` 六阶段瀑布与"输出与现状逐条对拍"；§十二 甚至设计了 `TAISHEN_RECORD=1` 先录原始键码再离线转换的过渡脚手架。在实现成本 ≈ 0 的世界里，任何过渡脚手架都是负资产。

3. **契约层藏着严重的"桌面物理键盘中心主义"与内部自相矛盾**：

   * `SemanticEvent`（§三.1）与 `keymap/*.toml`（§三.3）把 5 平台压缩成 `code: u32 -> KeyIntent` 的物理键盘模型，完全装不下 Android/iOS 的九宫格 T9 歧义键、触控容错、候选点击/长按、语音流与宿主 `surroundingText`。

   * §三.4 把带逻辑的吞键函数 `eat()` 塞进 `contract`，直接违背 §二.3（`contract` 仅依赖 `serde`）与 §十一（契约里放带逻辑的 `impl` → 打回）。

   * §二.2 把 `punctuation` 简化成无状态静态表 `(key, shift) -> 输出`，无视现有代码里三个货真价实的有状态逻辑：中文引号奇偶翻转（`platform/macos/nsh/src/punctuation.rs:55-72`）、数字后小数点保半角（`platform/windows/src/tsf_keyevent.cpp:21-62`）、成对符号上屏后光标左移 1 格（`tsf_keyevent.cpp:122-135`）。

   * §二.1 只把 `Engine`（`engine/src/lib.rs:607-727`，40+ 字段）粗暴切成 `kernel` + `state`，却没把"瞬时输入态"与"百万级上下文/用户词记忆"拆开，直接把 §九 N4（`State` 每次 `serde` 往返）推向性能与移动端内存悬崖。

## 二、结构 vs 谨慎：逐章审判

判断标准只有一条：**这一条去掉后，系统会语义错误或无法被机器证明（真结构），还是仅仅让人类心里发虚（包装过的谨慎）？**

### 2.1 逐章裁决

| 章节 | 真结构 | 包装成结构的谨慎 / 结构缺陷 | 依据与论证 | 
| ----- | ----- | ----- | ----- | 
| **§〇 修订记录** | 承认 L0 不是不变底座；识别出适配层内容决策重复是头号病灶 | 仍以"修订既有蓝图"为主线，未重审"为什么要保现有桌面 C++ 资产" | R1–R4 准确击中 `engine/src/lib.rs:1570`、`candidate_layout.rs:219,338-342` 与 `lib.rs:2052` 的副作用问题，但停留在修补层。 | 
| **§一 设计公理** | A1（共享层唯一决定输出）、A2（语义不依赖度量）、A3（适配层不改变文本）全部成立 | 把"契约先于实现"降级为"只能由人守的流程纪律" | 在 AI 架构里，契约不是靠人守的纪律，而是**编译期代码生成的唯一源头**——代码生成器不跑通，项目根本编不过，不需要"人守"。 | 
| **§二 结构与依赖** | L0 拆 `kernel`/`state`；禁止 `platform -> render` 与 `render -> kernel/state`；承认 `kernel` 允许 OS 映射分支（实测 `mapped.rs:108,2381`、`log.rs:27,41,69` 有 `#[cfg(windows)]`） | **过度切分导致的编排泄漏**：§二.3 允许 `platform-*` 同时依赖 `contract`、`state`、`assemble`、`scope` 四个 crate | `platform-*` 同时拿 4 个业务 crate，意味着"先调 `reduce`、再调 `assemble`、再调 `scope::grid`"的编排顺序必然在 7 个平台适配器里重复写 7 遍。核心对外只能有一个 Facade。 | 
| **§三 输入输出通道** | `SemanticEvent` 与 `PresentationFact` 类型分离；`Tick { at_ms }` 消灭 `Instant::now()`（`lib.rs:689,2465`）；`Effect` 外置副作用；`Capabilities` 数据化 | 1) `Verdict::eat` 放进 `contract` 自相矛盾；2) `GridSpec` 硬塞 `slots_per_row`；3) `punctuation` 误判为无状态表 | `EvalEngineKeyEat`（`tsf_keyevent.cpp:285`）与 `taishen_composition_key`（`input_routing.rs:100`）依赖引擎状态机；把 `eat` 与 `reduce` 写成两个函数必然漂移。正确做法是**同一状态机做无副作用试算**。 | 
| **§四 迁移映射** | 抓住 `engine/src/ffi.rs`（实测 2,872 行、108 个 `pub extern`，文档写 2,705 行略旧）这一最大隐形契约面 | 保留 `candidate_window.cpp`（D2D 渲染）与 `config_reader.h` 读端 | 既然 Windows 设置窗已决定用 NSH 替代，保留 D2D 候选窗纯属对既有 C++ 代码的沉没成本依恋，凭空多养一套桌面渲染器。 | 
| **§五 Schema** | 单一 `settings.toml` 生成 Rust 枚举/校验/JSON Schema；把 `apply` 行为剥离出 Schema | "等 C++ 设置窗真正删除后，schema 只生成 Rust 侧" | 典型的"等以后删"心理安慰。成本 ≈ 0 时，旧设置窗应在架构落地当天删除，不存在"等待退场期"。 | 
| **§六 一致性管线** | 录 `SemanticEvent + Effect + Model` 三元组；按 `Capabilities` 比较 `Outcome`；用槽位断言取代截图比对 | 依赖手工录制 50 个会话作为主要验证手段 | 50 个会话是人类 QA 的抽样安全感。确定性纯函数状态机应由 **Property-based Testing + 百万级 Fuzzing + 语料差分** 验证，而不是 50 条手录样本。 | 
| **§七 构建与发布** | `cargo check --workspace` 全平台可检；产品/契约/词库版本解耦；回放先于平台构建 | Linux 标"待定"；Windows 仍维持 `server.exe` 与 `settings.exe` 独立双进程 | 桌面进程边界在 V4 已明确收口到单 `server`，独立 `settings.exe` 是历史产物而非结构必然。 | 
| **§八 演进（S0–S5）** | 删掉 v1.0 的"影子模式跑 7 天"是正确认知 | **整章都是包装过的人类谨慎**：S0→S5 六阶段切分 + S3"输出与现状逐条对拍" | 1) 成本 ≈ 0 时，`contract + keymap + state + assemble` 是一次原子重构，拆六步只为安抚人类对大 PR 的恐惧；2) "与现状逐条对拍"把旧 27 阶段管线的历史补丁与偶发 bug 锁死成了黄金标准。 | 
| **§九 结构不变量** | N1–N4 收敛为可机检规则，比 v1.0 进步明显 | 1) **C1（适配层 ≤ 3000 行）是人类管理 KPI**；2) N1 查"宽度类型 `f32`"极易绕过；3) N3 靠属性测试无法证明"无 IO" | 行数不代表洁净度，300 行业务泄漏比 3000 行 COM 样板致命得多。证明"无 IO"不能靠测试（测试只能证伪），必须靠 **`#![no_std] + alloc`** 在编译期物理封死 `std::fs`/`std::time`/`std::net`。 | 
| **§十 与 V4 关系** | 保留 V4 的"薄 TSF DLL + 单一 server"进程拓扑与协议向下兼容窗口（由 Windows AppContainer 与热升级物理约束决定） | "IPC 协议从渲染帧指令逐步变成 Effect 流" | "逐步变"等于长期维护两套 IPC 协议解析器。V4 协议应直接一次性升级为原子事务帧（保留连接级 `connVersion` 兼容老 DLL 即可）。 | 
| **§十一 反模式** | 多数条目直指核心痛点 | 第 8 条"契约里放带逻辑的 `impl` → 打回"直接打脸 §三.4 的 `Verdict::eat` | 蓝图自身未通过自己定下的不变量检验。 | 
| **§十二 第一块砖** | 契约快照与 CI 门禁前置 | S0-3"先录 `(code, mods, caps)` 再离线转换" | 典型的先搭临时脚手架求心安。键位表本身只是几百行 TOML + 代码生成，小时级就能完成，根本不需要中间录制格式。 | 

### 2.2 专项辨析：影子模式、门禁与回退开关——安全感还是正确性？

1. **影子模式（Shadow Mode）**：**100% 是人类的心理安全感。** v1.1 在 §八 删除了 v1.0 的"影子模式跑 7 天"，但 `engine/src/lib.rs:724-726` 里仍躺着 `ranking_v2` 和 `shadow_snapshot`。在一个确定性纯函数核心里，新旧算法的差异应当在离线万级语料上秒级跑完并做全量因果差分，根本不需要把双轨代码搬进生产进程里陪跑 7 天。

2. **门禁（Gates）**：必须切开**真门禁**与**伪门禁**。

   * **真门禁（服务系统正确性）**：编译器级约束（`#![no_std]`、依赖图 `cargo tree` 零违规）、代码生成零 diff（`xtask gen-schema`）、FST 转移表无歧义穷举证明、意图级考试用例（`exam-cases.tsv`）命中率红线。

   * **伪门禁（服务人类管理焦虑）**：`C1`（单平台适配层 ≤ 3000 行）、S0-3（手工录制 50 个会话）、S3（输出与旧 27 阶段逐条对拍）。前两者量化了错误指标，后者把历史 bug 变成不可推翻的圣旨。

3. **回退开关（Fallback Switches）**：必须切开**物理故障熔断**与**架构双轨逃生舱**。

   * **物理故障熔断（服务系统正确性，必须保留）**：`ARCHITECT-V4.md:149-154` 定义的 Server 崩溃指数退避直通按键、协议失配 `m_protocolMismatch` 永不吞键、AppContainer 内严守只连不拉。这是跨进程通信的物理容错，防宿主卡死。

   * **架构双轨逃生舱（服务人类安全感，必须砸掉）**：`use_server_* = false` 回退进程内引擎（`ARCHITECT-V4.md:169`）、远程渲染失败回退本地 D2D 候选窗（`ARCHITECT-V4.md:153`）、`ranking_v2` 双轨开关。双轨每多活一天，就多一倍状态空间与隐蔽分叉。

## 三、约束分类

把蓝图与现有代码库中的所有约束剥皮分类：

### 3.1 物理约束（硬件 / OS 内核 / 协议强制，不可绕过）

1. **Windows 宿主进程内不可委托三件套**（`ARCHITECT-V4.md:47-51`）：`ITfKeyEventSink::OnKeyDown` 收键、`ITfContext` 编辑会话写组合串/上屏、`GetTextExt` 光标测量，COM 契约强制在宿主进程内执行。

2. **Windows AppContainer 沙盒隔离**（`ARCHITECT-V4.md:25-27,115-121`）：容器内不能拉起非容器子进程、不能初始化 D2D 窗口、不能读写 `%APPDATA%` SQLite；高 z-band 遮挡（任务栏搜索）需要 `uiAccess="true"` + 受信任签名 + `Program Files`。

3. **Windows 沉浸式宿主禁止同步编辑会话**（`ARCHITECT-V4.md:131-136`）：`RequestEditSession` 严禁带 `TF_ES_SYNC`，否则在跨进程文本存储上阻塞数十秒。

4. **Windows 热升级无法卸载已加载 DLL**（`ARCHITECT-V4.md:122-125`）：覆盖安装后"旧 DLL + 新 Server"混跑是常态，Server 端必须保留向下协议兼容窗口。

5. **Windows 两阶段按键协议**（`tsf_keyevent.cpp:408`、`imm32_ime.cpp:182`）：TSF `OnTestKeyDown` 与 IMM32 `ImeProcessKey` 强制要求"先无副作用判吞键，再在下一回调执行"。

6. **移动端 OS 硬资源与宿主模型（蓝图完全遗漏）**：iOS Keyboard Extension 有 \~48–60MB 严格内存上限、无常驻后台 server、默认无网络与受限文件访问；Android `InputMethodService` 与 iOS 均采用触控软键盘 + 宿主 `surroundingText` 反向同步模型。

7. **字体度量终端性**：字形回退、Kerning、DPI 与子像素渲染由目标 OS 决定，精确像素宽度只能在终端渲染器内实时测量。

8. **交互延迟物理红线**：按键到首屏候选渲染的端到端 P99 必须控制在 16ms 内（60Hz 单帧），IPC 往返超时熔断预算 ≤ 50ms。

### 3.2 生态约束（第三方框架 / 行业标准决定，绕过代价 > 收益）

1. **多平台原生输入协议异构**：Windows TSF + IMM32（老游戏 Scaleform/War3 必需，见 `imm32_ime.cpp:3`）、macOS IMK、Linux IBus/Fcitx5、Android `InputMethodService`、iOS `UIInputViewController`，必须各自提供原生胶水入口。

2. **平台键码体系异构**：Windows `VK_*`、macOS Carbon virtual keycode、Linux XKB/evdev、Android `KEYCODE_*` 各自独立，必须经由映射表归一化。

3. **跨 OS 视觉与交互范式差异**：桌面端候选窗浮于光标旁、移动端候选条贴于软键盘顶部并带九宫格/全键盘切换，渲染层必须允许原生框架（Compose / SwiftUI / 桌面自绘）独立表达。

4. **双仓库词库构建与 mmap 加载格式**（`business-flow.md:232-246`）：`taishen-dict` 产出的 SQLite + 预编译 `.bin` 内存映射索引已是高效只读形态，推翻重造收益远小于代价。

### 3.3 历史选择（只是当初这么选了，现在必须砸掉）

| \# | 历史选择（代码位置） | 为什么是历史包袱 | 砸掉方案 | 
| ----- | ----- | ----- | ----- | 
| **H1** | `engine/src/ffi.rs` 的 **108 个细粒度有状态 C FFI 函数**（2,872 行） | 早期 C++ 逐字段拉取候选的产物；`business-flow.md:262` 不得不靠文档警告"禁止两步读否则执行两遍" | **彻底砸掉**。全平台 FFI 收敛为 2 个二进制帧入口：`taishen_classify(req)` 与 `taishen_step(req)`（定长二进制编解码）。 | 
| **H2** | `Engine` **10,617 行可变单体**与 5 个平行 side-table（`lib.rs:607-727`） | 每次加新特性往 `Engine` 塞字段，靠 `candidate_src`/`candidate_meta`/`candidate_cluster`/`candidate_features`/`candidate_sentence_spans` 人工维护等长不变量 | **彻底砸掉**。5 个 side-table 合并为单一 `Vec<CandidateRecord>`；`Engine` 按生命周期拆为 4 个独立类型（见 §四）。 | 
| **H3** | `query_all`（`lib.rs:3716`）与 `query_all_shuangpin`（`lib.rs:6092`）**双轨 27 阶段硬编码大函数** | 双拼后加时直接复制改写主流程，导致任何排序改动要改两处 | **彻底砸掉**。双拼降级为前端 `InputCodec`（按键序列 → 音节格 `SyllableLattice`），下游召回与排序管线 100% 共享。 | 
| **H4** | Windows **D2D 候选窗（`candidate_window.cpp` + 13 个 `ui_*.cpp`）与 C++ 设置窗双轨保留** | 仅仅因为"已经写好了且能跑"而保留，导致桌面端长期维护 D2D 与 NSH 两套渲染引擎 | **彻底砸掉**。桌面渲染统一收口到同一套跨桌面渲染实现（NSH），Windows C++ 侧零 UI 控件代码。 | 
| **H5** | `tsf_keyevent.cpp` 里的**进程级全局可变静态变量**（`g_lastCommitEndsWithDigit`、`g_pairPunctEnabled`、`g_keyBindings`、`g_fullWidth`，`tsf_keyevent.cpp:22,88,93,98`） | 早期单窗口假设的产物，多上下文切换时状态串扰 | **彻底砸掉**。全部迁入 `EditState` 与 `Config`，C++ 适配层实现零业务状态。 | 
| **H6** | Windows 与 macOS **各写一份的标点/配对/快捷键逻辑**（`tsf_keyevent.cpp:67-237` vs `punctuation.rs:1-91` & `input_routing.rs:53-135`） | macOS 实验版直接照着 Windows 重写了一遍，已发生明显分叉（Win 10 对配对符 vs Mac 6 对；Mac 缺失数字小数点状态） | **彻底砸掉**。全部替换为共享的声明式 FST 自动机。 | 
| **H7** | `ranking_v2` / `shadow_snapshot`（`lib.rs:724-726`）与 `use_server_*` 进程内回退开关（`ARCHITECT-V4.md:169`） | 人类灰度迁移期留下的双轨逃生舱 | **彻底砸掉**。新架构直接单轨运行，历史开关清零。 | 
| **H8** | `config.ini` 与三份配置结构（C++ `ImeConfig`、`config_reader.cpp`、macOS `preferences.rs`） | 三个端各自演化出的配置文件解析 | **彻底砸掉**。统一为单份 Schema 生成的强类型 `Settings` 与单一存储格式。 | 

## 四、最终状态：零成本、10 年、5 平台的完整结构

不设阶段，不写"之后可以"。今天从零重写，整套系统只有 **4 层、6 个核心 workspace crate**，彻底消灭跨层编排泄漏。

### 4.1 四层结构与 crate 边界

1. **`taishen-schema`（编译期单一真相源，无运行时代码）**

   * 存放全部声明式资产：`settings.toml`、`protocol.toml`、`keymaps/{win,mac,linux,android,ios}.toml`、`punct_fst.toml`、`ranking_weights.toml`。

   * `xtask codegen` 一次生成 Rust / C++ / Swift / Kotlin 的强类型契约、查表自动机与校验器；CI 强制零手写差异。

2. **`taishen-dict`（只读不可变知识层，可按平台裁剪）**

   * 仅暴露只读 trait `LexiconSnapshot`（mmap 实现供桌面，量化/裁剪包体实现供 iOS 48MB 内存预算）。

   * 包含：系统词库、领域词库、简繁表、bigram/neural LM、声母/音节图、符号/拆字/Emoji 静态表。

   * **硬不变量**：纯只读，无任何会话态、无写入方法、无时钟调用。

3. **`taishen-core`（`#![no_std] + alloc` 唯一确定性内核，对外仅 1 个 Facade）**

   * 编译期强制 `#![no_std]`，物理根除 `std::fs`、`std::time::Instant`、`std::net`、`std::thread` 与平台条件编译。

   * **按生命周期严格拆分 4 个输入对象**（终结 `Engine` 40+ 字段大杂烩）：

     * `DictRef: &dyn LexiconSnapshot`（进程级只读，数十 MB，零拷贝）

     * `UserMemoryRef: &dyn MemoryView`（用户级只读视图，数 MB，零拷贝；更新仅通过返回的 `Vec<MemoryDelta>` 异步应用）

     * `Config: &Settings`（只读配置快照）

     * `EditState`（**会话级极薄瞬时态，≤ 2KB**，实现 `Clone + Serialize + Deserialize + PartialEq`：仅含拼音/音节编辑缓冲、光标、组词栈、标点引号/尾随数字子状态、16 字滚动上文窗口、翻页游标、最后活动时间戳 `u64`）

   * **内部 4 个封闭模块（不对 `platform-*` 暴露独立调用入口）**：

     * `fst`：由 `punct_fst.toml` 与 `keymaps` 编译生成的有限状态转换器，统一处理键位意图、全角标点、引号奇偶翻转、数字后小数点、配对符号与光标偏移。

     * `codec`：全拼 / 双拼 / 九宫格 T9 / 触控容错序列 → 统一 `SyllableLattice`。

     * `pipeline`：三段纯函数候选装配管线（`Recall -> FeatureScore -> PolicyFilter`），产出 `Vec<CandidateRecord>`（内聚文本、来源、特征、打分追踪 `ScoreTrace`、整句 span、变体簇，消灭 5 个 side-table）。

     * `fsm`：唯一状态转移核心，暴露仅两个公开函数：

       * `classify(&Config, &EditState, &InputEvent) -> KeyVerdict`（微秒级、不查词库、零分配，供 TSF `OnTestKeyDown` / IMM32 `ImeProcessKey` 与 `step` 共享同一份路由判断）

       * `step(&dyn LexiconSnapshot, &dyn MemoryView, &Config, &EditState, InputEvent) -> StepOutput`

4. **`taishen-runtime` + 极薄平台壳（`adapters/*` & `renderers/*`）**

   * `taishen-runtime`：持有 `LexiconSnapshot`、`UserMemory`（WAL 增量落盘）、会话表 `HashMap<SessionId, EditState>`、定时器轮与追踪采集器。桌面端封装为单一 `taishen-daemon`（Windows `taishen_server.exe` 命名管道 / macOS XPC / Linux Unix Socket），移动端直接进程内链接。

   * `adapters/*`（`win-tsf`、`win-imm32`、`mac-imk`、`linux-ibus`、`linux-fcitx5`、`android-ime`、`ios-kbd`）：只做 OS 协议翻译与 `HostTransaction` 执行，零业务状态、零标点/快捷键判断。

   * `renderers/*`：消费 `PresentationModel + PresentationFact`，在本地用真实字体度量完成排版与绘制。桌面端（Win/Mac/Linux）共用一套跨桌面渲染器（NSH），移动端分别采用原生 `Compose`（Android）与 `SwiftUI`（iOS）。

### 4.2 核心契约一览

| 契约类型 | 归属 | 关键字段与职责 | 
| ----- | ----- | ----- | 
| `InputEvent` | `protocol` | `Key` / `TouchCluster` / `VoiceStream` / `SurroundingSync` / `CandidateOp` / `PreeditTap` / `Focus` / `Tick { at_ms }` | 
| `EditState` | `protocol` | `buffer`、`cursor`、`compose_stack`、`punct_fsm_state`（引号奇偶 + 尾随数字）、`rolling_cjk_16`、`page_cursor`、`last_ts_ms`（总重 ≤ 2KB） | 
| `CandidateRecord` | `protocol` | `text`、`comment`、`source`、`tier`、`features`、`score_trace`、`sentence_spans`、`cluster_root`（取代 5 个 side-table） | 
| `HostTransaction` | `protocol` | `delete_before_caret: u16`、`commit_text: Option<String>`、`preedit: Option<Preedit>`、`caret_delta: i16`（单次编辑会话原子执行） | 
| `PresentationModel` | `protocol` | `revision: u64`、`preedit`、`items`、`page_index`、`page_size`、`highlight`、`digit_slots`、`expanded`、`badges`（零像素、零二维折行） | 
| `MemoryDelta` | `protocol` | `LearnWord`、`RecordDomainHit`、`LearnContextPair`、`PinWord`、`DemoteWord`、`DeleteUserWord`（异步 WAL 落盘） | 

### 4.3 五平台运行时拓扑

| 平台 | 协议适配器 | 核心托管模式 | 词库包体 | 渲染器 | 特殊物理约束 | 
| ----- | ----- | ----- | ----- | ----- | ----- | 
| **Windows** | `win-tsf` + `win-imm32` | 单例 `taishen_server.exe`（命名管道，DLL 内嵌零词库 `classify`） | 全量 mmap | `desktop-nsh` | AppContainer 隔离、异步编辑会话、`uiAccess`、热升级 `connVersion` 兼容 | 
| **macOS** | `mac-imk` | 独立 `TaishenDaemon`（XPC / Unix Socket） | 全量 mmap | `desktop-nsh` | IMK 主线程回调预算、沙盒权限 | 
| **Linux** | `linux-ibus` + `linux-fcitx5` | 用户级 `taishen-daemon`（Unix Socket） | 全量 mmap | `desktop-nsh` | Wayland `text-input-v3` 光标定位限制 | 
| **Android** | `android-ime` | `InputMethodService` 进程内直调 `runtime` | 裁剪 mmap | `android-compose` | 软键盘触控多义键、`InputConnection` 异步 `surroundingText` | 
| **iOS** | `ios-kbd` | `UIInputViewController` 进程内直调 `runtime` | 量化精简 mmap | `ios-swiftui` | 48–60MB 硬内存上限、无常驻后台、受限网络 | 

### 4.4 端到端数据流

1. **输入捕获**：平台适配器将原生事件（物理按键 / 触控键 / 候选点击 / 语音流 / 宿主选区变更）翻译为 `InputEvent`，连同 `SessionId` 送入 `taishen-runtime`（Windows TSF/IMM32 预判阶段仅调用本地镜像的 `taishen-core::classify` 拿到 `KeyVerdict`）。

2. **确定性转换**：`runtime` 以 `(Dict, UserMemory, Config, EditState, InputEvent)` 调用 `taishen-core::step`，纯内存无 IO 产出 `StepOutput`。

3. **原子分发**：`EditState` 原子替换为 `next_state`；`host_tx` 打包成单一原子事务回传适配器写入宿主文档（TSF 异步编辑会话一次回调内原子执行）；`view` 与 `PresentationFact` 合并送入 `renderer` 渲染（带单调递增 `revision` 丢弃过期帧）；`memory_deltas` 投递后台异步写线程落盘 WAL，绝不阻塞按键主路径。

## 五、三个疯狂但有依据的设计

### 设计 1：`#![no_std] + alloc` 确定性内核 + `classify/step` 同源预判，编译期消灭双脑分裂与隐式 IO

* **解决的真实问题**：今天 Windows `tsf_keyevent.cpp:285`（`EvalEngineKeyEat`）、`imm32_ime.cpp:182`（`ImeProcessKey`）与 macOS `input_routing.rs:100`（`taishen_composition_key`）各自维护一套"是否吞键"的条件树，与引擎 `process_key` 长期存在双脑分裂；同时 `engine/src/lib.rs:689,2465` 直接调用 `std::time::Instant::now()`，`lib.rs:2116,2263,2295` 直接触发 `record_domain_hit()` 写副作用，导致任何测试都无法保证核心绝对纯净。

* **为什么现在没这么做**：纯属开发习惯。人类习惯在 `std` 环境里写业务，再用代码评审和 `grep` 脚本事后查违规；同时把 `Engine` 写成 10,617 行的巨型可变对象后，不敢在预判阶段复用状态机，被迫手写一套轻量近似版 `ShouldEatKey`。

* **成立前提**：1) `EditState` 与词库/长期记忆彻底剥离，保持 ≤ 2KB；2) `taishen-core` 在 `Cargo.toml` 中禁用 `std` 默认特性，只开启 `alloc`，让 Rust 编译器充当零成本形式化守门员；3) 将状态转移拆为无词库查询的 `classify`（处理模式、快捷键、标点、编辑指令）与查词的 `step`，TSF DLL 侧直接静态链接极小的 `classify`（不带词库与渲染，体积 < 100KB），彻底干掉 `RemoteEngineMirror` 手写规则漂移。

### 设计 2：把 5 平台按键、标点、配对、小数点、Vim 规则编译成同一份可验证的有限状态转换器（FST）

* **解决的真实问题**：蓝图 v1.1 §二.2 企图用静态 `punctuation/table.toml` 统一标点，但实际代码证明标点根本不是无状态映射：引号需要奇偶翻转（`punctuation.rs:55-72`），数字后仅 `.` 保持半角（`tsf_keyevent.cpp:37-62`），开符号成对上屏需回退光标 1 格（`tsf_keyevent.cpp:122-135`），小键盘 `+`/`*` 需要补回 Shift 等价语义（`tsf_keyevent.cpp:183-189`），Vim 模式下 `Esc`/`Ctrl+[` 需要透传（`tsf_keyevent.cpp:229-237`）。两平台各自用命令式 `if/else` 写，已经出现配对表长度不一致（10 对 vs 6 对）和特性缺失。

* **为什么现在没这么做**：习惯。开发者默认"配置文件只能写静态 KV，有状态逻辑必须写 C++/Rust `if` 语句"。

* **成立前提**：在 `taishen-schema/punct_fst.toml` 中将上述规则声明为 Mealy 有限状态机（状态集合 = `{QuoteDoubleOpen, QuoteSingleOpen, AfterDigit, InPreedit, AsciiMode, AsciiPunct, VimApp}` × 输入符号 → `(输出串, 光标偏移, 下一状态)`）；编译期 `xtask` 对状态空间做**全状态穷举校验**（证明无冲突、无死锁、无未定义迁移），直接生成 `const` 状态转移表编入 `taishen-core`，5 平台 100% 共享同一份自动机。

### 设计 3：把 27 阶段硬编码排序改造成"可归因三段式打分图 + 万级语料全量差分引擎"

* **解决的真实问题**：`docs/business-flow.md:93-124` 的 27 阶段候选装配顺序高度脆弱——例如第 23 步 `apply_demote` 必须排在第 18 步 `apply_word_len_match` 之后，否则会被分区逻辑重新提回；`engine/src/lib.rs:730-755` 充斥着手工调出的阈值常数（`CORR_TAKE = 3`、`SENTENCE_DELTA_LIMIT = 2.0`、`SENTENCE_ALT_SPLIT_DELTA_LIMIT = 3.8`）。每次修一个词序 bug 都在暗中破坏另外十个词序，逼得作者引入 `ranking_v2` 影子对比（`lib.rs:724`）。

* **为什么现在没这么做**：历史演进的补丁惯性。人类一次只盯一个坏例，最快的修法是在 27 步里再插一个 `if` 豁免分支。

* **成立前提**：1) 将 27 阶段收敛为**召回（并行多路生成 `CandidateRecord`）→ 特征打分（显式特征向量 · 外置权重表，含词频、词长匹配、上下文 bigram、LM 概率、整句分差）→ 硬策略过滤（仅保留 pin/demote/黑名单等不可违背规则）**；2) 每个候选自带 `ScoreTrace` 记录各特征贡献值；3) 结合 `taishen-core` 的 `#![no_std]` 纯函数特性，每次改权重或规则都在 5 秒内对 `exam-cases.tsv` + 万级真实语料跑全量差分，直接列出所有 Top-3 变动及其因果归因，把"玄学调参"变成可量化工程。

## 六、对蓝图的修改建议（Diff 级别）

### 6.1 层与 crate 结构（对应蓝图 §二.2–2.3）

```
 crates/
-  contract/    纯数据 + 纯函数判据（serde）；event / fact / intent / keymap / verdict / command / model / grid / version
-  kernel/      纯查询：query(&dict, &Normalized, &QueryCtx) -> Vec<Candidate>；不含 State
-  state/       state.rs（Serialize + Deserialize）+ reduce.rs：fn reduce(&State, SemanticEvent) -> (State, Vec<Effect>)
-  assemble/    stages/*.rs（每 stage 纯函数）+ pipeline.rs（显式 stage 列表与依赖声明）
-  scope/       fn grid(&State, &CandidateView, &DisplayBudget) -> GridSpec；不含 measure
-  keymap/      数据：pc-us / pc-jis / mac-us / android / ios 五份 toml → 生成常量表
-  punctuation/ 数据：table.toml，(key, shift) → 输出，五平台共享一份
+  schema/      单一真相源 TOML（settings / protocol / keymaps / punct_fst / weights）+ xtask 代码生成
+  protocol/    零逻辑纯数据契约（#![no_std]，仅 serde），严禁任何业务函数（移出 Verdict::eat）
+  dict/        只读 LexiconSnapshot（mmap 桌面实现 + 轻量移动端实现）
+  core/        #![no_std] + alloc 唯一确定性核心，封闭 fst / codec / pipeline / fsm，仅暴露 classify() + step()
+  runtime/     宿主运行时（托管 UserMemory WAL、SessionMap、Timer、IPC Server / 移动端进程内直调）
   platform/    win-tsf  win-imm32  mac-imk  linux-ibus  linux-fcitx  android-ime  ios-kbd
-  render/      win-d2d  mac-nsh  linux-nsh  android-compose  ios-swiftui
+  render/      desktop-nsh（Win/Mac/Linux 统一）  android-compose  ios-swiftui

```

依赖规则修订（对应 §二.3）：

```
-| `platform-*` | `contract`、`state`、`assemble`、`scope`、平台 SDK | 渲染层 |
+| `platform-*` | `protocol`、`core::classify`（可选本地零词库预判）、`runtime` 客户端、平台 SDK | `dict`、`core::pipeline`、`render-*` |

```

### 6.2 契约字段（对应蓝图 §三.1–3.6）

```
 pub enum SemanticEvent {
     Insert { ch: char, caps: CapsMode },
+    TouchCluster { keys: SmallVec<[char; 4]>, weights: SmallVec<[u8; 4]> }, // 移动端九宫格/触控容错
+    VoiceStream { text: String, is_final: bool },
+    SurroundingSync { before: String, after: String },                     // 宿主上下文反向同步
+    CandidateOp { index: usize, op: CandidateOpKind },                     // Click | Pin | Demote | Delete
+    PreeditTap { char_index: usize },                                      // 触屏/鼠标点击组合串定位光标
     Delete { unit: DelUnit },
     Move   { dir: Dir, unit: MoveUnit },
     Select { at: SelectAt },
     Toggle { what: Toggle },
     Commit { how: CommitHow },
     Cancel,
     Focus  { gained: bool },
     Tick   { at_ms: u64 },
 }

-pub fn eat(intent: &KeyIntent, phase: Phase, state: &StateView) -> Verdict; // 移出 protocol，归入 core::classify

 pub enum Effect {
-    Host(HostCommand),
+    HostTx(HostTransaction),         // 原子事务：{ delete_before, commit, preedit, caret_delta }
     Render(RenderCommand),
-    Persist(PersistCommand),
+    Memory(MemoryDelta),             // 增量学习事件，禁止整表覆写
     Schedule { at_ms: u64, event: SemanticEvent },
 }

 pub struct GridSpec {
     pub orientation: Orientation,
-    pub slots_per_row: u8,           // 删除：无度量时写死每行槽数会在窄屏/长词场景崩坏
-    pub max_rows: u8,
-    pub max_visible: usize,
     pub expanded: bool,
-    pub numbered: Range<usize>,      // 改为纯一维逻辑页映射，与视觉换行彻底解耦
-    pub slots: Vec<Slot>,            // 删除 truncated 标志，截断由渲染端按真实宽度决定
+    pub page_size: u8,
+    pub page_index: u16,
+    pub digit_slots: Range<usize>,   // 固定为当前逻辑页内 0..min(page_size, 10)，与折行无关
 }

```

### 6.3 迁移映射、演进与不变量（对应蓝图 §四、§八、§九、§十二）

```
- `platform/windows/src/candidate_window.cpp` | `render/win-d2d` | 保留渲染，数据改吃 `CandidateModel`
+ `platform/windows/src/candidate_window.cpp` + `ui_*.cpp` | 退场 | 桌面渲染统一收口到 `render/desktop-nsh`

- §八 演进：S0 → S1 → S2 → S3 → S4 → S5 六阶段 + "输出与现状逐条对拍"
+ §八 落地校验：取消六阶段瀑布；以 `exam-cases.tsv` 意图基线 + 百万级属性测试 + 语料差分作为唯一验收门禁

- N3：属性测试断言 `reduce` 纯函数（无 IO）
+ N3：`taishen-core` 启用 `#![no_std] + alloc` 编译期证明无 IO + 属性测试验证确定性

- C1：平台适配层单平台 ≤ 3000 行
+ C1：平台适配层禁止出现业务状态变量与标点/排序分支（CI AST/符号检查）

- S0-3：适配层加 `TAISHEN_RECORD=1` 先录原始键码再离线转换
+ 删除该过渡项：直接以 `taishen-schema` 生成的 FST 与 `exam-cases.tsv` 启动全量回放

```

### 6.4 FFI 边界与 V4 协议收口（对应蓝图 §四.1、§十）

现有 `engine/src/ffi.rs`（2,872 行、108 个 `pub extern`）把引擎状态拆成 108 个命令式小函数，导致 `docs/business-flow.md:262` 不得不靠注释防"两步读执行两遍"。蓝图 §四.1 只写了一句"收敛为 `SemanticEvent`/`Effect` 的 C ABI 编解码"，没有给明确签名字面量，落地时极易滑回几十个细粒度函数。建议直接写死为 2 个二进制帧入口：

```
-// engine/src/ffi.rs: 108 个 pub extern "C" 函数
-//   engine_process_key / engine_backspace / engine_select_candidate /
-//   engine_get_candidate_count / engine_get_candidate / engine_take_char ...
+// crates/ffi/src/lib.rs: 仅保留 2 个无隐式状态帧入口（postcard / flat 编码）
+//   1) 预判入口（零词库、微秒级，供 TSF OnTestKeyDown / IMM32 ImeProcessKey 本地直调）：
+pub extern "C" fn taishen_classify(
+    state_ptr: *const u8, state_len: usize,
+    event_ptr: *const u8, event_len: usize,
+) -> u8; // 0 = Pass, 1 = Eat
+//   2) 完整步进入口（托管于 taishen-runtime / server）：
+pub extern "C" fn taishen_step(
+    runtime: *mut RuntimeHandle,
+    req_ptr: *const u8, req_len: usize,
+    out_ptr: *mut *mut u8, out_len: *mut usize,
+) -> i32; // 返回单帧编码的 StepOutput（含 HostTransaction + PresentationModel）

```

同时，针对 §十 与 `ARCHITECT-V4.md:122-125` 的热升级约束，需在蓝图中明确划清**两套协议的边界**：

* **新协议帧（`v=4`，`HostTransaction`）**：所有新编译的 `win-tsf` / `win-imm32` / `mac-imk` / `linux-*` 适配器直接消费单帧原子 `HostTransaction`，不再拆分成 `key_input` + `show` + `move` + `commit` 多条往返。

* **旧 DLL 兼容层（`v=2..=3` 适配垫片）**：仅存在于 `taishen-runtime` 的 Windows 命名管道接入层，将老 DLL 发来的 `v2/v3` JSON 帧翻译为 `InputEvent`，再把 `StepOutput` 降级翻译回 `candidate_list` JSON；**绝不让 `v2/v3` 词汇渗透进 `taishen-protocol` 或 `taishen-core`**。

### 6.5 现有代码分叉实证（为什么不能保留任何"过渡双轨"）

以下三处分叉已经真实存在于当前仓库，直接证伪"先保留现有实现再慢慢对齐"的可行性：

1. **配对符号表已漂移**：Windows `platform/windows/src/tsf_keyevent.cpp:67-72` 定义了 10 对全角配对符（含 `「」`、`『』`、`〖〗`、`〈〉`），而 macOS `platform/macos/nsh/src/punctuation.rs:81-91` 只实现了 6 对；数字后小数点保半角仅存在于 `tsf_keyevent.cpp:37-62`，macOS 侧完全缺失。

2. **展开态数字键已受度量污染**：`platform/macos/nsh/src/candidate_layout.rs:306,338-342` 根据字体实测宽度折行后，把 `navigation.numbered` 设为当前视觉行的下标区间，导致同一组候选在不同字号/屏幕宽度下，按数字 `3` 选出的词不同。

3. **全拼/双拼管线已复制漂移**：`engine/src/lib.rs:3716` 的 `query_all` 与 `lib.rs:6092` 的 `query_all_shuangpin` 各自维护一套候选装配逻辑，加上 `lib.rs:646-655` 的 5 个平行 side-table，任何排序新特性都必须双倍修改并人工保等长。

## 七、真正的风险：蓝图里哪些"大胆"是危险的

不为了显得激进而忽视真实工程灾难。v1.1 里有五个决策，照着落地一定会出大事故：

1. **把全量 `State` 做成纯函数值对象并要求每次 `serde` 往返（§二.1、§九 N4）—— 延迟与移动端 OOM 双爆**

   * 现有 `Engine`（`engine/src/lib.rs:665-706`）里混装着 `phrase_map`、`context_map`、`context_prior`、`pin_words`、`sentence_learn_staging`。如果把这些全部归入 `State` 并按 `reduce(&State, Event) -> (State, Vec<Effect>)` 做值返回与序列化往返，单次按键的深拷贝与内存峰值将击穿 16ms 帧预算，在 iOS Keyboard Extension（\~48MB 内存红线）上直接触发 Jetsam 强杀。**必须把 `EditState`（≤ 2KB）与 `UserMemory`（只读视图 + `MemoryDelta`）彻底拆开。**

2. **为了守住 A2 公理，把 `slots_per_row` 和 `Slot.truncated` 强行塞进无度量的 `GridSpec`（§三.6）—— 视觉与可用性灾难**

   * 中文候选长度方差极大（1 字单字 vs 10 字整句 vs 英文长词 + 注释）。L1 在不知道字号、屏幕宽度的情况下硬写死 `slots_per_row: 7` 和 `Slot.truncated`，结果必然是：桌面宽屏右半边大片留白，手机窄屏或无障碍大字号下每个候选被截成 2 个字完全不可读。A2 的正解不是"L1 盲猜二维网格"，而是**L1 只输出一维逻辑页与固定页内数字键绑定（`digit_slots`），彻底放弃对二维折行与截断的管辖权**。

3. **用桌面物理键盘模型 `code: u32 -> KeyIntent` 强行统领 Android/iOS（§三.1、§三.3）—— 移动端必推倒重来**

   * 移动端不是"没有物理键盘的缩水桌面"。九宫格 T9（一个按键对应 3–4 个字母的歧义图）、触控偏移概率权重、候选栏手势滑动、点击 preedit 任意位置改光标、宿主 `surroundingText` 反向修正上下文，这些都无法塞进 `Insert { ch: char }`。现在不给 `SemanticEvent` 留出多义输入与宿主上下文事件，做到第 4 个平台时整个契约层必将返工。

4. **把跨进程宿主操作抽象为松散的 `Effect::Host(HostCommand)` 流（§三.5、§十）—— 异步编辑会话乱序风险**

   * `ARCHITECT-V4.md:131-141` 已实测证明 Windows 沉浸式宿主禁止 `TF_ES_SYNC`。如果一次按键（例如成对标点上屏 + 清组合串 + 光标左移 1 格）发出三条独立的 `HostCommand`，在 TSF 异步 `RequestEditSession` 排队期间撞上用户下一个快速按键，两条事件的宿主命令交错执行就会把字插到错位光标里。`Effect` 对宿主的输出必须是**单帧原子事务 `HostTransaction`**，在一个编辑会话回调内一次性执行完毕。

5. **盲从"输出与现状逐条对拍"（§八 S3）vs 彻底丢掉中文排序质量基线**

   * 蓝图在 S3 要求新管线与旧 27 阶段逐条对拍，这会把旧代码的偶发 bug 固化下来；但如果反过来为了架构洁癖彻底推翻现有排序逻辑而不守住 `engine/tests/exam-cases.tsv` 的首屏命中率基线，输入法会变成"架构极美、打字极难用"的玩具。正确的门禁是**意图级考试用例不退化 + 全量语料差分人工抽检**，既不锁死历史实现细节，也不放任核心打字体验滑坡。

## 八、AI 时代纯本地输入法展望：从“拼音映射器”到“本地意图编译器”

前面七章基于“代码由 AI 写、实现成本 ≈ 0”做工程评审，但必须同时守住另一条硬约束：**代码是 AI 写的，每天敲几万下的是人类。** 架构可以极端激进，交互必须极端克制——纯本地 AI 输入法的最高形态，不是在候选框旁塞一个聊天机器人，而是让人完全感觉不到 AI 的存在，却发现“它刚好知道我要打什么，而且永远不卡”。

沿着“**统一语义，放开渲染**”的主轴，在**纯本地、无云端、活 10 年、覆 5 平台**的前提下，建议把输入法从旧时代的 `KeySequence -> Text`（拼音→汉字映射器）升级为**本地意图编译器**，在架构上做四项前瞻设计：

### 8.1 双速大脑：快脑 `< 3ms` 保手感，慢脑纯本地静默蒸馏

人类对输入法最不能忍受的两件事是**延迟抖动**和**打字时弹窗打断**。本地小参数大模型（1B–3B 量化）绝不能进入击键主路径，而应作为异步伴跑的“慢脑”存在：

* **快脑（System 1，`< 3ms`，全平台标配）**：`#![no_std]` 确定性内核 + mmap 词库 + 10–30MB 级端侧量化小语言模型（可装入 iOS 48MB 内存红线）。只负责毫秒级整句解码与首屏 Top-3 命中，保证 100% 确定性与零卡顿。

* **慢脑（System 2，桌面本地 GPU/NPU 或移动端闲时运行）**：永远不阻塞按键，只做两件高杠杆的事：

  1. **静默个性化蒸馏**：在后台将用户本机近期输入的高频领域词、项目专有名词、口头禅蒸馏成轻量权重补丁（`MemoryDelta`：领域热度、个人 bigram、上下文先验）写回 `UserMemory` 供快脑消费。数据 100% 不出设备，快脑依然 `< 3ms`，但使用一周后越打越懂用户。

  2. **按需回溯修句（Retroactive Repair）**：用户一口气盲打完半句后发现前面敲错音或忘了切中英，不弹窗打扰，只允许按回溯键由慢脑结合前文原地无损修句。

### 8.2 上下文感知进语义层：消灭人类的“模式切换税”

传统输入法是“盲人”，只知道按了哪个键，不知道用户在终端敲命令、在 IDE 写注释、在微信聊天还是在写正式文档，于是把每天数百次按 `Shift` 切中英/标点/全半角的认知税转嫁给了人类。

**无云端恰恰是最大的隐私护城河**：数据不出本机，语义层可以零顾虑地把 `ContextSignal`（前台应用类型、编辑框前后文 `surroundingText`、代码/URL/数字语境）作为一等公民纳入 `InputEvent`：

* 终端或 IDE 代码区（非注释/字符串）：自动抑制中文标点与长句联想，优先英文标识符与中英混输；

* 聊天或注释区：自动回归中文口语与高频词，数字后自动保半角小数点；

* 长文写作：利用前 50 字本地上下文重排候选，而非仅依赖最后 1 个词的 bigram。

AI 时代最好的体验升级，是**把旧时代强加给人类的模式开关删掉**。

### 8.3 键盘、九宫格、本地语音汇入同一条 `InputLattice` 语义流

现有输入法中“键盘输入”与“语音输入”完全割裂：语音识别错一个同音字，用户只能删掉重打。在“统一语义”框架下，应把核心输入从单一 `char` 升级为带置信度的音节/词格（`InputLattice`）：

* 桌面全拼/双拼 → 确定性音节格；

* 移动端九宫格 T9 / 触控偏移 → 带概率权重的多义音节格；

* 本地端侧语音（如量化 Whisper / SenseVoice）→ 实时输出带时间戳与候选音素的语音格。

三条通道在 `taishen-core` 入口汇合，共享同一套词库、`UserMemory` 与排序管线。人类用户可以直接体验到：**说一半卡壳接着敲键盘补完，说完有同音字错直接按数字键选第 2 候选，无需删除重来。**

### 8.4 “放开渲染”的终极形态：无框行内预测（Inline Ghost Text）与手感冻结

1. **呈现形态解耦候选窗**：未来 10 年的输入形态不止传统浮窗。IDE/笔记/终端里最高效的是**行内灰字预测（Inline Ghost Text）**——主预测置信度越过阈值时直接挂在光标后，按 `Tab`/`Space` 整句接受，视线不离开光标；移动端自然映射为软键盘顶部的横向候选条；传统桌面软件则继续使用自绘候选窗。

2. **替人类守住肌肉记忆**：AI 迭代极快，最大体验风险是“把人类养成的手感改坏”。应坚持**外壳冻结 + 内核权重快照可回滚**：交互手势、零闪烁、零丢字承诺长期冻结；排序权重与词库版本化，配合事件溯源的 `UserMemory`，用户若觉得新版手感变怪，可一键切回旧版权重快照而个人学词一条不丢。

### 8.5 落回现有蓝图的三个极轻预留口

上述展望不需要推翻“统一语义，放开渲染”的骨架，只需在 `taishen-protocol` 中提前预留三个扩展字段，避免未来 10 年推倒重来：

```
 pub enum InputEvent {
     // ... 现有事件
+    ContextUpdate(ContextSignal),           // 前台场景、应用类别、surroundingText 窗口
+    LatticeInput(InputLattice),             // 统一承载全拼/双拼/T9 多义键/本地语音音素格
+    RetroactiveRepair { scope_chars: u16 }, // 触发慢脑按需回溯修句
 }

 pub struct PresentationModel {
     // ... 现有字段
+    pub inline_prediction: Option<InlineGhost>, // 高置信行内灰字预测（宿主/渲染器按能力决定是否绘制）
 }

 pub enum MemoryDelta {
     // ... 现有在线学词增量
+    DistilledPatch { version: u64, weights: Vec<WeightDelta> }, // 本地慢脑异步蒸馏补丁，绝不进入快脑主路径
 }

```