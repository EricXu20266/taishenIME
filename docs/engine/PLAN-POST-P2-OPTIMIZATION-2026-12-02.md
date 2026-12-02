# 泰深输入法 — 后二期（Post-P2）质量与召回提升计划书

> **文档定位**：基于 `v0.1.98`（提交 `086c175`）真实代码现状与全量实测评估结果，针对自建神经 LM（`P2_D2`）上线后剩余的最大提分空间，制定可执行、可验证、严守门禁的下一阶段优化施工图。
> **基线快照（`v0.1.98` 实测）**：
> - `cargo test --lib`：**479/479 PASS**；`i686` Release：**0 errors, 0 warnings**；Python `tools/lm_train/test_tools.py`：**22/22 PASS**
> - `exam`：**283/290 (97.6%)**，已知缺陷 **11/11 (100.0%)**
> - `sentence-blind-500`（零配置默认态）：**Eng T1 = 74.2% (371/500)**，EngT3 = **82.8%**，Oracle = **83.0%**，1-CER = **95.0%**
> - `corpus_eval`：正例 **T1 72.9%**（多字 **76.0%**，`word/full` 多字 **98.3%**）；负例 **T1-OOV 1.5%** / **T5-OOV 2.3%**

---

## 一、现状归因（基于代码现实与错题池内外拆解）

通过拆解 `v0.1.98` 零配置实测错题与核对源码现状，当前剩余提分空间分布在三条清晰主线：

| 主线 | 当前实测 | 错题结构（池外 vs 池内） | 代码现实与根因 |
|---|---|---|---|
| **主线 A：`exam` 7 条边界项** | `283/290`（`L1 95/96`, `L3 11/13`, `L4 69/72`, `L5 59/60`） | 确定性单点用例 | 全部为既有排序/词频/模糊音边界，不依赖重训 LM |
| **主线 B：`tech_dev` 技术语域** | `Eng T1 45.7%`（`32/70`），`DecTop-16 61.4%` | **池外 27 句 (71%)** + 池内 11 句 (29%) | `lm_ours.bin`（`lccc+c4`）缺技术语域搭配，导致 `复现/索引/线程/单测/堆栈/转储` 等在 `sentence.rs` 粗排阶段直接被 `BEAM_WIDTH=12` 剪掉；池内如 `超时/重试`、`测试用例`、`瓶颈` 缺技术语域先验 |
| **主线 C：`homophone_de` 与 P3 精排** | `Eng T1 66.7%`（`40/60`），`DecTop-16 76.7%` | 池外 14 句 + 池内失误（以「动+得+补语」为主） | **代码实证**：`engine/src/sentence.rs:1529-1585` (`prune_at`) **已实现**高冲突同音簇（`在/再`、`的/得/地`、`他/她/它`、`做/作/坐`、`那/哪`）双轨束剪枝（`CONFLICT_RESERVE_SLOTS=2`）。池外错题主因是 `de` 被前字吸收成错词（如 `雨下得→余下的`）或句内其他词落选；池内错题集中于「穿得/唱得/训练得/晒得/开得」被 `的` 压过 |

> **关键约束**：
> 1. 严守 `taishenIME.md` 词库边界——所有词频/常用词修改在 `taishen-dict` 的 `curate/` 完成并经 `sync_to_ime.py` 单向同步，禁止手改 `resources/common_dict.txt`。
> 2. 严守排序与生成分离原则——排序问题不动生成；任何阈值改动必须附 `corpus_eval` 正例 vs 负例（`T1-OOV` / `T5-OOV`）实测对比。
> 3. 严守许可隔离与性能硬预算——发行权重与粗排语料禁入 `CC-BY-SA-4.0`（Wiki）；`neural_lm.bin` 保持 `≤ 6.0 MB`、`p50 ≤ 1.5 ms / p99 ≤ 3.5 ms`、私密内存增量 `≤ 16.0 MB`。

---

## 二、分阶段实施计划

### 阶段一（W1）：清零可确定修复的 `exam` 边界项（纯工程 + 词库）

**目标**：在不伤害 `corpus_eval` 负例 `T1-OOV ≤ 1.5%` 的前提下，将 `exam` 从 `283/290` 推进至 `≥ 287/290`。

