# S1-7 版本号真源迁移与评测语料迁出（`engine/` 彻底退役）盘点与验收报告

> 阶段：S1-7（分支 `feature/omniplatform-p0-s0-s05`，基线提交 `bf42d35`）
> 日期：2026-12-08
> 范围：
> 1. 产品版本号唯一真源从 `engine/Cargo.toml` 迁入根 `Cargo.toml` 的 `[workspace.package]`（值保持 `0.2.4`，不改各 crate 独立 patch 版本）；
> 2. 4 份评测语料逐字节迁出 `engine/tests/` 至 `tools/eval/`，随后彻底删除 `engine/` 目录并加固 `tools/check_structure.py` 门禁；
> 3. 复核 S1 完成判据（N3–N6、N9、N12、版本号一致），并独立输出架构 §11 server 语言分岔评估材料（见 [S1-7-SERVER-LANGUAGE-OPTIONS.md](S1-7-SERVER-LANGUAGE-OPTIONS.md)）。
>
> **计划书过时项说明**：`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` 第 173 行原将 S1-7 描述为「移除 `core` 对 `std`/`serde_json`/`rusqlite` 的依赖，开启 `#![no_std]`」。该项已于 **S1-5** 完成——当前 `crates/core/src/lib.rs:1-2` 已是 `#![no_std]` + `#![forbid(unsafe_code)]`，`crates/core/Cargo.toml` 仅依赖 `protocol`、`dict (default-features = false)`、`rescore`。本阶段不重复改动已达标项。

---

## 一、阶段 0：现状核对与复现命令

### 1.1 复现命令

本机未安装 `rg`（`where.exe rg` 返回空），以下盘点由 `git grep`（仓库已追踪文件）与 PowerShell `Select-String`（gitignore 本地文件）实测生成；在装有 ripgrep 的环境下可用对应 `rg` 命令等价复现：

```powershell
# 1. 版本号真源 / engine/Cargo.toml 引用（非 docs 活动文件）
git grep -n -E "engine[/\\]Cargo\.toml" -- ':!docs/'
# 等价 rg：rg -n "engine[/\\]Cargo\.toml" --glob '!docs/**' --glob '!target/**' --glob '!engine/target/**'

# 2. 评测语料 / engine/tests 引用（非 docs 活动文件）
git grep -n -E "engine[/\\]tests" -- ':!docs/'
git grep -n -E "exam-cases|sentence-blind|article-real|article-sample" -- ':!docs/' ':!tools/baseline/2026-12/'
# 等价 rg：rg -n "engine[/\\]tests|exam-cases|sentence-blind|article-real|article-sample" --glob '!docs/**' --glob '!tools/baseline/2026-12/**' --glob '!target/**' --glob '!engine/target/**'

# 3. 拆段拼接路径（如 Path / "engine" / "tests"）与其余 engine/ 目录引用
git grep -n -E '"engine"|'\''engine'\''' -- ':!docs/' ':!tools/baseline/2026-12/' ':!Cargo.lock' ':!platform/macos/nsh/Cargo.lock'
git grep -n -E "ENGINE_DIR|engine[/\\]" -- ':!docs/' ':!tools/baseline/2026-12/' ':!Cargo.lock' ':!platform/macos/nsh/Cargo.lock'

# 4. 本地 gitignore 项目宪法（taishenIME.md）
Select-String -Path taishenIME.md -Pattern "engine|Cargo\.toml|exam-cases|sentence-blind|article-|版本号|build_index"
```

---

### 1.2 清单 A：版本号读取点与 `engine/Cargo.toml` 全仓引用清单

#### A.1 活动代码、构建脚本、CI 与项目约定（均须在阶段 1 迁移）

