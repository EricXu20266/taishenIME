# 泰深输入法 — 全平台架构实施计划书

> **依据**：[ARCHITECTURE-OMNIPLATFORM.md](ARCHITECTURE-OMNIPLATFORM.md) v1.4.2（2026-12-15 回填对齐 HEAD `461de1e`）
> **读者**：主导开发的 AI 代理、产品负责人
> **计划单位**：工作包（WP）。按**依赖顺序**和**机器可执行的门禁**来定义，不按人日估算。
> **状态**：P0–S4、S6 与全平台审计修复（F0–F8 + E1 + TD-5，`c78fe16..461de1e`）全部代码与自动化门禁收官——Windows 端控制面与设置真源 100% 收口；macOS 平台层收口（E2）代码收口并已通过远端 `macos-dmg` 实编验收。后续待办：Windows 真机体验验收、远端 Kani / 夜间 fuzz 实跑、V3 日志积累与 S5。
> **日期**：2026-12-15
> **分支与基线注（区分历史与现状）**：本文档成文于开发分支 `feature/omniplatform-p0-s0-s05`，各 WP 的「实际交付状态」段（如 S0 / S0.5 标明的 `HEAD e2154c4`）为该阶段**历史快照**。该分支已于 2026-12-16 以 `--no-ff` 合并入 `master`（merge commit `e3efd42`），**现状以 `master` 为准**；后续阶段（S5 等）从 `master` 起新分支推进。

---

## 〇、计划原则

1. **每个阶段结束时都能发布。** 发版策略已拍板为「单真源、不混跑」（架构 §7，v1.4.2）：DLL 与 server 同版本升级，旧版本 DLL 握手直接 `version_mismatch` 干净透传（Fail-Fast）；每次发版通过 §7 的同版发布矩阵与产物哈希校验。
2. **先建立裁判，再动内核。** 语料反演、exam 进 CI、性能基线这三件必须在 S0 完成。S1 开始拆 `Engine` 时，每一步都要有机器裁判在场。
3. **一段逻辑要么迁完，要么不动。** 迁完就删掉旧实现（架构 §4.2）。唯一例外是“临时差分预言机”：只存在于测试代码里，迁移完成的同一个 WP 内删除。
4. **门禁全部由机器执行，规划阶段已给出全部默认决策。** v1.4.1 契约修订与标点统一方案已直接定稿；其余 4 个长期/产品节点（ISA v1 冻结、架构 §11 server 语言分岔、`objective.toml` 权重、V3 产品结论）均在本计划 §10 写明了默认推进方案与复核时机，不阻塞 AI 执行。
5. **遵守 `AGENTS.md`**：公共头文件改动后必须 `--clean-first` 全量重编；运行 `install_latest.ps1` 后，检查当前是否处在隔离桌面，并做相应收尾；不手改 `resources/` 下的词库；只有在明确指示时才 `git push`。

---

## 一、v1.4 → v1.4.1 定稿修订（已完成）

v1.4 的结构本身成立。把它和**现有代码逐行对照**后，以下问题已全部写入 [ARCHITECTURE-OMNIPLATFORM.md](ARCHITECTURE-OMNIPLATFORM.md) v1.4.1：

| # | 问题 | 证据 | v1.4.1 定稿修正 |
|---|---|---|---|
| **K1** | **吞键判定依赖候选数量**：v1.4 说 `classify.bin` 不含词库，Kani 第②条证明“`step.verdict` 与词库无关”。但实际上空格、数字、翻页键是否被吞，取决于有没有候选；数字键 `n` 是否被吞，取决于候选数是否大于 `n-1` | `tsf_keyevent.cpp:316`、`:374-401`（`candidateCount > (vk - '1')`） | `EditState` 增加 `page_len: u8`，由 `step` 计算并随状态推送。α 抽象加入 `page_len`。N7 / Kani 第②条改为：“`step.verdict` 只取决于 α(state) 和按键”。词库只能通过 `step` 写入的状态字段间接影响吞键 |
| **K2** | **特殊输入模式与安全位未建模**：计算器、数字大写、Unicode 三种模式，以及双拼分号键、组词态都会影响吞键；密码框需在适配器侧即可直通 | `tsf_keyevent.cpp:276-282`、`:292-312`、`:321`；`tsf_contracts.h:25` | `EditState` 增加 `special: SpecialMode { None, Calculator, NumberUpper, Unicode }`、`semicolon_active`、`in_compose`；`ModeBits` 增加 `secure`（适配器本地纵深直通） |
| **K3** | **吞键规则内部直接读取修饰键状态**，相当于在判定规则里读平台全局状态 | `GetKeyState` 出现在 `:289`、`:328`、`:352`、`:371`、`:374`；小键盘区分在 `:287-288` | 修饰键和小键盘标志全部由事件参数传入。`keymaps/*.toml` 增加 `keypad` 维度 |
| **K4** | **buffer 满了怎么办没有定义**：`heapless::Vec<char, 64>` 太紧 | `sentence-blind-500.tsv`：最长 54 个字符，48 字符以上的有 8 条；不分词连续打一整句时会超过 64 | 容量改为 128（512B，整体仍 ≤ 2KB）。**溢出时的语义**由 `core` 定义：自动上屏已经确定的最前一段（原子执行）。属性测试覆盖 |
| **K5** | `interp` 与 `protocol` 依赖表漏项 | `interp` 需要解码 `EditState`/`SpecFrame`；`protocol` 使用 `heapless::Vec` 及 `String`/`Vec` | `interp` 允许依赖 `postcard`（`no_std` + `alloc`，`key` 零分配）；`protocol` 允许依赖 `serde` + `heapless`（`no_std` + `alloc`，C2 同步修正） |
| **K6** | **语音走可配置的 HTTP 地址**，和纯本地前提冲突 | `voice.rs:9`、`:210`：POST 到 whisper-server，URL 可配置 | runtime 强制只允许回环地址（`127.0.0.1` / `::1` / 回环 `localhost`），新增 **N12**；语音属于 runtime 侧的格（lattice）生产者，不进入 `core` |
| **K7** | **迁移表漏了最大的文件** | `dictionary/mod.rs` 有 12,134 行，比 `lib.rs` 还大 | 迁移表增加一行：只读部分迁入 `dict`；`write_back.rs`、`user_io.rs` 迁入 runtime 的 `UserMemory` |

此外，`schema` 已补充 `classify.toml`，用来声明模式状态机和吞键规则（`classify.bin` 中 `ModeFSM` 的真源）。

---

## 二、起点基线（2026-12-06 实测）

| 项 | 现状 |
|---|---|
| Rust 引擎 | 单个 crate `taishen_engine` 0.2.4（edition 2024，cdylib + staticlib + rlib），不是 workspace |
| 最大的几个文件 | `dictionary/mod.rs` 12,134 · `lib.rs` 10,617 · `neural_lm.rs` 4,901 · `sentence.rs` 2,928 · `ffi.rs` 2,872 · `dictionary/mapped.rs` 2,620 · `ranking.rs` 2,350 |
| 确定性隐患 | 291 处 `HashMap/HashSet`；10 处 `partial_cmp`；`neural_lm` 按架构分为 NEON FP16 和标量两套 kernel |
| Windows | `platform/windows/src` 共 62 个文件；**DLL 已经不链接引擎**（`CMakeLists.txt:171`）；`taishen_server.cpp`（808 行）链接引擎 |
| macOS | `platform/macos/nsh` 中约 20 个 Rust 文件，`engine_bridge.rs` 直接调用引擎 |
| 测试资产 | `exam-cases.tsv`、`sentence-blind-500.tsv`、`article-real-2026-11-19.json`，以及 15 个集成测试 |
| CI | `ci-verify`、`windows-build`、`engine-arm64`、`macos-dmg` |
| 结构自检 | `tools/check-structure.ps1` 已经存在（对应 V4 §13.2），可以在此基础上扩展 |

---

## 三、总路线图

```mermaid
flowchart LR
    P0["P0 开工准备<br/>v1.4.1 · workspace · 基线"] --> S0["S0 契约、生成与裁判"]
    S0 --> S05["S0.5 解释器<br/>classify.bin v1"]
    S05 --> S1["S1 内核分层<br/>数值确定性"]
    S1 --> S2["S2 键位与标点 FST<br/>DLL 哈希不变"]
    S1 --> S3["S3 管线图化<br/>EventLog 与门禁"]
    S2 --> S4["S4 网格、渲染与投机"]
    S3 --> S4
    S4 --> AF["Audit-Fix 收口<br/>F0–F8 + E1 + TD-5"]
    AF --> S5["S5 Linux / Android / iOS"]

    S05 -.-> V4["V4 Kani"]
    S1 -.-> V1["V1 WFST"]
    V1 -.决定 decode.bin.-> S3
    S1 -.-> V2["V2a 投机（Windows）"]
    V2 -.决定默认值.-> S4
    S3 -.-> V5["V5 回放成本"]
    S3 -.-> V3["V3 反射锁定"]
```

| 阶段 | 建议版本 | 关键交付 | 解锁什么 | 状态 |
|---|---|---|---|---|
| P0 | — | v1.4.1、workspace 骨架、基线冻结 | 一切后续工作 | ✅ 完成 |
| S0 | 0.3.0 | `schema`、`protocol`、结构检查、裁判三件套 | 契约定型；之后的重构都有裁判 | ✅ 完成 |
| S0.5 | 0.4.0 | `interp` + `classify.bin` v1，DLL 中删除吞键逻辑 | 之后所有语义升级都不再受旧 DLL 约束 | ✅ 完成 |
| S1 | 0.5.0 | `dict` / `core` / `rescore` / `runtime` 落地，108 个 FFI 收敛为 4 个 | 确定性；跨平台共用内核 | ✅ 完成（S1-1…S1-7，审计 `2026-12-08-…s1-7-retire-engine-dir-review.md`） |
| S2 | 0.6.0 | 标点 FST 编入 `classify.bin` | D2 的实证（DLL 不变） | ✅ 完成（审计 `2026-12-08-…s2-punct-fst-review.md`） |
| S3 | 0.7.0 | 三段管线 + `ScoreTrace`；EventLog；反事实门禁 | 排序成为可度量的优化问题 | ✅ 完成 2026-12-11（S3-1…S3-5 全闭环；A4a 定 `neural_lm_weight_milli` 1200→800 已落盘；V5 已实测判**降级** → `reviews/VERIFY-V5-2026-12-11.md`，§10 判据待产品确认） |
| S4 | 0.8.0 | 一维网格；Windows 投机帧 | 跨平台渲染一致；关键路径零 IPC | ✅ 代码完成 2026-12-11（S4-1 ✅ 49bf8b9+1c99644 / S4-3 ✅；S4-2 全链落地 6cfa460→0d854d9 但**默认关闭**——V2a 实测投机仅省一次 server step，预测覆盖不到字母键，收益不足） |
| **Audit-Fix** | — | 全平台审计收口：F0–F8 + E1 + TD-5（`c78fe16..461de1e`，39 提交） | Windows 控制面清零、digit_slots 接线、标点下沉、host.rs 旁路归位、taishen_settings 单真源、classify_dag 单源、feed_hash 单源、17 处全序排序确定性、C1 结构门禁零白名单、TD-5 VAR 0x21 | ✅ 代码与自动化门禁全线完成 2026-12-15 |
| S5 | 1.0.0 | Linux / Android / iOS | 五平台 | ⏳ 待启（S4 已具备跨平台内核基础） |
| S6 | — | Windows 渲染层收敛（§11 方案 3） | 设置窗与 macOS 共用视图模型 | ✅ 完成 2026-12-11（S6-1 ✅ / S6-2 ✅ / S6-3 ✅ 九页 UI / S6-4 ✅ 打包；外部动作按 P3 交付标准占位，清单见 `docs/modules/settings-ui/P3-GAPS.md`） |

