# CHANGELOG 2026-12-13

## 全平台修复方案 FIX-PLAN-OMNIPLATFORM：§零 + F0–F3（P0）+ F4a/F4b（控制面收口前两步）

### 背景

全平台审计发现平台层与 core 语义分叉、α 状态缺门禁、IPC 版本策略未固化等问题。修复方案拆为 §零 + F0–F8，批次依赖 F0 → F1 → F2 → F3。本变更日志记录 §零 + F0–F3（P0 批次）+ F4a/F4b（控制面收口前两步）；F4c 与 F5–F8 未动。方案与审计文档见 `docs/handoff/handoff-2026-12-13.md`。

分支：`feature/omniplatform-p0-s0-s05`。

### §零 · α 完备性清单（`df07310`）

- `EditState` 加 `symbol_prefix: bool` / `page_advances: u8`，均 `#[serde(skip)]`（不进 14 字段手写线格式镜像）。
- `classify.toml` `alpha_fields` 15→17 项；`compiler/schema.rs` `EXPECTED_ALPHA_FIELDS` 同步。
- 新建 `tools/check_alpha.py`：正向（α→EditState）、反向（规则引用→α）、覆盖（引用或允许清单）三门禁；接入 `check-structure.ps1` 第 5 节。
- 新建 `docs/modules/classify/ALPHA.md`：α 权威清单 + 三表示关系 + state-only 允许清单。

### F0 · 版本与兼容策略（`16c1843`）

- IPC `current/planned` 版本 5→6（min 保持 2）：`protocol.toml` + `generated_protocol.rs` codegen + `render_ipc.h` `kRenderIpcVersion` + 测试断言同步。
- 按连接版本分派由既有 `EncodeCandidateList` 版本门控承载；F3/F4 再加 >=6 字段。

### F1 · 数字选词意图修正（P0，`7d04570`）

- 规则 20 收窄：`special != None || symbol_prefix`；规则 21 `page_len > 0` 含 0 键。
- core 页上限 clamp(1,20)→clamp(1,9)；`page_len` .min(9)；标签去第 10 槽。
- ISA 扩展 `VAR_SYMBOL_PREFIX = 0x20`（从 buffer 派生，大小写不敏感）；codegen / classify_builder 双实现同步。
- macOS nsh 删 `Char('0'..='9') → SelectNumber` 补偿。
- 验证：图等价 138,748,416 点 100%；exam 291/296；corpus 三组 PASS。

### F2 · 翻页进组词归位（P0，`b2b46f3`）

- 废除「翻页计数进组词」启发式（BUG-2026-12-12 判据 #2，测试为准）；组词入口保留部分选词增量组词。
- `page_advances` 移入 core::step：PageNext 累加 / 非 PageNext 清零（修 PagePrev 豁免 bug）。
- `page_advances` 不进 edit_state_hash：serde(skip) 字段进哈希会破坏 SpecFrame 序列化自洽（投机帧测试拦截）。
- edit_state_hash core + host 双副本同步；修 check_alpha.py 括号误删。

### F3 · digit_slots 接线（P0，`91cff24` + `face4a7`）

**根因**：core 已生成权威 `grid.digit_slots` 与标签，但 `SessionSnapshot` 无槽位字段，渲染只能自算 `[0, min(n,10))`——core 一改槽位规则，候选窗即脱节。

**设计边界**：只传槽位区间、server 直传。槽位数据不过 DLL 线格式、无往返；label 文本仍由候选窗自身 `label_format` 渲染（`①` 等自定义不丢）。

**前置重构（`91cff24`）**：抽出 `FormatLabel` / `SplitCandidateComment` 至 `candidate_format.h`，`candidate_window.cpp` 1177→1138 行，回到 1200 行红线内。

**改动（`face4a7`，10 文件 +156/−82）**：

