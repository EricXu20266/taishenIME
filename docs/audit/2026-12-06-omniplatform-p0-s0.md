# 全平台架构 P0–S0–S0.5-1 实施审计

> **审计对象**：分支 `feature/omniplatform-p0-s0-s05`，提交 `cea9f3c`（相对 `master` / `ddf4c3d）
> **变更规模**：55 个文件，+5017 / −22
> **审计日期**：2026-12-06
> **审计方式**：只读静态审查 + 本机实跑构建、测试、门禁与基线
> **结论**：骨架方向正确，构建与测试真实通过。3 项必须修（P0），5 项应修（P1），5 项建议（P2）。

---

## 一、实测证据

| 检查 | 命令 | 结果 |
|---|---|---|
| workspace 构建 | `cargo build --workspace --release` | 通过（1m22s），产物落 `target/release` |
| 新 crate 测试 | `cargo test -p protocol -p core_engine -p rescore -p interp -p runtime` | 通过 |
| engine 全量测试 | `cargo test --release --lib --tests --manifest-path engine/Cargo.toml -- --test-threads=1` | exit=0 |
| 格式 | `cargo fmt --all -- --check` | 通过 |
| Clippy | `cargo clippy -p protocol -p core_engine -p rescore -p interp -p dict -p runtime -p compiler -p trace -p xtask -p corpus_invert -- -D warnings` | 通过 |
| codegen 零漂移 | `cargo run -p xtask -- codegen --check` | 通过（75 项） |
| 考试成绩 | `target/release/examples/exam.exe` | 291/296，exit=1，与 `tools/baseline/2026-12/baseline.json` 逐项一致 |
| examples 构建 | `cargo build --release --examples --manifest-path engine/Cargo.toml` | 通过（54 个 exe） |
| 架构边界门禁 | `pwsh -NoProfile -File tools/check-structure.ps1` | **失败**，见 P0-1 |

产物位置迁移验证：旧 `engine/target/release/taishen_engine.lib` 34,395,570 字节 / `68069BFC…`，新 `target/release/taishen_engine.lib` 34,395,258 字节 / `8722E62F…`。二进制扫描确认旧库有 2 处 `engine\target` 路径字符串、新库为 0。差异来自构建元数据，不是代码行为。

---

## 二、P0 · 必须修

### P0-1 架构门禁在中文 Windows 上崩溃

**位置**：`tools/check_structure.py:55-60`

`subprocess.run(..., capture_output=True, text=True)` 使用系统 locale 解码。`cargo metadata` 输出含中文 `description`，在 GBK 环境下抛 `UnicodeDecodeError`，导致 `check-structure.ps1` 第 4 段判红。

**复现**：直接运行脚本即崩。设 `PYTHONUTF8=1` 后全部通过（`[PASS] 全平台架构不变量检查通过`）。

**风险**：中文 Windows 开发者本地永远看不到绿；CI 的 en-US runner 走 cp1252，能侥幸跑过但内容是乱码。门禁不可本地复现 ≈ 没有门禁。

**修复**：

```python
proc = subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--no-deps"],
    cwd=ROOT,
    capture_output=True,
    encoding="utf-8",
    errors="replace",
    env=env,
)
```

### P0-2 settings.toml 不是「现有键录入」，是重新设计

**位置**：`crates/schema/settings.toml` 对 `platform/windows/src/config_reader.cpp`

计划 S0-1 写「录入现有 66 个键」。实测：C++ 74 个键，toml 75 个，**15 个键对不上**。

C++ 有 / toml 无（7 个）：

| C++ 键 | toml 处理 |
|---|---|
| `key_page_extra` | 拆成 `page_comma_period` / `page_minus_equal` / `page_brackets` / `page_numpad` |
| `key_toggle_ascii` | 拆成 `key_toggle_ascii_ctrl_space` / `key_toggle_ascii_shift` |
| `voice_vad_silence_timeout_sec` | 改名 `voice_vad_silence_timeout_ds`，**单位从浮点秒改为整数分秒**（默认 18 = 1.8s） |
| `voice_vad_min_speech_sec` | 改名 `voice_vad_min_speech_ds`，同上 |
| `candidate_layout` | 缺失 |
| `use_server_render` | 缺失 |
| `use_server_engine` | 缺失 |

`voice_*` 两项是**破坏性变更**：现有用户配置 `voice_vad_silence_timeout_sec=1.8` 在切换后会被静默忽略。

**风险**：S0.5/S1 用 codegen 驱动替代 `config_reader.cpp` 时，才发现没有映射表，返工面覆盖设置页、配置文件兼容与迁移脚本。

**建议**：S0-1 补一份 `docs/reference/settings-migration.md`，逐键写「旧键 → 新键 / 换算公式 / 是否废弃 / 是否需要写迁移代码」，`voice_*` 单位变更单列一节。

### P0-3 两个占位实现会把「静默失效」带进生产

**位置**：

- `crates/interp/src/lib.rs:25` — `key()` 恒返回 `(KeyVerdict::Pass, None)`
- `crates/core/src/lib.rs:22` — `step()` 原样返回 `state.clone()`

两者的注释写的是完整功能（「吞键判定 + 意图翻译」「唯一状态转移入口」），没有任何未实现标记。

**当前无影响**：`platform/windows/CMakeLists.txt` 未链接 `interp`，DLL 仍在用旧的 `EvalEngineKeyEat`。

**风险**：S0.5-5 接入时若漏了实现，表现是「能安装、能打字、但输入法完全不响应或全透传」——最难定位的一类故障，且不会崩溃。

**建议**：改为 `todo!("S0.5-2")`，或返回 `Result::Err(Unimplemented)`；至少在函数首行加 `// UNIMPLEMENTED: S0.5-2` 并在 `load()` 里拒绝无图的调用。

