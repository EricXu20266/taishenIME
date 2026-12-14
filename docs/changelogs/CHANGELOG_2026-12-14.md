# CHANGELOG 2026-12-14

## F5 标点语义下沉（P1，`ac37d3f`）

### 背景

FIX-PLAN-OMNIPLATFORM F5：标点语义分散在 TSF/IMM32 两套 C++ 副本（`tryHandleRemotePunct`/`tryPunct`），伪造 `EditState` 调 `ClassifyKey` 探测，与 core 语义分叉。本批将标点语义决策权唯一收敛到 `core::step`，平台层退化为薄壳执行。

分支：`feature/omniplatform-p0-s0-s05`。

### 改动

**core 权威决策（`crates/core/src/step.rs`）**

- `after_digit` 权威维护三入口：字母入缓冲即清（`state.punct.after_digit = ch.is_ascii_digit()`，透传数字不污染后续拼音句号判定）+ `SurroundingSync` 置位 + 标点提交清零。
- 新增测试 `b1_after_digit_surrounding_sync_and_buffer_entry_reset`：覆盖空缓冲 3.14 保半角、1+ni+. 输出 你。、引号奇偶交替三场景。

**线格式透传（`crates/runtime/src/host.rs` + `platform/windows/include/runtime_bridge.h` + `src/runtime_bridge.cpp`）**

- `SessionSnapshot` 末尾追加 `after_digit`/`double_quote_open`/`single_quote_open`（postcard bool）。
- `StepReply` 末尾追加 `caret_delta: i16`（配对符 -1 / 普通 0）。
- C++ `DecodeSnapshot`/`DecodeStepReply` 追加对应字段读取，旧 runtime 缺字段保持默认（兼容前序字段）。
- `postcard_codec.h` 加 `WriteI16`/`ReadI16`（zigzag 变体编码）。

**SurroundingSync IPC（`render_ipc.h` + `ipc_render_client.h` + `server_pipe.cpp` + `server_keyinput.cpp` + `server_state.h`）**

- 新增 `surrounding_sync` op：宿主透传事实（光标前/后文本）上报 core，`HandleServerSurroundingSync` 包 `InputEvent::SurroundingSync` 交 `rt::StepEvent`，回包携权威 `stateB64`（含 punct 状态）。
- `CandidateListResponse` 加 `caretDelta`/`afterDigit`/`doubleQuoteOpen`/`singleQuoteOpen`（编码仅非默认值输出，旧 DLL SkipValue 无损兼容）。
- `BuildServerEditStateB64Locked` 写入权威 punct 状态；`ProcessServerKeyInputLocked`/`HandleServerHostConsumed` 透传 caret_delta + punct 状态。

**TSF 薄壳化（`tsf_key_sink.cpp` + `tsf_composition.cpp/h` + `tsf_edit_session.cpp` + `tsf_text_service.h`）**

- 删除 `tryHandleRemotePunct` 本地标点副本（含 `evalPunct` 双探测 + `digitFallback` 核对）。
- 删除 `IsCharBeforeCaretAsciiDigit` 光标前字符探测兜底 + `CommitComposition` 的 `digitFollowText` 参数。
- 标点键统一 `ClassifyKey` 权威裁决：EatAndStep 携 intent 走 server StepEvent，Pass 经 `reportSurroundingOnPassthrough` 上报光标前事实。
- `ApplyRemoteResponse` 用回包 punct 状态覆盖本地镜像；`caretDelta` → `caretOffset` 换算后提交。

**IMM32 薄壳化（`imm32_ime.cpp` + `imm32_ipc.cpp`）**

- 删除 `tryPunct` 本地标点副本；标点键统一 ClassifyKey 路由。
- `ApplyRemoteResponseLocked` 用回包 punct 状态覆盖本地镜像。
- 删除 `ImeToAsciiEx` 提交路径的本地 `afterDigit` 维护。

### 验证

- `cargo build --workspace --release` 通过。
- `cargo test --workspace --release -- --test-threads=1` 39 组全过（0 失败）。
- C++ x64 全量重编（`--clean-first`，公共头文件变更触发）通过。
- `biome check` 无新问题（2 个既有配置警告非本批引入）。

### 已知留置