| 层 | 改动 |
|---|---|
| Rust 快照 | `SessionSnapshot` 加 `digit_slot_start`/`digit_slot_end`（u8），置于 postcard **末尾**，从 `grid.digit_slots` 填充；语音候选 0/0 |
| C++ 解码 | `DecodeSnapshot` 追加两字段 ReadU8，缺失保持默认 0（旧 runtime 兼容，候选窗回退自算） |
| server 透传 | `ServerState.serverDigitSlotsPacked` 原子（`start \| end<<16`，`0xFFFFFFFF` = 未设置）；`PopulateCandidateResponse` 写入；Show handler 与菜单路径喂候选窗 |
| 候选窗渲染 | `SetServerDigitSlots`/`ClearServerDigitSlots`；槽位优先级：手动 override > 服务端权威 > 自算；服务端区间仅钳到候选数（core 保证 ≤9） |
| 测试 | 快照驱动槽位矩阵：5 页面场景 + 2 判别用例（证明槽位走服务端而非自算），7/7 通过 |

**兼容性**：新字段在 postcard 末尾；旧 runtime 缺字段 → C++ 解码取默认 → 候选窗回退自算，不影响前面字段。

### F4 · 控制面收口（P1，`0a65fc5` F4a + `0dfbd3f` F4b）

**F4a · StepEvent 能力（不改行为，只加能力）**：
- xtask codegen 扩展生成 `generated_input_event_tags.h`（InputEvent 9 变体判别，真源 lib.rs）。
- `postcard_codec.h` 加 `WriteChar`（postcard char = varint UTF-8 字节长 + 字节）。
- `runtime_bridge` 加 `StepEvent(eventBytes)` / `StepEventChar(codePoint)`，透传 `RuntimeRequest::StepEvent` 变体 10（内联枚举 AppendRaw）。
- `wire.rs` 加 `step_event_request_wire_layout_matches_cpp_splice` 门禁（锁定 `InputEvent::Key{Char('n')}=[0x00,0x00,0x01,0x6E]`）+ 生成头校验扩展 InputEvent。
- `test_step_event` 对拍：ProcessKey vs StepEventChar（单字符/zhong 序列/手工字节）+ WriteChar 编码单元。

**F4b · intent 驱动（启用 intent 路径）**：
- `render_ipc.h` `KeyInputRequest` 加 `intentB64`（v6 字段，Base64 postcard KeyIntent）+ Encode 非空输出/Decode 解析。
- `server_keyinput.cpp` `ProcessServerKeyInputLocked` 前部消费 `intentB64` → 包 `InputEvent::Key` → `rt::StepEvent`；consumed=true 用结果，consumed=false/解码失败无损回落 16 路由。
- `tsf_key_sink.cpp` 主路径投机未命中但 EatAndStep 意图存在 → 填 `req.intentB64`（复用 specIntent，零额外成本）。
- `test_render_ipc` 加 intentB64 往返 + v5 兼容断言。

**边界**：IMM32 暂不填（主路径无前置 ClassifyKey，自然回落 16 路由），F4c 删路由前须补。事件流差分验证（intent vs 16 路由 Outcome 一致）为 F4c 前置，未做。

### 验证（全日批次汇总）

| 检查 | 结果 |
|---|---|
| `cargo build --workspace --release` | 通过 |
| `cargo test --workspace --release -- --test-threads=1` | 通过 |
| 图等价（`compiler -- classify`） | 138,748,416 点 100% |
| `python tools/check_alpha.py` + `check-structure.ps1` | 通过 |
| exam（`tools/eval/exam-cases.tsv`） | 291/296（本分支基线） |
| corpus_invert 三组 | PASS |
| C++ 全目标构建（MSVC Release） | 通过 |
| test_candidate_window 槽位矩阵 | 7/7 |
| test_step_event（F4a 对拍） | PASS |
| test_render_ipc（F4b intentB64 往返 + v5 兼容） | ALL PASS |
| `biome check` | 通过（仅既有配置警告） |

注：全量 ctest 在隔离桌面挂起（GUI 测试），改用定向测试 + 全目标构建验证（既知环境限制）。