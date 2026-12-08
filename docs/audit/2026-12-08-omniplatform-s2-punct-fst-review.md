# S2 独立审计复核（2026-12-08）

> 审计对象：`459ce20` `69d281b` `ceed5c8` `bc39c85` `728e77a` 五个提交（S2-1/S2-2/S2-3 + `KeyIntent::PunctPair` 协议扩展）。
> 审计方式：只读静态核对 + 独立重跑全部门禁。**所有数字为本轮实测**，不引用开发 agent 自述。
> 对照基线：S1 完成态（exam 291/296、corpus 96.14/74.60/72.59、确定性 `f5abd6b070e8b316`、workspace 158 tests、x64 CTest 14/14）。

---

## 一、判定

**S2 达成。** 两端旧标点实现已真删除，统一由 `punct_fst.toml` 单一真源驱动 interp；定稿表未被篡改；行为基线（候选/上屏/确定性）与 S1 逐位一致；新增标点测试集已进 CTest 并通过。

三项 P2/P3 级发现见 §四，均不阻塞 S2 收口。

---

## 二、实测门禁总表

| 门禁 | S1 基线 | 本轮实测 | 判定 |
|---|---|---|---|
| `cargo test --workspace --release` | 158 passed | **164 passed / 0 failed / 26 套件** | PASS（+6 新增） |
| `exam` | 291/296，5 条明细 | **291/296，5 条明细逐字相同** | PASS |
| `corpus_invert` | 96.14 / 74.60 / 72.59 | **96.14 / 74.60 / 72.59**（KSPC 3.089 / 3.089 / 2.763） | PASS |
| 确定性 5 进程 | `f5abd6b070e8b316` | **5/5 `f5abd6b070e8b316`** | PASS（与 S1 完全相同） |
| `fmt` / `clippy --workspace --all-targets` | 0 / 0 | **0 / 0** | PASS |
| `xtask codegen --check` | PASS | **PASS**，输出含 `protocol v2, punct_fst reachability: 10/16 reachable, 6 harmless unreachable, 0 dead` | PASS |
| `i686` check | 通过 | **通过** | PASS |
| `check_structure.py` | PASS（C1 剩 7 项） | **PASS，C1 红名单清零** | PASS |
| Windows x64 clean 构建 | 成功 | **成功** | PASS |
| Windows x64 CTest | 14/14 | **15/15**（新增 `test_punctuation`） | PASS |
| Windows x86 CTest | 2/2 | **2/2** | PASS |
| 薄 DLL 依赖 | 零重依赖 | **四份均零重依赖**（无 runtime/ws2_32/d2d1/DWrite） | PASS |
| 薄 DLL 体积 | 0.80 / 0.68 / 0.53 / 0.44 MB | **0.80 / 0.68 / 0.53 / 0.44 MB（完全相同）** | PASS |

---

## 三、红线核对

| 红线 | 证据 | 结论 |
|---|---|---|
| 不得改 `punct_fst.toml` 定稿表 | `git log -- crates/schema/punct_fst.toml` 最后提交仍是 `cea9f3c`（早于 S2）；`lib.rs:37` 断言 `transition.len()==31` 仍成立 | 守住 |
| 不得改基线文件 | `git status tools/` 无改动；`tools/eval/*.tsv` 与 `baseline/2026-12/*` 未变 | 守住 |
| 旧实现真删除 | `git grep g_pairPunctEnabled\|g_fullWidth` 为空；`platform/macos/nsh/src/punctuation.rs` 已删（-91 行） | 达成 |
| 不得搬到另一处 C++ | 新 `tsf_keyevent.cpp` 经 `interp_host.h` 的 `DecodedKeyIntent` 消费 interp 结果；`core/step.rs:217/288` 维护 `punct` 状态 | 达成 |
| 可达性检查不许靠改表变绿 | `analyze_punct_fst_reachability` 报告 6 个不可达状态**登记为无害**而非消除；有测试 `punct_fst_reachability_reports_harmless_unreachable_and_rejects_dead_state` 锁死这个口径 | 达成 |

**旧实现删除的连带验证**：`g_lastCommitEndsWithDigit` 等 5 项历史 C1 红项随标点逻辑一并清零，`check_structure.py` 的「C1 已知登记红项」段落已不再输出。

---

## 四、发现

### 1. `PROTOCOL_VERSION` 1→2 无运行时握手（P2）

