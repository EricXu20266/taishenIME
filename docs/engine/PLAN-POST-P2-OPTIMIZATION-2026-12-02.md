# 泰深输入法 — 后二期（Post-P2）全项目质量、召回与商业化对标升级计划书（v2.0）

> **文档定位**：基于 `v0.1.98`（提交 `890c192`）全项目端到端实测体检与主流商业输入法（微软拼音、谷歌/Gboard、搜狗、QQ、微信输入法、雾凇拼音）10 维度对标结果，对初版（v1.0）三阶段计划做系统升级，形成覆盖 **P0 工程红灯清零 → P1 核心输入与模型双轨突破 → P2 商业化体验深化 → P3 生态闭环** 的完整施工图。  
> **版本演进**：v1.0（2026-12-02 初版，聚焦 `exam` + `tech_dev` + `P3`）→ **v2.0（2026-12-02 升级，纳入全量测试红灯清零、严格地板/先验偏移纠偏、双拼/上下文/纠错结构性补齐、许可合规与安装包瘦身）**。

---

## 一、`v0.1.98` 全量基线快照与已拍板决策

### 1.1 基线实测总览（`v0.1.98` @ `890c192`）

| 维度 | 实测指标 | 对比 / 门禁状态 |
|---|---|---|
| **架构与产物** | `taishen_ime.dll` **`0.73 MB`**（`-90.2%`），`taishen_ime_x86.dll` **`0.62 MB`**（`-90.0%`），`taishen_engine.dll` **`4.59 MB`**，0 引擎/D2D/HTTP 依赖 | ✅ V4 薄 DLL 达标 |
| **性能与内存** | 引擎峰值私密内存 **`19.57 MB`**（较 `v0.1.90` `-50.7%`）；神经 LM 增量打字 **`p50=0.513 ms / p99=1.578 ms`**（LRU 命中率 `78.8%`，体积 `5.468 MB`，堆 `3.26 MB`）；双进程确定性哈希 `ac5584295418d9e2` 一致 | ✅ 全面优于 §8.1 预算；⚠️ 桌面常驻 `taishen_server.exe` `89.0 MB`、非完整音节毛刺 `zhongg 8.82 ms` 待优化 |
| **核心质量** | `exam` **`283/290 (97.6%)`**（已知缺陷 `11/11`）；`sentence-blind-500` **`74.2%`**（1-CER `95.0%`，`DecT16 85.2%`）；`dev-2000` **`51.5%`**（默认严格态 1-CER `88.6%` vs 纯排序 `89.2%`，`DecT16 62.5%`）；`long150 L0` **`84.0% Top-1 / 98.8% 1-CER`**（领先 `rime-ice` 32pp）；`corpus_eval` 正例 `72.9%`（`word/full` 多字 `98.3%`）、负例 `T1-OOV 1.5% / T5-OOV 2.3%`；多音字误读独立词 `Top-10 94.5% / 0.00% FP` | ✅ 离线长全拼已达商业离线第一梯队；❌ 见下方 7 项核心短板 |
| **工程与 CI 门禁** | `--lib` `479/479` PASS、Python `22/22` PASS、C++ 无管道单测 `10/10` PASS（含 Q4.1 热重绘 `0.664 ms/帧`）；**但 `cargo fmt`、`clippy -D warnings`（`neural_lm.rs` 21 错）、`check-structure.ps1`（`taishen_server.cpp` 2052>1744，`imm32_ime.cpp` 1461>1438）、3 项 Rust 集成测试（`candidate_quality_20261126` / `sentence_conditional` / `traditional_mode`）为红** | ❌ **P0 必须先清零** |

### 1.2 三项关键路线决策（已拍板）