| # | 文件:行 | 当前读法 / 引用内容 | 迁移后目标形态 |
|---|---|---|---|
| 1 | `Cargo.toml:15-22` | 根 workspace manifest；第 16 行 `exclude = ["engine", ...]`，第 21–22 行注释指向 `engine/Cargo.toml` | 阶段 1 新增 `[workspace.package]` + `version = "0.2.4"` 并更新注释；阶段 2 移除 `exclude` 中 `"engine"`（不改各 crate 独立 `version = "0.1.0"`） |
| 2 | `package.ps1:31-35` | `Join-Path $repoRoot "engine\Cargo.toml"` + `Select-String -Pattern '^version\s*=\s*"(.+)"' \| Select-Object -First 1` | 改为 `Join-Path $repoRoot "Cargo.toml"`；正则保持不变，唯一命中 `[workspace.package]` 的 `version = "0.2.4"` |
| 3 | `platform/windows/CMakeLists.txt:101-112` | `CMAKE_CONFIGURE_DEPENDS` 与 `file(STRINGS "${CMAKE_SOURCE_DIR}/../../engine/Cargo.toml" TAISHEN_VER_LINE REGEX "^version[ \t]*=")` + WARNING 文案 | 改为 `${CMAKE_SOURCE_DIR}/../../Cargo.toml`；同步更新注释与 WARNING 文案指向 `Cargo.toml ([workspace.package])` |
| 4 | `platform/windows/res/taishen_version.rc.in:6` | 注释：`版本号来自 engine/Cargo.toml 的 version 字段` | 更新注释为 `版本号来自根 Cargo.toml 的 [workspace.package].version 字段` |
| 5 | `platform/macos/package.sh:6,83` | `ENGINE_DIR="$REPO_ROOT/engine"` + `VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$ENGINE_DIR/Cargo.toml")"`（额外检出点） | 移除无用的 `ENGINE_DIR` 变量；第 83 行改为 `sed -n 's/^version = "\(.*\)"$/\1/p' "$REPO_ROOT/Cargo.toml" \| head -1` |
| 6 | `.github/workflows/macos-dmg.yml:74` | `VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' engine/Cargo.toml \| head -1)"` | 改为读取根 `Cargo.toml`：`sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml \| head -1` |
| 7 | `.github/workflows/windows-build.yml:112,228` | 两处 `Select-String -Path engine/Cargo.toml -Pattern '^version\s*=\s*"(.+)"' \| Select-Object -First 1`（签前产物 FileVersion 校验 + NSIS `/DVERSION=` 打包） | 两处均改为 `-Path Cargo.toml` |
| 8 | `tools/baseline/collect_baseline.py:68` | `open(os.path.join(ROOT, "engine/Cargo.toml"))` + `re.search(r'^version\s*=\s*"(.+)"', ..., re.M)` | 改为 `os.path.join(ROOT, "Cargo.toml")`（正则保持不变，命中 `[workspace.package]`）；同时将第 422–423 行 Markdown 展示文案由 `engine/...` 更新为 `crates/...`（保留 JSON key 兼容 `--diff`） |
| 9 | `tools/check-structure.ps1:14-22` | `$engineToml = Join-Path $repoRoot "engine\Cargo.toml"` + `Select-String -Pattern '\b(windows\|winapi\|windows-sys)\b'`（防核心引擎依赖 Windows crate） | `engine/` 删除后该文件不存在；改为扫描全部核心 crate 清单（根 `Cargo.toml` + `crates/*/Cargo.toml`）禁止直接依赖 `windows`/`winapi`/`windows-sys` |
| 10 | `tools/lm_train/run_eval.py:151` | 缺省产物报错提示字符串：`cargo build --release --manifest-path engine/Cargo.toml --example ...` | 改为 `cargo build --release -p runtime --example ...` |
| 11 | `AGENTS.md:42` | `版本号单一真源：engine/Cargo.toml 的 version 字段` | 更新为根 `Cargo.toml` 的 `[workspace.package]` `version` 字段，并列明 `package.ps1` / `CMakeLists.txt` / `platform/macos/package.sh` / CI workflows |
| 12 | `taishenIME.md`（已 gitignore，本地宪法） | 第 30–36 行目录树仍列 `engine/Cargo.toml` 与 `engine/src/`；第 195–198、214–215 行仍写 `cd engine && cargo ...`；第 265 行仍写 `engine\target\release\build_index.exe` | 同步更新目录树、版本号单一真源（根 `Cargo.toml` `[workspace.package]`）、语料位置（`tools/eval/`）与 workspace 构建/测试/考试/索引构建命令，防止后续 AI 会话被旧路径污染 |
| 13 | `README.md:205,208,211` | 测试/考试示例命令使用 `--manifest-path engine/Cargo.toml` | 改为 workspace / `-p runtime` 命令（阶段 1 同步清理，阶段 2 同步更新第 220–235 行目录树） |
| 14 | `.cargo/config.toml:18-19` | 注释引用 `cargo build --manifest-path engine/Cargo.toml` 与 `engine/` | 更新注释为 workspace 根目录与各子 crate 目录 |

