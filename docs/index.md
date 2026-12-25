# 泰深输入法 — 文档索引

## 核心文档

| 文档 | 说明 | 状态 |
|------|------|------|
| [../taishenIME.md](../taishenIME.md) | 项目 L2 宪法：开发环境、工作流、工具链约定 | ✅ |
| [ARCHITECT-V4.md](ARCHITECT-V4.md) | **架构 V4：进程边界重构**——薄 TSF DLL + 单一 server 进程；含结构判据、四步迁移、代码组织与模块边界规则 | 🔧 推进中（D1–D3 已落地至 0.1.90，V4 打薄四步已排入 DEV-TRACKER） |
| [ARCHITECTURE-OMNIPLATFORM.md](ARCHITECTURE-OMNIPLATFORM.md) | **全平台工程管线架构 v1.4.2**：统一语义、放开渲染。schema/protocol/dict/rescore/core/interp/compiler/classify_dag/runtime/trace 分层 + `EditState`≤2KB 与 `UserMemory` 分离 + 一维 `GridSpec` + 冻结解释器 `classify.bin` 运行期同源 + 定点排序 + 字素簇删除单位 + `#![no_std]` 编译期纯净度 + N12 回环边界 + 反事实回放升级门禁 + V1–V5 验证清单 | 📐 蓝图 · v1.4.2 定稿（2026-12-15 对齐 HEAD `461de1e`） |
| [IMPLEMENTATION-PLAN-OMNIPLATFORM.md](IMPLEMENTATION-PLAN-OMNIPLATFORM.md) | **全平台架构实施计划书**：P0 → S0 → S0.5 → S1–S5 工作包、多代理泳道、兼容矩阵、CI 演进与 4 项复核节点台账 | ✅ 代码与自动化门禁收官（P0–S4 / S6 + F0–F8+E1+TD-5；E2 macOS 远端实编已过；待真机验收 / Kani·fuzz 远端实跑 / S5） |
| [ARCHITECT.md](ARCHITECT.md) | 架构骨架 v3.1：双仓库分工 + 引擎 24 模块 + TSF/IMM32 双链路 + 整句/组词/渲染层（v2 见 archive/architecture-v2.md） | ✅ 现行结构 |
| [modules/nsh-settings-pilot/DESIGN.md](modules/nsh-settings-pilot/DESIGN.md) | **NSH 跨平台 UI 试点设计稿**（issue #5 / PR #1）：Windows 与 macOS UI 现状盘点、NSH 平台能力与性能实证（含无激活浮层/UIA 源码证据）、三方案比较（只迁设置窗）、目标进程拓扑、复用矩阵与 Phase 0–3 门禁 | 📋 待评审 |
| [modules/nsh-settings-pilot/PLAN.md](modules/nsh-settings-pilot/PLAN.md) | **NSH 设置窗迁移实施计划书**：Phase 0 实测快照（构建 226 s / 首帧 81–109 ms / 内存 36.7–42.5 MB / 产物 14.3 MB）、三个构建坑与处置、P1–P4 工作包、G1–G3 门禁、8 项风险登记与回退路径 | 📋 待执行 |
| [modules/lm-context/SPEC.md](modules/lm-context/SPEC.md) | **神经 LM 上下文层增强 SPEC**：现状盘点（字级 Transformer、≤16 字上文、末端 top16 重排、≥4 字母门槛）+ 三个缺口 + 五项参数化 + 上下文评测语料与扫档计划 | ⚠️ 已评审（保留 D1/M3 与哈希纪律，D2/D4 重构为短输入词条神经重排，见 [REVIEW](modules/lm-routes/REVIEW.md)） |
| [modules/lm-routes/SPEC.md](modules/lm-routes/SPEC.md) | **神经排序路线差异化评审**：`Acc = Recall × RankAcc` 土地公式；A 自回归 LM / B 判别式意图模型 / C 召回扩张 / D 混合四路线的 L3–L1 数学基础评级、目标同构性、覆盖上界、定点排序不变性证明与开放问题 | ⚠️ 已评审（修正 §2.3 召回口径，路线 B 改为模拟池定点线性融合，见 [REVIEW](modules/lm-routes/REVIEW.md)） |
| [modules/lm-routes/REVIEW.md](modules/lm-routes/REVIEW.md) | **`lm-context` 与 `lm-routes` 联合代码核查与实证评审**：`RankKey` 13 级分层墙与 `MIN_SYLLABLES=3` 代码实证、P2/P3 判别微调历史对齐、R-1..R-5 与 C-1..C-6 逐项核查、五场景召回/排序瓶颈地图与 Step 0–4 新实施路线 | ✅ 评审定稿 |
| [modules/lm-eval/SPEC.md](modules/lm-eval/SPEC.md) | **召回漏斗与上下文配对评测 SPEC（`lm-eval`）**：恢复新 `runtime` 分域漏斗评测器 `sentence_eval`（E0）+ 从开发集自动生成 3,600 条确定性短/长上下文配对集（E1）+ McNemar 精确双侧检验（E2） | ✅ 已交付（基线报告 [20261208-baseline](modules/lm-eval/reports/20261208-baseline.md)） |
| [business-flow.md](business-flow.md) | 核心数据流 v3：按键→候选装配（27 阶段）→排序→渲染→上屏；含整句与组词支线 | ✅ |
| [DEV-TRACKER.md](DEV-TRACKER.md) | 需求看板，新需求先记账（当前主线：v0.1.90 后 V4 打薄与工程强化 Wave 0–5） | ✅ |
| [IME-审计与解决方案-2026-11-20.md](IME-审计与解决方案-2026-11-20.md) | **设计稿审计 + 问题全景 + 解决方案（K1–K5）**：交付断层、来源统一裁决、文档漂移、验收口径、V4 四缺口；含 A–G 工作流与 5 项待拍板 | 📋 待执行（与 0.1.77 的 D1/D2 并行） |
| [功能与UI设计审计报告-2026-11-21.md](功能与UI设计审计报告-2026-11-21.md) | **功能与 UI 设计代码级审计报告（21 项：7 P0 / 8 P1 / 6 P2）**：候选窗/设置窗/自研控件库/工具栏/按键路由/引擎排序问题与三阶段改进路线图 | 📋 待修复 |
| [AUDIT-CHECKLIST.md](AUDIT-CHECKLIST.md) | **交付审计清单**：开发自测与独立审计共用。五条拒收铁律 + 通用前置 P1–P6 + V1–V4/S1–S3/Q1–Q4 逐条判据（每条带可执行命令与阈值）+ 交付说明模板 | ✅ 现行 |
| [AUDIT-REPORT-2026-11-25.md](AUDIT-REPORT-2026-11-25.md) | **V4 打薄与三档实施交付审计**：`c43606b..b2587be` 34 提交。打薄超额达成（ime.dll 0.71 MB、依赖清零），P1×3 架构代价 + P2×6 遗留；含 3 处首轮误判的修正记录与 17 项人工签收清单 | ✅ 已审计 |
| [audit/2026-12-06-omniplatform-p0-s0.md](audit/2026-12-06-omniplatform-p0-s0.md) | **全平台架构 P0–S0–S0.5-1 实施审计**：`cea9f3c` 55 文件。构建/测试/基线实测通过；P0×3（check_structure GBK 崩溃、settings 键 15 项不匹配含 voice 单位破坏性变更、interp/core 静默占位）+ P1×5 + P2×5；含复现命令与逐项处置建议 | ✅ 已按报告修复（待复核） |
| [audit/2026-12-06-omniplatform-s05-2.md](audit/2026-12-06-omniplatform-s05-2.md) | **`crates/interp` S0.5-2 实施审计**：5 提交。19+1 测试、双 target staticlib、standalone 构建实测通过；P1×3（load 无释放入口未修 / standalone 未进 CI 已修 / 默认 staticlib 含 std 缺门禁已修）+ 连带修复 RUSTFLAGS 覆盖 `+crt-static`；含契约缺口清单与复现命令 | ✅ P1-2/P1-3 已修，P1-1 待 S0.5-5 前解决 |
| [audit/2026-12-07-omniplatform-s1-2.md](audit/2026-12-07-omniplatform-s1-2.md) | **`crates/rescore` S1-2 全链路零浮点定点化审计**：12 提交 + 2 个 CI 修复。x86 AVX2 / aarch64 NEON（qemu 实跑）/ 标量三套 kernel 逐位一致；engine 490 测试、exam 291/296、corpus 三组 PASS、确定性哈希与 S1-1 完全相同；P99 慢 2.2× 已归因判定接受。修复 Ubuntu 26.04 `qemu-user-static` 变虚包与管道吞错两个 CI 缺陷；遗留 284/500 口径、生产模型替换、engine 零浮点校验三项 | ⚠️ 门禁达成，三项待办 |
| [audit/2026-12-07-omniplatform-s1-6-candidate-parity.md](audit/2026-12-07-omniplatform-s1-6-candidate-parity.md) | **S1-6 前置候选一致性交付审计**：4 提交 +14,330 行。60 条门禁真实 0/60，但全量 298 条仍有 28 条上屏差异（未披露）；「Engine 消费同一 core 实现/零重复」声明与实现不符（Engine 未改，core 独立复刻 1.4 万行）；新增代码几乎无单测。exam 291/296、corpus、确定性、结构门禁均保持 | ⚠️ 门禁范围内通过，S1-6 仍不可执行 |
| [audit/2026-12-07-omniplatform-s1-3-4-5.md](audit/2026-12-07-omniplatform-s1-3-4-5.md) | **S1-3/S1-4/S1-5 实施审计**：14 提交 44 文件。core 10/10、dict 11/11、runtime 17/17、engine 480+5 单测与 16 套集成全绿、exam 291/296、corpus 三组 PASS、5 进程确定性 `35bb37cc83e2c1da`、fmt/clippy/structure 全 0；284/500 口径已复现闭环。P0×1（WAL epoch 脱离链推进→崩溃恢复删整条 WAL）+ P1×11 + P2×11；含 core↔Engine 语义分裂与差分裁判不覆盖的 S1-6 前置门禁 | ⚠️ 门禁全绿，P0/P1 待修 |
| [audit/2026-12-08-omniplatform-s1-6-retire-engine-review.md](audit/2026-12-08-omniplatform-s1-6-retire-engine-review.md) | **S1-6 退役旧 Engine 独立审计复核**：196 文件改动全门禁独立重跑。exam 291/296 且 5 条失败明细与基线逐字相同、corpus 三组不变、确定性 `f5abd6b070e8b316`、workspace 158 tests、x64 CTest 14/14、x86 2/2、薄 DLL 零重依赖；三项发现（产物时间窗缺口已闭环、延迟「降 9.8%」实为持平、postcard 手写判别值缺门禁已补） | ✅ S1-6 达成，S1-7 可开始 |
| [audit/2026-12-08-omniplatform-s1-7-retire-engine-dir-review.md](audit/2026-12-08-omniplatform-s1-7-retire-engine-dir-review.md) | **S1-7 独立审计复核**：4 提交全门禁独立重跑。语料 4 份 blob 哈希与迁移前逐字节相同、`engine/` 真删除且门禁升级为「目录不存在」、版本号真源迁移 14 处且未漂移（五份产物 `0.2.4.0`）；exam 291/296（5 条明细不变）、corpus 三组不变、确定性 `f5abd6b070e8b316`、workspace 158 tests、x64 14/14、x86 2/2。发现 `AUDIT-CHECKLIST.md` 通用前置命令指向已删路径并已修正 | ✅ S1-7 达成，§11 待拍板 |
| [audit/2026-12-17-audit-8dbdde1-bca8d66.md](audit/2026-12-17-audit-8dbdde1-bca8d66.md) | **2026-12-17 独立审计（8dbdde1 / 7fcfb6f / bca8d66）**：双路只读审计，无 P0；P1 回验后真修 5 项（OnChange 延迟同步、残余语言栏刷新、数字上报短路、secure 早退、F5-7 幂等断言）+ 注释 2 项；exam 291/296 与基线逐级一致 | ✅ 审计完成 |
| [reviews/S1-7-VERSION-AND-CORPUS-MIGRATION.md](reviews/S1-7-VERSION-AND-CORPUS-MIGRATION.md) | **S1-7 版本号真源迁移与评测语料迁出（`engine/` 退役）报告**：阶段 0 两张全仓盘点清单、4 份评测语料 `git mv` 迁移前后 SHA-256 逐字节对照、N3–N6/N9/N12 实测复核与全量门禁结果 | ✅ 本地门禁全绿（待 review） |
| [reviews/S1-7-SERVER-LANGUAGE-OPTIONS.md](reviews/S1-7-SERVER-LANGUAGE-OPTIONS.md) | **S1-7 架构 §11 评估材料（Windows `taishen_server.exe` 语言分岔）**：Windows 平台层 103 文件 32,273 行逐模块拆解、职责边界与 `ZBID_UIACCESS`/UIA/WASAPI 依赖面、三方案量化对比 | 📋 待负责人拍板 |
| [商业化对标与工程强化评估方案-2026-11-23.md](商业化对标与工程强化评估方案-2026-11-23.md) | **评估方案 v3.0**：V4 打薄提为第一目标（ime.dll 依赖清零），剩余工作分两档；含 v0.1.90 实测基线、V4 精确到 CMake 源文件的施工图、v2.0 断言抽验结果（v2.0 原稿见 archive/） | 📋 已排期（见 DEV-TRACKER Wave 0–5） |
| [商业化升级与工程强化实施计划书-2026-11-23.md](商业化升级与工程强化实施计划书-2026-11-23.md) | **实施计划书 v2.0**：三档工作包（V1–V4 打薄 / S1–S3 稳定手感 / Q1–Q4 质量生态），取消工期估算，节奏由基线门禁控制 | 📋 已排期（见 DEV-TRACKER Wave 0–5，待启 Wave 0） |
| [engine/ENGINE_ARCHITECTURE_REVIEW_2026-11-27.md](engine/ENGINE_ARCHITECTURE_REVIEW_2026-11-27.md) | **核心引擎深度审阅与商业化对标演进方案**：基于 v0.1.96 代码基线确认六大基础设施、首屏垃圾闭环解法、对标商业输入法的六项结构性差距与四阶段路线图 | 📋 审阅与演进规划 |
| [engine/LM-REBUILD-PLAN-2026-11-28.md](engine/LM-REBUILD-PLAN-2026-11-28.md) | **语言模型自建方案（洗白 B：换数据 + 换格式）**：删 `SourceLm` 解析层（~220 行）+ 自建语料统计直出运行时容器 `TSLM0002`（含 neural 预留段）；Katz backoff + 256/16/256 量化；分两阶段，双格式并存可回退 | 🔨 待实施 |
| [engine/LM-HANDBOOK-2026-11-29.md](engine/LM-HANDBOOK-2026-11-29.md) | **泰深自建语言模型完整指导手册（第五版）**：评测→上限探针（AI 判定 T0）→语料工程→字级小模型→纯 Rust 推理→性能硬预算→G0–G6 阶段门 | ✅ 现行 |
| [engine/LM-DELIVERY-TRACKER.md](engine/LM-DELIVERY-TRACKER.md) | **泰深自建语言模型 — 阶段性交付总账（滚动更新）**：汇聚 G0→二期（P2）全部里程碑、已冻结契约与硬预算、代码资产清单与 `v0.1.98` 部署验收记录 | 🔄 滚动台账（M16 已交付） |
| [engine/PLAN-POST-P2-OPTIMIZATION-2026-12-02.md](engine/PLAN-POST-P2-OPTIMIZATION-2026-12-02.md) | **后二期（Post-P2）全项目质量、召回与商业化对标升级计划书（v2.0）**：基于 `v0.1.98` 全量体检与商业输入法 10 维度对标，覆盖 P0（CI/集成测试/严格地板/打包瘦身，✅ 已验）、P1-A（双拼整句/16 字上下文/在线学习/尾键纠错）、P1-B（`B2_multi_tech` + 去偏 `P3`）、P2（简拼/开发者混输/纯 `.db.bin`/C++ 拆分/洁净室 U 模式）与 P3（签名/增量更新/离线语音） | 🔨 执行中（P0 已验，待启 P1-A） |
| [engine/EXP-G0-G1-1-BASELINE-2026-11-29.md](engine/EXP-G0-G1-1-BASELINE-2026-11-29.md) | **实验 G0 / G1-1 基线报告**：评测基建 + `B1` 三缺陷修复（`B1.1` 31.2%→38.2%，$p=1.87\times 10^{-4}$）+ 宽束 `B×N` 召回曲线 + §8.1 性能硬预算 | ✅ 已完成 |
| [engine/EXP-G1-2-T0-UPPER-BOUND-2026-11-29.md](engine/EXP-G1-2-T0-UPPER-BOUND-2026-11-29.md) | **实验 G1-2 AI 盲测上限 T0 报告**：150 句严格盲测 `T0=66.7%` vs `B1.1=40.0%`（改对 40 / 改错 0，$p=1.82\times 10^{-12}$），前缀 Trie 去重 `-82.7%`，冻结 `B=12, N=16` 与 G2 双判据 | ✅ 已完成（放行 G2） |
| [engine/EXP-G2-CHAR-LM-PROBE-2026-11-29.md](engine/EXP-G2-CHAR-LM-PROBE-2026-11-29.md) | **实验 G2 字级神经 LM 探针报告（5 组同语料对照）**：`CharTransformer d=192 L=2` 达 `43.8%` vs `B2 38.2%`（`b=44/c=16`, $p=3.94\times 10^{-4}$）；条件 ① 过、条件 ② 回收 `21.7% < 50%`（维基单域壁垒：`daily_chat PPL=370` vs `news=99`），G2 门拦截待补多域语料重验 | ⏸️ G2 门拦截复盘 |
| [engine/CORPUS-SOURCES.md](engine/CORPUS-SOURCES.md) | **G2-R 多域语料数据源卡片与合规隔离台账**：LCCC (`MIT`, `336.9M` 字)、C4-zh 散文纯化版 (`ODC-BY`, `80.5M` 字)、物理隔离 Wiki (`CC-BY-SA-4.0`, `117.2M` 字) 的原始 SHA256、过滤计数、去污染与三域 memmap 规模 | ✅ G2-R 已完成 |
| [engine/EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md](engine/EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md) | **实验 G2-R 多域底座 `B2_multi`、维基对照与 `T0_multi_150` 报告**：`B2_multi` `59.4%` / **`DecTop-16 85.2%`**（反超 `B0 84.4%`），`T0_multi_150` 盲测 `83.33%`（`b=30/c=0`），锁定双过门线 `72.30% / 73.33%` | ✅ G2-R 前置就绪 |
| [engine/G2R-TRAIN-RUNBOOK.md](engine/G2R-TRAIN-RUNBOOK.md) | **G2-R 独立 GPU 训练机运维与验收手册**：`train_kit` 套件结构（`42` 文件/`1,449.9 MB`）、预检命令、`E1`–`E4` 槽位矩阵、断点续训与过门验收清单 | 📋 待 GPU 机执行 |
| [engine/DICT-EXPANSION-PLAN-2026-11-28.md](engine/DICT-EXPANSION-PLAN-2026-11-28.md) | **词表扩张实施方案 v3（交 Gemini 执行）**：**纯 LLM 生成路线**（不用语料挖掘——现有三条来源已到顶）。20 类语义域目标 15.5 万 + 每类 100 个「边界样本」让 LLM 知道边界 + 技术校验（不做语料统计门槛）+ LLM 语义自检；产出 `curate/staging/LLM-*.tsv` | 📋 待执行 |
| [engine/ENGINE_ROADMAP_2026-11-28.md](engine/ENGINE_ROADMAP_2026-11-28.md) | **引擎改进路线图 v3（2026-11-28 方向重定）**：核心方向从「改排序」转向**词表扩张**——七次排序类改动全部证伪，根因是**词表覆盖不足导致组合退化**（词表没有「有雨」这类词块 → 只能强行拼装 → 拼出垃圾 `库背刺`/`德平路`）。真实家底：全拼多字 **98.3%**、总多字 **74.3%**、整句 **63.2%**、负例 OOV **0.1%**（严格模式默认启用）。阶段一「清空垃圾」已完成（7.0%→0.1%，多字 74.3%→64.4%，exam 274）；阶段二「词表扩张」实施方案已交 Gemini | 🔄 方案待执行 |
| [engine/HANDOFF-P0-to-P1.md](engine/HANDOFF-P0-to-P1.md) | **P0→P1 交接说明**：P0 产物用法、基线数字、P1 参数外置任务书（Tuning v2 字段清单与代码位置）、六条硬约束、已踩过的七个坑 | 📋 交接给开发会话 |
| [engine/P5.0-FAILURE-ATTRIBUTION-2026-11-28.md](engine/P5.0-FAILURE-ATTRIBUTION-2026-11-28.md) | **P5.0 失败归因报告**：负例 49.7% 侵入中 Dictionary:T3 46.7% + Correction:T3 34.2% 合占 80.9%，Sentence 仅 14.3%；83.1% 的侵入里英文已在 Top-3。据此下调 P3.1 优先级、新增 P3.0（英文前缀下 T3 准入收紧） | 📋 已完成，指导 P3.0 |
| [engine/P3.0-EXPERIMENT-2026-11-28.md](engine/P3.0-EXPERIMENT-2026-11-28.md) | **P3.0 实验记录（负面结果）**：英文前缀下 T3 准入收紧实测只降 2.7pp（49.7%→47.0%），正例零变化；根因是 `searc` 类输入不走该路径、被压候选为高频合法词、产品设计将英文固定在第 3 位。结论：该方向天花板约 2.5pp，应先细化负例口径（高频词 vs 低频专名） | ⛔ 已停止，转口径修正 |
| [engine/P3.1-EXPERIMENT-2026-11-28.md](engine/P3.1-EXPERIMENT-2026-11-28.md) | **P3.1 实验记录（负面结果）**：改判据为「词库外候选（freq=None）」。窄条件（英文词表前缀）零收益；宽条件（尾部残留≥2）能把 code_ident 组 T1-OOV 从 41.0% 压到 12.7%、keyboard_run 归零，但同理压掉中文混拼整句（nimzai/nihaoshj/nhshijie）→ exam 287/290。根因：拼音混拼与英文前缀在字符结构上同构，输入侧判据无解 | ⛔ 已停止，转 P2/P5 语言分竞争 |
| [baseline/v0.1.96-corpus/baseline.md](baseline/v0.1.96-corpus/baseline.md) | **语料评测基线**：正例 3496 条（Top-1 71.4% / Top-3 88.4% / Top-5 93.3%）；负例 4313 条按词频分档——T1 侵入 49.7% = 合法词 29.4% + **OOV 7.0%**（主指标），含 11 个分组明细与口径说明 | ✅ 基准 |
| [baseline/v0.1.90/baseline.md](baseline/v0.1.90/baseline.md) | **v0.1.90 实测基线**：体积/依赖/规模/词库/考试/性能/内存/确定性/测试；后续版本用 `tools/baseline/collect_baseline.py` 复测对比 | ✅ 基准 |
| [baseline/v0.1.91-audit/baseline.md](baseline/v0.1.91-audit/baseline.md) | **v0.1.91 审计基线**：打薄后状态快照（ime.dll 0.71 MB、内存 10.89 MB、exam 284/289），作为后续版本回归对照 | ✅ 基准 |
| [RELEASE-NOTES-v0.1.70-to-v0.1.96.md](RELEASE-NOTES-v0.1.70-to-v0.1.96.md) | **对外发布说明（v0.1.70 → v0.1.96）**：面向用户的阶段性宣传与更新亮点总结 | ✅ |
| [CHANGELOG](CHANGELOG) | 版本变更记录 | ✅ |
| [index.html](index.html) | 可视化文档仪表盘 | ✅ |

