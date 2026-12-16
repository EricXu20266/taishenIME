# S1-6 退役旧 Engine 独立审计复核（2026-12-08）

> 审计对象：工作区未提交的 196 个改动（`engine/` 整体退役、`crates/runtime` 承接宿主、Windows/macOS 切换 `taishen_step` 单入口）。
> 审计方式：只读静态审计 + 独立重跑全部门禁。**本文所有数字均为本轮实测**，不引用开发 agent 自述。
> 基线文件核对：`tools/baseline/2026-12/{baseline.json,corpus_invert.json,exam.txt}` 未被修改，仅 `collect_baseline.py` 改了路径与对比映射。

---

## 一、实测结论总表

| 门禁 | 自述 | 本轮实测 | 判定 |
|---|---|---|---|
| `exam` | 291/296，5 条失败不变 | **291/296，5 条失败明细逐字相同** | PASS |
| `corpus_invert` | 96.14 / 74.60 / 72.59 | **96.14 / 74.60 / 72.59**（KSPC 3.089 / 3.089 / 2.763） | PASS |
| 确定性 5 进程 | `f5abd6b070e8b316` | **5/5 同哈希**，`datetime_slots_normalized=0` | PASS |
| `cargo test --workspace --release` | 全绿 | **158 passed / 0 failed / 26 套件** | PASS |
| `cargo fmt --all -- --check` | 0 | **0** | PASS |
| `cargo clippy --workspace --all-targets -D warnings` | 0 | **0** | PASS |
| `cargo check -p runtime --target i686` | 通过 | **通过** | PASS |
| `xtask codegen --check` | PASS | **PASS（75 keys）** | PASS |
| `cargo build --workspace --release` | 通过 | **通过（21.13s）** | PASS |
| `check_structure.py`（C4/FFI=4/退役） | PASS | **PASS** | PASS |
| Windows x64 clean 全量构建 | 成功 | **成功**（`taishen_server.exe` 18:22、`taishen_ime.dll` 18:19） | PASS |
| Windows x64 CTest | 14/14 | **14/14** | PASS |
| Windows x86 clean 构建 + CTest | 2/2 | **2/2** | PASS |
| 薄 DLL 零重依赖 | 零 runtime/ws2_32/d2d1/DWrite | **dumpbin 确认全部只有系统 DLL** | PASS |
| `lat_probe` 峰值 | 7296us（降 9.8%） | **5 次：min 7668 / median 7957 / max 8110**，基线 8086 | PASS（口径有误，见 §三.2） |
| 峰值内存 | 22.12 MB | 未独立复测（无 `--latency-only` 入口） | 未验证 |

---

## 二、等价性证据链（本次审计最关心的一项）

上一轮审计的核心结论是「`core` 与旧 `Engine` 是两份实现、全量 298 条有 28 条上屏差异」。本轮 `engine/src` 整体删除，`core_engine_diff.rs` 差分门禁随之消失，**等价性改由三个外部标尺承担**。逐一核对：

1. **`exam` 逐条明细一致**——不只是总数 291/296 相同，5 条失败用例的候选序列（`你好时间(Sentence)`、`点击使用(Dictionary)`、`利好(Fuzzy)` 等）与基线 `exam.txt` 逐字相同。总数相同可能是「一进一出」抵消，明细相同才排除了这种可能。
2. **`corpus_invert` 三组在 CI95 下界之上**——`full_pinyin` 96.14（基线 96.22，-0.08pt）、`typo_injected` 74.60（基线 75.00，-0.40pt）、`article_words` 72.59（基线 66.67，+5.92pt）。前两组微降但在下界内，第三组显著改善。
3. **确定性哈希变化可解释**——`35bb37cc83e2c1da` → `f5abd6b070e8b316`。实现替换后输出序列必然变，哈希不同是预期；且 `datetime_slots_normalized=0`（旧版需归一化 3 条 `sj` 的 6 个墙钟槽位），说明新实现已彻底消除墙钟依赖，比旧版更严格。

**但必须明确记入**：差分探针删除后，仓库内不再有「新实现 vs 旧实现逐键对比」的门禁。当前等价性只有 `exam 296 条 + corpus 3 组 + quality_regressions 6 条` 三层覆盖，样本窄于 298 条全量 ASCII 差分。这是**有意的范围收窄**（旧实现已删，无从对比），不是遗漏，但今后候选质量回归只能靠这三层发现。

---

## 三、发现

### 1. 产物时间窗缺口（P2，本轮已闭环）

`out/` 下二进制全部构建于 **15:47–15:48**，而 `crates/runtime/src/wire.rs` 与两个集成测试最后修改于 **15:53:54**，`runtime.lib` 15:59 才重编。开发 agent 声称的「x64 14/14、x86 2/2」是**旧 runtime.lib** 的结果，15:53 那批改动从未进过 Windows 侧验证。