#### A.2 不可修改的冻结基线与历史文档例外

- **冻结基线（严禁修改）**：
  - `tools/baseline/2026-12/baseline.md:96`（历史采集说明，属 S0 冻结基线标尺）。
- **待阶段 2 删除的哨兵文件**：
  - `engine/Cargo.toml`（当前仅保留 `version = "0.2.4"`，无 `src`；阶段 2 随 `engine/` 整体删除）。
- **`docs/` 历史文档**：
  - 共 52 个历史文档/审计/归档/基线文件提及 `engine/Cargo.toml`（含 `docs/audit/*`、`docs/baseline/*`、`docs/archive/*`、`docs/bugs/*`、`docs/changelogs/*`、`docs/engine/*`、`docs/handoff/*`、`docs/modules/*`、`docs/reviews/*`、`docs/CHANGELOG`、`docs/DEV-TRACKER.md`、`docs/AUDIT-CHECKLIST.md`、`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md`、`docs/index.md`）。除活动索引 `docs/index.md:55-58` 与 `docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md:173`（S1-7 进度回填）外，其余历史记录均按原貌保留不篡改历史。

---

### 1.3 清单 B：评测语料与 `engine/tests` 全仓引用清单

#### B.1 `engine/` 目录当前全量文件盘点

git 已追踪文件（6 个）：
- `engine/Cargo.toml`（版本号哨兵，阶段 2 删除）
- `engine/tests/exam-cases.tsv`（**迁至 `tools/eval/exam-cases.tsv`**）
- `engine/tests/sentence-blind-500.tsv`（**迁至 `tools/eval/sentence-blind-500.tsv`**）
- `engine/tests/article-real-2026-11-19.json`（**迁至 `tools/eval/article-real-2026-11-19.json`**）
- `engine/tests/article-sample.json`（**迁至 `tools/eval/article-sample.json`**）
- `engine/tests/data/domain_test.txt`（131 字节，5 行；2026-08-08 提交 `43d18cd` 引入，唯一消费方 `engine/src/dictionary/mod.rs` 已于 S1-6 提交 `9820c0d` 删除，当前全仓 `git grep domain_test` 为空——阶段 2 随 `engine/` 清理）

本机磁盘未追踪构建残余（阶段 2 删除 `engine/` 时一并清空，确保 `Test-Path engine = False`）：
- `engine/target/`（旧单 crate 构建缓存，已 gitignore）
- `engine/tools/debug_{correction,correction2,ffi}.pdb`（历史调试符号，已 gitignore `*.pdb`）
- `engine/build_release.log`（历史构建日志，已 gitignore `engine/*.log`）

#### B.2 语料与 `engine/tests` 消费方清单（阶段 2 更新）