---

## 三、P1 · 应该修

### P1-1 「试编验证」是手工静态检验

`docs/modules/interp/ISA-v1.md:5` 写「已通过 S2 `punct_fst.toml` 试编验证」，但 `crates/compiler/src/lib.rs` 只有 `compiler_ready() -> true`；文档 §6 自己也写「手工/静态试编检验」。

S0.5-1 门禁要求「S2 `punct_fst` 草案试编通过」，实际未满足，文档却标满足。建议把状态改成「静态推演通过，编译验证待 S0.5-2」，避免后续误判进度。

### P1-2 protocol.toml 与实现双真源冲突

`crates/schema/protocol.toml` 写 `current_ipc_version = 4`，而 `tools/baseline/2026-12/baseline.md:20` 实测 C++ 为 `kRenderIpcVersion = 3`。

同时没有任何代码读取 `protocol.toml` 与 `protocol/src/lib.rs` 的常量做对账。建议二选一：把 toml 声明为唯一真源并用 codegen 生成常量，或删除 toml 中与常量重复的字段。

### P1-3 classify.toml / punct_fst.toml / keymaps 无消费者

`xtask` 只读 `settings.toml`。这三份「真源」目前是纯文本：没有 parser、没有 schema 校验、没有 CI 门禁。与 `tsf_keyevent.cpp:285-402` 的偏差不会被任何机器发现。

已识别的偏差：

| # | 偏差 | 位置 |
|---|---|---|
| 1 | `mods == [ctrl, shift]` 是精确匹配，C++ 是 contains 语义 | `classify.toml:47`、`:61` 对 `tsf_keyevent.cpp:261`、`:267` |
| 2 | `KeypadShiftEquivalent`（VK_ADD / VK_MULTIPLY）在 ISA 的 `Mods` 里没有对应位，ISA 未定义归一化方式 | `tsf_keyevent.cpp:321`、`:326`、`:337`；`ISA-v1.md` §3 |
| 3 | calculator 分支漏 `VK_OEM_8` | `classify.toml:84` 对 `tsf_keyevent.cpp:302` |

不影响当前交付（消费点在 S0.5-3），但建议 S0.5-3 的翻译验证把「每条规则对应的 C++ 行号」写成表，逐条勾销。

### P1-4 exam 门禁不是「任何新失败判红」

`tools/baseline/collect_baseline.py:453-469` 只比较总通过数与各等级通过数。同等级内「一条新失败 + 一条新通过」会被放过。

计划 S0-4 要求「只要有新失败的用例就判红」。`exam` 输出已含完整失败明细（用例 ID + 输入 + 实际候选），解析成集合后做差集即可，改动量很小。

另一个缺口：CI runner 不构建 `platform/windows/out`，`--diff` 遇到 `missing` 直接 `continue`，二进制依赖表检查在 CI 上实际被跳过。

### P1-5 P0-2 的「产物哈希一致」门禁不可满足

**位置**：`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md:100`

