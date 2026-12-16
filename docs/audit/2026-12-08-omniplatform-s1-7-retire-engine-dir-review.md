# S1-7 独立审计复核（2026-12-08）

> 审计对象：`cd51846` `937da23` `67079fe` `dd77dc6` 四个提交（版本号真源迁移 + 评测语料迁出 + `engine/` 退役 + §11 评估材料）。
> 审计方式：只读静态核对 + 独立重跑全部门禁。**本文所有数字均为本轮实测**，不引用开发 agent 自述。
> 起点基线：S1-6 审计实测值（exam 291/296、corpus 96.14/74.60/72.59、确定性 `f5abd6b070e8b316`）。

---

## 一、判定

**S1-7 达成，S1 判据除两项外部依赖外均满足。** `engine/` 目录已整体消失且被强门禁锁定，产品版本号真源迁入根 `Cargo.toml` 且未漂移，四份评测语料逐字节无损迁移，行为门禁与 S1-6 完全一致。

未闭环项只有两个，都不在本仓库可控范围：架构 §11 语言分岔待负责人拍板；远端 CI 待推送后实跑。

---

## 二、实测门禁总表

| 门禁 | 基线（S1-6） | 本轮实测 | 判定 |
|---|---|---|---|
| `exam` | 291/296，5 条明细 | **291/296，5 条明细逐字相同** | PASS |
| `corpus_invert` | 96.14 / 74.60 / 72.59 | **96.14 / 74.60 / 72.59**（KSPC 3.089 / 3.089 / 2.763） | PASS |
| 确定性 5 进程 | `f5abd6b070e8b316` | **5/5 `f5abd6b070e8b316`**，`datetime_slots_normalized=0`，307 用例 | PASS |
| `cargo test --workspace --release` | 158 passed | **158 passed / 0 failed / 26 套件** | PASS |
| `fmt` / `clippy --workspace --all-targets` | 0 / 0 | **0 / 0** | PASS |
| `i686` check / `codegen --check` | 通过 / PASS | **0 / PASS（75 keys）** | PASS |
| `check_structure.py` | PASS | **PASS**（含 wire 门禁 Req 42/48、Resp 14/15） | PASS |
| Windows x64 clean 构建 | 成功 | **成功（362s）**，产物 21:17–21:21 | PASS |
| Windows x64 CTest | 14/14 | **14/14** | PASS |
| Windows x86 clean 构建 | 成功 | **成功**，产物 21:23 | PASS |
| Windows x86 CTest | 2/2 | **2/2** | PASS |
| 五份产物 FileVersion | 0.2.4.0 | **均为 `0.2.4.0`** | PASS |

`exam` 明细一致性再次确认：`nihaoshj`、`dianjishiyong`、`nihaoa`、`nihao@no_src=Fuzzy`、`xswl` 五条的候选序列与基线逐字相同，说明语料迁移未改变任何行为路径。

---

## 三、四项核心验证

### 1. 语料逐字节无损（blob 哈希对比）

用 `git rev-parse <commit>:<path>` 与 `git hash-object` 对比 blob 哈希，比 SHA-256 更直接——相同即内容完全一致：

| 文件 | 迁移前 blob | 迁移后 blob | 结论 |
|---|---|---|---|
| `exam-cases.tsv` | `667aeb20…` | `667aeb20…` | IDENTICAL |
| `sentence-blind-500.tsv` | `cc5685da…` | `cc5685da…` | IDENTICAL |
| `article-real-2026-11-19.json` | `225e2f62…` | `225e2f62…` | IDENTICAL |
| `article-sample.json` | `abc53d72…` | `abc53d72…` | IDENTICAL |

report 里另有 SHA-256 全值对照表，两套算法结论一致。

### 2. `engine/` 是真删除，不是门禁空转

- `Test-Path engine` → `False`；`git ls-files engine` 为空
- 根 `Cargo.toml` 的 `exclude` 已移除 `"engine"`（只剩 `platform/macos/nsh`、`fuzz`）
- `.gitignore` 中 `engine/` 相关条目已清
- `check_structure.py` 的退役检查已从「校验 `engine/src/{lib,ffi,runtime_bridge}.rs` 已删」升级为**「`engine/` 目录整体不存在」**——这是关键修正，否则目录删光后旧检查会变成永远通过的空转门禁

### 3. 版本号真源迁移完整

实测提取：PowerShell `Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.+)"'` → `0.2.4`。