| # | 文件:行 | 当前引用方式 | 迁移后目标 |
|---|---|---|---|
| 1 | `crates/runtime/examples/exam.rs:5,106-118` | 文档注释示例 `--cases engine/tests/exam-cases.tsv`；`default_cases_path()` 候选列表 `["engine/tests/exam-cases.tsv", "tests/exam-cases.tsv", "../../engine/tests/exam-cases.tsv"]` + 兜底 `PathBuf::from("engine/tests/exam-cases.tsv")` | 改为 `["tools/eval/exam-cases.tsv", "../tools/eval/exam-cases.tsv", "../../tools/eval/exam-cases.tsv"]` + 兜底 `PathBuf::from("tools/eval/exam-cases.tsv")` 与注释同步 |
| 2 | `tools/corpus_invert/src/main.rs:279-301` | `root.join("engine/tests/sentence-blind-500.tsv")` 与 `root.join("engine/tests/article-real-2026-11-19.json")` | 改为 `root.join("tools/eval/sentence-blind-500.tsv")` 与 `root.join("tools/eval/article-real-2026-11-19.json")` |
| 3 | `tools/lm_train/build_disc_dataset.py:575,587` | `--exam-tsv` 默认值 `root / "engine/tests/exam-cases.tsv"`；默认 `eval_tsvs` 首项 `root / "engine/tests/sentence-blind-500.tsv"` | 均改为 `root / "tools/eval/..."` |
| 4 | `tools/lm_train/decontaminate.py:26,29` | `base / "engine" / "tests" / "sentence-blind-500.tsv"` 与 `base / "engine" / "tests" / "exam-cases.tsv"` | 均改为 `base / "tools" / "eval" / ...` |
| 5 | `tools/lm_train/test_tools.py:340` | `blind_path = repo_root / "engine" / "tests" / "sentence-blind-500.tsv"` | 改为 `repo_root / "tools" / "eval" / "sentence-blind-500.tsv"` |
| 6 | `tools/lm_train/build_eval_sets.py:4` | 文档注释：`保留 engine/tests/sentence-blind-500.tsv 作为历史锚点` | 更新注释为 `tools/eval/sentence-blind-500.tsv` |
| 7 | `tools/lm_train/export_tsnl.py:974` | CLI help：`如 engine/tests/fixtures/neural_lm`（实际夹具已于 S1-6 迁入 `crates/runtime/tests/fixtures/neural_lm`） | 更新 help 为 `crates/runtime/tests/fixtures/neural_lm` |
| 8 | `crates/rescore/tests/golden_w8a8.rs:3` | 顶部注释：`锚点：engine/tests/fixtures/neural_lm/...`（实际代码第 190–195 行已读 `crates/runtime/tests/fixtures/neural_lm`） | 更新注释与真实加载路径一致 |
| 9 | `crates/runtime/tests/quality_regressions.rs:1` | 顶部注释提及旧 `engine/tests/*.rs` | 改写为不触发 `engine/tests` 残余误报的历史说明 |
| 10 | `.github/workflows/ci-verify.yml:150,190-201` | exam 门禁经 `collect_baseline.py` 调用 `exam.exe`（默认路径跟随 `exam.rs`），corpus 门禁调 `corpus_invert`（路径跟随 `main.rs`）；第 150 行注释含 `engine/compiler/runtime` | 核对 exam / corpus 门禁默认路径全链路走 `tools/eval/`；顺手移除第 150 行注释里的已退役 `engine/` 字样 |
| 11 | `.github/workflows/engine-arm64.yml:6,22,39` | paths 触发列表含 `'engine/**'`，顶部注释含 `engine/src/neural_lm.rs` | 移除已删除的 `'engine/**'` 触发项并更新注释指向 `crates/runtime/src/neural_lm.rs`；**保持工作流文件名、job 名及全部 NEON/QEMU/零浮点步骤不动** |
| 12 | `.gitignore:4,64,106` | `engine/target/`、`engine/*.log`、`engine/tests/result.jsonl` | 清理失效的 `engine/` 忽略条目（`*.result.jsonl` 已在第 107 行兜底） |
| 13 | `tools/check_structure.py:478,577,664` | S1-6 退役检查仅校验 `engine/src/{lib,ffi,runtime_bridge}.rs` 已删 | 改为硬门禁校验 **`(ROOT / "engine").exists()` 必须为 `False`**，防止 `engine/` 回流导致检查空转 |
| 14 | `README.md:216-236` & `docs/index.md:55-58` | 活动文档目录树与质量工具表仍指向 `engine/tests/` 与 `engine/` | 更新为 `crates/` + `tools/eval/` |
| 15 | `AGENTS.md` / `taishenIME.md` / `docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md` | 约定与进度表 | `AGENTS.md` 无 `engine/tests` 硬编码；`taishenIME.md` 同步更新 `tools/eval/`；计划书 S1-7 条目回填完成状态 |

#### B.3 冻结基线、历史文档与既有废弃脚本登记（不越界篡改）

- **冻结基线（严禁修改）**：`tools/baseline/2026-12/exam.txt:2`（记录采集时的历史路径 `engine/tests/exam-cases.tsv`）。
- **历史文档**：`docs/` 下 41 个历史文档/审计/归档提及 `engine/tests`，属历史记录予以保留。
- **既有历史辅助脚本（S1-6 前已失效，非本次语料消费方，登记留存）**：
  - `tools/run_ffi_test.py:2`（`os.chdir("../engine")` 跑旧 `ffi_integration` 测试）
  - `tools/apply_symbol_table.py:6`、`tools/check_codes.py:5`（指向旧 `engine/src/symbol.rs`）
  - 上述脚本均不消费 `engine/tests` 评测语料，本阶段不擅自删除或扩改，留作后续 tools 清理项。

---

## 二、评测语料迁移前后 SHA-256 对照表

> 规则：使用 `git mv` 迁移，文件内容逐字节不变。