1. **先做 P0 质量封板，再启 P1 双轨**：禁止在 CI 红灯、3 项集成测试失败、严格地板误杀长句的基线上直接重训模型或发版；先落地 P0 清零全部确定性红灯与低成本高收益缺陷。
2. **安装包瘦身与许可合规分步执行**：
   - **P0 立即移除 `51.44 MB` 废弃旧 LM**（`lm_cache.bin` / `lm_data.bin` / `lm_words.json`，同时保留升级/卸载清理语句以净化存量安装目录），并补齐 `install/install.nsi` 缺失的 `polyphone_misread.txt` AppContainer `icacls` 与卸载删除。
   - **P0 保留原始 SQLite `.db`（`81.60 MB`）**：源码核验确认 `taishen_server.cpp` 与 `settings_dict_tab.cpp` 启动与设置页仍显式探测 `system_dict.db` / `bigram.db` 存在性；下线原始 `.db` 改为纯 `.db.bin` 启动列入 **P2-3**，重构探测与降级链路后再执行。
   - **U 模式拆字表严守 MIT 许可红线**：核验上游 `mirtlecn/rime-radical-pinyin`（`resources/rime_ice/radical_pinyin.dict.yaml`）为 **GPL-3.0 / CC-BY-SA-4.0**，**禁止随 MIT 发行安装包捆绑**；列入 **P2-4** 由 `taishen-dict` 基于 Unicode-IDS / Unihan 洁净室重建 MIT 兼容拆字表后再纳入正式打包。
3. **P1 采用「工程功能线（P1-A）先行、LM 迭代线（P1-B）紧随」节奏**：先打通零训练成本、体感立现的双拼整句、16 字跨句滚动上下文、整句在线学习与尾键纠错修复；同步准备合规研发/办公语料与去偏判别配方，随后交付 `B2_multi_tech` + 去偏版 `P3` 神经 LM，并在 `v0.2.0` 封板时首次解封 `blind-2000.tsv` 做无泄露终极盲测。

---

## 二、现状深度归因（代码现实 + 错题拆解 + 商业对标差距）

| 归因主线 | 当前实测 | 根因（代码/数据实证） | 商业输入法对标差距 |
|---|---|---|---|
| **主线 0：CI 红灯、严格地板误杀与领域/繁体 OOV 误伤** | 4 项 CI 红灯；`dev-2000` 19 条含专名正常全拼句坍缩为单/双字（`1-CER -0.6pp`）；`中华人民共和国` 跌至 `#8`、`panming→拚命` 落 `Foreign(6)` | 1. `lib.rs:4915-4919` `is_oov_candidate` 未豁免 `domains.db`（`layer==2`）与原生繁体词（`dict_freq==None`）；<br>2. `lib.rs:4924-4943` `neural_sentence_lm_floor=-13.2` 无差别压杀合法长全拼句；<br>3. `neural_lm.rs` 21 处 clippy、`windows-build.yml:80` 漏 `-NoUiAccess`、`ci-verify.yml:47` 编全量 53 examples | 商业 IME 对合法全拼长串永远保留整句候选与 curated 专名，不会退化为单字 |
| **主线 A：`exam` 边界项与脏内置短语** | `283/290`（`L3 11/13` 较 `v0.1.90` 退 2 题）；`article_exam` 简拼 `9/15` | `zhonghuarenmingongheguo` 系主线 0 领域词 OOV 误伤；`lib.rs:5401` 内置短语 `wd→文档` 抢占 `我的` 且 `gsz/zgs/wns` 键码拼错；`xswl`/`zongguo`/`nihao @no_src=Fuzzy` 为词频与模糊音边界 | 基础高频词与简拼优先级稳定性略逊于微软/搜狗 |
| **主线 B：粗排召回天花板（`tech_dev` + 零出度 + 3 句截断）** | `dev-2000` **77.4%** 错题池外、`blind-500` **57.4%** 池外；`tech_dev` `EngT1 45.7%`（`DecT16 61.4%`）；`lm_ours.bin` **55.6%** 零出度 | `lm_ours.bin`（`lccc+c4`）缺现代研发/职场搭配（甚至丢失 `今天→天气`），`复现/堆栈/超时重试/向量数据库` 被粗排 `BEAM=12` 剪掉；`GEN_SENTENCE_LIMIT=3` 硬截断 `#4–#16` 可达长句；`domain_heat` 只记录未接入 `span_prior_score_precomputed` | 搜狗/微信靠大词库+场景加权实现专业句高召回 |
| **主线 C：神经 LM 先验偏移与 `P3` 精排深化** | `他→她` 位居 `blind-500`（5×）、`dev-2000`（14×）、`long150`（3/6 池内错）全部三套基准**单字混淆 #1**；`的→得` 同步出现过矫 | `tools/lm_train/build_disc_dataset.py:55-59` 过采样 `她=0.35` vs `他=0.15`（2.33×）与 `得+地=0.70` vs `的=0.30`，叠加 `P2_D2` `hard_boost=1.3` 推偏中性无性别先验 | 微软/搜狗/微信在无线索语境均严格保默认「他」与定语「的」 |
| **主线 D：双拼/上下文/在线学习/纠错结构性断层** | 微软双拼 `jntmtqvhhc → ['jntmtqvhhc']`；商业探针手滑纠错仅 `4/12`；中英双向 `woshiPythonkaifa` 失效；`code_ident` T1-OOV `14.5%` | 1. `lib.rs:5427` 双拼绕过 `sentence`/`neural_lm`/`compose`/`correction`；<br>2. `lib.rs:2214` `!is_sentence` 阻断 `last_committed` 更新，浪费 16 字神经上下文，且 `lib.rs:2161` 整句不触发学习；<br>3. `correction.rs:102-143` `MAX_VARIANTS=24` 从左到右耗尽截断词尾错键（`jiucup` 漏纠）；<br>4. `lib.rs:1657` 仅支持单向 `[cn][En]` | 全部主流商业 IME 与 RIME 均具备完整双拼整句、滚动上下文、整句学习与全位置纠错 |
| **主线 E：中重度简拼、平台代码健康度与发布闭环** | `long150 L1 34% / L2 8%`、`dev abbrev:pure 1.1%`；`taishen_server.cpp` 2052 行；缺公信签名/自动更新/离线语音自托管 | 纯/混简拼束宽受限且缺音节格神经剪枝；C++ 核心文件超棘轮；无 SignPath/OV 证书与 `V0.2.7` 更新器；`V0.5.5-5.6` Whisper 自托管未落地；`V2.3` 17 项真机矩阵待签收 | 搜狗/微信在 L1/L2 混拼与开箱即用安装体验上领先 |