**并行关系**：S2 与 S3 都只依赖 S1，可并行（S2 已完成）；S6 与 S2–S5 正交，可随时插入。

### 3.1 S3 执行顺序与依赖

S3 五个工作包不是线性关系，按依赖排出的推荐顺序：

| 顺序 | WP | 规模 | 依赖 | 为什么排这里 |
|---|---|---|---|---|
| 1 | **S3-5** `objective.toml` `[✅ 已完成 2026-12-09]` | S | 无 | 最小、无依赖，且是 S3-4 的前置。目标函数（`kspc/regret/stability`）定义「什么叫更好」，后续所有门禁都要引用它 |
| 2 | **S3-3** EventLog `[✅ 已完成 2026-12-09]` | M | 无 | 独立于管线。它产出本地日志语料，是 **V5 回放成本**与 **V3 反射锁定**的前置（两者都需要「已积累日志」这个条件） |
| 3 | **S3-1** 三段管线 `[✅ 已完成 2026-12-10；收口审计 docs/reviews/S3-1-CLOSEOUT.md]` | XL | 无（设计已完成） | 价值主体。27 阶段改写 + 5 张 side-table 合并成 `CandidateRecord`，一次性做完风险高，建议拆块：先 `CandidateRecord` + `ScoreTrace` 骨架，再逐段迁移 |
| 4 | **S3-2** V1 实验 `[✅ 已完成 2026-12-10 → VERIFY-V1 + VERIFY-V1-B]` | L | S3-1 + V1 报告 | 判「降级」后按 B 实施：`decode.bin` 27.49 MiB、峰值 56.05 MB、exam/corpus/哈希零漂移；默认关闭待转正决策 |
| 5 | **S3-4** 反事实门禁 `[✅ 完成 2026-12-11：N8 类型层 / N10 属性测试(100/100) / 评测库化 / runtime 权重注入 / 坐标下降 / 门禁原子切换 / WP-Q1 三组联合门禁与 sensitivity article_words 全部落地并审计通过；neural_lm_weight_milli 1200→800 已落盘 schema 并 codegen；V5 已实测判降级收口（reviews/VERIFY-V5-2026-12-11.md）]` | L | S3-1（ScoreTrace）+ S3-3（日志）+ S3-5（目标函数） | 三个前置全齐才能做。它优化的是 S3-1 产出的 `ranking_weights` |

**关键判断**：S3-4 必须排在 S3-1 之后，不是因为它技术上依赖，而是因为它优化的对象（`ranking_weights` 与 `ScoreTrace` 的分数结构）在 S3-1 之前还不稳定——提前做会白做一遍。

**V3 的时间门槛**：V3 要求「已积累至少 4 周本地日志」。所以 S3-3 落地后要尽早开始积累，否则 V3 会卡时间而不是卡工作量。

**S3-1 实施前置（2026-12-09 已解决）**：`user_memory` / `write_back` 的 4 条 sqlite/WAL 测试曾因固定临时路径（`%TEMP%/taishen_rt_usermem_*.db`）与 Windows 文件句柄未释放而 flaky——同一份代码全量跑会出现 2~4 条随机失败，单跑却通过。已由 `8ff2c0f` 修复（进程 ID + 原子序号生成唯一路径）。修复后连续 3 次全量 **203 passed / 0 failed**，B1 的「总通过数 ≥ 209」判据才真正有约束力。

---

## 四、工作包详述

**规模**按影响面估计：S 表示单个模块、M 表示跨模块、L 表示跨语言或跨进程、XL 表示改动发布形态。

### P0 · 开工准备

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **P0-1** v1.4.1 修订 `[已完成]` | S | K1–K7、`classify.toml`、N12、C2 `heapless` 与 `ModeBits.secure` 全部写入 `ARCHITECTURE-OMNIPLATFORM.md` v1.4.1 | 已合入定稿 |
| **P0-2** workspace 骨架 `[已完成]` | M | 仓库根目录新建 `Cargo.toml` workspace，成员为 `engine` + `crates/*`（先放空壳）；确认 `.cargo/config.toml` 的 crt-static 对所有成员生效；CI 改为构建整个 workspace。**版本号的唯一来源暂时仍是 `engine/Cargo.toml`**（`AGENTS.md`），到 S1 结束时再迁到 `workspace.package`，同时更新 `package.ps1:31`、`CMakeLists.txt:76-87` 和 `AGENTS.md` | `cargo build --workspace` 通过；现有 4 个 CI 全绿；依赖表不变 + `exam` 与语料反演不退化（产物 SHA256 记录留档；workspace 迁移改变内嵌 target 路径元数据，不以原始字节哈希作为阻断判据） |
| **P0-3** 基线冻结 `[已完成]` | M | 在 `tools/baseline/2026-12/` 下记录：exam 各级通过数、`sentence-blind-500` 的 Top-1/Top-3、article 回放结果、单键 `process_key` 延迟的 P50/P99、server 内存峰值、同一输入在两个进程中各跑一次的输出差异（用来量化现有的非确定性） | 基线文件入库；后续所有“不退化”都以它为准 |

### S0 · 契约、生成与裁判

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S0-1** schema 与 codegen `[已完成]` | M | `settings.toml` 录入现有键（实际 **75 项**：66 项同名直映 + `key_toggle_ascii` / `key_page_extra` 拆分 + `voice_vad_*` 单位变更，逐键对照见 [reference/settings-migration.md](reference/settings-migration.md)），并标注 `affects_classify`；`keymaps/win.toml`（含 `keypad` 维度）与 `keymaps/mac.toml`；`classify.toml`（把 `EvalPreEngineEat` 和 `EvalEngineKeyEat` 的规则声明化）；`punct_fst.toml` 骨架；`xtask codegen` 生成 Rust 和 C++（另含 Markdown 与 JSON Schema，共 4 产物） | CI 运行 `git diff --exit-code` 零差异 |
| **S0-2** protocol crate `[已完成]` | M | 按 v1.4.1 定义全部类型（包括 K1/K2/K4 字段与 `ModeBits.secure`）；`#![no_std] + alloc`，仅依赖 `serde` + `heapless`（C2）；N4 的三条断言；契约快照测试 | N2、C2 检查通过；`size_of` 和编码后长度断言通过；serde 往返相等 |
| **S0-3** 结构检查 `[部分完成]` | M | 扩展 `tools/check-structure.ps1`：架构 §2.3 的完整依赖表（`cargo metadata`）、N2、C2（`serde` + `heapless`）、C4（`cargo public-api`）、N12 网络边界静态扫描（`core`/`dict`/`interp` 禁网络 crate）。新增 `clippy.toml`：用 `disallowed-types` 禁用 `std::collections::HashMap/HashSet` 的默认哈希器，用 `disallowed-methods` 禁用 `partial_cmp` 排序（先只作用于 `crates/core` 和 `crates/rescore`）。C1：维护一份禁止出现在 C++ 适配层的全局业务符号清单（`g_lastCommitEndsWithDigit` 等） | 脚本可运行；**允许已知的红项**，但必须逐条登记，后续阶段逐条清零 |
| **S0-4** 裁判三件套 `[部分完成]` | L | ① exam 进 CI（只要有新失败的用例就判红）；② **语料反演** `tools/corpus_invert`：把文本反推成全拼、双拼和注入错误的按键序列，送进引擎解码，比对原文，输出 Top-1 字准确率、KSPC、首选位置分布。语料先用仓库里已有的 article 和 sentence 集，注音靠词库反查（多音字按词条确定读音）；③ **事件流录制**：开发构建在 server 端记录 `(按键, 输出)`，供 S1 做差分 | ① 和 ② 跑通现有引擎并得到基线；②的结果用 bootstrap 给出置信区间，用作后续“不退化”的噪声阈值 |

**S0 完成判据**：codegen 零差异；`protocol` 通过 N2 和 N4；裁判三件套都在 CI 中留有基线；红项清单已登记。

> **S0 实际交付状态（历史快照：2026-12-06，当时开发分支 `feature/omniplatform-p0-s0-s05`，HEAD `e2154c4`）**
>
> 已落地：`cargo build --workspace` 通过；`codegen --check` 零漂移（75 键 + 8 份 schema 全量校验）；`protocol` 的 N2/C2/N4 与 `EditState` 2KB 编译期断言；`check-structure` 的依赖矩阵 / N2 / C2 / N12 传递依赖 / C1 include 词边界扫描 / IPC 版本对账；`clippy.toml` 的 `disallowed-types`（HashMap/HashSet）与 `disallowed-methods`（`partial_cmp`）；exam 逐用例新增失败门禁 + 解析自洽断言；`corpus_invert` 以 CI95 下界为硬门禁。基线在 `tools/baseline/2026-12/`。
>
> 尚未完成（不计入"已交付"）：
>
> - **S0-3**：C4 的 `cargo public-api` 检查未接入（`core` 只公开 `classify_ref` / `step` 目前靠约定，无机器校验）。
> - **S0-4 ③**：事件流录制（server 端记录 `(按键, 输出)` 供 S1 差分）未实现。
> - **S0-4 ②**：语料反演只做了全拼与纠错注入两条序列，**双拼反演未实现**；article 组样本仅 69 条，CI95 下界被拉低到 48.2%。
> - **S0-2**：`size_of` 与编码长度断言只覆盖 `EditState`，serde 往返只覆盖 `EditState` + 2 个契约类型，`GridSpec`（含 `Range<usize>`）等未逐类型往返。
> - **P0-3**：延迟只采 `total_us` / `peak_us`，未按计划采 P50/P99。