已确认迁移的读取点（逐个人工核对）：`package.ps1:31`、`platform/windows/CMakeLists.txt:101-112`、`tools/baseline/collect_baseline.py:66`、`tools/check-structure.ps1`、`.github/workflows/{macos-dmg,windows-build}.yml`、`AGENTS.md:42`、本地宪法 `taishenIME.md`、`README.md`、`.cargo/config.toml`。

### 4. 版本号未漂移

`[workspace.package] version = "0.2.4"`，与迁移前 `engine/Cargo.toml` 的值完全一致；九个子 crate 各自保持 `version = "0.1.0"`，**没有被批量绑成 `version.workspace = true`**（那是任务书明确排除的破坏性改动）。五份 Windows 产物 `FileVersion` 实测均为 `0.2.4.0`，证明 CMake 解析链路正确。

---

## 四、发现

### 1. `AUDIT-CHECKLIST.md` 通用前置命令已失效（已修）

该文件在 `docs/index.md` 标注为「交付审计清单：开发自测与独立审计共用，✅ 现行」，但通用前置三条命令全部指向已删除的实现：

- P1/P2 用 `--manifest-path engine/Cargo.toml`（目录已删，命令直接失败）
- P2 门槛写 `passed ≥ 439`（旧 engine 单测数，现 workspace 158）
- P3 门槛写 `≥ 279/292`（旧计分口径，现 291/296）
- Q1 行语料路径仍为 `engine/tests/sentence-blind-500.tsv`

已修正 P1/P2/P3 与 Q1，并在通用前置下方新增路径映射说明（历史判据行保留原文用于追溯）。**这是本轮最值得记的一项**：门禁再严，如果执行者照抄的清单本身指向不存在的路径，审计会在第一步就卡死。

### 2. `docs/index.md` 缺 S1-6 审计报告条目（已修）

上一轮我新增 `audit/2026-12-08-omniplatform-s1-6-retire-engine-review.md` 时漏更新索引，违反项目「每次新增文档后更新索引」约定。已补。

### 3. `check_structure.py` 存在两处死守卫（建议后续清理，非缺陷）

`check_s1_4_user_memory`（第 478 行）与 `check_s1_5_core_step`（第 577 行）仍对 `engine/src/**` 做检查，但都有 `exists()` 守卫，`engine/` 删除后安全跳过、不会崩溃。语义上已成死代码——且 S1-7 的「目录不存在」强校验已覆盖这个面，守卫是冗余的。可清理以减少噪音，不影响当前门禁正确性。

### 4. §11 评估材料质量（正面）

`S1-7-SERVER-LANGUAGE-OPTIONS.md` 逐文件统计 `platform/windows/{src,include}` 103 个文件共 32,273 行，拆出 server 专有 17,088 行、thin DLL 11,132 行、共享 4,053 行，并给出三方案量化对比，明确标注「待决策」不越权拍板。

它还主动纠正了我任务书里的一个错误数字：`runtime_bridge.cpp` 写 817 行，实测已是 **889 行**（S1-6 后期补齐编解码）。这种「不照抄任务书、自己核实」的态度正确。

---

## 五、未闭环项

| 项 | 状态 | 原因 |
|---|---|---|
| 架构 §11 server 语言分岔 | **待负责人拍板** | 材料已备齐，属方向性决策 |
| 远端 CI（`ci-verify` / `windows-build` / `engine-arm64` / `kani-verify` / `macos-dmg`） | 待推送 | 本机只验证了 Windows x64/x86 与 Rust 网格 |
| macOS `nsh` 实编 | 未验证 | 本机无 AppKit SDK |

---

## 六、复现命令

```powershell
# 版本号真源
Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.+)"' | Select-Object -First 1
Test-Path engine   # 期望 False

# 行为门禁
.\target\release\examples\exam.exe --cases tools/eval/exam-cases.tsv
.\target\release\corpus_invert.exe --baseline tools/baseline/2026-12/corpus_invert.json --out tmp/corpus.json
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5 --out tmp/det

# Rust 网格
cargo test --workspace --release -- --test-threads=1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p runtime --target i686-pc-windows-msvc
cargo run -q -p xtask -- codegen --check
python tools/check_structure.py

# Windows（nmake 不在 PATH，需先 call vcvars64/vcvars32）
cd platform/windows/build; nmake clean; nmake
ctest --test-dir platform/windows/build -C Release --output-on-failure -E test_settings_dialog
cd ../build_x86; nmake clean; nmake
ctest --test-dir platform/windows/build_x86 -C Release --output-on-failure
```