| 文件 | 字节数 | 迁移前路径 | 迁移前 SHA-256 | 迁移后路径 | 迁移后 SHA-256 | 结论 |
|---|---:|---|---|---|---|---|
| `exam-cases.tsv` | 11,249 | `engine/tests/exam-cases.tsv` | `ac16c48f72e919ddb87cc4db59223cf71d6b6f61e7f5f67eadd6787a01e5592e` | `tools/eval/exam-cases.tsv` | `ac16c48f72e919ddb87cc4db59223cf71d6b6f61e7f5f67eadd6787a01e5592e` | **逐字节一致** |
| `sentence-blind-500.tsv` | 44,393 | `engine/tests/sentence-blind-500.tsv` | `e148a27544b899c5c2a22456116b59001c423cb61a2a8d548d26d24e10e9d56e` | `tools/eval/sentence-blind-500.tsv` | `e148a27544b899c5c2a22456116b59001c423cb61a2a8d548d26d24e10e9d56e` | **逐字节一致** |
| `article-real-2026-11-19.json` | 4,647 | `engine/tests/article-real-2026-11-19.json` | `2d9733079268d1c708f9831d9cddd3d4343234b81f55c4135dc9ebfc14fd5db3` | `tools/eval/article-real-2026-11-19.json` | `2d9733079268d1c708f9831d9cddd3d4343234b81f55c4135dc9ebfc14fd5db3` | **逐字节一致** |
| `article-sample.json` | 2,091 | `engine/tests/article-sample.json` | `c8860750f9a4372c90d65555741216225f19aa356605a5d99db8cebd29d8a279` | `tools/eval/article-sample.json` | `c8860750f9a4372c90d65555741216225f19aa356605a5d99db8cebd29d8a279` | **逐字节一致** |

附：已无消费方、随 `engine/` 一并移除的孤立测试文件：
- `engine/tests/data/domain_test.txt`（131 B，SHA-256 `1cec0a95d0f1e3d03fe5b50d9bbc2eebcf885c048d9ad91830521f36b4a9ae7f`）：仅由 S1-6 已删除的 `engine/src/dictionary/mod.rs` 引用，全仓 0 引用。

---

## 三、阶段 1–4 实测验收记录

### 3.1 阶段 1：版本号唯一真源迁移

- 根 `Cargo.toml` 已新增 `[workspace.package]` + `version = "0.2.4"`；全仓 11 个内部 crate（`compiler` / `core_engine` / `dict` / `interp` / `protocol` / `rescore` / `runtime` / `trace` / `xtask` / `corpus_invert` / `platform/macos/nsh`）独立 `version = "0.1.0"` 保持不变。
- 已迁移全部 14 个活动读取点与约定文件（含 `package.ps1`、`platform/windows/CMakeLists.txt`、`platform/windows/res/taishen_version.rc.in`、`platform/macos/package.sh`、`.github/workflows/{macos-dmg,windows-build}.yml`、`tools/baseline/collect_baseline.py`、`tools/check-structure.ps1`、`tools/lm_train/run_eval.py`、`AGENTS.md`、`README.md`、`.cargo/config.toml` 及本地 gitignore 宪法 `taishenIME.md`）。
- 实测提取验证：
  - PowerShell `Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.+)"' | Select-Object -First 1` → `0.2.4`
  - Python `collect_baseline.read_version()['cargo']` → `0.2.4`
  - `git grep -n -E "engine[/\\]Cargo\.toml" -- ':!docs/'` → 仅命中 1 处不可修改的冻结基线文件 `tools/baseline/2026-12/baseline.md:96`，其余非 `docs/` 命中清零（`docs/` 下历史文档 52 份保持原貌）。
  - `pwsh -NoProfile -File tools/check-structure.ps1` → `PASS`（新增 workspace 核心 crates 零 Windows 依赖检查通过）。

### 3.2 阶段 2：评测语料迁移与 `engine/` 目录彻底退役