### S0.5 · 解释器与 classify.bin v1

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S0.5-1** ISA v1 规格 `[真实试编通过，待冻结复核 / 试编增量未 review]` | M | `docs/modules/interp/ISA-v1.md`。**设计方案**：图 = 状态变量表（位域和小计数器）+ 无回跳判定 DAG（结构上保证终止）+ Mealy 转移表；预留操作码空间和特性位；版本协商取 `max(共同 ISA)`；用 S2 的完整 `punct_fst` 草案试编一遍以验证表达力 | S2 `punct_fst` 草案试编通过（S0.5-3 实编 Win 5.1KB / Mac 5.5KB，31 条转移全过）；初版已审计，真实试编增量未 review，规格文档按 §10 方案待负责人复核冻结 |
| **S0.5-2** `crates/interp` `[主体完成（已 review），P1-1 已修复，待补夜间 1h fuzz]` | M | `no_std` + `alloc`（`key` 路径零分配）；为 `x86_64-pc-windows-msvc` 和 `i686-pc-windows-msvc` 构建 staticlib；实现架构 §4.1 的 3 个入口；对畸形图做 fuzz（`cargo fuzz`） | fuzz 跑满 1 小时零 panic（已完成 60s ASan 冒烟，1h 夜间任务待入 CI）；P1-1 内存泄漏已通过进程级 `ActiveGraphSlot`（零堆分配 `SpinRwLock` 单活跃槽位、同哈希幂等复用、异哈希原子替换释放、坏图保持旧槽、过时句柄安全 `Pass`）在不新增第 4 个 C FFI 符号的前提下解决（`zero_alloc` 验证 50 次热重载 `allocs == deallocs`）；真实 DLL 链接体积增量均 ≤ 100KB（S0.5-5 实测 x64 TSF +58.0KB / x86 TSF +44.5KB / x64 IMM32 +56.5KB / x86 IMM32 +45.0KB；P1-2/P1-3 CI 纯净度门禁已落地；审计见 [2026-12-06-omniplatform-s05-2.md](audit/2026-12-06-omniplatform-s05-2.md)） |
| **S0.5-3** `classify_ref` 与 `compiler classify` `[已完成 / 未 review]` | L | 用 Rust 在 `crates/core` 中写参考实现 `classify_ref`（对应原有 C++ 规则）；`compiler` 根据 `keymaps` + `classify.toml` + 设置生成 `classify.bin`；**翻译验证**：在 α 空间 × 全部按键上，穷举比对 `interp` 和 `classify_ref` | 穷举等价 100%（Win/Mac × 3 组配置共 102,523,392 比对点全过，含 `VK_ADD`/`VK_MULTIPLY` 与 `punct_fst` 全 31 条转移）；耗时 ~2.0s ≤ 10s；已接入 CI `Classify translation verification gate`（**尚未经主会话审计/review**） |
| **S0.5-4** 临时差分预言机 `[已完成 / 未 review]` | S | 测试代码中，把 `classify_ref` 和现有 C++ `EvalEngineKeyEat` 放在同一个 α 空间上比对，确认行为保持不变；凡是有意改变的行为，逐条记录在 WP 文档中 | 差异只出现在登记过的条目上（实编译未改动 `tsf_keyevent.cpp` 对拍 11,083,776 点：一致 99.5189%，已登记小键盘归一差异 3 类/5 项共 53,328 点，未登记差异 0，详见 [S0.5-4-CLASSIFY-DIFF-ORACLE-2026-12-06.md](reviews/S0.5-4-CLASSIFY-DIFF-ORACLE-2026-12-06.md)）；**临时测试已于本 WP 结束时删除**（**尚未经主会话审计/review**） |
| **S0.5-5** DLL 与 server 接入 `[已完成 / 未 review]` | L | server 在连接建立和设置变更时推送 `classify.bin` 和 `EditState`；TSF 和 IMM32 改为调用 `interp`；`RemoteEngineMirror` 缩减为 `EditStateCache`（纯 UI 视图分离为 `PresentationViewCache`）；删除 `EvalEngineKeyEat`、`EvalPreEngineEat`、`ShouldEatKeyRemote`、`RemoteEngineMirror`；新增 IPC 帧 v4 子集，并保留 server 端对 v2/v3 的兼容翻译。**公共头文件改动已对 x64 和 x86 执行 `--clean-first` 全量重编** | C1 零容忍门禁通过（DLL 零吞键规则符号）；`taishen_ime.dll`(+58.0KB)、`taishen_ime_x86.dll`(+44.5KB)、`taishen_ime_imm32.ime`(+56.5KB)、`taishen_ime_imm32_x86.ime`(+45.0KB) 全部构建通过且零 `std`/`MSVCP140`/`WS2_32`；x64 CTest 14/14、x86 CTest 2/2 全绿（**尚未经主会话审计/review**） |
| **S0.5-6** 回退路径 `[已完成 / 未 review]` | M | ISA 不受支持且无 N-1 降级图时走同步 IPC `classify`（预算 50ms，超时则 Pass）；server 未推送图或推送畸形图时 DLL 一律 Pass；杀掉 server 后首键经非阻塞 `PeekNamedPipe` 立即感知并 Pass | 故障注入与 §7 兼容矩阵（6a–6f + v2/v3 兼容）已纳入 `test_render_ipc` / `test_render_ipc_x86` 双架构全绿：ISA v2 N-1 降级、不支持 ISA 50ms 同步回退、超时（~62ms）→ Pass、畸形图 → Pass、无图 → Pass、强杀 server 首键（0.03ms）→ Pass，不吞键不卡住（**尚未经主会话审计/review**） |

**S0.5 完成判据**：§7 的兼容矩阵全部通过（本地 x64/x86 TSF+IMM32 自动化矩阵已通过，真机 AppContainer 宿主实测仍需用户在 `Default` 桌面验证）；Kani 轨道（V4 第③项：解释器不 panic 且终止）harness 与 Linux CI workflow 已落地，待 Linux runner 实跑验收。

> **S0.5 实际交付状态（历史快照：2026-12-06，当时开发分支 `feature/omniplatform-p0-s0-s05`）**：
>
> - **已落地（S0.5-2 已 review；S0.5-1 试编增量 / S0.5-2 P1-1 修复 / S0.5-3 / S0.5-4 / S0.5-5 / S0.5-6 未 review）**：
>   - `crates/interp`（**S0.5-2，已 review** + **P1-1 修复 & V4 Kani #3 harness，未 review**）：TSCG 容器加载校验、零堆分配 `key()` + `taishen_interp_key()`、`spec_match` 非 panic `-1` 占位、§4.1 严格三入口；P1-1 通过进程级 `ActiveGraphSlot`（零堆分配 `SpinRwLock` 单活跃槽位、同哈希幂等、热替换自动 Drop 旧图、过时句柄安全 `Pass`）解决释放泄漏；新增 `crates/interp/src/kani_proofs.rs`（`prove_eval_key_no_panic_bounded_dag`、`prove_load_rejects_arbitrary_bytes_without_panic`）及 `.github/workflows/kani-verify.yml`（待 Linux CI 实跑）；`x86_64`/`i686` 纯 `no_std` 静态库零 `3std` 符号。
>   - `crates/core`（**S0.5-3，未 review**）：`classify_ref` 参考实现（`ClassifyConfig` + `LogicalKey` + `ClassifyKeyEvent`，`#![no_std]` + `#![forbid(unsafe_code)]`，保持 C4 仅公开 `classify_ref` / `step`），完整覆盖 `classify.toml` 26 条规则与 `punct_fst.toml` 标点 Mealy 机及 α 投影不变性。
>   - `crates/compiler`（**S0.5-3，未 review**）：`compiler_ready() == true`，自底向上哈希共享 DAG 编译器产出 Win `5.0–5.2 KB` / Mac `5.2–5.6 KB` `classify.bin`；`compiler classify --platform all` 对 **102,523,392** 点验证 **100% 等价**（耗时 ~2.0s ≤ 10s）；并与 `crates/runtime` 的 Windows `classify.bin` 编译器做全配置逐字节对拍通过。
>   - **S0.5-4 差分预言机闭环（未 review）**：11,083,776 点三方对拍零未登记差异，报告归档于 `docs/reviews/S0.5-4-CLASSIFY-DIFF-ORACLE-2026-12-06.md`，临时测试已删除。
>   - **S0.5-5 DLL 与 server 接入（未 review）**：
>     - `crates/schema/protocol.toml` 升级至 `current_ipc_version = 4`（`min_ipc_version = 2`）；`xtask codegen` 生成 `crates/runtime/src/generated_classify_tables.rs`（单一真源零漂移）；`crates/runtime` 实现 `compile_windows_classify_bin` / `classify_windows_key_sync` / `encode_edit_state`（经 `engine/src/runtime_bridge.rs` 过渡桥接至 `taishen_server.exe`，避免双 Rust `std` 静态库 LNK2005 冲突，S1-6 随 `engine` 退役）。
>     - `taishen_server.exe` 在启动与配置变更（`reload` / `config.ini` 热加载 / 工具栏保存）重编 `classify.bin`，在 v4 `ping` 协商 ISA（支持 N-1 降级）并下发 `classify.bin` 与初始 `EditState`，在 v4 `key_input` 附带权威 `EditState` 并在 `graphGen` 漂移时自动推新图，同时完整保留 v2/v3 连接级向下兼容翻译。
>     - TSF（`taishen_ime.dll` / `_x86.dll`）与 IMM32（`taishen_ime_imm32.ime` / `_x86.ime`）链接纯 `no_std` `interp.lib`，将 `RemoteEngineMirror` 拆分为极薄语义缓存 `EditStateCache`（`EncodeEditStatePostcard` 与 Rust `postcard` 逐字节对拍一致）与纯 UI 视图缓存 `PresentationViewCache`，彻底删除 `EvalEngineKeyEat` / `EvalPreEngineEat` / `ShouldEatKeyRemote` / `RemoteEngineMirror`（`tools/check_structure.py` C1 严格零容忍门禁已收紧）。
>     - 双架构 `--clean-first` 全量重编通过，真实体积增量均远低于 ≤ 100 KB 门禁：`taishen_ime.dll` +58.0 KB（836,608 B）、`taishen_ime_x86.dll` +44.5 KB（709,632 B）、`taishen_ime_imm32.ime` +56.5 KB（552,960 B）、`taishen_ime_imm32_x86.ime` +45.0 KB（465,408 B）；4 份宿主产物均通过零 `3std` / 零 `MSVCP140` / 零 `WS2_32` 校验；x64 CTest 14/14（含 `test_q31_contracts` TSF COM + `test_render_ipc` + `test_imm32_load` + `test_ascii_mode`）、x86 CTest 2/2 全绿。
>   - **S0.5-6 回退路径与 §7 兼容矩阵（未 review）**：`CRenderIpcClient::ClassifyKey` 实现四重防线——N11 `SECURE` 恒 Pass、非阻塞 `PeekNamedPipe` 首键断管感知（杀 server 后 0.03ms 即 Pass）、不支持 ISA 无 N-1 图时 50ms 硬预算同步 IPC `classify` 回退（阻塞 200ms 服务端实测 ~62ms 超时返回 Pass）、无图/畸形图一律 Pass；上述全部故障注入与 v2/v3/ISA v1/ISA v2 N-1 矩阵均已在 `test_render_ipc`（x64）与 `test_render_ipc_x86`（x86）端到端通过。
> - **尚未满足的门禁与待办**：
>   - **S0.5-2 夜间 1 小时 fuzz 任务（待办）**：当前仅跑通 60 秒冒烟，需在 CI 夜间流水线接入 `cargo +nightly fuzz run load_and_key -- -max_total_time=3600` 并沉淀种子语料与 `fuzz/README.md`（见 S0.5-2 审计 P2）。
>   - **V4 Kani #3 Linux CI 实跑（待办）**：Windows 本地无 Kani 工具链，`.github/workflows/kani-verify.yml` 与 `crates/interp/src/kani_proofs.rs` 已就绪，需在 Linux CI runner 上执行通过并归档 `VERIFY-V4-*.md`。
>   - **真机 AppContainer 宿主验收（待用户实机执行）**：受隔离桌面限制，任务栏搜索 / 商店应用 AppContainer 宿主的真实候选窗与 v4 推图手测需在用户 `Default` 桌面部署后验证。
>   - **契约/规格缺口（待 contract 泳道评审，本轮未擅自扩改 `protocol` / ISA）**：`protocol::KeyIntent` 仅有单字符 `Char(char)`（多字符配对符与 `——`/`……` 按约定返回 `(EatAndStep, None)`）；`classify.toml` 的 `Shift` 轻触、`Tab`、`Ctrl+Shift+1..9` 序号删词缺专用变体；`ISA-v1.md` 正式冻结前补齐 `KeymapEntry` 12B、`KeyIntent` u32 与 SHA-256 截断 128 位线格式表。
>   - **下一步**：提交主会话审计 S0.5-1 试编增量与 S0.5-3 ~ S0.5-6，补齐夜间 1h fuzz workflow、在 Linux CI 跑通 `kani-verify.yml`，随后按 §4 进入 **S1-1（确定性清扫）**。