## 质量工具

| 工具 | 说明 | 用法 |
|------|------|------|
| 输入法考试 | 分级考试：正向/反向/来源/多字词/总数/窗宽断言，L1-L5 通过率矩阵 | `cargo run --release -p runtime --example exam -- --cases tools/eval/exam-cases.tsv`（用例：[tools/eval/exam-cases.tsv](../tools/eval/exam-cases.tsv)；规范 [SPEC](modules/exam/SPEC.md)；报告 [REPORT](modules/exam/REPORT.md)；修复记录 [FIX-A2-SCAN](modules/exam/FIX-A2-SCAN.md)、[FIX-COMBO-SHORT](modules/exam/FIX-COMBO-SHORT.md)） |
| 语料反演评测 | 500 句盲测集 + 手误注入 + 真实文章逐词反演（Top-1/KSPC 与 95% CI 门禁） | `cargo run --release -p corpus_invert -- --baseline tools/baseline/2026-12/corpus_invert.json`（语料：[tools/eval/sentence-blind-500.tsv](../tools/eval/sentence-blind-500.tsv)、[tools/eval/article-real-2026-11-19.json](../tools/eval/article-real-2026-11-19.json)；样例 [article-sample.json](../tools/eval/article-sample.json)；说明 [ARTICLE-MODE](modules/exam/ARTICLE-MODE.md)） |
| 整句漏斗与上下文配对评测 | 分域 Top-1/3/5/Oracle@N/1-CER 漏斗 + 有无上文 McNemar 精确配对检验 | `cargo run --release -p runtime --example sentence_eval -- --file tools/eval/sentence-blind-500.tsv`；上下文集生成 `python tools/eval/build_context_cases.py` + `--paired`（规范 [SPEC](modules/lm-eval/SPEC.md)；基线 [20261208-baseline](modules/lm-eval/reports/20261208-baseline.md)） |
| 延迟与内存探针 | 单键峰值延迟与私有内存基线采集 | `cargo run --release -p runtime --example lat_probe`（配合 `python tools/baseline/collect_baseline.py`） |
| 容器探针 | AppContainer 内词库可达性与加载状态码 | `tmp/probe-appcontainer.cpp` |