> **全局硬约束**：
> 1. **词库边界**：所有词频/常用词/新词改动一律在 `taishen-dict/curate/` 完成并经 `sync_to_ime.py` 单向同步，禁止手改 `resources/common_dict.txt`。
> 2. **排序与生成分离**：排序问题不动生成；任何阈值改动必须附 `corpus_eval` 正例 vs 负例（`T1-OOV` / `T5-OOV`）实测对照。
> 3. **许可隔离与性能预算**：发行权重、粗排语料与安装包禁入 `GPL-3.0` / `CC-BY-SA-4.0`；`neural_lm.bin` 保持 `≤ 6.0 MB`、`p50 ≤ 1.5 ms / p99 ≤ 3.5 ms`、私有内存增量 `≤ 16.0 MB`。
> 4. **盲测封存纪律**：`tmp/lm_g3_eval/final/blind-2000.tsv` 在 `v0.2.0` 最终验收前严禁触碰。

---

## 三、分阶段实施路线图（P0 → P3）

### 阶段 P0（✅ 已完成打包、本机部署与门禁验收 — `v0.1.99`）

> **P0 实测验收快照（`v0.1.99`，2026-12-02）**：`cargo fmt --check` ✅、`cargo clippy -- -D warnings` ✅（`neural_lm.rs` 21 错清零）、`i686` ✅、`cargo test --release --lib --tests` **479 单元 + 13/13 集成测试全绿**、Python **22/22** ✅；`exam` **`283 → 285/290 (98.3%)`**（`L1 96/96 = 100%`，`中华人民共和国` 与 `zongguo → 中国` 回归首位）；`sentence-blind-500` 默认严格态 `EngT3 82.8% → 83.0%`、`1-CER 95.0% → 95.2%`（`tech_dev 1-CER 87.8% → 89.4%`）；`corpus_eval` 正例多字 `76.0% → 76.1%`、负例 `T1-OOV 1.5% / T5-OOV 2.3%` 零恶化（`english_prefix` 降至 `0.7%/1.2%`）；NSIS 安装包 `TaishenIME-Setup-0.1.99.exe` 体积 **`135.13 MB → 99.78 MB`（`-26.2%`）**，五件套全签 `Valid` 并完成本机原子部署校验。

**目标**：全面修复 CI 红灯、消除 3 项集成测试失败、解决领域词/繁体词与长全拼句的严格模式误杀、移除废弃旧 LM 实现安装包瘦身，并推进 `exam ≥ 285/290`。

