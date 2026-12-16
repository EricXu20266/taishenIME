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

## F8 门禁升级 · 协议收口与全量发布矩阵（D1 任务单，2026-12-15）

### 背景

FIX-PLAN-OMNIPLATFORM 收官批（F8）。目标：把 F0–F7 修复成果用结构化硬门禁焊死防回潮，收口 IPC 最低版本至 v6（落实「单真源、不混跑」拍板），补齐投机守卫与 DLL 哈希留档工具，跑通 x64/x86 全量发布验收矩阵。

### 改动

**① `lattice_active` 投机守卫（决策 B1，`crates/runtime/src/speculative.rs`）**

- 三道防线：`predict_next_intents`（意图预测入口）、`generate_frames`（帧生成出口）、`encode_spec_frames`（编码出口）均在 `state.lattice_active == true` 时不生成/不编码投机帧。语音候选态候选来源是文本本身而非拼音解码，下一键语义不可预测，预测器只服务拼音候选态。
- 新增单测 `lattice_active_suppresses_spec_frames_and_resumes_after_clear`：LatticeInput 置位后 `encode_spec_frames()` 恒空，退格清空 buffer 复位后恢复出帧。

**② C1 门禁升级为结构规则（`tools/check_structure.py`）**

- `tryHandleRemotePunct` / `IsCharBeforeCaretAsciiDigit`（F5 已清零）纳入 `C1_STRICT_BANNED_CPP_SYMBOLS` 严禁回归名单。
- 新增 `check_c1_structural_rules()`：扫描 `platform/windows/src/*.cpp` 与 `imm32/*.cpp` 生产代码，规则 1「单函数 ≥3 个 `taishen::rt::` 语义命令调用」/ 规则 2「`switch (effVk)` 或 `effVk ==` 分支 + ≥2 语义命令」即 FAIL。语义命令白名单外排除会话前置与单入口（GetSnapshot/Reset/SetOption/StepEvent 等）。
- `tsf_keyevent.cpp` 历史测试模拟壳登记唯一文件白名单（仅 test_banner_window 链接，不进生产 DLL/server）。负向/正向用例验证规则判据有效。

**③ IPC 最低版本收口至 v6 + 零 legacy 门禁**

- `crates/schema/protocol.toml` `min_ipc_version` 2→6；`cargo run -p xtask -- codegen` 同步 `generated_protocol.rs`（MIN_IPC_VERSION=6）；`render_ipc.h` `kMinSupportedIpcVersion` 2→6。双真源对账输出 min=6, current=6。
- `test_render_ipc.cpp` 3g 兼容矩阵段重写：V2/V3/V5 握手一律 `version_mismatch` 干净拒绝（Fail-Fast，不再混跑）。
- 编解码层旧版本业务帧（v2 key_input / candidate_list、v5 三元组）改为断言拒绝；投机三元组与 DLL 缓存清空防御覆盖改由 v6 编码承载（功能不丢）。
- F4C_GOLDEN 段补 `legacyPath == 0` 断言（全量用例含 golden 语料均锁死 legacy 分支不可达）。

**④ DLL 哈希留档工具（`tools/dll_hash.py`，新增）**

- `--record <version>`：读取 `platform/windows/out` 六核心产物（server/x64+x86 TSF DLL/x64+x86 IMM32/设置进程）SHA256/字节数写入 `tools/baseline/<version>/dll_hashes.json`。
- `--verify <version>`：比对一致性，支持 `--dir` 指向安装目录复核。留档只写相对路径，不落本机绝对路径。

### 验证（全量发布矩阵）

- Rust 全套：`codegen --check` 零差异 / `cargo build --workspace --release` 通过 / `cargo test --workspace --release -- --test-threads=1` 0 failed / `compiler -- classify` 穷举等价 100%（138,748,416 点）/ `exam` 291/296 不退化（基线一致）/ `corpus_invert` 三组 PASS（full_pinyin 96.38% / typo 77.33% / article 71.85%）。
- 独立设置进程：`cargo test --manifest-path platform/windows/settings/Cargo.toml` 全绿（138 passed）/ `verify_config_defaults.py` PASS（config.ini 73 项 / schema 77 项）。
- 结构门禁：`check-structure.ps1` PASS（含升级后 C1 结构规则 + α 门禁 + IPC 对账 min=6）。
- 双架构构建：x64 + x86 `--clean-first` 全量重编 0 错误（x86 冻结解释器静态库重建后通过）。
- `ctest -R "test_punctuation|test_step_event|test_ascii_mode|test_render_ipc|test_candidate_window|test_voice"`：6/6 100% PASS。
- F4C_GOLDEN 连续 3 轮 0 差异（103 帧比对）+ legacyPath==0 断言通过。
- 打包：`package.ps1` v0.2.4 全产物生成 + 代码签名 Valid + NSIS `TaishenIME-Setup-0.2.4.exe`（106.5 MB）；`dll_hash.py --record/--verify 0.2.4` 留档一致。

### 留置

- **安装与真机 3 窗口验收**：本批只打包与验证，未运行本机安装脚本（隔离桌面纪律）。安装与真机验收留给用户在 `WinSta0\Default` 桌面执行。
- **`server_pipe.cpp` legacy 客户端日志分支**：收口后 `connVersion < kRenderIpcVersion` 恒不成立（死代码），任务单未要求删除，保持现状不扩大改动面。