> **真机验证的约束**：AI 终端可能运行在隔离桌面里，看不到真实宿主中的候选窗（`AGENTS.md`）。凡是需要在 AppContainer 宿主（例如任务栏搜索）中实际操作的验证，要么交给用户在 `Default` 桌面执行，要么使用 `Default` 桌面上的自动化工具。验证脚本由 AI 写好，用户只需要运行。

### S1 · 内核分层与数值确定性（最大的一步）

S1 内部按顺序推进：**先在旧引擎里把确定性修好，再拆分**。否则拆分后出现的差异，无法区分是拆错了还是本来就不确定。

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S1-1** 确定性清扫（在旧引擎里做） `[已完成（A 类定向修复 / B·C 类已确认无需修改）/ 未 review]` | M | 凡是会影响输出的 `HashMap/HashSet` 迭代，换成 `BTreeMap` 或固定种子的哈希；引入 `RankKey` 决胜键；`partial_cmp` 改为全序比较（盘点报告见 [S1-1-DETERMINISM-AUDIT.md](reviews/S1-1-DETERMINISM-AUDIT.md)：291 行 `HashMap/HashSet` 中仅 3 处 A 类换 `BTreeMap`，其余 288 行 B/C 类已确认无需修改；10 处 `partial_cmp` 全部清零并改用 `LogProb = i32` + `RankKey { score, len, entry_id }` 全序；确定性裁判加固为 307 用例 × 前 9 候选完整列表 + `--determinism-runs N`） | 自身门禁全部满足：20 进程完整候选比对 20/20 全一致（`35bb37cc83e2c1da`，仅对 3 条 `sj` 用例的 6 个 `Datetime` 墙钟槽位做保序文本归一化）；`exam` 291/296（0 新增失败，现存 5 条不变）；`corpus_invert` 三组与基线逐位一致；`cargo test --release -- --test-threads=1`（489 单测 + 15 集成测试）全绿、`clippy -D warnings` = 0、`fmt` = 0。**未满足/待后续 WP 闭环项**：尚未经主会话/负责人 review；`datetime.rs` / `set_group_limits(10ms)` / `unix_now()` 墙钟依赖归口 S1-4/S1-5（N9），`neural_lm` 跨架构 kernel 与剩余 3 处已有全序 `total_cmp` 归口 S1-2/S1-3（N5） |
| **S1-2** `rescore` 整数化 `[部分完成（本地 x86_64/i686 门禁全绿；NEON 未实跑待远端 QEMU CI；P99 延迟高于 hybrid 已归因）/ 未 review]` | L | 按方案 B 落地**全链路零浮点定点 Transformer**（`W8G32 + A8G32` + `Q16.16` 激活流 + gemmlowp `QuantizedMultiplier` + 纯整数 `LayerNorm`/`GELU`/`Softmax`/`LogSumExp` + `LogProb` Q22.10）：① B-0 盘点与 PTQ 模拟器归因（[S1-2-RESCORE-AUDIT.md](reviews/S1-2-RESCORE-AUDIT.md)、[S1-2-B0-FIXED-POINT-PTQ-REPORT.md](reviews/S1-2-B0-FIXED-POINT-PTQ-REPORT.md)）；② `crates/rescore`（`#![no_std]` + `deny(clippy::float_arithmetic)`）落地标量 / AVX2（禁用 `_mm256_maddubs_epi16`）/ NEON 三套纯整数 kernel 与全部定点算子；③ `TSNL0001` 扩展 `quant_scheme = 4`（`w8a8`）、`export_tsnl.py` 新增 `--quant w8a8` / `requantize` 与 20 句逐层黄金锚点 `rescore_fixed_golden.json`；④ `engine/src/neural_lm.rs` 全路径接入 `rescore`（保留 0..4 容器兼容与 `legacy_float_neural_lm` 对照开关），`Provenance.models` 填充神经+ngram SHA-256 哈希；⑤ 交付规格书 [FIXED-POINT-SPEC.md](modules/rescore/FIXED-POINT-SPEC.md) 与零浮点 release 校验脚本 `tools/check_rescore_no_float.py` | **已通过门禁**：x86_64 AVX2 vs Scalar 逐 kernel 与 20/20 黄金轨迹 0 位差异；`check_rescore_no_float.py` 验证 x86_64（9,241 条指令）/ i686（8,449 条指令）release 产物 0 浮点指令、0 `libm` 浮点符号；`exam` **291/296**（`neural_lm.bin` 与 `w8a8` 均 0 新增失败，现存 5 条不变）；`corpus_invert` 三组全 PASS（`w8a8` `96.22% / 74.93% / 66.67%`，`neural_lm.bin` `96.15% / 74.90% / 66.67%`，KSPC 不变）；5 进程确定性全一致（`35bb37cc83e2c1da`）；`engine` 490 单测 + 全集成测试（`repro_learn` 存量非 NUL 字符串偶发抖动重跑通过）、`clippy -D warnings`（dev+release）= 0、`fmt` = 0、`i686` check = 0、`check-structure`（含 C1/N12）PASS。**未满足/待验收项**：① **NEON 未实跑**：`engine-arm64.yml` 已接入 `qemu-user-static` 实跑 `rescore` 与 `check_rescore_no_float.py`，本机 Windows 无 Linux/QEMU 环境尚未实跑，待远端 Linux CI 执行验收后方可宣称三套 kernel 逐位一致；② **B-4 #6 延迟差异（已归因）**：`bench_neural_lm` `w8a8` 冷 Trie `avg=7.689ms / p99=13.327ms`、增量打字（LRU=512）`avg=0.948ms / p99=3.397ms`（vs hybrid 浮点基线 `3.381ms / p99=6.016ms`、`0.479ms / p99=1.541ms`，慢约 2.2×），根因为 A1/N5 零浮点约束下每 32 维组必须执行 `hsum4` 与 96 位 `vpmuludq` 精确重定量（无法跨组 FMA 浮点累加）；日常增量中位 < 1ms 且模型体积缩减 28.9%（`5.47MB → 3.89MB`）；③ 尚未经主会话/负责人 review |
| **S1-3** `crates/dict` 抽取 `[已完成 / 未 review]` | L | 落地 L1 只读知识层 `crates/dict`（`default = ["std"]`，关闭 `std` 时纯 `#![no_std] + alloc` + `forbid(unsafe_code)`，开启 `std` 时 `deny(unsafe_code)` 仅放行只读 `Mmap::map`）：① 定义对象安全纯 `&self` 的 `LexiconSnapshot` trait（含 V1 WFST 有序遍历 `for_each_full_entry`/`for_each_bigram_entry` 与 `content_hash128`）及 `EmptyLexicon`；② `mapped.rs`（移除写盘函数）与 `dictionary/mod.rs` 只读子层（`SystemLexicon`、`DomainLexicon`、`CommonLexicon`、`BigramLexicon`、`PolyphoneMisreadTable`、`ReadOnlyLexicon`、`Sha256`/`Hash128`）整体迁入 `crates/dict`；③ `engine` 改为直接消费 `crates/dict`，删除 `engine/src/dictionary/mapped.rs`（-2,620 行）与 `engine/src/dictionary/mod.rs` 重复只读逻辑（+723/-2,193，净删 1,470 行；原子写盘缓存 `write_bin_atomic` 独立留驻 `engine/src/dictionary/cache_io.rs`，`write_back`/`user_io`/可变用户记忆与领域热度留待 S1-4）；④ `engine/src/runtime_bridge.rs` 填充 `Provenance.lexicon` 真内容哈希（N6）；⑤ `crates/core` 切为 `dict = { default-features = false }`（准备 S1-7）与 `EmptyLexicon`；⑥ `tools/check_structure.py` 新增 H2 自动硬门禁，`.github/workflows/ci-verify.yml` 接入 `dict` 全特性与 `--no-default-features` 门禁 | **已通过门禁**：H2 自动门禁（`check-structure.ps1`）PASS：`crates/dict` 零 `EditState`、零写盘/写 SQLite/用户记忆写入、`LexiconSnapshot` 与全部只读快照/索引类型零 `&mut self`；`cargo check/clippy -p dict --no-default-features` 0 告警（S1-7 就绪）；`dict` 11/11 单测（含真实 `system_dict/domain_dict/bigram` 容器打开、确定性哈希与 WFST 有序遍历抽检）、`core_engine` 5/5、`protocol` 3/3、`rescore` 7/7、`interp` 20/20、`runtime` 1/1 全绿；`engine` 485 单测（6 条 `mapped` 单测迁入 `dict` + 新增 1 条 `Provenance.lexicon` 单测）+ 15 个集成测试套件（31 条）全绿；`exam` **291/296**（0 新增失败，现存 5 条不变）；`corpus_invert` 三组全 PASS（`96.15% / 74.90% / 66.67%`，KSPC `3.089 / 3.089 / 2.719` 与基线逐位一致）；5 进程确定性全一致（**`35bb37cc83e2c1da`**，与 S1-1/S1-2 逐位一致）；`clippy -D warnings` = 0、`fmt` = 0、`i686` check = 0、`xtask codegen --check` PASS。**未满足/待验收项**：尚未经主会话/负责人 review；`write_back.rs` / `user_io.rs` / 可变领域热度与用户记忆归口 S1-4 |
| **S1-4** `UserMemory` `[已完成 / 未 review]` | L | 落地多版本用户记忆与异步持久化层：① `crates/core/src/memory.rs` 定义 `#![no_std]` 纯 `&self` 的 `MemoryView` 契约、`EmptyMemoryView` 与创世哈希 `genesis_memory_hash()`，`core::step` 签名接入 `&dyn MemoryView`（准备 S1-5）；② `engine/src/dictionary/write_back.rs`（-446 行）与 `user_io.rs`（-337 行）整体迁入 `crates/runtime` 并删除旧实现，`write_back` 补充 `context_pairs` `BTreeMap` 确定性写盘与 `MemoryCheckpointMeta` 原子事务锚点；③ `crates/runtime/src/wal.rs` 实现 `TSMWAL01` 帧式二进制 WAL（IEEE CRC-32 + 崩溃残尾截断恢复 + O(1) 128 位增量哈希链 `H(n+1)=H(H(n)‖op)` 篡改拦截 + 后台异步写线程 `AsyncWalWriter`）；④ `crates/runtime/src/user_memory.rs` 实现 `UserMemory` / `UserMemoryView` / `PinnedMemoryView` / `CompositionEpochGuard`（`Arc<MemoryBase>` + 轻量增量 `OverlayState` 多版本快照、按 `memory_epoch` 钉住组合内视图、无墙钟依赖显式时间戳注入、N10 用户显式操作优先于自动策略、N11 `secure=true` 硬丢弃守卫、检查点幂等恢复零双计）；⑤ `engine/src/dictionary/mod.rs`（+611/-886，净删 275 行）移除 8 个可变用户态与领域热度字段改消费 `runtime::UserMemory`，`engine/src/runtime_bridge.rs` 填充 `Provenance.memory` 真哈希链头（N6）；⑥ `tools/check_structure.py` 新增 S1-4 自动硬门禁（旧文件已删、`MemoryView` 零 `&mut self`、`UserMemory` 生产路径零 `SystemTime::now`/`Instant::now`），`.github/workflows/ci-verify.yml` 接入 `cargo test --release -p runtime`（N9 门禁） | **已通过门禁**：N9 属性测试（`n9_random_thread_schedule_invariance` 8 组种子 × 4 线程对抗随机调度/压实/WAL 人工延迟抖动，`view_at(pinned_epoch)` 输出与哈希链 100% 逐位一致；`n9_wall_clock_independence` 跨墙钟输出一致）；N10（用户显式 Pin/Demote/Delete 压倒自动策略）与 N11（`secure=true` 零 epoch 推进/零哈希变更/零写入）单测全绿；WAL 断尾截断恢复、哈希链篡改拒收、自动批量落盘中段崩溃精确恢复与 checkpoint 零双计全绿；`check-structure.ps1`（含 H2 + S1-4 + C1 + N2 + N12 + P1-3）PASS；`runtime` 16/16（debug+release）、`core_engine` 6/6、`dict` 11/11（含 `--no-default-features` 与 `--all-features`）、`protocol` 3/3、`rescore` 7/7、`interp` 20/20 全绿；`engine` 485 单测（6 条迁入 `runtime` + 新增 `Provenance.memory` 单测）+ 15 个集成测试套件（31 条）全绿；`exam` **291/296**（0 新增失败，现存 5 条不变）；`corpus_invert` 三组全 PASS（`96.15% / 74.90% / 66.67%`，KSPC `3.089 / 3.089 / 2.719` 与基线逐位一致）；5 进程确定性全一致（**`35bb37cc83e2c1da`**，与 S1-1/S1-2/S1-3 逐位一致）；峰值内存 `22.14 MB` PASS；`clippy -D warnings` = 0、`fmt` = 0、`i686` check = 0、`xtask codegen --check` PASS、`cargo build --workspace --release` PASS。**未满足/待验收项**：尚未经主会话/负责人 review；旧 `engine` FFI 入口边界的 `unix_now()` 与 `datetime.rs` / `set_group_limits(10ms)` 墙钟依赖归口 S1-5 统一经 `InputEvent::Tick` 注入 |
| **S1-5** `EditState` 与 `core::step` `[已完成（本地全门禁通过；V4 Kani #1/#2 待 Linux CI 实跑）/ 未 review]` | XL | ① `crates/core/src/step.rs` 落地纯 `#![no_std] + alloc`、`#![forbid(unsafe_code)]` 的 `core::step`、`edit_state_hash`（域分离 SHA-256）与同源吞键入口 `step_key`（先调用 `classify_ref` 再触词库，N7）；完整处理 `Key`/`CandidateOp`（含过期 `rev` 丢弃）/`PreeditTap`（含过期 `rev` 丢弃）/`SurroundingSync`/`ContextUpdate`（N11 `secure` 硬重置）/`Focus`/`Tick`/`LatticeInput`/`Touch`，内置 K4 128 字符缓冲区确定性溢出语义（组词栈首段优先，否则首选覆盖最长前缀，通过 `HostTransaction` 原子提交）、N5 `BTreeMap` + `RankKey` 全整数排序（含纯整数计算器/数字大写/Unicode 特殊模式）、N9 `memory_epoch` 组合内钉住与 N10 置顶/降权优先；② `crates/core/src/kani_proofs.rs` 落地 V4 Kani #1（`prove_alpha_abstraction_soundness`）与 #2（`prove_step_verdict_independent_of_lexicon`）有界形式化证明，并接入 `.github/workflows/kani-verify.yml`；③ `engine` 嵌入并实时同步 `protocol::EditState`（K1/K2/K4 字段）、通过 `engine/src/step_bridge.rs` 收敛 `Engine::step` / `Engine::step_key` 与 K4 128 字符确定性溢出语义；消除剩余生产墙钟依赖（`datetime.rs` 抽出 `*_at(unix_secs)`、`dictionary/mod.rs` 接入 `with_tick_secs`、`engine/src/lib.rs` 逻辑时钟超时与移除 `set_group_limits(400, Some(10))` 10ms 墙钟截止）；④ `crates/runtime/src/event_recorder.rs` 落地 S0-4 ③ `(InputEvent, Outcome)` JSONL 事件流录制/回放器（强守 N11 `secure=true` 零落盘）；⑤ `engine/tests/step_event_diff.rs` 落地真实词库事件流差分裁判与全属性门禁（`engine/` 目录已随 S1-6/S1-7 退役，该测试随之删除）；⑥ `tools/check_structure.py` 新增 S1-5 自动门禁（`core` `#![no_std]` / 零墙钟 / 零 `HashMap` / 移除 `unimplemented!("S1-5")` / V4 #1·#2 就绪 / 零 `set_group_limits(..., Some(...))`），`.github/workflows/ci-verify.yml` 补充 `cargo test --release -p core_engine` | **已通过门禁**：N4（`size_of::<EditState>() <= 2048` + 每步 `postcard` 编码 ≤ 2048B 往返一致）；K4 溢出属性测试（`core::step` 266 字符 / 组词栈 / 空词库 160 字符 与 `Engine::step` 264 字符 / 180 字符随机串均零丢键、零 panic，且溢出自动上屏与溢出点手动选词逐字一致）；S0-4 ③ 事件流差分 `engine/tests/step_event_diff.rs` 6/6 全绿（覆盖全部 296 条 `exam-cases.tsv` + 30 条最长 `sentence-blind-500.tsv`（含 54 字符与全部 ≥48 字符长句）+ 光标/翻页/3 页组词/撤销/以词定字/模式切换/特殊模式交互流共 >2,500 步 **0 未登记差异**，JSONL 录制/回放逐帧 `Outcome` 与 `state_hash` 逐位一致）；N7 同源验证（真实词库/空词库/多态 `Engine` 上 `classify_ref ≡ Engine::step_key ≡ core::step_key` 零分歧，且 `compiler classify --platform all` 102,523,392 点 100% 等价 2.572s）；N9 `Tick` 注入 `rq`/`sj`/`xq`/`nl`/`dt`/`ts`/`rqzh`/`rqen` 与 120s 上下文超时零墙钟睡眠通过；N11 `secure=true` 零学习/零录制与过期 `rev` 丢弃通过；独立 `#![no_std]` `core::step` 消费真实 `ReadOnlyLexicon` 解码通过；`core_engine` 10/10（debug+release）、`runtime` 17/17（debug+release）、`dict` 11/11（含 `--no-default-features`/`--all-features`）、`protocol` 3/3、`rescore` 7/7、`interp` 20/20、`engine` 485 单测 + 16 个集成测试套件（37 条）全绿；`exam` **291/296**（0 新增失败，现存 5 条不变）；`corpus_invert` 三组全 PASS（`96.15% / 74.90% / 66.67%`，KSPC `3.089 / 3.089 / 2.719` 与基线逐位一致）；5 进程确定性全一致（**`35bb37cc83e2c1da`**）；峰值内存 `22.56 MB` PASS；`check-structure.ps1`（含 S1-5 门禁）PASS、`xtask codegen --check` PASS、`clippy -D warnings` = 0、`fmt` = 0、`i686` check = 0、`cargo build --workspace --release` PASS。**未满足/待验收项**：① V4 Kani #1/#2 证明代码与 `kani-verify.yml` `kani-core` job 已就绪，本机 Windows 无 Kani 工具链，待远端 Linux CI 实跑验收；② 尚未经主会话/负责人 review；③ 108 个旧 FFI 与 `Engine` 结构体拆除及 `taishen_server` 切换链接 `runtime` 归口 S1-6 |
| **S1-6** runtime 与宿主接入 `[已完成（本地全门禁通过；macOS CI 与远端 ARM64/Kani 待跑）/ 未 review]` | L | ① `crates/dict` 迁入纯 `#![no_std]` `pinyin`/`trad` 表与零分配遍历/批量词提示/`RadicalLookup`，`crates/core` 扩展双拼/`DecodeOptions`/`StepMetadata`/只读 span 记忆化钩子与 3 页组词；② `crates/runtime` 落地完整 `RuntimeHost`（`SessionMap` + 按 `(lex_hash, mem_epoch, mem_hash, profile)` 自动失效的 `RuntimeSpanCache` + 后台并行 N6 哈希预热）、`LexiconStore`、`neural_lm`、`radical`、`tuning`、`cache_io`、`voice.rs`（N12 双层强校验：URL 解析 + DNS 解析 IP 均须为回环地址，否则返回 `-12`）、`wire.rs`（postcard 请求 0..=47 / 响应 0..=14）及唯一服务端 C ABI 入口 `taishen_step`（§4.1，TLS 缓冲区零额外 `free` FFI），并提供 `build_index`/`exam`/`lat_probe`；③ 彻底退役旧 `Engine`（`engine/src/`、`engine/examples/`、108 个旧 FFI 与 4 个过渡 `taishen_server_*` FFI），将 `"engine"` 移出 workspace `members` 并留驻版本号真源与评测语料（待 S1-7 迁出），移除 `core` 的 `engine-compat` 特性并收紧 C4（`core` 零 `pub mod` 且仅公开 `classify_ref`/`step`，`interp` 仅 3 个 FFI，全仓 FFI = 4），同步将 `tools/corpus_invert` 迁至 `runtime::RuntimeHost`；④ Windows `taishen_server.exe` 与 C++ 测试通过 `postcard_codec.h` + `runtime_bridge.{h,cpp}` 全面切换至 `runtime.lib`（单入口 `taishen_step`），删除旧 `engine_bridge.{h,cpp}` / `engine_text.h` 并更新 `CMakeLists.txt` 与 `package.ps1`，四个薄 DLL（`taishen_ime*.dll` / `taishen_ime_imm32*.ime`）维持 `TAISHEN_THIN_DLL=1` 零 `runtime`/`ws2_32`/`d2d1`/`DWrite` 依赖；⑤ macOS `platform/macos/nsh/` 切换至进程内直调 `runtime::RuntimeHost::global()`（零 C FFI，同步更新 `Cargo.lock`），并更新 `.github/workflows/{ci-verify,engine-arm64}.yml`、`tools/baseline/collect_baseline.py` 与 `tools/check_structure.py`（新增 S1-6 C4/FFI=4/退役硬门禁） | **已通过门禁**：C4 & FFI=4 自动硬门禁（`check-structure.ps1`）PASS：`crates/core` 0 `pub mod` 且仅 2 `pub fn`（`classify_ref`、`step`），`crates/interp` 3 FFI + `crates/runtime` 1 FFI（`taishen_step`）共 4 入口，旧 `engine/src/{lib,ffi,runtime_bridge}.rs` 已删除；N12 单测与跨语言 C++→Rust `taishen_step` 测试（`runtime` `voice::tests` / `ffi_step` + Windows `test_voice` STEP6）全绿（一切非回环 URL / userinfo / SSRF 绕过一律在发包前拦截返回 `-12`）；`xtask codegen --check` PASS、`fmt --check` = 0、`clippy --workspace --all-targets -D warnings` + `dict --no-default-features`/`--all-features` = 0、`i686` check = 0；全 workspace 单测（`compiler` 10、`core_engine` 57、`dict` 16、`interp` 20、`protocol` 3、`rescore` 7、`runtime` 36 + `ffi_step` 3 + `quality_regressions` 6）debug/release 全绿；`rescore` x86_64/i686 零浮点校验（`fp_instr=0`）PASS、`interp` x64/i686 `standalone-nostd` 零 `std` 符号 PASS、`compiler classify --platform all` 102,523,392 点 100% 穷举等价（2.010s）PASS；`exam` **291/296（98.3%）**（0 新增失败，现存 5 条不变，已知缺陷 **11/11**）、5 进程确定性全一致（**`f5abd6b070e8b316`**）、峰值内存 **22.12 MB**（门禁 `<= 42.0` 且 `<= old+3.0`）、`lat_probe` 单键峰值 **`7296us`**（≤ 基线 `8086 × 1.1 = 8895us`，较基线降 9.8%）；`corpus_invert` 三组全 PASS（`96.14% / 74.60% / 72.59%`，KSPC `3.089 / 3.089 / 2.763`）；Windows x64/x86 `--clean-first` 全量构建与 CTest 100% 通过（x64 **14/14** `-E test_settings_dialog`，x86 **2/2**），薄 DLL 体积 `0.80 / 0.68 / 0.53 / 0.44 MB` 依赖清零，`taishen_server.exe` `6.01 MB`。**未满足/待验收项**：① macOS `nsh` 代码与 `Cargo.lock` 已切换并格式化，本机 Windows 无 AppKit SDK，待远端 macOS CI 实编验收；② 远端 `ci-verify` / `engine-arm64` / `kani-verify` 待推送后触发；③ 尚未经主会话/负责人 review |
| **S1-7** 版本号真源迁 workspace 与 `engine/` 彻底退役 `[已完成（远端 CI 全绿；审计已归档）]` | M | 注：原计划「`core` 开启 `#![no_std]`」已于 S1-5 落地（`crates/core/src/lib.rs` 首行 `#![no_std]` + `#![forbid(unsafe_code)]`，仅依赖 `protocol`/`dict (no-default-features)`/`rescore`）。本 WP 收尾 S1 剩余判据：① 产品版本号唯一真源迁入根 `Cargo.toml` `[workspace.package]`（保持 `0.2.4`，各内部 crate 独立 patch 版本不动），同步更新 `package.ps1`、`platform/windows/CMakeLists.txt`、`platform/macos/package.sh`、CI workflows、`collect_baseline.py`、`check-structure.ps1`、`AGENTS.md` 与本地 `taishenIME.md`；② `git mv` 将 4 份评测语料逐字节迁至 `tools/eval/`（SHA-256 全部一致），更新全部消费方并彻底删除 `engine/` 目录与 workspace `exclude`，`tools/check_structure.py` 升级为强校验 `engine/` 目录不存在；③ 复核 N3/N5/N6/N9/N12 与版本号三端一致，并产出 §11 server 语言分岔量化对比材料（见 [S1-7-VERSION-AND-CORPUS-MIGRATION.md](reviews/S1-7-VERSION-AND-CORPUS-MIGRATION.md)、[S1-7-SERVER-LANGUAGE-OPTIONS.md](reviews/S1-7-SERVER-LANGUAGE-OPTIONS.md)） | **已通过门禁**：`Test-Path engine = False`、非 `docs/` 及冻结基线外 `engine/Cargo.toml` 与 `engine/tests` 引用清零；`cargo build/test --workspace --release` **158 passed / 0 failed / 26 套件**、`fmt` = 0、`clippy -D warnings` = 0、`i686` check = 0、`xtask codegen --check` PASS、`check_structure.py`（含 wire 42/48·14/15 与 `engine/` 不存在）PASS；`exam` **291/296**（5 条失败明细逐字不变）、`corpus_invert` **96.14 / 74.60 / 72.59**（KSPC 3.089 / 3.089 / 2.763）、5 进程确定性 **`f5abd6b070e8b316`**（`datetime_slots_normalized=0`）、峰值私有内存 **22.11 MB**（`collect_baseline.py --diff` 四项 PASS）；`rescore` x86_64/i686 零浮点校验 PASS；N6 实测 `Provenance.{lexicon,memory,models,decode,config}` 全非零；Windows x64 **14/14**、x86 **2/2**（5 份产物 `FileVersion=0.2.4.0`）。**未满足/待验收项**：① 架构 §11 server 语言分岔待负责人拍板；② 远端 CI（`ci-verify`/`windows-build`/`engine-arm64`/`kani-verify`/`macos-dmg`）待推送后实跑；③ 尚未经主会话/负责人 review |