| 编号 | 工作项 | 落点文件 | 具体改造 |
|---|---|---|---|
| **P0-1** | **CI 全面转绿与提速** | `engine/src/neural_lm.rs`、`.github/workflows/ci-verify.yml`、`.github/workflows/windows-build.yml` | 1. 运行 `cargo fmt` 修复 6 文件格式；清理 `neural_lm.rs` 全部 21 处 clippy 错误（`.is_multiple_of()`、迭代器替代索引、折叠 `if`、修正 `LOG2_E` 与 `f32` 常量字面量精度）；<br>2. `ci-verify.yml:47` 改为 `cargo test --release --lib --tests`（避免 LTO 编译 53 个 examples）；<br>3. `windows-build.yml:80` 无 `SIGNPATH_ORG_ID` 时补传 `-NoUiAccess` |
| **P0-2** | **修复严格模式三连误杀 + 集成测试全绿** | `engine/src/lib.rs`、`engine/tests/sentence_conditional.rs`、`engine/tests/candidate_quality_20261126.rs` | 1. `lib.rs:4915-4919`：对「繁体模式原生词典命中（`self.traditional_mode && Source::Dictionary && dict_layer.is_some()`）」与「`domains.db` 干净全拼精确命中（`Source::Dictionary && dict_layer == Some(2) && EXACT_PINYIN && shape.splits_clean`）」豁免 `is_oov_candidate`（同步修复 `traditional_mode` `panming→拚命` 与 `exam` `zhonghuarenmingongheguo→中华人民共和国` #8→#1！）；<br>2. `lib.rs:4929-4932`：对「合法全拼 ≥5 音节且非英文强前缀、非键盘乱敲」的长句豁免 `neural_sentence_lm_floor` 压杀，挽救 `dev-2000` 19 条含专名长句（`1-CER +0.6pp`）；<br>3. 校准神经量纲下的 OOV 低质整句剪枝（或修正 `sentence_conditional.rs` 神经融合后分数下界与 `lm_ours.bin` 基础 bigram 断言，并在 P1-2 从模型根源恢复 `今天→天气`） |
| **P0-3** | **打包修复与移除 `51.44 MB` 废弃旧 LM** | `package.ps1`、`install/install.nsi`、`install/install_latest.ps1` | 1. 停止打包与安装 `lm_cache.bin`、`lm_data.bin`、`lm_words.json`（仅打包 `lm_ours.bin` + `neural_lm.bin`），保留升级/卸载清理逻辑以回收存量用户机器上的旧文件；<br>2. `install/install.nsi` 补齐 `polyphone_misread.txt` 的 AppContainer `icacls` 只读授权与 `Section "Uninstall"` 删除语句；<br>3. 明确记录 `radical_pinyin.dict.yaml`（GPL-3.0）暂不随 MIT 安装包发布（交 P2-4 洁净室替换） |
| **P0-4** | **清理脏内置短语与 `exam` 边界推进** | `engine/src/lib.rs`、`taishen-dict`（另仓跟进） | 移除 `lib.rs:5401` 劫持高频简拼 `我的` 的 `wd→文档` 及拼错键 `gsz`/`zgs`/`wns`（核对相关单测）；逐条排查剩余 `exam` 项（`nihao @no_src=Fuzzy`、`zongguo`、`nihaoshj`、`dianjishiyong`、`nihaoa`；`xswl` 交 `taishen-dict`） |

**P0 验收门禁**：
- `cargo fmt --check`、`cargo clippy -- -D warnings`、`cargo check --target i686` 全绿
- `cargo test --release --lib --tests -- --test-threads=1`（单元 + 13 项集成测试）**100% 全绿**；Python `22/22`、C++ 无管道 `10/10` 全绿
- `exam ≥ 284/290`（`L1 96/96`，`中华人民共和国` 回归 `#1`），已知缺陷 `11/11`
- `corpus_eval` 正例 `word/full` 多字 `≥ 98.3%`，负例 `T1-OOV ≤ 1.5%`、`T5-OOV ≤ 2.3%`（零恶化）
- `dev-2000` 1-CER 由 `88.6%` 回升至 `≥ 89.1%`，长全拼专名句零单字坍缩

---

### 阶段 P1-A（✅ 已完成引擎全链落地与回归验收 — 2026-12-02）