## 变更日志

| 文件 | 日期 |
|------|------|
| [changelogs/CHANGELOG_2026-12-26.md](changelogs/CHANGELOG_2026-12-26.md) | 2026-12-26 切回微软输入法进入非常规模式（P0-2 回归）：OnChange 延迟同步消息兜底 + lastWritten 登记补齐 + 无快照清空恢复 + STEP6 切换回归测试 |
| [changelogs/CHANGELOG_2026-12-18.md](changelogs/CHANGELOG_2026-12-18.md) | 2026-12-18 微软输入法卡死真因修正（微软拼音 UDP 临时文件耗尽）+ CapsLock/Shift 字母直出大写（`KeyIntent::CommitChar`） |
| [changelogs/CHANGELOG_2026-12-17.md](changelogs/CHANGELOG_2026-12-17.md) | 2026-12-17 切换输入法卡死（OnChange 隔离）、组词选字一致性与游戏内数字修复、数字后小数点保半角 |
| [changelogs/CHANGELOG_2026-12-14.md](changelogs/CHANGELOG_2026-12-14.md) | 2026-12-14 F5 标点语义下沉 + 审计修复 + F8 门禁升级·协议收口与全量发布矩阵（2026-12-15 补记） |
| [changelogs/CHANGELOG_2026-12-13.md](changelogs/CHANGELOG_2026-12-13.md) | 2026-12-13 全平台修复 §零 + F0–F3 + F4a/F4b：α 完备性门禁、IPC 版本 6、数字选词意图修正、翻页进组词归位、digit_slots 接线、StepEvent 能力 + intent 驱动（提交 `df07310`…`face4a7`/`0a65fc5`/`0dfbd3f`） |
| [changelogs/CHANGELOG_2026-12-05.md](changelogs/CHANGELOG_2026-12-05.md) | 2026-12-05 C++ 单文件行数棘轮清账：taishen_server 2523→813、settings_window 1820→782、imm32_ime 1461→957，棘轮表移除 |
| [changelogs/CHANGELOG_2026-11-27.md](changelogs/CHANGELOG_2026-11-27.md) | 2026-11-27 v0.1.96 自动组词退场 + 整句分差剪枝（M1–M4）及后续候选六项整改（2 字母纯英文、2 音节 OOV 净屏、简拼词序校准、英文长前缀补全、全简混热词统一学习、`1.23.6. 6.2` 数字标点稳定性，提交 `688a4b4`） |
| [changelogs/CHANGELOG_2026-11-16.md](changelogs/CHANGELOG_2026-11-16.md) | 2026-11-16 长句整句解码（词图 Viterbi + 束搜索）+ 同日审计修复 |
| [changelogs/CHANGELOG_2026-11-15.md](changelogs/CHANGELOG_2026-11-15.md) | 2026-11-15 纠错漏打字母 + 组词候选重写 + 组合串收敛 + bigram 加载优化 |
| [changelogs/CHANGELOG_2026-10-31.md](changelogs/CHANGELOG_2026-10-31.md) | 2026-10-31 引擎审计优化 A/B/C/D 四批（去重/分区/来源表/分发表/参数外置/词库路径收敛） |
| [changelogs/CHANGELOG_2026-08-13.md](changelogs/CHANGELOG_2026-08-13.md) | 2026-08-13 V0.5.13 音节可视化 + 部署期 .bin 预生成 + V0.5.14 用户词持久化 |
| [changelogs/CHANGELOG_2026-08-10.md](changelogs/CHANGELOG_2026-08-10.md) | 2026-08-10 V0.5.7 候选全量体检优化 |
| [changelogs/CHANGELOG_2026-08-09.md](changelogs/CHANGELOG_2026-08-09.md) | 2026-08-09 候选排序重构 + 词库补词 |
| [changelogs/CHANGELOG_2026-08-08.md](changelogs/CHANGELOG_2026-08-08.md) | 2026-08-08 输入法构建部署 + 全屏场景调研 |
| [changelogs/CHANGELOG_2026-08-05.md](changelogs/CHANGELOG_2026-08-05.md) | 2026-08-05 V0.3.x 候选逻辑重构 + 平台层 10 项修复 |
| [changelogs/CHANGELOG_2026-07-28.md](changelogs/CHANGELOG_2026-07-28.md) | 2026-07-28 项目初始化 |