**S1 完成判据**：N3–N6、N9、N12 全部成立；N5 跨 kernel 门禁进入 CI；版本号的唯一来源迁到 workspace，并同步更新 `package.ps1`、`CMakeLists.txt` 与 `AGENTS.md`；按本计划 §10 复核架构 §11 server 语言分岔。

> **S1 复核状态（2026-12-09）**：S1-1…S1-7 已由三份独立审计复核并归档——
> `2026-12-07-omniplatform-s1-3-4-5.md`、`2026-12-08-omniplatform-s1-6-retire-engine-review.md`、
> `2026-12-08-omniplatform-s1-7-retire-engine-dir-review.md`。
> 远端 `ci-verify` / `engine-arm64` 全绿；S2 与 S6-1 亦已闭环。
> **仍未闭环**：V4 Kani #1/#2 由 `kani-verify.yml`（每日 UTC 03:30 定时 / 手动触发）在 Linux runner 实跑；该 workflow 仅在默认分支生效（合并 `master` 后可触发），本机无 Kani 工具链。

### S2 · 键位与标点 FST

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S2-1** 统一标点行为 `[已完成 2026-12-08]` | S | 按本规划定稿的并集方案实施：10 组全角配对符号，加上数字后小数点保持半角；把 Win/Mac 变更差异写入 WP 文档留档 | 差异留档完整，覆盖全部 10 组配对符与小数点场景 |
| **S2-2** `punct_fst.toml` 与编译检查 `[已完成 2026-12-08]` | M | 写出完整的 Mealy 机；`compiler` 做全状态穷举、可达性和冲突检查 | 三项检查全部通过 |
| **S2-3** 编入 `classify.bin` 并删除旧实现 `[已完成 2026-12-08]` | M | 删除 `tsf_keyevent.cpp` 中的标点、配对、小键盘和 Vim 逻辑，以及 `punctuation.rs`、`input_routing.rs` 中的对应部分；macOS keymap 正式落地 | **S1 和 S2 两个发布版本中 `taishen_ime.dll` 的二进制哈希完全相同**；Windows 和 macOS 的标点测试集 `Outcome` 一致 |