- 使用 `git mv` 将 4 份评测语料逐字节迁入 `tools/eval/`，迁移后 SHA-256 与迁移前全部一致（见上表）。
- 已更新全部消费方：`crates/runtime/examples/exam.rs`、`tools/corpus_invert/src/main.rs`、`tools/lm_train/{build_disc_dataset.py,decontaminate.py,test_tools.py,build_eval_sets.py,export_tsnl.py}`、`crates/rescore/tests/golden_w8a8.rs`、`crates/runtime/tests/quality_regressions.rs`、`.github/workflows/{ci-verify,engine-arm64}.yml`、`.gitignore`、`README.md`、`docs/index.md`。
- 已移除 `engine/Cargo.toml`、`engine/tests/data/domain_test.txt` 及本地残余目录 `engine/`，并从根 `Cargo.toml` 的 `exclude` 移除 `"engine"`。
- `tools/check_structure.py` 的 S1-6 退役检查已升级为强校验 **`(ROOT / "engine").exists() == False`**，同时校验根 `Cargo.toml` `[workspace.package]` 版本真源与 `tools/eval/` 4 份语料齐全。
- 实测证据：
  - `Test-Path engine` → `False`；`git ls-files engine` → 空
  - `git grep -n -E "engine[/\\]tests" -- ':!docs/'` → 仅命中 1 处不可修改的冻结基线 `tools/baseline/2026-12/exam.txt:2`（非 `docs/` 活动文件清零）
  - `python -m unittest tools.lm_train.test_tools.TestVocab.test_from_system_dict_save_load_and_blind_coverage` → `OK`（500 句 blind 语料读取与零 UNK 校验通过）
  - `python tools/check_structure.py` & `pwsh -NoProfile -File tools/check-structure.ps1` → `PASS`

### 3.3 阶段 3.1：S1 完成判据实测复核

| 判据 | 实测方式 | 实测结果 | 结论 |
|---|---|---|---|
| **N3**（`core` `#![no_std]` 与无 `std` 依赖） | `cargo build -p core_engine` + 全目录生产区 `std::` 静态扫描 | 编译通过（4.04s）；`crates/core/src/lib.rs:1-2` 保持 `#![no_std]` + `#![forbid(unsafe_code)]`；`crates/core/Cargo.toml` 仅依赖 `protocol`、`dict (default-features = false)`、`rescore`；生产区 0 处 `std::`（唯一 `std::sync::Mutex` 位于 `#[cfg(test)] pub(crate) mod test_support`） | **PASS** |
| **N5**（跨 kernel 确定性与零浮点） | 核查 `.github/workflows/engine-arm64.yml` + 本机运行 `tools/check_rescore_no_float.py`（x86_64 & i686） | `engine-arm64.yml` 文件名、job 名与 QEMU `aarch64` NEON 对拍 + `check_rescore_no_float.py --target aarch64-unknown-linux-gnu` 步骤完好（仅移除失效 `'engine/**'` 路径触发）；本机 `rescore` 零浮点校验通过（x86_64: 9,241 指令 `fp_instr=0`；i686: 8,449 指令 `fp_instr=0`） | **PASS**（远端 ARM64 QEMU 仍待 push 后触发实跑） |
| **N6**（`Provenance` 真内容哈希） | 以真实 `resources/system_dict.db` + `resources/bigram.db` + `resources/lm/` 实例化 `RuntimeHost`，输入 `"nihao"` 读取 `session_provenance(sid)` | `lexicon = d234438d07c9a55296a0c8526cc144b4`、`memory = 6807c236aa91084bba41539e847cde26`、`models = 2e35129e8f00e5452dbb120dd49b0b80`、`decode = 4eeef52d0f131841c70e05e45015663b`、`config = 1d85f21a1d6fcd64f9be6f53813a5ddd`，全部为非零 128 位真值 | **PASS** |
| **N9**（跨进程确定性与零墙钟依赖） | `collect_baseline.py --determinism-only --determinism-runs 5` + `cargo test --workspace --release` | 5/5 独立进程同哈希 **`f5abd6b070e8b316`**（307 用例 × Top-9，`datetime_slots_normalized=0`）；`n9_random_thread_schedule_invariance` 与 `n9_wall_clock_independence` 全绿 | **PASS** |
| **N12**（`voice` 非回环拦截返回 `-12`） | `cargo test --workspace --release` + Windows CTest `test_voice` | `tests::n12_loopback_only`、`voice::tests::n12_rejects_all_non_loopback_urls_before_network`、`ffi_step_n12_blocks_non_loopback_voice_urls`（断言 `code == -12`）与 C++ `test_voice` 全绿 | **PASS** |
| **版本号三端一致** | 对比根 `Cargo.toml`、`package.ps1`/CI 提取逻辑与 Windows 5 份实编产物 `VersionInfo` | 根 `Cargo.toml [workspace.package].version` = `0.2.4`；PowerShell / Python 提取 = `0.2.4`；`taishen_ime.dll`、`taishen_ime_x86.dll`、`taishen_server.exe`、`taishen_ime_imm32.ime`、`taishen_ime_imm32_x86.ime` 的 `FileVersion` / `ProductVersion` 均为 `0.2.4.0` | **PASS** |