## Bug 记录

| 文件 | 日期 |
|------|------|
| [bugs/BUG_2026-12-26.md](bugs/BUG_2026-12-26.md) | 2026-12-26 切回微软输入法进入非常规模式（P0-2 / `accb077` 回归）：12-17 OnChange 去回写后 pending 同步在切换路径无落地点（无按键/无焦点回调），OPENCLOSE/CONVERSION 失配残留；`WriteCompartmentInt` 值相等未记 lastWritten 导致 Deactivate 跳过恢复；首次激活无快照不恢复。修：PostMessage 延迟同步 + lastWritten 补齐 + 无快照清回 VT_EMPTY + STEP6 回归测试 |
| [bugs/BUG_2026-12-25.md](bugs/BUG_2026-12-25.md) | 2026-12-25 四项：多音节组词翻页首字截断与单字容量截断回归（`youqianjishen`/`fule`/`ji`）、双拼自学习写入原始键码、双拼组词丢失音节边界 `'`、`in_compose` 状态机光标/删除/定字不变量缺口；补齐 5 条端到端回归 + 2 条属性测试并固化宪法红线 |
| [bugs/BUG_2026-12-18.md](bugs/BUG_2026-12-18.md) | 2026-12-18 两项：微软输入法切换卡死真因（微软拼音 UDP 临时文件占满 65535 个槽位空转，非泰深 TSF 代码）；中文模式 CapsLock/Shift 字母未直出大写（新增 `KeyIntent::CommitChar` 恢复 V0.5.10 / B-20 口径） |
| [bugs/BUG_2026-12-17.md](bugs/BUG_2026-12-17.md) | 2026-12-17 三项：微软→泰深→微软切换后 ctfmon 空转卡死（OnChange 内回写 Compartment/刷新语言栏重入）；组词翻页选字与候选屏不一致（冻结文本重解析 top1 + 组词首位单字规则退化）；WOW 上屏附带候选序号（同组词首位退化致数字透传） |
| [bugs/BUG_2026-12-05.md](bugs/BUG_2026-12-05.md) | 2026-12-05 两项：纯声母 `zhrmghg` 7 字词不可达（词库固定条目规避，根因未修）+ C++ 行数棘轮滞后致架构边界检查失败（三文件拆分达标，棘轮表移除） |
| [bugs/BUG_2026-12-04_candidate_window_stale_caret_on_page_switch.md](bugs/BUG_2026-12-04_candidate_window_stale_caret_on_page_switch.md) | 2026-12-04 切页面首键候选窗闪在旧输入框位置：TSF 切页面返回旧 selection 矩形（成功但过期），最终用 UIA 焦点元素矩形判定输入框身份 + 服务端短暂按住解决（`f91ab2f`…`2863503`） |
| [bugs/BUG_2026-12-01_sentence_abbrev_correction_and_ime_state.md](bugs/BUG_2026-12-01_sentence_abbrev_correction_and_ime_state.md) | 2026-12-01 整句混拼伪段跨字数（`zhishaowozhjuhuaquanbushi` 次选「安全不是」）、跨 IME compartment 回写、补全候选占位、小数后标点规则、多音字纠错机制（有界生成 + LM 裁决 + 保护层） |
| [bugs/BUG_2026-11-27_candidate_ranking_learning_and_digit_punct.md](bugs/BUG_2026-11-27_candidate_ranking_learning_and_digit_punct.md) | 2026-11-27 候选细节六项优化：2 字母英文（`ok`/`on`/`of`）、2 音节 OOV 净屏（`niye`）、简拼词序校准（`zhx`/`zhs`）、英文长前缀补全（`relea`/`succe`）、全简混学习（`ds`/`shh`/`shurf`）及数字半角标点 `1.23.6. 6.2` 原子提交（`688a4b4`） |
| [bugs/BUG_2026-11-27_compose_sentence_crowding.md](bugs/BUG_2026-11-27_compose_sentence_crowding.md) | 2026-11-27 自动组词/整句拼凑挤占候选窗：6 探针实测 + M1–M4 调优（精确词首屏整句 86.8%→4.2%、STITCHED 清零、500 句提速 31.8%） |
| [bugs/BUG_2026-11-22_user_freq_ranking.md](bugs/BUG_2026-11-22_user_freq_ranking.md) | 2026-11-22 用户学习频次未进入排序权重 — 判据与实测分析报告 |
| [bugs/DICT-GAP-2026-11-19.md](bugs/DICT-GAP-2026-11-19.md) | 2026-11-19 词库缺口补齐 13 词 + 日期简码不再独占候选池（article_exam miss 7→3，exam 248/291） |
| [bugs/DICT-DROP-2026-11-19.md](bugs/DICT-DROP-2026-11-19.md) | 2026-11-19 第二批审计落地：删字 1128 条 + 删候选 5599 词（软降权，保护 11 条真用字 + 4 条合法干支） |
| [bugs/BUG_2026-11-17.md](bugs/BUG_2026-11-17.md) | 2026-11-17 QQ 内切换输入法崩溃（宿主自带旧版 MSVCP140 → 改静态 CRT，四产物零动态 CRT 依赖） |
| [bugs/BUG_2026-11-16.md](bugs/BUG_2026-11-16.md) | 2026-11-16 houxuan 首候选被邻键纠错抢占（已修）+ 组词/vhyang 混合输入两项遗留 |
| [bugs/BUG_2026-11-15.md](bugs/BUG_2026-11-15.md) | 2026-11-15 组词链路多根因（组合串散装 / 有状态 FFI 读两遍 / 组词候选只有两头） |
| [bugs/BUG_2026-11-09.md](bugs/BUG_2026-11-09.md) | 2026-11-09 候选与组合问题 |
| [bugs/BUG_2026-10-31.md](bugs/BUG_2026-10-31.md) | 2026-10-31 IMM32 系统级注册导致 winlogon 崩溃、微软账户无限登录循环（P0） |
| [bugs/BUG_2026-10-30.md](bugs/BUG_2026-10-30.md) | 2026-10-30 当日实测问题 |
| [bugs/BUG_2026-10-29.md](bugs/BUG_2026-10-29.md) | 2026-10-29 当日实测问题 |
| [bugs/BUG_2026-08-09.md](bugs/BUG_2026-08-09.md) | 2026-08-09 测试挂起（.bin 缺失）+ zhonggou 纠错丢失（双根因）+ radical 并行 flaky |
| [bugs/BUG_2026-08-08.md](bugs/BUG_2026-08-08.md) | 2026-08-08 中文模式无组合打不出标点（提交链路） |
| [bugs/BUG_2026-08-02.md](bugs/BUG_2026-08-02.md) | 2026-08-02 TSF IME 四大根因（候选窗/退格/英文直出/光标跟随） |
| [bugs/BUG_2026-07-28.md](bugs/BUG_2026-07-28.md) | 2026-07-28 项目初始化期 |