实测新旧 lib 哈希不同（34,395,570 / `68069BFC…` 对 34,395,258 / `8722E62F…`）。差异来自嵌入的 `engine\target` 路径字符串（旧 2 处，新 0 处）。

workspace 迁移必然改变 target 路径，这条门禁从设计上就不成立。建议改为「依赖表不变 + exam 与语料反演不退化」，哈希只做记录，不做判据。这也符合计划 §〇「先建立裁判」的初衷。

---

## 四、P2 · 建议

| # | 问题 | 位置 |
|---|---|---|
| 1 | 计划 §11 任务 2–10 仍标「待执行」，实际大半已做；`docs/index.md` 已写「实施中」，两处矛盾 | `IMPLEMENTATION-PLAN-OMNIPLATFORM.md:284-299` |
| 2 | 活跃文档仍引用 `engine/target` 旧路径 | `docs/AUDIT-CHECKLIST.md:25`、`docs/modules/interface-layer/SPEC.md:134` |
| 3 | CI 的 `Corpus inversion check` 只生成 json、不做断言，命名误导；`docs/baseline/ci-latest/` 未 gitignore | `ci-verify.yml:147-149` |
| 4 | N12 只查直接依赖与字面量 `std::net`，漏 `use std::{net::…}` 与传递依赖；C1 只扫 `src` 不扫 `include`；`g_fullWidth` 是子串匹配，有误报风险 | `tools/check_structure.py:34`、`:126-139`、`:142-177` |
| 5 | `.gitignore` 保留旧 `engine/target/`（无害，可删） | `.gitignore:3` |

---

## 五、确认做对的部分

- **N4 契约层**：`#![no_std]` + `heapless` + 编译期 2KB 断言 + postcard 往返，实现干净；`buffer` 容量 128 符合 K4。
- **N12 回环校验**：`crates/runtime/src/lib.rs:11` 的 `is_loopback_url` 质量高，userinfo、反斜杠、端口溢出、IPv6、`localhost.evil.com` 等绕过用例均覆盖。
- **codegen 链路**：Rust / C++ / Markdown / JSON Schema 四产物真实生成，`--check` 零漂移；`region` 分级与默认值来自单一 `settings.toml`。
- **C1 红项登记**：8 项明确登记并挂 S0.5/S2 清零，脚本会透出剩余数量，机制可用。
- **基线真实**：exam 291/296、语料反演三组指标、确定性哈希三份数据自洽，非伪造。
- **迁移完整性**：`package.ps1`、`CMakeLists.txt`、`collect_baseline.py` 的 target 路径已同步；其余三个 workflow 走 `package.ps1`，未被打断。

---

## 六、复现步骤

```powershell
git checkout feature/omniplatform-p0-s0-s05

# 1. 构建与测试
cargo build --workspace --release
cargo test -p protocol -p core_engine -p rescore -p interp -p runtime
cargo test --release --lib --tests --manifest-path engine/Cargo.toml -- --test-threads=1

# 2. 门禁
cargo run -p xtask -- codegen --check
pwsh -NoProfile -File tools/check-structure.ps1   # 预期在 P0-1 处失败

# 3. 基线
cargo build --release --examples --manifest-path engine/Cargo.toml
.\target\release\examples\exam.exe                 # 预期 291/296

# 4. 键差异
# 对照 config_reader.cpp 与 settings.toml 的 key == L"..." 集合
```

**注意**：审计过程不要并行跑 `cargo test` 与 `cargo build`，会争抢 target 目录锁；命令不要接 `| Select-Object -Last N`，管道缓冲会让整个构建过程无输出，被 stall 检测误杀。

---

## 七、处置建议

| 优先级 | 事项 | 建议归属 |
|---|---|---|
| P0 | 修 `check_structure.py` 编码 | 本分支直接修 |
| P0 | 补 settings 迁移表 | S0-1 收尾 |
| P0 | 占位实现显式标未实现 | 本分支直接修 |
| P1 | 修 protocol.toml 双真源 | S0-1 收尾 |
| P1 | exam 逐用例门禁 | S0-4 收尾 |
| P1 | 改 P0-2 门禁口径 | 计划修订 |
| P2 | 文档路径与状态更新 | 随下次文档提交 |

前两项修完后，本分支的 P0–S0–S0.5-1 交付可以认为达标；P1-3 的语义偏差留到 S0.5-3 翻译验证逐条勾销。