### S3 · 管线图化与门禁

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S3-1** 三段管线 `[✅ 已完成 2026-12-10 → 设计 reviews/S3-1-PIPELINE-DESIGN.md，收口 reviews/S3-1-CLOSEOUT.md]` | XL | 27 个阶段改写为“信道 FST + 召回 → 打分（`ScoreTrace`）→ 过滤”；5 个 side-table 合并为 `CandidateRecord`；双拼作为信道 `S` 的一种，删除 `query_all_shuangpin`；删除 `ranking_v2` 和 `shadow_snapshot` | 每个候选的分数都能归因；exam 和语料反演不退化 |
| **S3-2** V1 实验与决策 `[✅ 已完成 2026-12-10 → reviews/VERIFY-V1-2026-12-10.md；B 方案实施验证 → reviews/VERIFY-V1-B-2026-12-10.md]` | L | 见 §5 | 结论：判「降级」后用户定走 B（词典层静态化）。D0–E1 六批实施完成：`decode.bin` 27.49 MiB、开启组峰值 56.05 MB、exam/corpus/确定性哈希零漂移；默认开关关闭，转正待产品决策 |
| **S3-3** EventLog `[✅ 已完成 2026-12-09；审计 docs/audit/2026-12-09-omniplatform-s3-5-s3-3-review.md]` | M | 按 N11 实现 `secure` 拦截；静态加密（Windows DPAPI、macOS Keychain）；30 天滚动保留；一键清除 | N11 属性测试；加密后的日志文件中搜不到明文 |
| **S3-4** 反事实门禁与慢脑 v0 `[✅ 完成 2026-12-11 → 编排 docs/handoff/handoff-2026-12-10-S3-2-S3-4-编排.md；报告 reviews/LM-WEIGHT-CURVE-A4a-2026-12-11.md]` | L | `GatedUpgrade` 类型；在本地日志加语料上，用坐标下降优化 `ranking_weights`；门禁通过后在会话间隙原子切换 | N8 类型层 + N10 属性测试已过；A4a 定 **1200→800** 已落 `crates/schema/ranking_weights.toml` 并 codegen；**WP-Q1** 已补齐 `sensitivity` 的 `article_words`/`--mode all` 与 `optimize` 三组联合门禁（含 100 组随机+3 组边界属性测试，26/26 单测通过）；**V5 已实测收口（acfa11e → reviews/VERIFY-V5-2026-12-11.md）：20 万步回放 29.5 分钟（8.84 ms/步，解包仅 0.86 s），判据 1 FAIL 超 29.5 倍，结论「降级」**；前台并发 P50/P99 1.22–1.23×（<1.5×）证明低优先级后台路径有效。**遗留**：§10「桌面 ≤ 60 s」判据与 D5 门禁执行方式需按降级结论修正（建议后台维护任务 + 判据改为「前台无显著退化 + 后台窗口内完成」） |
| **S3-5** `objective.toml` `[✅ 已完成 2026-12-09]` | S | 落地优化目标函数配置，默认初始权重：`kspc = 0.50`、`regret = 0.30`、`stability = 0.20`（`exam-cases.tsv` 作为硬约束不可退化）；支持产品负责人随时微调重跑门禁 | schema 校验通过；用默认权重在语料反演与本地日志上跑通一轮优化与门禁 |