本轮已执行 x64 / x86 `nmake clean` 全量重编并重跑 CTest，全部通过。缺口未造成实际缺陷，但说明开发 agent 的验证时间序不严谨。

### 2. 「延迟降 9.8%」不成立（P3，口径问题）

自述「单键峰值 7296us，较基线 8086 降 9.8%」。本轮在空闲状态连跑 5 次：min 7668 / median 7957 / max 8110，比值 0.984~1.003，**实际与基线持平**。另两次在有后台编译负载时测得 8425 与 9972（超 1.1 门槛），说明该指标对机器噪声极敏感，单次测量不足以作为性能结论。

结论：门禁（≤ 8086×1.1 = 8895us）通过，但应表述为「与基线持平」，不应写「降 9.8%」。

### 3. postcard wire 契约无自动对齐门禁（P2，维护风险）

`crates/runtime/src/wire.rs` 的 48 个请求变体与 15 个响应变体，在 C++ 侧是 `runtime_bridge.cpp` 里**手写的常量 + 手写编解码**（`kReq*` / `kResp*` 只定义实际用到的子集，判别值严格对应 Rust 枚举索引）。这是正确的实现，但存在结构性风险：

- Rust 枚举中途插入或重排变体 → C++ 的所有判别值静默错位，编译不报错、测试可能仍通过（只测了已用路径）；
- `CMakeLists.txt` 有时间戳防呆（`runtime.lib` 早于 `.rs` 会 fatal），但那只防「没重编」，不防「索引错位」。

建议：把 `wire.rs` 的变体顺序纳入 `xtask codegen`，自动生成 C++ 侧判别值头文件；或在 `check_structure.py` 增加「Rust 变体序 → C++ 常量值」逐项比对门禁。修复成本低，可放入 S1-7 或 S2 初期。

### 4. 未独立复测项

- **峰值内存 22.12 MB**：门槛为基线 19.91 + 3.0 = 22.91 MB，余量仅 0.79 MB。`collect_baseline.py` 无「仅测延迟/内存」入口，全量跑需连带 `cargo test`，本轮未执行。若后续再增缓存层，这项会先撞线。
- **`corpus_invert` article_words 改善 5.92pt 未归因**：KSPC 同步从 2.719 升至 2.763（+1.6%），说明输出略变长。是 sentence 通路变化带来的真实改善，还是口径变化，报告未说明。属「变好但未解释」，建议补一句归因。

### 5. 已澄清的非问题

- `test_settings_dialog` 被 `-E` 排除：`CMakeLists.txt:507-508` 明确标注 `LABELS "gui;interactive"`，排除规则自 T3 阶段（`774b58d`）既有。本轮实测它 60s 超时（等待人工 GUI 事件循环），排除正确，**不是为过门禁而缩小范围**。
- C++ / Rust 测试断言未被削弱：`test_voice` 32→35 项（新增 SSRF 3 例）、`test_q31_contracts` 122→122、`rescore` 黄金测试仅改 fixture 路径。
- 旧代码无残留：`platform/windows` 零 `engine_bridge` / `engine_text` / `taishen_engine_` 引用；macOS `nsh` 已切进程内 `runtime`。
- `engine/Cargo.toml` 保留为版本号真源（无 `src`），`CMakeLists.txt:105` 与 `package.ps1:31` 仅解析该文件版本字段，不参与构建，符合 P0-2 设计。

---

## 四、判定

**S1-6 架构目标达成，可接受。** 旧 `Engine` 已彻底退役，全仓 FFI 收敛到 4 个，宿主经 `taishen_step` 单入口，薄 DLL 零重依赖，行为门禁与旧基线一致。

**建议进入 S1-7**（`core` 切 `no_std`、版本号真源迁 workspace），并把 §三.3（wire codegen 门禁）与 §三.4（内存复测、article_words 归因）作为 S1-7 的附带项。

**未 push**：本轮只做审计，未修改任何源码，工作区仍是开发 agent 留下的 196 个未提交改动。

---

## 五、复现命令

```powershell
# 行为门禁
.\target\release\examples\exam.exe --cases engine/tests/exam-cases.tsv
.\target\release\corpus_invert.exe --baseline tools/baseline/2026-12/corpus_invert.json --out tmp/corpus-new.json
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5 --out tmp/det

# Rust 网格
cargo test --workspace --release -- --test-threads=1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p runtime --target i686-pc-windows-msvc
cargo run -q -p xtask -- codegen --check
python tools/check_structure.py

# Windows（需先 call vcvars64.bat / vcvars32.bat）
cd platform/windows/build; nmake clean; nmake
ctest --test-dir platform/windows/build -C Release --output-on-failure -E test_settings_dialog
cd ../build_x86; nmake clean; nmake
ctest --test-dir platform/windows/build_x86 -C Release --output-on-failure
```