## 参考资料

| 文件 | 日期 |
|------|------|
| [reference/RESEARCH_2026-07-28.md](reference/RESEARCH_2026-07-28.md) | 2026-07-28 竞品调研报告 |
| [reference/RESEARCH_2026-08-04-app-options.md](reference/RESEARCH_2026-08-04-app-options.md) | 2026-08-04 主流输入法跨程序使用设计调研 |
| [reference/RESEARCH_2026-08-08-ime-benchmark.md](reference/RESEARCH_2026-08-08-ime-benchmark.md) | 2026-08-08 五大输入法功能与选词逻辑对标 |
| [reference/symbol-quickref.md](reference/symbol-quickref.md) | 2026-08-08 特殊符号速查表（v+数字 / v+分类码 双模式 + 短码） |
| [reference/build-deploy.md](reference/build-deploy.md) | 2026-08-08 taishen_ime.dll 构建与部署手册（VS2022 BuildTools + CMake + regsvr32） |
| [reference/candidate-ranking-logic.md](reference/candidate-ranking-logic.md) | 候选排序逻辑全景（2026-11-16 修订：现行装配顺序 + 三分区 + 整句插入，B-22/23/24 根因保留） |
| [reference/settings-schema.md](reference/settings-schema.md) | 设置项单一真源 Schema 清单（由 `xtask codegen` 从 `crates/schema/settings.toml` 自动生成） |
| [reference/settings-migration.md](reference/settings-migration.md) | 旧 `config.ini` / macOS `NSUserDefaults` → `settings.toml` 逐键迁移与兼容对照表（含 `voice_vad_*` 单位变更） |
| [reference/](reference/) | 资料目录 |