### S4 · 网格、渲染与投机

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S4-1** 一维网格 `[✅ 完成 2026-12-11：WP-Q3 49bf8b9（core 槽外编号+越页守卫 / macOS 去按行编号）+ WP-Q4 1c99644（Windows 候选窗消费 digit_slots）]` | M | 落地 `GridSpec`；删除 `candidate_layout.rs:338-342` 的按行编号；Windows D2D 渲染改为消费 `digit_slots` | 跨平台槽位序列 100% 一致（core 20×7 翻页矩阵 + Windows 107/107 槽位矩阵，三端语义统一：槽内 1..9 + 0，槽外无编号） |
| **S4-2** 投机帧 `[✅ 代码全链落地 2026-12-11（默认关闭 spec_max_frames=0，开启待 V2a 收益评估）；S4-2a ✅ 6cfa460（interp 零分配 spec_match）；S4-2b ✅ 2501963+a3f0ce6（runtime SpeculativeController，200 组随机交错）；S4-2c-1 ✅ 62ade8b（StepReply 三字段 + ReportConsumed + host 接线）；S4-2c-2a ✅ c8dafe7（IPC v5 契约 + server 透传 + HostConsumed 回包）；S4-2c-2b ✅ 0d854d9（DLL 侧缓存 + spec_match + HostConsumed，审计补 eaten 判定防丢键）]` | L | runtime 生成 `SpecFrame`、处理 `Consumed`、做 rebase；DLL 调用 `spec_match`；默认值按 V2a 的结论设定 | 竞态测试：同时注入 Tick 和 Consumed，状态始终收敛（已通过：路径 A 零重算 / 路径 B rebase 逐位收敛 / 路径 C 不破坏权威态 / N11 SECURE 恒空 / 200 组随机交错 / 帧生成与真实 `step_event` 逐位对拍；C++ 侧 x64+x86 clean-first + ctest 6/6 + 架构门禁 PASS）。**收益模型注**：实现落在「DLL 命中 → 仍一次 IPC 往返，server 端零重算」，收益 = 单次 `step` 耗时（不同于架构 §3.8 原意的「省整个往返」），是否开启取决于 V2a 实测 |
| **S4-3** 渲染一致性断言 `[✅ 完成 2026-12-11：WP-Q4 1c99644]` | S | 渲染端上报实际绘制的槽位 | 断言接入 CI（`DrawnDigitSlotsForTest` 上报 + `test_candidate_window` 已注册 ctest，通过即绿） |

### 未闭环项清单（2026-12-15 诚实盘点）

代码与自动化门禁已全线收官，以下为仍未闭环的真实外部/后续项：

1. **Windows 桌面真机体验验收**（用户进行中）：候选窗/设置窗/语音在真实宿主中的体验验收，受隔离桌面限制需用户在 `Default` 桌面执行。
2. **macOS 平台层收口（E2）**：已完成。代码收口（`c1322e2`）——删除 `platform/macos/nsh/src/input_session.rs` 本地 `PunctState` 副本、直通 `step_event`、preferences 接 `generated_settings`，并追加三处收口审计修复（预编辑残留清除、候选边界吞键、AX 未授权标点回落）；远端 `.github/workflows/macos-dmg.yml` 实编验收已通过（`fa850ab` success）。
3. **远端 CI 实跑项**：ARM64 NEON 实跑已通过（`engine-arm64.yml`，`9e10d42` success）；仍待实跑：Linux Kani CI（`kani-verify.yml`）、S0.5-2 夜间 1h fuzz；V3 需 4 周日志积累。
4. **S5**：Linux / Android / iOS 平台补齐。

### S5 · 平台补齐

| WP | 规模 | 任务 | 门禁 |
|---|---|---|---|
| **S5-1** Linux | L | `taishen-daemon`（Unix socket）+ IBus/Fcitx5 插件 + `keymaps/linux` | `Outcome` 和 Windows 一致 |
| **S5-2** Android | XL | `InputMethodService` 在进程内调用 runtime；Compose 渲染；`layouts/android` 规范坐标；`Touch` 信道 | `Outcome` 一致；V2b 按需测量 |
| **S5-3** iOS | XL | 键盘扩展 + 容器 App + App Group；裁剪后的 `dict`；SwiftUI 渲染 | 扩展常驻内存在 48MB 以内且有余量；V5 的 iOS 部分通过 |

---

## 五、验证轨道（V1–V5）

| 验证 | 开始条件 | 门禁的是哪个阶段 | 产出 |
|---|---|---|---|
| **V4** Kani | S0.5-2 完成 | ③（解释器零 panic 与边界安全）卡 S0.5 收尾；①（α 抽象可靠）②（`step.verdict` 仅取决于 α(state) 与按键）卡 S1-5 | `VERIFY-V4-*.md` |
| **V1** WFST | S1-3 完成（可以访问 `dict`） | S3-2 | `VERIFY-V1-*.md`，决定是否引入 `decode.bin` |
| **V2a** 投机（Windows） | S1-6 完成（有了 `step` 和状态推送） | S4-2 的默认值 | `VERIFY-V2-*.md` |
| **V5** 回放成本 `[✅ 已实测 2026-12-11 → reviews/VERIFY-V5-2026-12-11.md，结论：降级；判据修订见架构 §10]` | S3-3 完成 | S3-4 能否在移动端启用 | `VERIFY-V5-*.md`（桌面 20 万步 29.5 分钟 / 8.84 ms 每步，超 60 s 判据 29.5 倍） |
| **V3** 反射锁定 | S3-3 完成，并且已积累至少 4 周本地日志 | D7 是否启用锁定 | `VERIFY-V3-*.md`，按判据执行或由负责人复核 |

各项的方法和判据见架构 §10，这里不重复。**纯本地约束同样适用于这里**：所有数据只在本机产生和使用，需要汇总时由用户主动导出。

---

## 六、多代理协作（AI 主导开发）

这个仓库已经出现过多个会话同时改公共头文件、导致类布局不一致的事故（`AGENTS.md`，2026-12-03）。所以并行开发必须划分**泳道**，并约定每个区域只有一个写入方。

| 泳道 | 独占写入 | 只读消费 |
|---|---|---|
| contract | `crates/schema`、`crates/protocol` | 其他所有泳道 |
| interp | `crates/interp`、`crates/compiler`、`crates/classify_dag` | protocol |
| core | `crates/core`、`crates/dict`、`crates/rescore` | protocol |
| runtime | `crates/runtime`、`platform/windows/src/taishen_server.cpp` | protocol、core |
| win | `platform/windows/src/*`（不含 `taishen_server.cpp`；**公共头文件只由这一条泳道修改**） | protocol、interp |
| mac | `platform/macos/*` | protocol、runtime |
| verify | `tools/*`、`crates/*/tests/*`、`platform/windows/test/*`、`.github/workflows/*` | 全部 |

**规则**

1. 修改 `protocol` 必须单独提交并升级契约版本。其他泳道只能基于已合入的快照工作。
2. 修改 C++ 公共头文件后，合入前必须在 x64 和 x86 上都执行 `--clean-first` 全量重编，并通过 SHA256 核对产物。
3. 每个 WP 合入的条件是：自己的门禁通过，并且 §8 中当前阶段的 CI 全绿。
4. 临时差分预言机、诊断探针，必须在引入它的同一个 WP 内删除。

---

## 七、发布与兼容矩阵（v1.4.2 拍板：单真源、不混跑）

发版策略已拍板为「单真源、不混跑」（架构 §7）：`min_ipc_version = current_ipc_version = 6`（F8），DLL 与 server 同版本升级。N-1 双图降级已退役（C3），不再维护混跑矩阵：

| DLL | server | 宿主 | 期望结果 |
|---|---|---|---|
| v6（同版本） | v6 | 普通 / AppContainer | 正常加载 `classify.bin`，全功能 |
| v2 / v3 / v5（旧版本） | v6 | 任意 | 握手直接返回 `version_mismatch`，客户端干净透传不吞键（Fail-Fast），无协议翻译层 |
| v6 | server 已被杀 / 卡死 | 任意 | 首键 0.03ms 感知并 Pass，不吞键不卡住（熔断规则保留） |

发版校验：`tools/dll_hash.py` 产物哈希留档；x64/x86 全量覆盖。每一行都要覆盖 x64 和 x86、TSF 和 IMM32。安装和部署之后执行 `AGENTS.md` 规定的收尾：检查当前桌面，不能让隔离桌面里残留 `taishen_server.exe`。

---

## 八、CI 演进