`crates/protocol/src/generated_protocol.rs` 的 `PROTOCOL_VERSION` 从 1 升到 2（新增 `KeyIntent::PunctPair`，tag 23），但全仓**没有任何运行时校验消费者**——只有 `xtask codegen` 生成它。

后果：若薄 DLL 与 `taishen_server.exe` 版本不一致（增量部署、手动替换单个文件），旧 DLL 的 `DecodeKeyIntentPostcard` 遇到 tag 23 会走 `out.kind = Kind::Other` 并**返回 true**（不报错），标点键被静默丢弃——用户表现为「按逗号没反应」，无任何日志。

`render_ipc.h` 的 IPC 版本握手（`kIpcVersion=4`）挡不住这个：protocol 版本与 IPC 版本是两条独立线，本次 IPC 版本未变。

**建议**：把 `PROTOCOL_VERSION` 纳入 `BuildClassifyGraph` 响应或连接握手，版本不匹配即拒连并记录。成本很小，能堵住一类静默故障。

### 2. macOS 与 core 的标点状态更新方式不一致（P3）

- core：`step.rs:2482 update_punct_from_text` 遍历文本每个字符，同时更新引号开闭位与 `after_digit`；空文本时保持原值。
- macOS：`input_session.rs:166` 只看 `text.to_bytes().last()` 是否为 ASCII 数字，且**不更新引号位**（引号位由 interp 侧 `UpdatePunctStateFromDecodedIntent` 负责）。

两处在空文本时行为相反（core 保持、macOS 置 false）。实际影响极小（`insert` 空串几乎是死路径），但属于「同一语义两处实现」，是未来漂移的种子。建议改为复用 core 的规则，或在 macOS 侧加注释说明为何只覆盖 `after_digit`。

### 3. 「S1 vs S2 标点行为等价」无法回溯验证（P3，方法学限制）

任务书给的第一项判据是「S1 版本与 S2 版本对同一标点测试集 Outcome 逐条相同」。但 S2-3 已把旧实现删除，本仓库内无法再跑 S1 侧的标点路径。

本轮采用的替代证据：
- `test_punctuation.cpp`（382 行，7 组 STEP）覆盖 10 组配对、`pair_punct` 两态、引号奇偶交替、数字后小数点、`after_digit` 迁移、`Ctrl+.` 衔接、`classify.bin` 双端对拍
- `exam` / `corpus` / 确定性哈希三项与 S1 逐位一致（说明非标点路径零漂移）

**仍然缺的**：标点路径的旧实现对照。若要补齐，可从 git 历史检出 S1 提交重建薄 DLL，用同一测试集跑一遍对拍。成本约半天，可选。

---

## 五、验证状态

| 项 | 状态 |
|---|---|
| macOS `nsh` 实编与标点实跑 | **仍未验证**——本机无 AppKit SDK，需 macOS 机器或远端 CI |
| 远端 CI | ✅ **已闭环**：`ci-verify` 18m9s、`engine-arm64` 1m15s、`windows-ctest` 8m55s（含 `test_punctuation`）全绿 |
| 实机手感验收 | ✅ **2026-12-09 已确认**：负责人实测四项均正常——配对符号光标落点（`caret_delta=-1`）、数字后小数点保半角、引号奇偶交替、任务栏搜索候选窗（`uiAccess` 生效） |

实机验收闭合了 §四.3 指出的方法学缺口：`test_punctuation` 只验到 `HostTransaction.caret_delta`，**未覆盖 TSF 宿主侧的实际光标落点**，那一段只能由人眼判定。现已确认正常。

---

## 六、复现命令

```powershell
cargo test --workspace --release -- --test-threads=1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p runtime --target i686-pc-windows-msvc
cargo run -q -p xtask -- codegen --check          # 含 punct_fst reachability
python tools/check_structure.py                    # C1 应为空

.\target\release\examples\exam.exe --cases tools/eval/exam-cases.tsv
.\target\release\corpus_invert.exe --baseline tools/baseline/2026-12/corpus_invert.json --out tmp/corpus.json
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5 --out tmp/det

# Windows（nmake 不在 PATH）
call "...\vcvars64.bat" && cd platform\windows\build && nmake clean && nmake
ctest --test-dir platform/windows/build -C Release --output-on-failure -E test_settings_dialog   # 15/15
```