## 会话交接

| 目录 | 说明 |
|------|------|
| [handoff/](handoff/) | 会话交接文件（用户手动触发） |

## 模块设计手册

| Root | 手册 | 状态 |
|------|------|------|
| #1 数据模型与持久化 | [modules/data-persistence/SPEC.md](modules/data-persistence/SPEC.md) | ✅ SPEC 已编写 |
| #2 业务领域层 | `modules/pinyin-engine` | ⏳ 待编写 |
| #3 接口层 | [modules/interface-layer/SPEC.md](modules/interface-layer/SPEC.md) | ✅ SPEC 已编写 |
| #4 状态管理 | `modules/state-machine` | ⏳ 待编写 |
| #2 业务领域层·中英切换 | [modules/ascii-mode/SPEC.md](modules/ascii-mode/SPEC.md) | ✅ SPEC 已编写 |
| #6 安全边界 | `modules/security` | ⏳ 待编写 |
| #7 配置系统 | [modules/config-system/SPEC.md](modules/config-system/SPEC.md) | ✅ SPEC 已编写 |
| #7 配置系统·设置 UI | [modules/settings-ui/SPEC.md](modules/settings-ui/SPEC.md) | ✅ SPEC 已编写 |
| #8 呈现层·自绘 UI 与候选窗 | [modules/presentation/SPEC.md](modules/presentation/SPEC.md) | ✅ 2026-11-16 修订 |
| #8 呈现层·窗体系统 | [modules/ui-framework/SPEC.md](modules/ui-framework/SPEC.md) | ✅ SPEC 已编写 |
| #8 呈现层·视觉现代化 | [modules/ui-framework/SPEC-modern-minimal.md](modules/ui-framework/SPEC-modern-minimal.md) | ✅ SPEC 已编写 |
| #9 可观测性 | `modules/observability` | ⏳ 待编写 |
| #10 可靠性 | [modules/reliability/SPEC.md](modules/reliability/SPEC.md) | ✅ SPEC 已编写 |
| #11 性能 | `modules/performance` | ⏳ 待编写 |
| #12 生命周期 | [modules/lifecycle/SPEC.md](modules/lifecycle/SPEC.md) | ✅ SPEC 已编写 |
| #3 #8 · 组合区与上屏 | [modules/composition/SPEC.md](modules/composition/SPEC.md) | ✅ 2026-11-16 修订（组词/分段属性/UIElement） |
| #2 #3 #7 #8 · 语音输入 | [modules/voice-input/SPEC.md](modules/voice-input/SPEC.md) | ✅ SPEC 已编写 |
| #3 #8 · IMM32 兼容层（老游戏/老应用） | [modules/imm32-layer/SPEC.md](modules/imm32-layer/SPEC.md) | ✅ SPEC 已编写 |
| #3 #12 · 引擎进程隔离与 AppContainer | [modules/engine-process-isolation/DESIGN.md](modules/engine-process-isolation/DESIGN.md) | 📐 历史复盘（阶段划分已由 [ARCHITECT-V4.md](ARCHITECT-V4.md) 取代；**D1 异步编辑会话 + D2 `taishen_server.exe` 候选窗外移 + AC/LPAC ACL 已于 0.1.77 落地**） |
| #3 #8 · IMM32 候选数据接口 + 全屏降级 | [modules/imm32-candidate-data/SPEC.md](modules/imm32-candidate-data/SPEC.md) | 📋 设计完成，待在场实测 |
| #2 · **候选体系总设计（候选排序唯一总纲）** | [modules/candidate-ranking/DESIGN.md](modules/candidate-ranking/DESIGN.md) | ✅ 2026-11-17（分层/字数分层/五维排序键/学习/搭配） |
| #2 #4 · 智能联想（前文参与候选排序） | [modules/context-assoc/SPEC.md](modules/context-assoc/SPEC.md) | ✅ 2026-11-16（bigram 接入主排序 + 加载优化） |
| #2 · 前缀补全（Completion）实现记录 | [modules/candidate-ranking/COMPLETION-IMPL.md](modules/candidate-ranking/COMPLETION-IMPL.md) | ✅ 2026-11-17（只差一个音节 4.8% → 37.8%） |
| #2 · **候选排序重构设计 v2（Match 模型 + RankKey 十元组）** | [modules/candidate-ranking/DESIGN-V2-RANKING-REFACTOR.md](modules/candidate-ranking/DESIGN-V2-RANKING-REFACTOR.md) | 📐 设计稿 2026-11-21（**未实施**；Evidence→Reduction→Decision 三层，四阶段迁移）；实施后替代 DESIGN.md 的排序章节 |
| #2 · 整句解码（长输入） | [modules/sentence-decode/SPEC.md](modules/sentence-decode/SPEC.md) | ✅ 新增 2026-11-16（Viterbi + 束搜索） |
| #1 #3 · 输入历史 + AI 事后总结 | [modules/input-history/SPEC.md](modules/input-history/SPEC.md) | ✅ SPEC 已编写（V0.7，泰深侧清单见第六节） |
| #2 · 笔形辅码（智能ABC 音形） | [modules/shape-aux-code/VERIFY.md](modules/shape-aux-code/VERIFY.md) | ⏸ 数据层验证完成（98.8%），暂不实现（2026-10-31 决策） |
| #2 · 排序参数外置 | [modules/ENGINE-TUNING.md](modules/ENGINE-TUNING.md) | ✅ 已实现（tuning.json，2026-10-31） |
| #2 · 引擎审计与优化方案 | [modules/ENGINE-AUDIT-20261031.md](modules/ENGINE-AUDIT-20261031.md) | ✅ 审计完成，A/B 批已落地 |
| #2 · 引擎层重构独立复审 | [modules/AUDIT-REVIEW-20261031.md](modules/AUDIT-REVIEW-20261031.md) | ✅ 已闭环（2 P1 + 8 P2 全部修复） |
| #4 · 宿主侧冻结解释器 ISA v1 | [modules/interp/ISA-v1.md](modules/interp/ISA-v1.md) | 📐 S0.5-1 草案（静态推演通过，真实 `compiler` 试编验证待 S0.5-2/S0.5-3） |
| #4 · α 完备性清单（平台可见状态权威清单） | [modules/classify/ALPHA.md](modules/classify/ALPHA.md) | ✅ 2026-12-13 建立（FIX-PLAN §零；17 项 α + `check_alpha.py` 双向门禁） |

## 归档

| 文档 | 说明 |
|------|------|
| [archive/商业化对标与工程强化评估方案-2026-11-23-v2.0.md](archive/商业化对标与工程强化评估方案-2026-11-23-v2.0.md) | 评估方案 v2.0 原稿（五维评分体系、四阶段排期），已被 v3.0 取代 |
| [archive/商业化升级与工程强化实施计划书-2026-11-23-v1.0.md](archive/商业化升级与工程强化实施计划书-2026-11-23-v1.0.md) | 实施计划书 v1.0 原稿（按人日排期的 WP1.1–WP4.4），已被 v2.0 取代 |
| [archive/architecture-v1.md](archive/architecture-v1.md) | 第一版架构设计（方法论前），已归档 |