- **§11 server 语言分岔评估材料**：已独立写入 [S1-7-SERVER-LANGUAGE-OPTIONS.md](S1-7-SERVER-LANGUAGE-OPTIONS.md)，结论保持**待决策**。

### 3.4 阶段 4：全量门禁实测汇总

| 门禁 | 基线要求 | 本轮实测 | 判定 |
|---|---|---|---|
| `cargo build --workspace --release` | 通过 | 通过（含 `exam` / `lat_probe`） | **PASS** |
| `cargo test --workspace --release -- --test-threads=1` | 158 passed / 0 failed / 26 套件 | **158 passed / 0 failed / 0 ignored / 26 套件** | **PASS** |
| `cargo fmt --all -- --check` | 0 | **0** | **PASS** |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | **0** | **PASS** |
| `cargo check -p runtime --target i686-pc-windows-msvc` | 通过 | 通过 | **PASS** |
| `cargo run -q -p xtask -- codegen --check` | PASS | **PASS**（75 settings keys, protocol v1） | **PASS** |
| `python tools/check_structure.py` / `check-structure.ps1` | PASS（含 wire 42/48、14/15 + `engine/` 不存在） | **PASS**（Req 42/48、Resp 14/15、`engine/` 已删、FFI=4、C4=2+3） | **PASS** |
| `exam`（`tools/eval/exam-cases.tsv`） | 291/296，5 条失败不变 | **291/296（98.3%）**，已知缺陷 11/11；5 条明细逐字相同（`nihaoshj`、`dianjishiyong`、`nihaoa`、`nihao@no_src=Fuzzy`、`xswl`） | **PASS** |
| `corpus_invert`（`tools/eval/`） | 96.14 / 74.60 / 72.59；KSPC 3.089 / 3.089 / 2.763 | **96.14 / 74.60 / 72.59**；KSPC **3.089 / 3.089 / 2.763** | **PASS** |
| 确定性 5 进程 | `f5abd6b070e8b316`（`datetime_slots_normalized=0`） | **5/5 `f5abd6b070e8b316`**（`datetime_slots_normalized=0`） | **PASS** |
| `collect_baseline.py --diff`（含内存/延迟/薄 DLL 依赖） | 四项硬指标 PASS | **PASS**（`cargo=0.2.4`，峰值私有内存 **22.11 MB** ≤ 22.91 MB，`lat_probe` 峰值 7,677 us，薄 DLL 无新增依赖） | **PASS** |
| Windows x64 `nmake clean && nmake` + CTest | 14/14（`-E test_settings_dialog`） | **14/14 Passed**（7.85s），全产物 `FileVersion=0.2.4.0` | **PASS** |
| Windows x86 `nmake clean && nmake` + CTest | 2/2 | **2/2 Passed**（6.26s），全产物 `FileVersion=0.2.4.0` | **PASS** |

### 3.5 仍未闭环项与原因说明

1. **架构 §11 server 语言分岔决策**：评估材料已归档于 [S1-7-SERVER-LANGUAGE-OPTIONS.md](S1-7-SERVER-LANGUAGE-OPTIONS.md)，按任务边界留待项目负责人拍板。
2. **远端 CI（`ci-verify` / `windows-build` / `engine-arm64` QEMU / `kani-verify` / `macos-dmg`）**：受「本轮不 `git push`」与本机 Windows 无 Linux/QEMU/Kani/AppKit SDK 限制，待推送分支后在 GitHub Actions 远端触发复核。
3. **既有废弃辅助脚本（非本阶段语料消费方）**：`tools/run_ffi_test.py`、`tools/apply_symbol_table.py`、`tools/check_codes.py` 仍含 S1-6 前旧 `engine/src` 或 `engine` 目录硬编码路径，不影响任何构建/CI/评测门禁，留待后续 `tools/` 专项清理。
4. **S1-6 审计提及的 `corpus_invert` `article_words` +5.92pt 归因**：属 S1-6 整句管线行为特征，本轮语料仅迁路径、逐字节不变，结果与 S1-6 基线逐位相同（72.59% / KSPC 2.763），未额外改动解码逻辑。