- **`UpdateAfterDigitOnPassthrough` 定义保留**：生产路径调用方已全删，但测试模拟路径（`HandleKeyDown`/`ShouldEatKey` harness + `g_testPunct`）仍在使用。删除会破坏 test_ascii_mode/test_punctuation 回归，保留为测试专用。
- **test_q31_contracts 标点断言未扩展**：test_punctuation.cpp 已有完整标点回归（配对符/数字后小数点/引号奇偶/after_digit 迁移），覆盖任务单验证要求，不重复扩展。

## F5 审计修复（P0，`ac37d3f` 审计后续）

### 背景

ac37d3f（F5 标点语义下沉）的独立审计发现 2 个 P0 生产缺陷与测试缺口。本批逐条清零，使 F5 达到可真机使用标准。

### 改动

**P0-1：Shift+0..9 标点被数字分支截胡**

- TSF `HandleRemoteKeyDown` 数字选词分支（`!keypad && effVk 1..9`）与 0..9 分支、IMM32 `ImeToAsciiEx` 数字分支均加 `!shiftDown` 守卫。Shift+数字不再进数字分支，落 ClassifyKey 权威裁决（Rule 16：Shift+数字 → EatAndStep 标点），空缓冲与有候选两态均路由 server 经 StepEvent 提交。
- TSF/IMM32 `plusMinus` 翻页判定加 `!shiftDown`，避免有候选时 Shift+- / Shift+= 被误标 isPaginationKey（对齐 commaPeriod 既有守卫）。

**P0-2：3.14 透传上报回调位置 + IMM32 补齐**

- 抽 `ReportSurroundingPassthrough` 自由函数（ipc_render_client.h），TSF/IMM32 共用，消除内联重复。
- 上报点从 `HandleRemoteKeyDown` 前移至 `OnTestKeyDown` / `ImeProcessKey` 的 `!eat`（Pass）分支——透传的最早裁决点。仅中文标点态触发（!IsAscii && !IsAsciiPunct && !ctrl && !alt），英文态零额外 IPC：
  - 空缓冲 + 透传数字（主键盘 !shift 0..9 或小键盘 VK_NUMPAD0..9）→ before = "<digit>"。
  - afterDigit 已置 + 任意非纯修饰键 → before = " "（core::step 清零 after_digit）。
- 回包覆盖 afterDigit / doubleQuoteOpen / singleQuoteOpen / serverPostcardBytes。
- 删 TSF 字母分支残留的本地 `m_editState.afterDigit = false;`；清理 `HandleRemoteKeyDown` 内 4 处冗余 `reportSurroundingOnPassthrough` 调用与 lambda 定义。

**场景 C（加分项）留置**

空缓冲 afterDigit==false 按 `.` 时光标前字符探测需 ITfEditSession，而 `OnTestKeyDown`/`OnKeyDown` 不在编辑会话内，键事件派发点开新编辑会话有重入风险。且 F5 已删 `IsCharBeforeCaretAsciiDigit`（同类光标前探测），确立「平台不探测文档、core 经 SurroundingSync 权威维护 punct」架构原则。场景 C 属回退到已删模式，留置。

**测试**

- test_render_ipc.cpp 新增 3i 块：经真实 taishen_server 管道 6 条端到端断言——3.14 保半角 / 空格清零 / 1+ni+.→你。 / 配对符 caretDelta=-1 / 双字符 —— caretDelta=0 / Shift+1,0 空缓冲与 ni 候选两态提交 / 非配对引号奇偶交替。
- test_ascii_mode.cpp STEP12 修绿：对齐 F2 决策（3 次翻页不进组词），移除依赖「翻页进组词」前提的旧「选字 / 组词中数字吞掉」断言，保留核心回归（翻页不进组词 + 数字不泄漏）。

### 验证

- `cargo test --workspace --release -- --test-threads=1`：0 failed。
- `cargo run --release -p compiler -- classify`：穷举等价 100%（138,748,416 比对点，3.828s）。
- `cmake --build platform\windows\build --config Release --clean-first`：通过（公共头 ipc_render_client.h 变更触发全量重编）。
- `ctest -R "test_punctuation|test_step_event|test_ascii_mode|test_render_ipc"`：4/4 100% PASS。
- `pwsh -NoProfile -File tools/check-structure.ps1`：PASS。