> **P1-A 实测验收快照（2026-12-02）**：`cargo fmt --check` ✅、`cargo clippy -- -D warnings` ✅、`i686-pc-windows-msvc` ✅、`cargo test --release --lib --tests` **484 单元 + 全部集成测试（含新增 `p1a_features` 4/4）100% 全绿**；`exam` 保持 **`285/290 (98.3%)`**（已知缺陷 `11/11`，全档零退化）；`article_exam` 跃升至 **`ok 58 / late 4 / page 6 / miss 1`**（较基线 `+4 ok / -3 miss`），其中 **`typo` 段达到 `12/12`（100% ok）**；`sentence-blind-500` **`Eng T1 371/500 (74.2%)` / `EngT3 83.0%` / `1-CER 95.2%`** 零回退，**`Oracle` 由 `83.0% → 85.0%`（`+2.0pp`，`+10` 句，首屏严守 `≤3` 整句零污染）**；`corpus_eval` 正例 `word/full` 多字 `98.3%`、`Oracle 97.0% → 97.3%`，负例 **`T1-OOV 1.5% / T5-OOV 2.3%`** 零恶化；`probe_polyphone_eval` 负例 1000 条首屏误杀 **`0.00%`**；实测双拼四方案（微软/搜狗/小鹤/自然码）长句直出首位、16 字滚动上下文使跨句指代 `这只小猫特别可爱 → tahenxihuanchiyu` 翻转首位为 `它很喜欢吃鱼`（`小猫很可爱` 下 `neural_lm` 边际增益 `+1.96 nats`）、用户词库 `max_entries` LRU 裁剪（含新词保护与磁盘持久化）闭环 `V0.8.2–0.8.3`。

**目标**：一次性补齐与主流商业输入法最显著的 4 项功能断层，把已建成的 `neural_lm` 与词库能力全链路贯通。

| 编号 | 工作项 | 落点文件 | 具体改造与验收标准 |
|---|---|---|---|
| **P1-A1** | ✅ **双拼全链路接入整句解码 + 神经 LM** | `engine/src/lib.rs`、`engine/src/shuangpin.rs`、`engine/src/sentence.rs` | 将双拼成对码流转为 `ShuangpinLattice` 音节序列格（保留单键多韵母分支），新增 `decode_syllable_lattice` 直连整句解码 + `neural_lm` 重排 + 增量组词态。**实测**：微软/搜狗/小鹤/自然码双拼长句（`今天天气真好`、`我们在北京`）全部首选命中，`xi'an` 边界、奇数键、英文混输与前缀增量组词集成测试全绿 |
| **P1-A2** | ✅ **16 字滚动上下文 + 整句切分在线学习** | `engine/src/lib.rs`、`engine/src/dictionary/`、`engine/src/ffi.rs` | 1. 新增引擎级 `rolling_cjk_context`（最多 16 汉字，遇句末标点/焦点切换/闲置超时重置，并导出 `engine_clear_context`/`engine_notify_punctuation`），单词/外部提交/整句上屏均追加写入，真正喂满 `neural_lm` 16 字窗口；<br>2. 整句上屏按 `SentenceWordSpan` 词边界对高确信干净词块与相邻词对执行限频在线学习（多音字误读边严禁入库），并实现 `user_dict` `max_entries` LRU 裁剪（带刚学入新词保护与磁盘同步清理，导出 `engine_set_user_dict_max_entries`，闭环 `V0.8.2–0.8.3`）。**实测**：跨句指代与 LRU 内存/磁盘持久化测试全绿 |
| **P1-A3** | ✅ **修复尾键纠错截断 + 整句多音误读联动** | `engine/src/correction.rs`、`engine/src/sentence.rs`、`engine/src/dictionary/mod.rs`、`engine/src/ranking.rs`、`engine/src/lib.rs` | 1. `correction_variants` 与 `deletion_variants` 改按**完整拼音 + 非法音节边界优先**生成变体，消除 `MAX_VARIANTS=24` 从左截断词尾错键（`jiucup→纠错`）；补齐 `tia→太`、重复末键容错豁免（`zhinengg→智能`）与 2 字母高频误触白名单（`lr→了` 保活首屏且不抢 `例如` 首位）；<br>2. 将 `polyphone_misread.txt` 接入 `sentence.rs` 词图边（`5.0/5.8 nats` 分档惩罚 + 多字极低频旧读音次要读音防护修复 `bianyi→编译`）。**实测**：12 项手滑探针 `12/12`、`article_exam typo 12/12`，整句误读救回且正常读音（`手机要充电了`/`代码编译失败`/`请记住这个数字`/`我们集中精力`）与 `probe_polyphone_eval` 零误伤，负例 `T1-OOV` 保持 `1.5%` |
| **P1-A4** | ✅ **放开长句翻页槽位上限 + `domain_heat` 接入整句** | `engine/src/lib.rs`、`engine/src/dictionary/mod.rs`、`engine/src/sentence.rs`、`engine/src/ffi.rs` | 1. `≥5` 音节长句放开至 10 条候选（首屏保护层严守 `≤3` 主整句零污染，额外最多 7 条次优整句顺延至第 2 页起始位）；<br>2. 将 `domain_heat`（上限 64 + 每 8 次命中跨领域衰减防锁死）与前台应用上下文（`set_foreground_app` / `engine_set_foreground_app`）以零基线偏差的温和有界加权接入 `span_prior_score_precomputed` 与整句先验。**实测**：500 句盲测 Oracle `83.0% → 85.0%`（`+2.0pp`），首屏指标零回退 |