| 阶段 | 新增的 CI 任务 |
|---|---|
| P0 | 构建整个 workspace |
| S0 | codegen 零差异 · protocol 快照 · `check-structure` · `clippy` 禁用规则 · exam · 语料反演 |
| S0.5 | interp fuzz（夜间）· classify 翻译验证 · i686 staticlib 构建 · 兼容矩阵冒烟 |
| S1 | rescore 跨 kernel 逐位一致（x64 + ARM64）· N4/N6/N9 属性测试 · N12 回环出站单测 · 延迟基线比对 · Kani（夜间） |
| S2 | FST 穷举检查 · DLL 哈希不变断言 |
| S3 | `ScoreTrace` 覆盖率 · N8/N10/N11 测试 · 门禁回放冒烟 |
| S4 | 渲染槽位断言 · 投机竞态测试 |
| S5 | Linux / Android / iOS 构建与 `Outcome` 一致性 |

---

## 九、风险登记

| 风险 | 触发信号 | 应对 |
|---|---|---|
| ISA v1 设计不足，冻结后才发现缺指令 | S2 的标点 FST 用现有指令表达不了 | 预留操作码和特性位；S0.5-1 评审时用 S2 的完整 `punct_fst` 草案试编一遍 |
| 整数重排导致质量下降 | 语料反演 Top-1 跌破噪声阈值 | 按组调整量化粒度；仍不达标则由负责人签字接受，或回到 S1-2 重新设计 |
| 拆分 `Engine` 时行为悄悄改变 | 事件流差分出现未登记的差异 | S1-1 先修确定性，S0-4 先录事件流；每个未登记的差异都必须先查明原因再推进 |
| 推送 `classify.bin` 在 AppContainer 中失败 | 沙盒宿主中拿不到图 | 图通过管道传输（只连接、不新建进程）；失败时走 Pass 回退 |
| buffer 溢出语义不符合用户预期 | 长句输入时被自动上屏 | 128 的容量覆盖绝大多数长句；溢出规则在 S1-5 用语料反演里的长句专项验证 |
| 并发会话改坏公共头文件 | 字段读出垃圾值，崩溃位置漂移 | §6 的泳道规则 + clean-first |
| WFST 不可行 | V1 不通过 | 架构 §10 已有降级路径（只对 `S` 做 FST） |

---

## 十、架构决策台账（已定稿项与 4 个复核节点）

### 10.1 已在规划期拍板定稿

| 事项 | 结论 | 落点 |
|---|---|---|
| v1.4.1 契约修订（K1–K7 + `classify.toml` + C2 + `ModeBits.secure`） | **已批准并合入**，包含 buffer 容量 128 溢出自动上屏最前已确定段、N12 语音仅允许本机回环地址 | `ARCHITECTURE-OMNIPLATFORM.md` v1.4.1 |
| S2-1 标点行为统一 | **已定稿取 Win/Mac 并集**：10 组全角配对符号 + 数字后小数点保半角，五平台共用同一 Mealy 机 | S2-1 / `punct_fst.toml` |

### 10.2 实施期 4 个长期/产品复核节点（均附默认推进方案）

以下 4 项与 §〇 原则第 4 条一致。AI 默认按表中方案不阻塞推进，产品负责人可在对应节点随时介入覆盖：

| 事项 | 复核节点 | 默认推进方案 | 说明 |
|---|---|---|---|
| **ISA v1 冻结** | S0.5-1 | 采用“状态变量表 + 无回跳判定 DAG + Mealy 转移表”，预留操作码与特性位，通过 S2 `punct_fst` 草案试编即冻结 | 决定之后十年的宿主侧 ABI |
| **架构 §11 server 语言分岔** | ~~S1 结束~~ **已拍板 2026-12-08** | **已决策：方案 3「部分下沉」**——候选窗/工具栏/UIA/WASAPI 留 C++（`ZBID_UIACCESS`、UIA Provider、输入热路径均已真机验证），9 页设置中心与自研 D2D 控件库拆为独立 `taishen_settings.exe`，并以 `xtask` 生成 wire/IPC 契约头。方案 2（全 Rust + NSH 统一渲染）被否：它追求「统一渲染」而非「统一语义」，需自行补 `CreateWindowInBand(ZBID_UIACCESS)`，且空闲工作集 36.7–42.5 MB（超内存门禁 1.6–1.9×）、体积 +138%。执行拆解见 §10.3 | 材料：[S1-7-SERVER-LANGUAGE-OPTIONS.md](reviews/S1-7-SERVER-LANGUAGE-OPTIONS.md) |
| **`objective.toml` 权重** | S3-5 | 初始默认 `kspc = 0.50`、`regret = 0.30`、`stability = 0.20`，`exam-cases.tsv` 作为硬约束 | 定义慢脑优化器的“什么叫更好” |
| **V3 反射锁定产品结论** | V3 结束 | 严格按架构 §10 判据执行：锁定日 KSPC 下降 ≥ 5% 则开启，否则降级为“只记录耗时、不锁定位置”；N10 硬保用户显式操作永远优先 | 涉及主观打字手感 |

---

### 10.3 已拍板待执行：§11 方案 3（Windows 渲染层收敛，2026-12-08）

> 拍板口径「统一语义，不同渲染」：语义层已在 `crates/{core,dict,runtime}` 统一，渲染按平台能力差异保留。
> 与 S2–S5 主线**正交、可并行**，不阻塞任何阶段。

| WP | 任务 | 规模 | 不做 | 门禁 |
|---|---|---|---|---|
| **S6-1** `xtask` 生成 wire/IPC 契约 `[已完成 2026-12-09]` | 从 `crates/runtime/src/wire.rs` 变体序生成 C++ `kReq*`/`kResp*` 常量头；`render_ipc.h` 帧结构双端对齐 | S | 不改任何协议语义 | 生成物与现有手写常量逐项一致后才替换；`check_structure.py` 的 wire 门禁改为比对生成物 |
| **S6-2** 设置进程骨架与回退开关 `[✅ 完成 2026-12-11：P1-0 4bb17b0 / P1-1 396a733 / P1-2 7e3f87a / P1-3 928862b / P1-4 99aa609（含 98268ad SaveConfig 保留未知键）；五项验收达成——双模式可切换（settings_ui=legacy\|nsh，非法值与拉起失败均回落 legacy）、回退即时生效（config.ini 热读）、零输入热路径介入（只碰 open_settings 分支与 SaveConfig）]` | `taishen_settings.exe` 骨架 + `settings_ui = legacy\|nsh` 开关 + `config.ini` 单写者约束 | M | 不迁任何页面 | 双模式可切换、回退即时生效、零输入热路径介入（依据 `docs/modules/nsh-settings-pilot/PLAN.md`；P1-3 结构保真脚本核验 PARITY_FAILS=0；P1-4 端到端仅验到 config.ini 重载，候选窗出候选需实机） |
| **S6-3** 9 页设置迁移 `[✅ UI 层完成 2026-12-11：九页全部装配 basic13/input24/appearance16/advanced7/symbols37/voice10/keys12/security9/dictionary15（127 lib + 10 integration）；Control 四变体（Number/Select/Toggle/Editable）解决自由输入；外部动作按 P3 交付标准占位，清单见 docs/modules/settings-ui/P3-GAPS.md]` | 设置页 + 自研 D2D 控件库迁 Rust/NSH，复用 macOS `settings_view.rs`（460 行） | L | 不动候选窗/工具栏/UIA | 9 页功能对等（UI 层）、DPI 150%/200%、配置即时生效、回退可用 |
| **S6-4** 打包与安装器适配 `[✅ 完成 2026-12-11：86e24b8]` | NSIS 与 `package.ps1` 双进程产物；安装/卸载/升级路径 | M | 不改薄 DLL 与 TSF 注册 | 打包含双 exe（六份二进制已由 7z 实解确认）、升级与卸载干净（Install/Uninstall 两侧均 taskkill 防占用 + `Delete /REBOOTOK`）、CTest 4/4 与 check-structure PASS；产物 `TaishenIME-Setup-0.2.4.exe` 111.6 MB，打包 75.4s |

**明确不随本 WP 变动的边界**（「不同渲染」的落点）：`platform/windows/src/tsf_*`（11,132 行薄 DLL）、`candidate_window`/`banner_window`/`candidate_uia`（ZBID + UIA Provider）、`audio_capture`/`voice_manager`（WASAPI）、`runtime_bridge` 与唯一 C FFI `taishen_step`。

---

## 十一、立即可以执行的前 10 个任务

| # | 任务 | 状态 | 验收命令 / 产物 |
|---|---|---|---|
| 1 | 把 K1–K7 等修订写进架构文档 v1.4.1 | **已完成** | `ARCHITECTURE-OMNIPLATFORM.md` v1.4.1 |
| 2 | 新建根 workspace，`engine` 作为成员 | **已完成** | `cargo build --workspace --release`；依赖表不变且 exam/语料反演不退化（SHA256 留档） |
| 3 | 冻结基线（exam / blind-500 / article / 延迟 / 双进程差异） | **已完成** | `tools/baseline/2026-12/baseline.json`、`corpus_invert.json`、`determinism.json`、`exam.txt` |
| 4 | `crates/protocol` 空壳 + N4 断言（`serde` + `heapless`） | **已完成** | `cargo test -p protocol`（含 `protocol.toml` codegen 唯一真源） |
| 5 | `clippy.toml` 禁用规则（先只作用于新 crate） | **已完成** | `cargo clippy -p protocol -p core_engine -p rescore -p interp -- -D warnings` |
| 6 | `check-structure.ps1` 增加依赖表与 N12 静态检查 | **已完成** | `pwsh -File tools/check-structure.ps1`（含 N12 传递依赖、C1 全目录词边界扫描、IPC 版本对账） |
| 7 | 把 exam 接入 CI，任何新增失败都判红 | **已完成** | `ci-verify.yml` + `collect_baseline.py` 逐用例新增失败门禁 |
| 8 | `tools/corpus_invert` 跑通现有引擎 | **已完成** | 报告 Top-1 / KSPC 和 95% CI，并在 CI 中以 `--baseline` 门禁比对 |
| 9 | 从 `EvalEngineKeyEat` 中提取规则，写出 `classify.toml` 草案 | **已完成** | 草案覆盖 `:241-402` 并接入 `xtask` schema 校验（S0.5-3 逐行翻译验证勾销） |
| 10 | ISA v1 规格与真实 `compiler` 试编验证（含 S2 `punct_fst` 31 条转移） | **已完成（未 review / 待冻结复核）** | `docs/modules/interp/ISA-v1.md` + `cargo run --release -p compiler -- classify`（102.5M 点 100% 等价） |

**当前状态（2026-12-16，`master` merge commit `e3efd42`）**：`feature/omniplatform-p0-s0-s05` 已合并入 `master`；P0–S4、S6 与全平台审计修复（F0–F8 + E1 + TD-5）全部代码与自动化门禁收官，macOS E2 平台层代码收口并通过远端 `macos-dmg` 实编验收。**下一里程碑**：Windows 真机体验验收（用户进行中）→ S5（Linux / Android / iOS）。未闭环项清单见 §四「未闭环项清单（2026-12-15 诚实盘点）」。
