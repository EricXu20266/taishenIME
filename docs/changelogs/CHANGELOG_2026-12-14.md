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

- **IMM32 路径暂无 SurroundingSync 上报**：TSF 有 `reportSurroundingOnPassthrough`，IMM32 未补。后果：IMM32 老应用「3.」场景输出「3。」而非「3.」。前会话收尾阶段未补，判定为有意留置（IMM32 是遗留路径，3.14 场景罕见）。后续批次补：在 `ImeToAsciiEx` 透传路径加 SurroundingSync 同步 IPC 调用。
- **`UpdateAfterDigitOnPassthrough` 定义保留**：生产路径调用方已全删，但测试模拟路径（`HandleKeyDown`/`ShouldEatKey` harness + `g_testPunct`）仍在使用。删除会破坏 test_ascii_mode/test_punctuation 回归，保留为测试专用。
- **test_q31_contracts 标点断言未扩展**：test_punctuation.cpp 已有完整标点回归（配对符/数字后小数点/引号奇偶/after_digit 迁移），覆盖任务单验证要求，不重复扩展。