---

### 阶段 P1-B（紧随 P1-A，`v0.2.0` 模型封板）：多域粗排 `B2_multi_tech` + 去偏版 `P3` 神经 LM

**目标**：攻克 `dev-2000` `77.4%` / `blind-500 tech_dev` `71%` 池外召回瓶颈，并彻底修正 `P2_D2` 的 `他→她` / `的→得` 先验偏移。

1. **词库侧补齐（`taishen-dict`）**：扫描 `blind-500`、`dev-2000` 与商业高频场景缺失的通用现代/研发/办公词条（如 `复现`、`单测`、`转储`、`堆栈`、`压测`、`回滚`、`幂等`、`熔断`、`向量数据库`、`绿萝`、`竞品`、`餐补`、`交期`），严禁混入测试集整句，在 `curate/` 补齐并走全链校验同步。
2. **合规技术/办公语料与 `B2_multi_tech` 重建（`tools/lm_train/build_ngram.py`）**：
   - 仅采用 MIT / Apache-2.0 / ODC-BY / BSD 中文研发文档、教程、注释与办公语料，执行四重零泄露去污染（覆盖 `sentence-blind-500`、`dev-2000`、`blind-2000`、`exam`）。
   - **治理 55.6% 零出度与基础骨架丢失**：优化 780 万边预算下的剪枝策略（分层保底常用词出边，确保 `今天→天气` 等基础高频 bigram 不被长尾网页边挤出）。
   - 权重消融 `tech ∈ {0.10, 0.15, 0.20}`，固定 `P2_D2` 通过 `TAISHEN_LM_FILE` fail-closed 对比 8 域指标。
3. **去偏版 `P3` 判别微调（`tools/lm_train/build_disc_dataset.py` + `train_disc.py`）**：
   - **修正过采样配比**：将 `homophone_pronoun` 从 `她=0.35 / 它=0.25 / 他=0.15` 回调为中性保底配比（如 `他 ≥ 0.35 / 她 ≤ 0.25 / 它 ≈ 0.20`），并加入「无性别线索默认保『他』」「常规定语保『的』」反过矫验证集。
   - 在胜出的 `B2_multi_tech` 上重挖 Top-16 难负例池，覆盖研发同音词（`超时/超市`、`重试/充实`、`用例/用力`、`瓶颈/平静`）与「动+得+程度补语」；沿用 `lr=2e-5` + CE 锚定正则，导出 `hybrid` `TSNL0001`（保持 `5.468 MB`、`p50 < 0.6 ms`）。
4. **`v0.2.0` 封板验收门禁**：
   - `tech_dev` `DecTop-16 ≥ 75%`、`EngT1 ≥ 58%`（较 `45.7%` 净增 `≥+12pp`）
   - `sentence-blind-500` 零配置 **`EngT1 ≥ 77.5%`**，`dev-2000` **`EngT1 ≥ 54.5%`**，`他→她` 误翻率下降 `>60%`
   - 8 域无显著退化（McNemar $p \ge 0.05$ 或净正），§8.1 四项性能硬预算全绿
   - **终极盲测**：首次解封 `tmp/lm_g3_eval/final/blind-2000.tsv` 做一次性只读盲测存档