| 编号 | 用例与现状 | 涉及代码 / 词库位置 | 改造动作 | 风险与护栏 |
|---|---|---|---|---|
| **E-1** | `zhonghuarenmingongheguo`：`中华人民共和国`（Dictionary）排 `#8`，被 `中华`(#1) 与单字(#2–#7) 挤后 | `engine/src/lib.rs`（精确词全输入覆盖排序区，核对 `reason::EXACT_PINYIN` 与 `tier::EXACT`） | 核查 7 音节全拼精确词在 `lib.rs` 排序链中为何掉到单字之后，确保完全覆盖输入的词库整词优先于前缀截断词与单字 | 仅调整完全匹配整词相对前缀截断词的序位，不动生成 |
| **E-2** | `xswl`：`吓死我了`(#1) 压过 `笑死我了`(#2) | `taishen-dict`（`curate/common_dict.txt` 或 `boost.yaml`）→ `sync_to_ime.py` → `build_index.exe` | 在词库源提升 `笑死我了` 相对 `吓死我了` 的优先级并同步重建 `system_dict.db.bin` | 走 `verify_build.py` + `verify_resources.py` + `verify_common_dict.py` 全链校验 |
| **E-3** | `nihaoshj`（`你好世界` 未进前 9）、`dianjishiyong`（缺 `电机使用`）、`zongguo`（`中国` 排 #3）、`nihaoa`（缺 `鸟氨酸`）、`nihao @no_src=Fuzzy`（#4 出现 `利好(Fuzzy)`） | `engine/src/lib.rs`（`Source::Fuzzy` / `Source::Correction` 准入与排序区）、`engine/src/fuzzy.rs` | 逐条归因：优先处理 `nihao @no_src=Fuzzy`（高确信精确词 `你好` 存在时收紧 `Fuzzy` 侵入前 4 槽）与 `zongguo`（`中国人民` 压过 `中国` 的长短词序）；若某条修复导致 `T1-OOV` 上升或 `word/mixed` 退化，记录负面实验并保持现状 | 每项改动必须跑 `exam` + `corpus_eval` 双验证 |

**阶段一验收门禁**：
- `cargo test --lib` 全绿 + `i686` Release 零告警
- `exam ≥ 287/290`，已知缺陷 `11/11`
- `corpus_eval` 正例 `word/full` 多字 `≥ 98.3%`，负例 `T1-OOV ≤ 1.5%` / `T5-OOV ≤ 2.3%`

---

### 阶段二（W2）：突破 `tech_dev` 粗排召回瓶颈（多域粗排 `B2_multi_tech` + 词库补齐）

**目标**：解决 `tech_dev` 71% 错题掉出粗排池的问题，将 `tech_dev DecTop-16` 从 `61.4%` 拉升至 `≥ 75%`，带动 `sentence-blind-500` 总 `Eng T1` 突破 `76.5%+`。

1. **词库侧基线排查（`taishen-dict`）**
   - 对 `sentence-blind-500` 与 `dev-2000` 中 `tech_dev` 池外错题的缺失词块（如 `复现`、`单测`、`转储`、`堆栈`、`压测`、`回滚`、`兜底`、`幂等`、`熔断` 等）做一次 `system_dict.db` / `domains.db` 命中率扫描。
   - 若属于词库缺失或词频过低，在 `taishen-dict/curate/` 补录并同步重建 `system_dict.db.bin`（严禁混入 `exam`/`blind` 整句，仅补通用研发词条）。
2. **合规技术语域语料采集与清洗（`tools/lm_train/clean_corpus.py`）**
   - 仅采用无传染性开源许可（MIT / Apache-2.0 / ODC-BY / BSD）的中文技术语料（开源项目文档、技术教程、代码注释与技术问答），严禁 `CC-BY-SA-4.0`。
   - 复用 `clean_corpus.py` 与 `Decontaminator` 执行四重零泄露去污染（对 `sentence-blind-500`、`dev-2000`、`blind-2000`、`exam` 全量 6-gram + 短句黑名单零碰撞校验）。
3. **重建多域粗排容器 `B2_multi_tech`（`tools/lm_train/build_ngram.py`）**
   - 在 780 万边预算内（与现网 `lm_ours.bin` `33.07 MB` 持平）做配比消融（如 `lccc + c4 + tech` 权重扫 `tech ∈ {0.10, 0.15, 0.20}`）。
   - 通过 `TAISHEN_LM_FILE` fail-closed 开关在 **固定现网 `P2_D2` 神经 LM** 的前提下，直接对比 `B2_multi` vs `B2_multi_tech` 在 `dev-2000` 与 `sentence-blind-500` 的全 8 域指标。

**阶段二验收门禁**：
- `verify_lm_container.exe` 通过，体积与加载耗时不劣于现网 `lm_ours.bin`
- `tech_dev` `DecTop-16 ≥ 75%`、`Eng T1 ≥ 58%`（较当前 `45.7%` 净增 `≥ +12pp`）
- `daily_chat`、`work_office`、`homophone_de`、`homophone_zai` 均无显著退化（McNemar $p \ge 0.05$ 或净正）
- `dev-2000` 整体 `Eng T1` 较 `51.5%` 净正且统计显著

---

### 阶段三（W3）：`P3` 判别式微调与 `homophone_de` 深化（零延迟/零体积增量）

**目标**：在阶段二的新粗排 `B2_multi_tech` 之上，联合提升 `tech_dev` 池内排序与 `homophone_de`（「动 + 得 + 程度补语」）准确率，保持 `TSNL0001` 模型体积（`5.468 MB`）与推理延迟（`p50 < 0.5 ms`）零增量。

1. **重建难负例池（`engine/examples/dump_disc_pool.rs`）**
   - 切换至阶段二胜出的 `B2_multi_tech` 粗排容器，从合规 `lccc + c4 + tech` 重新挖掘并导出 Top-16 可达难负例池（延续四重零泄露去污染与独立复核）。
   - 专项配额强化：
     - `tech_dev` 难负例（重点覆盖 `超时/超市`、`重试/充实`、`用例/用力`、`瓶颈/平静` 等同音技术词）；
     - `homophone_de` 难负例（重点覆盖「动词/形容词 + `得` + 程度副词/补语」构式）。
2. **复用 `P2_D2` 冠军配方微调（`tools/lm_train/train_disc.py`）**
   - 热启动一期 `E5` 或二期 `P2_D2` 检查点，沿用已验证的 `lr=2e-5`、CE 锚定正则与 `val_ppl` 漂移护栏；
   - 导出 `hybrid`（`emb_fp16 + blk_i8_g32`）`TSNL0001` 容器，严格验收 FP32 vs `hybrid` 精度差 `≤ 0.2pp`。
3. **严格地板复核与端到端封板**
   - 复核 `engine/src/tuning.rs` 的 `neural_sentence_lm_floor`（当前 `-13.2`），确保短混拼单测（如 `shurus -> 输入时`）与负例 `T1-OOV` 保持平衡。
   - 全量回归：`cargo test --lib`、`i686` Release、`exam`、`sentence-blind-500`、`dev-2000`、`corpus_eval`、`bench_neural_lm`（延迟与内存硬预算）。
   - 升级 `engine/Cargo.toml` 版本号 → `package.ps1` 全签打包 → `install/install_latest.ps1` 本机原子部署（严守 `AGENTS.md` 隔离桌面清理规程）。

**阶段三验收门禁**：
- `sentence-blind-500` 零配置 `Eng T1 ≥ 77.0%`（相对 `v0.1.98` `74.2%` 再增 `≥ +2.8pp`）
- `dev-2000` `Eng T1 ≥ 54.0%`（相对 `v0.1.98` `51.5%` 再增 `≥ +2.5pp`），8 个分域无退化
- `§8.1` 四项性能硬预算全绿（体积 `≤ 6.0 MB`、`p50 ≤ 1.5 ms`、`p99 ≤ 3.5 ms`、私有内存增量 `≤ 16.0 MB`）

---

## 三、执行节奏与回退保障

- **独立可交付**：W1、W2、W3 三个阶段彼此解耦，每完成一个阶段即可独立发版验收；若 W2 某配比未达预期，可通过 `TAISHEN_LM_FILE` 零成本回退 `B2_multi`。
- **文档与台账同步**：每完成一个阶段门，同步更新 [LM-DELIVERY-TRACKER.md](LM-DELIVERY-TRACKER.md) 交付总账与 `docs/CHANGELOG`，遵循公共仓库脱敏红线（不入库绝对路径、私密库与中间数据）。