---

### 阶段 P2（3–6 周）：中重度简拼、开发者体验、包体再瘦身与平台治理

| 编号 | 工作项 | 核心动作 | 目标指标 |
|---|---|---|---|
| **P2-1** | **中重度简拼/混拼格解码强化** | `sentence.rs` 针对纯/混简拼档位动态放宽束宽（`BEAM=24–32`）并扩展首字母索引词跨度 + 轻量前缀神经剪枝 | `long150 L1 ≥50%`、`L2 ≥20%`、`dev abbrev:mixed ≥45%` |
| **P2-2** | **开发者「中→英→中」混输与 `code_ident` 降噪** | 1. `lib.rs:1657` 驼峰切分升级为多段状态机（`woshiPythonkaifa → 我是Python开发`）；<br>2. 英文词典扩至 30k（覆盖 `kubernetes`/`kubectl`/`gmail`/`pytorch`/`ollama`）；<br>3. 修复 `v0` 符号模式误拦截；<br>4. IDE 前台进程感知（`Code.exe`/`idea64.exe`）轻度提升英文与研发域权重 | `corpus_eval` `code_ident` T1-OOV 由 **`14.5% → <5%`** |
| **P2-3** | **中间态延迟削峰 + 常驻内存收缩 + 纯 `.db.bin` 启动** | 1. 对非完整音节过渡态（如 `zhongg` `8.82ms`）加前缀解码缓存/轻量剪枝；<br>2. `taishen_server.exe` 闲置 60s 收缩工作集与 D2D 缓存；<br>3. 重构 `taishen_server.cpp`/`settings_dict_tab.cpp` 支持纯 `.db.bin` 启动，安装包下线 `81.6 MB` 冗余原始 `.db` | 过渡态最坏延迟 `<3.5 ms`；常驻私有内存 `≤55 MB`；NSIS 安装包压至 **`~45–55 MB`** |
| **P2-4** | **C++ 巨型文件拆分、洁净室拆字表与 17 项真机签收** | 1. 拆分 `taishen_server.cpp`（2052→≤1744）与 `imm32_ime.cpp`（1461→≤1438）恢复 `check-structure.ps1` 全绿；<br>2. 在 `taishen-dict` 基于 Unicode-IDS 洁净室重建 MIT 兼容拆字表并接入正式打包（恢复生产 U 模式）；<br>3. 完成 `V2.3` 17 项真实宿主兼容矩阵人工签收 | `check-structure.ps1` 绿灯；生产 U 模式合规可用；商业发布级兼容建档 |

---

### 阶段 P3（中期战略，1–3 个月）：公开发行闭环与下一代端侧模型

1. **公信代码签名与增量更新闭环**：落地 SignPath（开源免费证书）或 OV/EV 签名，彻底摆脱自签 Root CA；完成 `V0.2.7` 程序/词库/神经模型分离热更新。
2. **离线语音输入完整自托管（差异化护城河）**：落地 `V0.5.5`（设置页一键引导下载 GGML 模型与 `whisper-server.exe`）与 `V0.5.6`（`taishen_server` 托管启停与空闲回收），形成「100% 离线键盘 + 离线语音」一体化隐私输入法。
3. **下一代端侧模型演进（冲击 `blind-500 82%+`）**：在 `≤8 MB`、`p99 ≤3 ms` 预算下探索 **局部前缀神经束剪枝（打破 N-gram 粗排池外天花板）** 与 **100 KB 级轻量领域适配头（通用 / 研发 / 职场）**。

---

## 四、执行纪律与回退保障

- **逐阶段独立可验收**：P0、P1-A、P1-B、P2、P3 彼此解耦，每过一道阶段门即可独立打 tag / 发版；模型迭代保持 `TAISHEN_LM_FILE` 与 `TS_NEURAL_LM_OFF=1` 一键回退能力。
- **台账同步与安全红线**：每完成阶段门同步更新 [LM-DELIVERY-TRACKER.md](LM-DELIVERY-TRACKER.md)、[DEV-TRACKER.md](../DEV-TRACKER.md) 与 `docs/CHANGELOG`，严格遵守公共仓库脱敏红线（不入库本机绝对路径、私密库、中间 `.tsv`/`.db`/`.log`），本机部署严格执行 `AGENTS.md` 隔离桌面清理规程。
