# 泰深自建语言模型 — 阶段性交付总账（LM-DELIVERY-TRACKER）

> **文档定位**：本文件是 [LM-HANDBOOK-2026-11-29.md](LM-HANDBOOK-2026-11-29.md)（第五版方法论总纲）对应的**滚动交付台账**。手册本身只承载设计规范与阶段门规则，所有阶段性代码资产、实测数据快照、已冻结契约、阶段门裁定与待决事项统一落档于此。
>
> **更新约定**：
> 1. 每完成一个阶段门或核心消融实验，仅更新「一、阶段门总览仪表盘」与「三、已交付代码与验证资产清单」中的最新状态，并在「四、分阶段里程碑交付详单」末尾追加新的 Milestone，**不覆写或篡改已封板的历史记录**。
> 2. 严格遵守公开仓库脱敏红线：零本机绝对路径（统一用 `<项目根>`）、不出现任何私密库路径或表名；严格区分 `【实测】` / `【代码实证】` / `【算术】` / `【推断】`。

---

## 一、阶段门总览仪表盘（G0 → G6）

| 阶段 | 目标与门禁 | 当前状态 | 核心实测 / 交付快照 | 对应提交 | 详细报告 |
|---|---|---|---|---|---|
| **G0** | 评测基建 + 锁 Tuning + 粗排三缺陷修复（`B1.1`）+ 性能基线与硬预算 | ✅ **已通过** | `B1.1` 500 句 `Eng T1`: `31.2% → 38.2%`（`b=60/c=25`, $p=1.87\times 10^{-4}$）；`DecTop-20`: `56.2% → 64.0%`；锁定 §8.1 四项硬预算 | `179e68d` | [EXP-G0-G1-1-BASELINE-2026-11-29.md](EXP-G0-G1-1-BASELINE-2026-11-29.md) |
| **G1-1** | 宽束扫描（$B \in \{12,24,32,50\}$）+ `Top-N` 召回曲线 + 三笔账拆解 | ✅ **已完成** | `B=12/24` 为拐点（`DecT16/20/50`: `64.0%/64.0%/65.2%` vs `64.2%/64.2%/65.4%`），`B=32/50` 零增量；`B1.1` 45 条因后置截断丢失 | `179e68d` | [EXP-G0-G1-1-BASELINE-2026-11-29.md](EXP-G0-G1-1-BASELINE-2026-11-29.md) |
| **G1-2** | AI 离线盲测上限 `T0` + 冻结一期束宽 $B$ 与重排数 $N$ + 锁定 G2 判据 | ✅ **已通过** | 150 句零泄露盲测 `T0 = 66.67% (100/150)` vs `B1.1 = 40.00%`（`b=40/c=0`, $p=1.82\times 10^{-12}$），池外 50 句 `1-CER` `+5.74pp`；冻结 `B=12, N=16` | `3a3af40` | [EXP-G1-2-T0-UPPER-BOUND-2026-11-29.md](EXP-G1-2-T0-UPPER-BOUND-2026-11-29.md) |
| **G2** | 同语料字级神经 LM 最小探针（`B2` 对照，5 组：`P1–P5`） | ⏸️ **条件 ① 过 / 条件 ② 拦截** | `TF d=192 L=2` 达 `43.80%`（`b=44/c=16`, $p=3.94\times 10^{-4}$）；但回收仅 `21.7%` / `T0_150 22.0%`（`< 50%`）。归因锁定为**维基单域壁垒**（`chat PPL=370.4` vs `news=99.3`） | `97e210d` | [EXP-G2-CHAR-LM-PROBE-2026-11-29.md](EXP-G2-CHAR-LM-PROBE-2026-11-29.md) |
| **G2-R** | **前置复验**：引入多域语料重建 `B2_multi` 与重跑 G2 双条件门 | ✅ **已通过（E5，见 §M6）** | 三域清洗与 memmap 落盘（开放 `lccc+c4` `378.1M` train tok + 隔离 `wiki` `77.8M`）；`B2_multi` `59.4%` / **`DecTop-16 85.2%`**（`b=140/c=34`, $p=1.77\times 10^{-16}$，反超 `B0 84.4%`）；`T0_multi_150` `63.33% → 83.33%`（`b=30/c=0`）；锁定双过门线 `72.30% / 73.33%`；`train_kit`（42 文件/`1,449.9 MB`）与 15/15 单测就绪；**`E5_d256_400M` 于 `350M` 点双门同过：`OOF 73.80% (369/500)` + `T0_150 74.00% (111/150)`，池回收 `55.81%`，$p=5.91\times10^{-13}$** | `1db00cd` · `2c22ec4` | [CORPUS-SOURCES.md](CORPUS-SOURCES.md) · [EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md](EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md) · [G2R-TRAIN-RUNBOOK.md](G2R-TRAIN-RUNBOOK.md) |
| **G3** | 扩集至 `dev/blind >= 2,000` + INT8 量化 + `TSNL0001` + `neural_lm.rs` + `blind` 单次封板 | ✅ **已通过（封板，见 §M12）** | G3-0/G3-2/G3-3 与 Plan A 二次逐条清洗重建 `blind-2000.tsv` v2（SHA256 `32d4ab20...`，独立三语料双口径零泄露）完成；**单次封板盲测（锁定 `dev-2000` 权重 `w=1.2`，零调参）**：`B2_multi + E5_hybrid` 达 **`59.25% (1,185/2,000)`**，相对 `B2_multi (51.00%)` **`+8.25pp / +165` 句**（`b=219/c=54`, $p=9.75\times 10^{-25}$），相对现网 `B0 (50.20%)` **`+9.05pp / +181` 句**（`b=315/c=134`, $p=7.06\times 10^{-18}$）；**8 个分域全正无退化**；`hybrid` vs FP32 仅 `-0.05pp`（`1/2000`, `≤0.2pp` 过门）；Rust `neural_lm.rs` 与 Python 精确一致（`1,185/2,000`），`blind-2000` 连续打字延迟 `p50 0.388 ms / p99 1.230 ms`（§8.1 四项硬预算全绿） | `81ab3b4` · `1866b70` · `a37d22f` · `8ee9832` · `9924417` · `1459145` | — |
| **G4** | `sentence::decode_meta` 集成（同步 `ref_score`）+ 重标定 `sentence_lm_floor` + `i686`/性能门禁 | ✅ **已通过（默认关闭，见 §M13）** | 接入 `sentence::decode_meta_with_boundaries`（同步重排单块参照 `ref_score` + `Tuning` v3 默认关闭 `neural_lm_weight=0.0` + `TAISHEN_NEURAL_LM_FILE` fail-closed + 隐私清缓存）；默认关闭与历史 100% 一致零 IO；开启 `w=1.2` 纯排序实跑 `dev-2000` **`992/2,000 (49.60%)`** 零流失、`blind-500` **`72.4% (362/500, +13.0pp)`**、`exam` `284→285/290`；双量纲严格模式锁定 `neural_sentence_lm_floor = -12.5`（非神经/2 音节保 `-6.5`），`blind-500` **`72.0%`** 压过 `B0 63.2%`、负例 `T1-OOV 1.1%` / `T5-OOV 2.0%` 同步优于 `B0 (1.3%/2.2%)` 与 `B2 (2.0%/2.9%)`；真机私密内存增量 **`+1.88 MB ≤ 16 MB`**、`cargo test --lib` **476/476** + `i686` Release 零告警 + 32 位 19/19 全绿 | `b57701b` | — |
| **G5 / G6** | 本机原子部署 + 默认开启发布（用户拍板跳过单人 DF 直接进 G6 与二期） | ✅ **G6 已默认开启（见 §M15）** | `v0.1.97` 本机原子部署完成（`f7b0700`）；`Tuning::default()` 切为 `neural_lm_weight=1.2`、`neural_sentence_lm_floor=-13.1`（保留三条一键回退通道），同步修正 `sentence_delta_limit` 与短混拼共识量纲归一化；零配置默认态 `blind-500` `72.2%` / `EngT3 82.0% (+2.2pp)`、`dev-2000` `EngT1 49.7%` / `EngT3 58.4% (+3.3pp)`、`exam 283/290`、负例 `T1-OOV 1.3% / T5-OOV 2.2%`（追平 `B0`）、`476/476` 单测 + `i686` 零告警全绿 | `f7b0700` · `248f1ed` | — |
| **二期（P2）** | §5.4 判别式微调 + §5.5 软标签蒸馏（零延迟/零体积增量） | ✅ **已验收并部署（`v0.1.98`，见 §M16）** | Colab Pro（T4 + L4，累计仅耗 `~17 CU`）完成 7 槽位完整消融（`P2_D1..D4` + `P2_D6..D8`）及 `Qwen/Qwen3-8B-Base` `284,062` 组（`449.8 万`候选）精确老师打分；冠军 **`P2_D2_disc_lr2e5_upw`** 导出 `hybrid` `TSNL0001`（`5.468 MB`，SHA256 `32475b2e...`，FP32 vs `hybrid` `0.000pp` 零损）；真实 Rust 引擎 **`dev-2000 51.5% (1,030/2,000, +36 句)`**、**`blind-500 74.2% (371/500, +2.0pp)`**、`exam 283/290`、`corpus_eval T1 72.9%`；`nf` 精调 `-13.2` 保障 `shurus -> 输入时` 与 479/479 单测全绿，已打包 `v0.1.98` 并本机原子部署 | `248f1ed` · `cc41542` | — |
| **三期（P3）** | 科技/办公 4 域扩展粗排（`b2_tech20`）+ 去偏判别式微调（`v0.2.0` 封板候选） | ✅ **已验收并部署（`v0.2.0`，见 §M17）** | Colab Pro 单卡三进程并行完成 `P3_D1..D3` 消融；冠军 **`P3_D1_debiased_lr2e5`** 导出 `hybrid` `TSNL0001`（`5.468 MB`，SHA256 `b8663507...`，固定 `w=1.2` FP32 vs `hybrid` `0.000pp` 零损）；配对 `lm_b2_tech20.bin` 真实 Rust 引擎 **`blind-500 78.0% (390/500, +3.8pp / EngT3 88.0% / Oracle 90.6%)`**、**`dev-2000 52.7% (1,054/2,000, +24 句 vs P2 / +60 句 vs E5)`**、**`exam 285/290 (98.3%)`**、`corpus_eval` 正例 `73.4%`；`nf` 重标定为 **`-12.2`** 将负例压至 `T1-OOV 1.3% / T5-OOV 2.1%`（优于 `B0`），484/484 单测全绿并完成 `v0.2.0`（`100 MB`）打包签名与本机原子部署 | 待提交 | — |

---

## 二、已冻结契约与硬预算速查

| 类别 | 冻结项 | 锁定值 / 校验指纹 | 依据与生效时间 |
|---|---|---|---|
| **评测参数锁定** | 纯排序模式 `TAISHEN_TUNING` | `<项目根>/tmp/tuning-eval-lm.json`：`{"schema_version":2,"english_prefix_demote_oov":0}`（SHA256 `a36daf39e0163916...`） | G0-1 锁定 |
| **严格模式对照** | 产线严格模式 `TAISHEN_TUNING` | `<项目根>/tmp/tuning-eval-strict.json`：`{"schema_version":2,"english_prefix_demote_oov":2,"sentence_lm_floor":-6.5}`（SHA256 `8584efab524a2e2a...`） | G0-1 / G4 重标定对照 |
| **LM 容器覆盖** | 无污染切换开关 `TAISHEN_LM_FILE` | 未设置 = 默认；`legacy` = 强制旧 LM (`B0`)；显式路径 = **fail-closed**（失败绝不回退 B0） | `179e68d`（[lm.rs](../../engine/src/lm.rs)） |
| **§8.1 性能预算** | 单键重排延迟增量 / 容器 / 内存 / 启动 | `p50 <= 1.5 ms`、`p99 <= 3.5 ms`；未压缩容器 `<= 6.0 MB`；`taishen_server.exe` 私有工作集增量 `<= 16.0 MB`；冷启动 `<= 5.0 ms` | G0-5 锁定（现行基准：`lat_stage` 峰值 `5.39 ms`，私有工作集 `12.4 MB`） |
| **一期束宽与池大小** | `TS_BEAM_WIDTH` / 精排候选数 `N` | 默认线上 **`B = 12`**（离线对照 `B = 24`）、**`N = 16`**；Prefix-Trie 内部节点 `avg = 31.8`（`p50=31, p99=59, max=68`，较原始步数去重 `-82.7%`） | G1-2 冻结 |
| **字级封闭词表** | `vocab.json` | `vocab_size = 7,396`（`0=<pad>, 1=<bos>, 2=<eos>, 3=<unk>` + `7,392` 基础汉字 `\u4e00-\u9fff`），`vocab_sha256 = 31af62ca2ddecc45...`；盲测 `cjk_unk = 0` | G2-1 冻结 |
| **G2 阶段门双判据** | 必须同时满足 ① 与 ②（不可事后更改） | ① 全量 500 句与 5-Fold OOF 相对同语料 `B2` 的 McNemar 精确 $p < 0.05$；② 150 句 `T0` 差距回收率 $\ge 50\%$ **且** 500 句 `DecTop-16` 天花板回收率 $\ge 50\%$ | G1-2 事前锁定 |
| **G2-R 多域主基座与许可隔离** | `B2_multi`（`MIT + ODC-BY`） | `lccc + c4`（`7,800,000` 边，`33.07 MB`，SHA256 `209505e7f1546f3f...`）：`Eng T1 = 59.40% (297/500)`、`DecTop-16 = 85.20% (426/500)`；`wiki`（`CC-BY-SA-4.0`）仅限 `B2_multi_wiki` / `E4_all_d192` 科学对照 | G2-R 锁定（严禁混入发行权重） |
| **G2-R 过门红线（不可事后更改）** | 双条件与 `T0_multi_150` 目标 | ① 全量与 5-Fold OOF 相对 `B2_multi (59.40%)` 精确 $p < 0.05$；② 500 句 OOF $\ge 72.30\%$（整句 $\ge 362/500 = 72.40\%$，净增 $\ge +65$）**且** `T0_multi_150` OOF $\ge 73.33\%$（$\ge 110/150$，净增 $\ge +15$） | G2-R 事前锁定（150 句上限 `83.33%`） |
| **G3 封板盲测集与锁定权重** | `blind-2000.tsv` v2 / `w_nn` / 容器 | `<项目根>/tmp/lm_g3_eval/final/blind-2000.tsv`（SHA256 `32d4ab20b1d11848...`，2,000 句 8 域精确配额，独立三语料零泄露）；`dev-2000` 5 折一致锁定 **`w_nn = 1.2`**（盲测严禁调参）；`neural_lm_e5_hybrid.bin`（`5.468 MB`，SHA256 `c9536cd5583102ce...`） | G3 封板锁定（`M12`） |
| **G4 / G6 / P2 / P3 集成开关与双量纲地板** | `Tuning` v3 / `TAISHEN_NEURAL_LM_FILE` | `schema_version = 3`（兼容 v1/v2）：默认开启 `neural_lm_weight = 1.2`（`tuning.json` 置 `0.0` / `TS_NEURAL_LM_OFF=1` / `TAISHEN_NEURAL_LM_FILE=off` 三路一键回退）、`neural_rerank_top_n = 16`、`neural_beam_width = 12`、`neural_sentence_lm_floor = -12.2`（`v0.2.0` 适配 `b2_tech20 + P3_D1`，负例 `T1-OOV 1.3% / T5-OOV 2.1%` 优于 `B0`），非神经/2 音节保 `sentence_lm_floor = -6.5`；次优剪枝分差按 `(1 + w_nn)` 归一回纯 n-gram 尺度 | G4（`M13`）/ G6（`M15`）/ P2（`M16`）/ P3 锁定（`M17`） |

---

## 三、已交付代码与验证资产清单

### 3.1 引擎与评测二进制（Rust，已合入 `179e68d`）

| 文件 | 变更与职责 | 验证状态 |
|---|---|---|
| [engine/src/lm.rs](../../engine/src/lm.rs) | 新增 `LmOverride` 与纯解析函数 `parse_lm_override`，支持 `TAISHEN_LM_FILE` fail-closed 覆盖 | `cargo test --lib` 476/476 通过 |
| [engine/src/tuning.rs](../../engine/src/tuning.rs) | G4 升级 `schema_version = 3`（兼容 v1/v2）；G6 默认切为 `neural_lm_weight = 1.2`、`neural_sentence_lm_floor = -13.1`（保 `neural_rerank_top_n = 16`、`neural_beam_width = 12` 及三路一键回退） | 10/10 单测 + `i686` 通过 |
| [engine/src/sentence.rs](../../engine/src/sentence.rs) | G4 在 `decode_meta_with_boundaries` 内部接入神经 Top-N 融合重排，将 `words < min_words` 跳过的单块精确词参照并入同一前缀 Trie 批量打分、同步重算 `ref_score` 并打标 `neural_scored`；超 `128` 节点熔断静默回退 | `neural_rerank` 双单测（含 CI 合成 TSNL 夹具）+ `i686` 通过 |
| [engine/src/lib.rs](../../engine/src/lib.rs) | 新增只读接口 `candidate_meta_global`、`candidate_consumes_full_input`；导出 `pub mod neural_lm;`；G4 接入双量纲地板、放宽 `score_freq` 映射与隐私清缓存；G6 补齐 `sentence_delta_limit` 与短混拼共识加分按 `1 + w_nn` 量纲归一化 | `cargo test --lib` 476/476 + `i686` Release 零告警通过 |
| [engine/src/neural_lm.rs](../../engine/src/neural_lm.rs) | G3-3 纯 Rust 零拷贝 `TSNL0001` 推理引擎；G4 补齐 `NeuralLmOverride`（`TAISHEN_NEURAL_LM_FILE` fail-closed / `TS_NEURAL_LM_OFF`）、`init(lm_dir)`（`w=0` 零 IO/分配）、全局复用 512 槽 LRU 会话、`sanitize_context` 与 `clear_global_cache` | 7/7 单测（含 CI 双后端黄金 + `i686` 7/7）全绿 |
| [engine/src/dictionary/mod.rs](../../engine/src/dictionary/mod.rs) | G4 在 `init` / `init_blocking` 启动链随 `lm::init` 同步调用 `neural_lm::init`（`w=0` 时直接零开销返回） | 端到端实跑验证 |
| [engine/examples/bench_neural_lm.rs](../../engine/examples/bench_neural_lm.rs) | G3-3 真机 `TSNL0001` 黄金一致性校验、冷启动 / 冷 Trie / 连续打字 LRU 延迟与内存基准、离线重排 Top-1 对照工具 | `E5` 真实模型 `dev-2000` & `blind-500` Release 实跑通过 |
| [engine/examples/sentence_blind_eval.rs](../../engine/examples/sentence_blind_eval.rs) | 支持全量名次、吃满判定、`1-CER`、宽束 `decode_meta(N=50)` 召回、分位延迟、`--dump-cases` / `--dump-nbest` | G0 / G1-1 Release 实跑验证 |
| [engine/examples/corpus_eval.rs](../../engine/examples/corpus_eval.rs) | 正例全量扫描、`Oracle`、`InPool T1`、`Full T1`、`1-CER`、`--dump-ranks` | G0 Baseline 实跑验证 |
| [engine/examples/dump_disc_pool.rs](../../engine/examples/dump_disc_pool.rs) | 二期多线程纯粗排 Top-16 难负例池导出器（启动 fail-closed 拦截神经 LM，过滤不可达与单候选样本） | Release 36 万句实跑产出 28.4 万可达池 |

> **历史验证备注**：`179e68d` 提交时通过 `rustfmt --edition 2024 --check`、`cargo test --manifest-path engine/Cargo.toml --lib`（465 passed, 0 failed, 5 ignored）与 `cargo check --target i686-pc-windows-msvc`（0 errors）；后续 `3a3af40`、`97e210d`、`03d6ce2..0cec08e` 及 `1db00cd` 仅改动 Python 工具链与文档，未触碰 Rust 代码。

### 3.2 Python 训练、评测与审计工具链（`tools/lm_train/`）

| 文件 | 阶段 | 核心职责 | 单测状态 |
|---|---|---|---|
| [run_eval.py](../../tools/lm_train/run_eval.py) | G0 / G3-0 / G4 | 统一调度引擎评测并固化 `TAISHEN_TUNING` / `TAISHEN_LM_FILE` / `TAISHEN_NEURAL_LM_FILE` / `meta.json`，支持 `--file` 与 `--neural-lm` | 端到端实跑验证 |
| [eval_diff.py](../../tools/lm_train/eval_diff.py) | G0 | 配对三分（`改对 b` / `改错 c` / `同对` / `同错`）、精确双侧 McNemar $p$ 与连续校正 $\chi^2$、分域表与回归明细 | `TestEvalDiff` ✅ |
| [decontaminate.py](../../tools/lm_train/decontaminate.py) | G0 | 基于盲测集与 `exam` 构造 6-gram + `<6` 字短精确黑名单并记录去污染计数 | `TestDecontaminate` ✅ |
| [build_ngram.py](../../tools/lm_train/build_ngram.py) | G0-4 / G2-R | 修复 99.9% 削顶、取消 `PER_PREV=64`、`<bos>` 转移，并新增 `--spill-buffer-size` 外存归并支持多域大语料 | `TestBuildNgramFixes` / `TestBuildNgramSpill` ✅ |
| [clean_corpus.py](../../tools/lm_train/clean_corpus.py) | G2-R | LCCC / C4-zh（散文纯化、反 SEO、标题剥离）/ Wiki 多域流式清洗、PII 脱敏、64 MB 布隆去重与 `Decontaminator` 零泄露过滤 | `TestCleanCorpus` ✅ |
| [prepare_t0_sample.py](../../tools/lm_train/prepare_t0_sample.py) | G1-2 | 分层抽样（30%，`seed=42`）与候选确定性乱序脱敏（严格剥离答案与得分） | `TestT0Scripts` ✅ |
| [score_t0.py](../../tools/lm_train/score_t0.py) | G1-2 | 100% `case_id` 覆盖、越界检查、UTF-8 BOM 兼容、T0 天花板与 McNemar 统计 | `TestT0Scripts` ✅ |
| [vocab.py](../../tools/lm_train/vocab.py) | G2-1 | 提取封闭汉字词表 `vocab.json`（`7,396`）与区分 `cjk_unk` / `non_cjk_unk` 的 nbest 覆盖校验 | `TestVocab` ✅ |
| [prepare_corpus.py](../../tools/lm_train/prepare_corpus.py) | G2-1 / G2-2b | 流式去污染、可选 `--clean-wiki` 模板过滤、`line_ids` 保留、`np.memmap` 分片落盘与按行零泄露切分 | `TestPrepareCorpus` ✅ |
| [models.py](../../tools/lm_train/models.py) | G2-1 / G2-2b | `CharGRU` 与 `CharTransformer`（Weight Tying + SDPA 因果注意力 + 精确全字表输出） | `TestModelsAndTrie` ✅ |
| [rerank_eval.py](../../tools/lm_train/rerank_eval.py) | G2-1 / G2-R | 前缀 Trie 批量精确 Softmax、`w_nn` 网格、5-Fold OOF、`T0_150` 回收率、`PureNN`、8 域 `charPPL` 与评测期强制 FP32（`--device`） | `TestModelsAndTrie` / `TestRerankEvalAndTrainSmoke` ✅ |
| [train.py](../../tools/lm_train/train.py) | G2-1 / G2-R | `MemmapSpanCorpus` 与 `MultiDomainSpanCorpus`（按权采样）、CUDA+AMP、确定性预取、`--grad-accum`/`--compile`/`--resume` 与分域 `val_ppl` | `TestMultiDomainAndGpuTrain` ✅ |
| [pack_train_kit.py](../../tools/lm_train/pack_train_kit.py) | G2-R | 自包含 GPU 训练套件打包、`kit_manifest.json` SHA256 生成与独立校验（可选 tar 归档） | `TestMultiDomainAndGpuTrain` ✅ |
| [run_g2r_gpu.sh](../../tools/lm_train/run_g2r_gpu.sh) | G2-R | GPU 训练机预检（`check`）与 `E1`–`E4` 槽位一键启动脚本（纯 LF） | 独立预检与套件实测 ✅ |
| [pinyin_align.py](../../tools/lm_train/pinyin_align.py) | G3-0 | 基于 `resources/system_dict.db` 的最大对数词频分词注音、`VALID_SYLLABLES` 对齐、多音字消歧过滤与混拼/纯声母简拼派生 | `TestPinyinAlignAndEvalSets` ✅（`blind-500` 低/中风险 `99.73%`） |
| [build_eval_sets.py](../../tools/lm_train/build_eval_sets.py) | G3-0 | 未训练 C4 多进程挖掘、四重流式反向去污染、分域分层抽样、分批 UTF-8 BOM CSV + 本地离线 HTML 快捷键审核工作台与 `finalize` 封板验收 | `TestPinyinAlignAndEvalSets` ✅ |
| [export_tsnl.py](../../tools/lm_train/export_tsnl.py) | G3-2 | `TSNL0001` 64B 对齐零拷贝容器导出/回读校验（`FP32`/`INT8`/`INT8-g32`/`hybrid FP16+INT8-g32`）、FP32 vs 量化精度门禁验收与 20 组黄金测试包生成 | `TestExportTsnl` ✅ |
| [build_disc_dataset.py](../../tools/lm_train/build_disc_dataset.py) | 二期 §5.4/§5.5 | 仅从商用合规 `lccc+c4` 按误差域配额蓄水池挖掘 4–22 字单句，四重零泄露去污染 + 多进程同源注音与 `abbrev_mixed` 派生 | `TestPhase2DiscAndKD` ✅ |
| [train_disc.py](../../tools/lm_train/train_disc.py) | 二期 §5.4/§5.5 | 热启动一期 `best.pt`，融合批次精确全字表判别 Listwise 损失 + 可选老师软标签 KL（`pure_nn`/`fused`/`weak_probs`）+ 25% CE 锚定正则 + PPL 漂移护栏，产出 `export_tsnl.py` 兼容权重 | `TestPhase2DiscAndKD` ✅ |
| [score_teacher_local.py](../../tools/lm_train/score_teacher_local.py) | 二期 §5.5 | 本地开源因果大模型（如 Qwen2.5-7B/14B）前置锚点精确序列对数似然批量打分器，支持 `--resume` 断点续跑 | `TestPhase2DiscAndKD` ✅ |
| [run_p2_gpu.sh](../../tools/lm_train/run_p2_gpu.sh) | 二期 §5.4/§5.5 | GPU 训练机一键启动脚本（`check` / `score_teacher` / `P2_D1..D5` / `all_disc` / `all_kd`，纯 LF） | 套件打包与 LF 校验 ✅ |
| [test_tools.py](../../tools/lm_train/test_tools.py) | G0–二期 | 覆盖上述全部核心模块的单元测试套件（兼容独立 `train_kit` 环境） | **22/22 PASS** |

### 3.3 本机可复现实验产物目录（位于 gitignore 的 `<项目根>/tmp/`，严禁入库）

- `<项目根>/tmp/lm_b1_1/lm_b1_1.bin`：`B1.1` 自建 n-gram 容器（27.34 MB，371,181 节点，5,890,288 边，`<bos>` 170,347 边，已过 `verify_lm_container.exe`）。
- `<项目根>/tmp/lm_runs/g0_g1/`：`b0` / `b1` / `b1_1` 在 `beam ∈ {12, 24, 32, 50}` 全量评测结果、配对 diff、性能采集、以及 `t0_probe/` 150 句盲测输入映射与判定结果。
- `<项目根>/tmp/lm_runs/g2/data/` 与 `data_clean/`：`vocab.json` 与两套同源二进制 memmap 数据集（原始版 `114.8M tok` / 清洗版 `85.5M tok`）。
- `<项目根>/tmp/lm_runs/g2/runs/`：五组探针模型 checkpoint（`best.pt` / `last.pt`）、`history.jsonl`、`summary.json`（`gru_d128_l1`、`gru_d128_l2`、`tf_d128_l2`、`tf_d128_l2_clean`、`tf_d192_l2_clean`）。
- `<项目根>/tmp/lm_corpus_clean/`：G2-R 分域清洗终版语料与溯源清单（`lccc.txt` `1.09 GiB` / `c4.txt` `260.2 MiB` / `wiki.txt` `345.3 MiB` / `clean_manifest.json`）。
- `<项目根>/tmp/lm_b2_multi/` 与 `tmp/lm_b2_multi_wiki/`：自建多域 n-gram 容器（各 `7,800,000` 边、`33.07 MB`，均通过 `verify_lm_container.exe`）。
- `<项目根>/tmp/lm_runs/g2r/`：`b2_multi` / `b2_multi_strict` / `b2_multi_wiki`（`beam ∈ {12, 24}`）评测与配对 diff、`t0_probe_multi/` 150 句盲评结果、`data/{lccc,c4,wiki}` 分域 memmap，以及可直接拷贝上 GPU 训练机的自包含套件 `train_kit/`（42 文件，`1,449.9 MB`，SHA256 校验通过）。
- `<项目根>/tmp/lm_g3_eval/`：G3-0/G3 扩集与封板工作区（均受 `.gitignore` 保护，不入库）——未训练 C4-zh 14 分片（`00020..00033`）、挖掘池 `c4_mined*.jsonl`、`dev-2000.tsv`（SHA256 `b851bd96b3ab5adf...`）、`final/blind-2000.tsv`（v2 Plan A 清洗终版，SHA256 `32d4ab20b1d11848...`；v1 历史备份 `blind-2000.v1_pre_plan_a.tsv`）、`eval_blind2000_{b0,b2_multi}/` 及单次封板报告 `g3_sealed_blind2000_report.json`。
- `<项目根>/tmp/lm_runs/g3/`：G3-2 导出与量化验收产物（不入库）——`neural_lm_e5_hybrid.bin`（`5,734,080 B / 5.468 MB`，SHA256 `c9536cd5583102ce...`）、`e5_hybrid_golden.json`（20 组单句 + 3 组前缀 Trie 精确黄金输出）、`e5_hybrid_export_report.json`（`blind-500` 验收）与 `e5_hybrid_dev2000_report.json`（`dev-2000` 验收）；另有入库的无隐私合成小型跨端黄金测试包 `engine/tests/fixtures/neural_lm/`（`d=32, L=2, H=4`，覆盖 `FP32`/`FP16`/`INT8-g32`）。
- `<项目根>/tmp/lm_runs/g6/`：G6 零配置默认开启回归记录（`g6_default_{b500,exam,corpus}.stdout.txt`、`g6_pure_w12_dev2000/` 及 `nf ∈ {-12.5, -13.0, -13.1}` 负例扫描）。
- `<项目根>/tmp/lm_p2/`：二期 §5.4 / §5.5 训练数据与 GPU 套件（不入库）——`disc_train_sents.tsv`（36 万句四重去污对齐句）+ `disc_train_sents.manifest.json`、`disc_train_pool.jsonl`（`202.3 MB` / `284,062` 条可达 Top-16 难负例池，独立复核 0 泄露）、`dry_run_e5/`（真 `E5` 2 步冒烟验证）、`p2_train_kit/` 与归档 `p2_train_kit.tar`（`43` 文件 / `1,438.9 MB`，SHA256 全验通过）。

---

## 四、分阶段里程碑交付详单

### M1：G0 基建、粗排三缺陷修复与 G1-1 基线（`179e68d`）【实测】

1. **三缺陷修复净收益（同语料 `B1.1` vs `B1`, `beam=12`）**：
   - `Eng T1`：`31.2% → 38.2%`（**`+7.0pp`**，配对 **改对 60 / 改错 25，净 `+35`，$p = 1.87 \times 10^{-4}$**）；
   - `Eng Oracle`：`46.2% → 56.2%`（`+10.0pp`）；`DecTop-50`：`57.0% → 65.2%`（`+8.2pp`）；`1-CER`：`84.6% → 86.6%`；
   - 全局护栏零退化：`word/full` 保持 `98.3%`（0/0 变化）、`word/mixed` `86.4%`（0/0 变化）、负例 `T1-OOV` `7.1%`、`exam` `287/290`。
2. **与 `B0`（63.2% / `DecTop-50` 84.4%）差距的三笔账**：
   - 脚本截断与 `<bos>` 统计缺陷：`+7.0pp` Top-1 / `+8.2pp` `DecTop-50`（已由 `B1 → B1.1` 追回）；
   - `lib.rs` 后置剪枝（`GEN_SENTENCE_LIMIT=3` + `sentence_delta_limit=2.0`）：在 `B1.1` 上截掉 **`9.0pp`**（`45` 句），验证精排必须内嵌于 `sentence::decode_meta`；
   - 语域/词图前驱剪枝缺口：`DecTop-50` 仍差 **`19.2pp`**（`65.2%` vs `84.4%`），且宽束从 `B=12` 增至 `B=50` 在 `B=24` 后零增量。

### M2：G1-2 AI 离线盲测上限 T0 与参数冻结（`3a3af40`）【实测】

1. **严格零泄露盲测（`n=150` 分层抽样，来自 `B1.1 B=24 Top-20`）**：
   - 样本特征：`B1.1 Top-1 = 40.00% (60/150)`、`DecTop-20 = 66.67% (100/150)`（全量 500 句为 `38.40%` / `64.20%`）；同 150 句 `B0 Eng T1 = 68.67%`。
   - **T0 上限**：`T0 Top-1 = 66.67% (100/150)`，**候选内命中率 `100.00% (100/100)`**，配对 **改对 `b=40` / 改错 `c=0`**（$p = 1.819 \times 10^{-12}, \chi^2 = 38.025$），`1-CER = 88.59% → 94.56%`；候选池外 50 句 `1-CER` 从 `77.38% → 83.12%`（21 改善 / 29 持平 / 0 退化）。
   - **改对名次分布**：`#2..#3` 占 `33` 句（82.5%）、`#4..#10` 占 `6` 句、`#11..#16` 占 `1` 句、`#17..#20` 占 `0` 句。
2. **正式冻结**：一期默认 **`B = 12`**、**`N = 16`**（与 `N=20` 召回完全相等，Trie 内部节点 `avg=31.8`）；事前锁定 G2 双条件门禁。

### M3：G2-1 骨架与 G2-2 / G2-2b 五组同语料探针（`97e210d`）【实测】

1. **主口径结果对比（`sentence-blind-500`, `B=12, N=16`, 基线 `B2 = B1.1 = 38.20%`, 池内上限 `64.00%`）**：

| 探针 | 数据与 tokens | `val_ppl` | `news / chat` PPL | `PureNN` | `OOF T1` (`b/c`, $p$) | `best_w` 整句 T1 | 池回收 / `T0_150` 回收 | Python 耗时 `p50 / p99` |
|---|---|---:|---|---:|---|---|---|---|
| P1 `GRU d128 L1` (1.05M) | `data`, 15M (`@12.5M`) | 92.13 | — | — | `41.20%` (`26/11`, `0.0201`) | `41.20%` (`w=0.2`) | `11.6%` / `7.3%` | `4.35 / 7.02 ms` |
| P2 `GRU d128 L2` (1.15M) | `data`, 15M (`@12.5M`) | 89.48 | — | — | `41.40%` (`28/12`, `0.0166`) | `41.40%` (`w=0.2`) | `12.4%` / `7.3%` | `5.52 / 9.50 ms` |
| P3 `TF d128 L2 H4` (1.36M) | `data`, 10M | 87.34 | `180.2 / 570.4` | `25.2%` | `41.80%` (`25/7`, `0.00210`) | `41.80%` (`w=0.2`) | `14.0%` / `4.9%` | `3.60 / 8.78 ms` |
| P4 `TF d128 L2 H4` (1.36M) | `clean`, 25M | 72.53 | `120.1 / 452.5` | `32.2%` | `42.20%` (`33/13`, `0.00453`) | `42.60%` (`w=0.2`) | `15.5%` (`17.1%`) / `14.6%` | `3.14 / 5.99 ms` |
| P5 `TF d192 L2 H6` (2.33M) | `clean`, 25M (`@15M`) | 69.82 | `110.9 / 415.8` | `33.6%` | **`43.00%`** (`42/18`, **`0.00267`**) | `43.40%` (`w=0.4`) | `18.6%` (`20.2%`) / `17.1%` (`22.0%`) | `3.81 / 6.90 ms` |
| P5 (`@25M final`) | `clean`, 25M (耗时 `81.4m`) | **62.03** | **`99.3 / 370.4`** | **`35.8%`** | `42.80%` (`41/18`, `0.00379`) | **`43.80%`** (`44/16`, `0.000394`) | `17.8%` (**`21.7%`**) / `14.6%` (`17.1%`) | `4.39 / 9.91 ms` |

2. **架构验证与单域壁垒核心发现**：
   - **架构成立**：清洗维基模板 + 同行拼接 + 活跃投影后，`TF` 样本效率、泛化分和延迟均优于 `GRU`；在与维基相近的域上，P5 达成 `news_knowledge` `60.0% → 70.0% (5/0)`、`abbrev_mixed` `34.0% → 46.0% (池回收 50.0%, PureNN=44.0%)`、`work_office` `PureNN=41.2% > B1.1 37.5%`。
   - **单域壁垒**：`daily_chat` 字困惑度 `370.4` 是 `news_knowledge` (`99.3`) 的 **`3.73` 倍**。根因是 `corpus_500k` 原始计数偏向维基（`倾向 3,246 vs 清香 182`、`三部 3,962 vs 散步 356`、`晚饭 68`），模型越收敛越向百科先验偏移（`阵阵清香 vs 真真倾向` 差值从 P3 `-10.44` 拉大到 P5 `-16.04`）；长度补偿检验确认 `w_len = 0`（零额外收益），排除句长偏差主因。
   - **阶段门动作**：触发条件 ② 拦截，**暂不投入 G3 2,000 句扩集与 Rust `neural_lm.rs`**。

---

### M4：G2-R 前置多域语料获取与可用率实测（`d8f25d3`）【实测】

> 本节只记录**已完成的取数工作**，不预设后续是否采用、以及采用哪条路线。

1. **选定两个语料源（均为公开可商用）**：

| 语料 | 许可 | 语域定位 | 实际下载 |
|---|---|---|---|
| `LCCC large` | MIT（无 share-alike） | 开放域**口语对话**，维基几乎没有的语域 | 1 个文件 |
| `C4` 中文子集（前 20 分片） | ODC-BY（无 share-alike） | **网页文本**，接近用户日常键盘输入的表达 | 20 个文件 |

两个源都不带 share-alike 义务，与已有维基语料（CC BY-SA 4.0，带传染性）许可性质不同。本轮未下载维基——已有 2.4 亿字且已实测单域饱和（+28% 边仅 +1.4pp）。

2. **下载与完整性校验【实测】**：落点 `<项目根>/tmp/lm_corpus_raw/`（`.gitignore:54` 覆盖，不入库）。

| 项 | 读数 |
|---|---|
| 文件数 | 21（1 LCCC + 20 C4 分片） |
| 压缩体积 | **2.00 GB** |
| 解压体积 | **7.39 GB** |
| 总行数 | 13,073,038 |
| gzip 完整性 | 21/21 全量流式解压**零错误** |

单项读数：LCCC large `607.6 MB → 1494.8 MB`、12,007,759 行；C4 单片 `约 70 MB → 约 295 MB`、53,264 条网页。

下载通道：`huggingface.co` 直连实测 20 秒超时（不可用），改走 `hf-mirror.com`（实测 4.5 秒通）。下载脚本带断点续传与重试。

3. **可用率实测（非估算，抽样跑出）【实测】**：

C4 抽样 600 条（分片 `0 / 10 / 19` 各 200 条），按「汉字占比 ≥ 50% 且有 ≥ 8 字连续段」+ 繁体剔除 + 高频字占比判据过滤：

| 分类 | 条数 | 占比 | 说明 |
|---|---:|---:|---|
| 通过 | 265 | **44.2%** | 单条平均产出 981 汉字 / 109.6 句 |
| 非散文 | 137 | 22.8% | 汉字占比不足或无连续汉字段 |
| 繁体页 | 21 | 3.5% | 繁体字占比 > 5% |
| 低质网页 | 177 | **29.5%** | 高频字占比 < 6%，实为 SEO / 赌博站（如结构正常但内容为站点导航与关键词堆砌） |

LCCC 抽样 3,000 对话：11,671 轮 / 110,657 汉字 / 13,543 句，**单对话平均 37 汉字、4.5 句**——是真实聊天记录，句长天然偏短。

**两个必须记录的内容形态事实**：
- LCCC 每行是**已分词**的字符串数组（词间带空格），入库前需去空格还原；
- C4 抽样中 29.5% 的低质网页**汉字结构正常**，结构型过滤（汉字占比 / 连续段长度）拦不住，需靠高频字占比这类内容型判据。

4. **产出规模推算【推断】**（由抽样密度外推，非实测）：

| 语料 | 推算依据 | 预计汉字量 |
|---|---|---:|
| C4 × 20 分片 | 106 万条 × 433 汉字/条 | 约 4.6 亿 |
| LCCC large | 1200 万对话 × 37 汉字/对话 | 约 4.4 亿 |
| **合计** | — | **约 9 亿** |

对比现有维基 2.4 亿字，本次取到的多域语料为其约 3.75 倍，且语域集中在口语与网页两域。

5. **产物与脚本**：语料原文在 `tmp/lm_corpus_raw/`；校验与统计脚本 `tmp/verify_corpus.py`（gzip 完整性与解压规模）、`tmp/scan_corpus_quality.py`（可用率抽样）、`tmp/peek_corpus.py`（内容格式抽样），均为一次性工具、未入库。

6. **本轮未做的事**：未写清洗管线、未生成 memmap 训练集、未重建 `B2_multi`、未训练任何模型。语料仍为压缩原始包。

---

### M5：G2-R 多域语料清洗、`B2_multi` 复验与 GPU 训练机就绪套件（`1db00cd`）【实测】

- 语料与词表快照（详卡见 [CORPUS-SOURCES.md](CORPUS-SOURCES.md)）：
  - **开放商用主线（`MIT + ODC-BY`）**：`lccc.txt`（`1,168,313,285 B`, `11,702,618` 行, `336,860,898` 字, 去污 `262,247` → memmap `36,566,503` spans / `308,518,108` train tok）+ `c4.txt` 散文纯化终版（`272,808,586 B`, `571,240` 行, `80,465,517` 字, 去污 `17,678` → memmap `5,830,485` spans / `69,617,935` train tok），合计 **`378,136,043` train tokens**【算术】；
  - **物理隔离对照（`CC-BY-SA-4.0`）**：`wiki.txt`（`362,107,375 B`, `10,290,299` 行, `117,199,949` 字, 去污 `28,491` → memmap `6,513,918` spans / `77,824,214` train tok），禁入发行权重；
  - 三域共用冻结词表 `vocab_size = 7,396`（`vocab_sha256 = 31af62ca2ddecc45...`），`prepare_corpus.py` 二次去污剔除均 `0`，盲测 `cjk_unk = 0`。
- 核心指标对比（`sentence-blind-500`, `B=12`, `N=16`；严区分 `DecTop-16` 与 `DecT50`，详报见 [EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md](EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md)）：
  - **`B2_multi`（`lccc+c4`, `7,800,000` 边, `33.07 MB`, SHA256 `209505e7f1546f3f...`）**：`Eng T1 = 59.40% (297/500)`、`DecTop-16 = 85.20% (426/500)`、`DecT50 = 85.60% (428/500)`、`1-CER = 92.41%`；相对 `B1.1 (38.20% / DecT16 64.00%)` 净增 **`+106`**（`b=140/c=34`, $p=1.773\times 10^{-16}$），池上限净增 **`+106`**（`b=125/c=19`, $p=2.555\times 10^{-20}$），**粗排池已小幅反超旧基线 `B0`（`85.20% > 84.40%`）**；`Eng T1` 较 `B0 (63.20%)` 净 `-19`（$p=0.08135$ 未达显著）；
  - **`B2_multi_wiki`（`lccc+c4+wiki`, `7,800,000` 边, `33.07 MB`, SHA256 `767cf491b922d047...`）**：`Eng T1 = 59.40% (297/500)`、`DecTop-16 = 83.20% (416/500)`、`DecT50 = 83.80% (419/500)`；较 `B2_multi` 净 `+0`（`b=26/c=26`），虽抬升 `tech_dev`（`30.0% → 42.9%`, $p=0.0352$）但挤占 780 万边上限导致 `homophone_de`/`daily_chat` 回落且 `DecTop-16` 净 `-10` 句（$p=0.0872$），证实主线锁定 `B2_multi` 的正确性；
  - **`T0_multi_150` 盲标上限（`n=150, B=12, N=16`）**：`B2_multi T1 = 63.33% (95/150)` → `DecTop-16 / T0 = 83.33% (125/150)`（候选内 `100.00%`, `b=30/c=0`, $p=1.863\times 10^{-9}$），重排净空间 `+20.00pp`；锁定 G2-R 过门线为 **OOF `>= 72.30%`（`>= 362/500`, 净 `>= +65`）且 `T0_multi_150 >= 73.33%`（`>= 110/150`, 净 `>= +15`）**，均满足 $p < 0.05$。
- 全局护栏 & GPU 就绪校验：
  - `corpus_eval` `B2_multi` 与 `B2_multi_wiki` 均达 `STOTAL = 70.77%`、`word/full 多字 = 98.3%`、`word/mixed = 86.4%`、`neg T1-OOV = 7.3%`；`B2_multi` `exam = 284/290`（`heshenm` 修复，`zongguo` 等 6 条未过，`strict` 较纯排序 500 句 `b=0/c=0`），`B2_multi_wiki` `exam = 286/290`（均含已知缺陷 `11/11`）；
  - GPU 就绪包 `<项目根>/tmp/lm_runs/g2r/train_kit/`（**`42` 文件 / `1,520,288,206 B (1,449.9 MB)`**）通过 `pack_train_kit.py verify` 与独立环境 `unittest`（`15 tests, OK (skipped=1)`）；仓库根目录 `unittest` **15/15 PASS**、`run_g2r_gpu.sh` 为纯 LF（`0 CRLF`）；**按计划未在本机执行真实神经 LM 训练**。

---

### M5+ 待执行里程碑（已执行完毕，结果见 §M6）

> 当前已由「语料阻塞」推进至 **GPU 训练机可执行状态**，操作指引详见 [G2R-TRAIN-RUNBOOK.md](G2R-TRAIN-RUNBOOK.md)：

1. **在 GPU 训练机运行 G2-R 槽位实验**：
   - 将 `<项目根>/tmp/lm_runs/g2r/train_kit/` 同步至 GPU 机器后先执行 `bash tools/lm_train/run_g2r_gpu.sh check`（校验 `kit_manifest.json`、CUDA/BF16 与单测）；
   - 按需依次执行主线槽位 **`E1_open_d192`**（`lccc=0.50,c4=0.50`, `200M tok`）、**`E2_open_d256`**（`250M`）、**`E3_open_d192_l4`**（`250M`）及科学对照 **`E4_all_d192`**（含 `wiki`）。
2. **回传验收与 Unlock G3**：
   - 若 `E1`–`E3` 任一开源商用模型在 `b2_multi_beam12` 同池上同时跨越 **OOF $\ge 72.30\%$**、`T0_multi_150` $\ge 73.33\%$ 与 **$p < 0.05$**，即正式通过 G2-R 并解锁 **G3**（扩集至 `>= 2,000` 句并人工校验 + 确定结构与 INT8 量化导出 `TSNL0001` + 编写 `neural_lm.rs` + 验证 §8.1 四项硬预算）；
   - 若仍受限于候选池覆盖或单域权重偏置，再结合训练回传的 8 域 `charPPL` 与分域曲线决定扩充高频场景对话/合成语料或调整词表/粗排方向 D。

### M6：G2-R 独立 GPU 机实测——E1–E5 五槽位与续训证伪（`2c22ec4`）【实测】

> 执行环境：RTX 3080 Ti 12GB（算力 8.6，bf16 可用）、Python 3.12.3、`torch 2.8.0+cu128`；套件 `verify` 42 文件全绿、`unittest` 15/15（`skipped=1`）。全部槽位 `B=12, N=16, seed=42`，评测池同为 `b2_multi_beam12`，基线 `B2_multi = 59.40%`。

| 槽位 | 语料 / 结构 / 预算 | 最优 OOF | 同点 `T0_150` | 池回收 | 耗时 |
|---|---|---:|---:|---:|---:|
| `E1_open_d192` | `lccc+c4` / `d192 L2` / `200M` | 72.00% (`360`) | **73.33% (`110`)** | 48.8% | 805 s |
| `E2_open_d256` | `lccc+c4` / `d256 L2` / `250M` | **73.80% (`369`)** | 72.67% (`109`) | 55.8% | 1049 s |
| `E2_ext500M` | 同上 `--resume` 续训至 `500M` | 72.40% (`362`) | 72.00% (`108`) | 50.4% | 994 s |
| `E3_open_d192_l4` | `lccc+c4` / `d192 L4` / `250M` | 73.00% (`365`) | 72.67% (`109`) | 52.7% | 1267 s |
| `E4_all_d192` | `lccc+c4+wiki` / `d192 L2` / `200M` | 69.20% (`346`) | 71.33% (`107`) | 40.7% | 848 s |
| **`E5_d256_400M`** | `lccc+c4` / `d256 L2` / **`400M` 一次跑完** | **73.80% (`369`)** | **74.00% (`111`)** | **55.81%** | 1613 s |

1. **过门判定（`best.pt` = `step_37857` / `350,007,447` tok）**：
   - 门禁 ①：McNemar `b=89 / c=17`，$p=5.91\times10^{-13}$ ✅
   - 门禁 ②-A：`OOF 73.80%`（`369/500`）≥ `72.30%`（`362`）✅ 超 `7` 句
   - 门禁 ②-B：`T0_150 74.00%`（`111/150`）≥ `73.33%`（`110`）✅ 超 `1` 句
   - 对照 `B2_multi 59.40%`：整句净增 **`+72` 句（`+14.4pp`）**；`1-CER 92.41% → 95.09%`；分域 `work_office 70.8→87.5`、`homophone_zai 66.7→80.0`、`tech_dev 33.3→38.1`
   - 结论：**G2-R 双条件首次在同一检查点同时满足**，G3 解锁

2. **关键教训——续训（`--resume` + 放大 `--tokens`）会击穿已收敛模型**：
   - `train.py` 的 `lr_at_progress()` 按 `tokens_seen / args.tokens` 纯函数求学习率，resume 不恢复曲线位置；
   - `E2` 由 `250M` 续到 `500M` 时进度从 `1.0` 回落到 `0.5`，`lr` 由 `2.0e-4` 跳回约 `1.0e-3`（`5` 倍），`OOF 73.80% → 70.60%`（`275M`）后未恢复，`500M` 收于 `72.40%`；
   - `E2_ext500M` 判负；正确做法是在首次训练前定 `--tokens`，必须续训时把 `--lr` 压到断点值附近。

3. **检查点敏感性**：`E5` 内部 `300M 73.00% / 350M 73.80% / 375M 73.20% / 400M 72.60%`，`T0_150` 同步在 `68.67%～74.00%` 摆动；`best.pt` 按 OOF 择优保留，但该路线对检查点选择敏感，G3 须固定「OOF 最高」规则而非取末点。

4. **遗留项（阻塞 G4，不阻塞 G3 开工）**：
   - 延迟：`350M` 检查点 Python 侧 `p50 = 2.40 ms`、`p99 = 3.45 ms`，`p50` 超 §8.1 预算（`≤1.5 ms`）。此为评测侧 Python 耗时，`neural_lm.rs` 落地后须重新测量；
   - `E4`（含 `wiki`）全面低于开源主线，再次确认 `wiki` 不进发行权重。

5. **产物位置**（`<项目根>/tmp/lm_runs/g2r/runs/`，全部不入库）：`E1_open_d192` / `E2_open_d256` / `E3_open_d192_l4` / `E4_all_d192` / `E5_d256_400M` 各含 `best.pt` / `last.pt` / `history.jsonl` / `summary.json`；`E2_ext500M` 仅留 `summary.json` + `history.jsonl`。

### M7：G3-0 扩集管线、四重反向去污染与 `dev-2000` / `blind` 人工校验包就绪（`81ab3b4`）【实测】

1. **引擎同源注音与扩集工具链交付**：
   - 新增 [pinyin_align.py](../../tools/lm_train/pinyin_align.py)：基于 `resources/system_dict.db`（37.1 万词条）与 `engine/src/pinyin/mod.rs` 411 合法音节表执行最大对数词频 DP 分词注音，联合 `pypinyin` 交叉校验与未消歧多音字过滤；在 `sentence-blind-500.tsv` 全拼 450 句上，低/中风险子集（373 句）注音精确率达 **`99.73%`（372/373，仅 1 条 `谁 shei/shui` 口语差异）**。
   - 新增 [build_eval_sets.py](../../tools/lm_train/build_eval_sets.py)（`mine-c4` / `build` / `finalize`），同步为 [run_eval.py](../../tools/lm_train/run_eval.py) 增补 `--file` 自定义评测集支持、为 [pack_train_kit.py](../../tools/lm_train/pack_train_kit.py) 增补脚本清单；[test_tools.py](../../tools/lm_train/test_tools.py) 扩展至 **18/18 PASS**。
2. **未训练语料挖掘与四重零泄露反向去污染【实测】**：
   - 语料源：从未进入训练集的 C4-zh 14 分片（`00020..00033`，累计扫描 `745,696` 篇网页、保留 `99,207` 篇高质量散文，产出 `53,614` 条纯汉字独立候选句）；保留 `sentence-blind-500.tsv` 不动作为历史锚点，不混入新 `blind`。
   - **反向去污染**：对齐筛选后 `14,302` 条预候选句，单遍流式扫描全部训练语料 `lccc.txt`（`11,702,618` 行，命中 `7,534` 6-gram）+ `c4.txt`（`571,240` 行，新增命中 `9,470` 6-gram）+ `wiki.txt`（`10,290,299` 行，新增命中 `1,051` 6-gram），耗时 `104.12s`，共剔除 **`7,429 / 14,302`（`51.9%`）** 条存在隐藏 6-gram 碰撞的候选，保留 `6,873` 条零泄露净池。
   - **独立复检全零通过**：`dev_vs_hist=0`、`blind_vs_hist=0`、`blind_vs_dev=0`、`dev_vocab_unk=0`、`blind_vocab_unk=0`；`shortfalls={}`。
3. **8 域严格均衡切分产物（位于 `<项目根>/tmp/lm_g3_eval/`，不入库）**：
   - **`dev-2000.tsv`**（SHA256 `b851bd96b3ab5adf...`，精确 `2,000` 句）：`daily_chat 400`、`work_office 320`、`tech_dev 300`、`news_knowledge 300`、`homophone_de 180`（`的 60 / 得 60 / 地 60`）、`homophone_zai 150`（`在 75 / 再 75`）、`homophone_misc 150`、`abbrev_mixed 200`（`混拼 100 / 纯声母 100`）；已通过 `sentence_blind_eval.exe` 实跑解析验收。
   - **`blind` 人工校验包**（`<项目根>/tmp/lm_g3_eval/review/`，共 **`2,699` 句** = 目标 `2,000` + `35%` 冗余缓冲，其中 `low=2,316` / `med=383`）：按 300 句切为 9 批 UTF-8 BOM CSV（`blind_batch_01..09.csv`），并附带零依赖本地离线快捷键审核页 `blind_reviewer.html`（`1/Enter`=通过、`2`=修改、`3/Backspace`=剔除，实时显示 8 域配额条）及 `REVIEW-GUIDE.md`。
4. **待人工动作与遗留提示**：
   - 人工审完导出 `blind_reviewed.csv` 后执行 `build_eval_sets.py finalize` 自动复检并封板产出 `blind-2000.tsv`；
   - `abbrev_mixed` 抽检实测提示：在公开网页随机短句上，纯声母简拼因极高重码率导致粗排召回偏低（`B2_multi DecT16 = 2.2%`），人工审核 `batch_09` 时建议将非常用表达的纯声母条改为混拼（`EDIT`）或剔除（`DROP`），保留高频日常短句/专名纯声母。

### M8：G3-2 量化消融、`TSNL0001` 混合量化导出与双池零损验收（`1866b70`）【实测】

1. **7 组量化方案消融（`E5_d256_400M/best.pt`, `b2_multi_beam12`, 基线 FP32 `OOF 73.80% / T0_150 74.00%`）**：

| 量化方案 | 容器体积 | `blind-500` OOF（相对 FP32） | Full `best_w` | `T0_150` | 20 句黄金逐字 RMSE / MaxDiff | 结论 |
|---|---:|---:|---:|---:|---|---|
| `all_i8_row`（全量按行 INT8） | `3.52 MB` | `73.00% (-0.80pp)` | `73.40% (-0.40pp)` | `74.00%` | `0.0323 / 0.1197` | ❌ 超 `≤0.2pp` 门槛（瓶颈在共享 `emb.weight`） |
| `all_i8_g32`（全量 group-32 INT8） | `3.89 MB` | `73.40% (-0.40pp)` | `73.80% (+0.00pp)` | `74.00%` | `0.0187 / 0.0766` | ⚠️ 备选轻量档 |
| `emb_fp16 + blk_i8_row` | `5.30 MB` | `73.00% (-0.80pp)` | `73.60% (-0.20pp)` | `73.33%` | `0.0169 / 0.0681` | ❌ |
| **`hybrid`（`emb_fp16 + blk_i8_g32`）** | **`5.47 MB`** | **`74.00% (+0.20pp)`** | **`74.00% (+0.20pp)`** | **`74.67%`** | **`0.0095 / 0.0354`** | ✅ **锁定默认：≤6 MB 预算内零退化且支持 AVX2+F16C 单指令输出投影** |
| `emb_i8_row + blk_fp16` | `5.00 MB` | `73.00% (-0.80pp)` | `73.40% (-0.40pp)` | `74.00%` | `0.0294 / 0.0989` | ❌ |
| `emb_i8_g32 + blk_fp16` | `5.20 MB` | `73.40% (-0.40pp)` | `73.60% (-0.20pp)` | `74.00%` | `0.0149 / 0.0601` | ❌ |
| `all_fp16`（纯参考） | `6.78 MB` | `73.80% (+0.00pp)` | `73.80% (+0.00pp)` | `74.00%` | `0.0005 / 0.0021` | ❌ 超 `6.0 MB` 体积硬预算 |

2. **`TSNL0001` 容器规范与双评测池严格回读验收**：
   - 容器格式完全对齐 `engine/src/dictionary/mapped.rs`（32B 容器头 `MAGIC="TSNL0001"`, `version=1` + 24B 段目录 + 64B 对齐 `Sec 40 [META]` / `Sec 41 [VOCAB]` / `Sec 42 [WEIGHTS]`），支持 4 种张量 dtype（`0=f32`, `1=i8_row`, `2=f16`, `3=i8_g32`），启动校验 `vocab_sha256` 与 64B 对齐。
   - **正式导出容器** `<项目根>/tmp/lm_runs/g3/neural_lm_e5_hybrid.bin`（`5,734,080 B / 5.468 MB`，SHA256 `c9536cd5583102ce...`），通过 `export_tsnl.py verify` 与容器回读双池验收：
     - **`blind-500`（`b2_multi_beam12`, `n=500`）**：FP32 `73.80%` vs `hybrid` **`74.00%`（`+0.20pp`, 固定 `w=3.0` 配对 `b=1/c=0`, $p=1.0$）**，`T0_150` `74.00% → 74.67%`，8 分域零退化；
     - **全新零泄露 `dev-2000`（`eval_dev2000_b2_multi`, `n=2,000`）**：`B2_multi` 粗排 `40.75% (815/2000)` / `DecT16 = 62.40%` → `E5` FP32 OOF **`49.60%`** vs `hybrid` OOF **`49.60%`（`0.000pp` 零损耗）**，固定 `w=3.0` 仅 1/2000 句差异（`-0.050pp`, `b=0/c=1`, $p=1.0$）；相对 `B2_multi` 净增 **`+177` 句（`b=237/c=60`, $\chi^2=104.3, p=4.84\times 10^{-26}$）**，5 折一致选 `w=1.2`，8 分域全部显著正提升（均 $p < 0.008$），前缀 Trie 节点 `avg=31.3, p50=31, p99=53, max=73`。
3. **跨端黄金测试包交付**：
   - 入库无隐私小型合成测试包 `engine/tests/fixtures/neural_lm/`（`d=32, L=2, H=4`，含 `tiny_tf_fp32.tsnl` / `tiny_tf_hybrid.tsnl` / 20 句+3 Trie 批精确 `logprob + logZ` 黄金向量 `neural_lm_golden.json` `19.4 KB < 50 KB`）；
   - 本机导出真实模型黄金向量 `<项目根>/tmp/lm_runs/g3/e5_hybrid_golden.json`（`20.6 KB`）供 G3-3 `neural_lm.rs` 本地真模型数值一致性与 AVX2/F16C 延迟摸底。

### M9：G3-0 独立人工核验与 `finalize` 二次去污染补强（`a37d22f`）【实测】

1. **零泄露独立复检**（不复用 `build_eval_sets` 的实现）：`dev-2000` + `blind` 池共 `29,188` 个 6-gram，扫 `lccc 11,702,618` / `c4 571,240` / `wiki 10,290,299` 行，「跨标点拼接」与「仅块内」两种口径命中均为 `0`；`dev↔blind`、`dev/blind↔blind-500`、`dev/blind↔exam` 全为 `0`；`vocab`（`7,392` 汉字）零 `unk`；`dev` / `blind` 内部无重复句。`blind` 包 9 批 CSV 合计 `2,699` 行、全 UTF-8 BOM、`review_status` 全空（确认未审）。
2. **注音复核**：`blind-500` `450` 句整体精确率 `94.67% (426/450)`，其中 `77` 句标高风险并在建池阶段剔除；低/中风险 `373` 句 `99.73% (372/373)`（唯一差异为 `谁 shei/shui`）。`blind` 池简拼 `270` 条按 `segments` 逐字注音复核 `270/270` 合法。
3. **`dev-2000` 分层基线**（`b2_multi_beam12`，为 §M8 整体口径 `40.75%` 提供分层拆解）：`full_pinyin 44.10% (793/1800)`、`abbrev:mixed 20.60% (22/107)`、`abbrev:pure_initial 0.00% (0/93)`；纯声母 `Oracle` 仅 `1.10%`，池内几乎无正确答案——G3 报告须分层呈现，避免其稀释整体增益。
4. **内容抽检**：`dev-2000` 未走人工审核，抽检约 `5%~8%` 为病句/碎片/站点名（`D1802` / `D1805` / `D1817` / `D2000` / `D0664`），属 C4 自动挖掘固有噪声，指标解读需留余量。
5. **`finalize` 补强（`a37d22f`）**：未传 `--train-corpus` 时自动探测 `<项目根>/tmp/lm_corpus_clean/{lccc,c4,wiki}.txt` 执行二次反向去污染（防 `EDIT` 改出新句撞训练集），`eval_manifest.json` 新增 `train_corpus_used`，无语料时显式告警而非静默跳过；`REVIEW-GUIDE` 生成模板键位修正为 `2`=EDIT（原 `E` 无响应）；单测 `20/20`（新增「`EDIT` 后撞训练语料必须剔除」用例）。

### M10：G3-3 纯 Rust `neural_lm.rs` 推理引擎、AVX2/F16C 微核与真机 §8.1 性能达标（`8ee9832`）【实测】

1. **零外部推理依赖的纯 Rust 引擎交付**：
   - 新增 [engine/src/neural_lm.rs](../../engine/src/neural_lm.rs)（挂入 [engine/src/lib.rs](../../engine/src/lib.rs)，暂未接入 `sentence::decode_meta`，留待 G4）：复用 `mapped::{Backing, ContainerView}` 零拷贝 `mmap` 解析 `TSNL0001` v1；内置 FIPS 180-4 纯 Rust SHA-256 实现启动期 `vocab_sha256` 强校验、64B 段/张量对齐与维度字节校验，全程 fail-closed 零 `unwrap`/`panic`；
   - 实现四格式混合量化算子（`F32`/`F16`/`I8PerRowSym`/`I8G32Sym`）、拓扑有序前缀 Trie 批量 `CharTransformer` 前向、词表分块（`V_BLK=256`）L1d 流式在线 `logsumexp`、O(1) 定容跨按键 LRU 缓存（`DEFAULT_LRU_CAPACITY=512`，缓存 `KV + h_norm + log_Z`，新分叉字仅做 O(d) 点积补算）与 `DEFAULT_MAX_TRIE_NODES=128` 节点熔断；
   - `x86_64` 下运行期动态探测 `AVX2 + FMA + F16C` 走 `{6×2, 4×3, 2×4, 1×4}` 静态寄存器分块微核与向量化 `exp_f32x8` / `GELU(erf)`，非 AVX2 与 `i686` 32 位目标自动回退 100% 等价纯标量实现（含 `f64` 累加防长向量舍入漂移）。
2. **跨端数值一致性全绿（§6.4 门禁：`vs PyTorch < 1e-4`、`AVX2 vs 标量 < 1e-5`）**：
   - CI 合成包 `tiny_tf_fp32.tsnl`：`scalar_vs_py = 9.54e-7`、`avx2_vs_py = 9.54e-7`、`avx2_vs_scalar = 9.54e-7`；
   - CI 合成包 `tiny_tf_hybrid.tsnl`：`scalar_vs_py = 9.54e-7`、`avx2_vs_py = 9.54e-7`、`avx2_vs_scalar = 1.43e-6`；穷举全部 `65,536` 个 IEEE-754 `f16` 码位标量与 `_mm256_cvtph_ps` 逐位一致；
   - 本机真实 **`E5_d256_400M`（`5.468 MB`, `V=7,396`）** 20 句 + 3 Trie 批：`scalar_vs_py = 6.20e-6`、`avx2_vs_py = 6.68e-6`、`avx2_vs_scalar = 2.86e-6`、`logZ_vs_py = 4.77e-6`、Trie 整句 `avx2_vs_scalar = 7.63e-6`；
   - **2,500 句真实候选池离线重排零偏差复现**：`dev-2000`（`B2_multi`, `top_n=16, w=1.2`）`815/2000 (40.75%) → 992/2000 (49.60%)`（同步补测 `B0` 线上基线 `834/2000 = 41.70%`，`E5_hybrid` 相对 `B0` 净增 **`+7.90pp / +158` 句**，8 域全正）；`blind-500`（`b2_multi_beam12`, `top_n=16, w=3.0`）`297/500 (59.40%) → 370/500 (74.00%)`，与 Python 结果逐句 100% 一致。
3. **真机 Release 性能实测（[bench_neural_lm.rs](../../engine/examples/bench_neural_lm.rs)，`E5 d=256 L=2 H=8 V=7396`, `top_n=16`）——§8.1 四项硬预算全绿**：

| 指标维度 | §8.1 硬预算 | 真机 Release 实测（`Avx2FmaF16c`） | 过门 |
|---|---|---|---|
| 冷启动（`mmap + header + vocab SHA-256`） | `≤ 5.0 ms` | `avg = 0.423 ms` / **`p50 = 0.410 ms`** / **`p99 = 0.587 ms`** | ✅（8.5× 余量） |
| 容器未压缩体积 | `≤ 6.0 MB` | **`5.468 MB`**（`5,734,080 B`） | ✅ |
| 内存增量（常驻堆 + 512 槽 LRU + 激活缓冲） | 私有工作集增量 `≤ 16.0 MB` | `lm_heap 0.16 MB` + `session_heap 3.10 MB` = **`3.26 MB`**（含 `mmap 5.47 MB` 合计 `8.73 MB`） | ✅ |
| 连续打字单键延迟（`dev-2000` `n=3,037`, `LRU=512`, 命中率 `78.8%`） | **`p50 ≤ 1.5 ms` / `p99 ≤ 3.5 ms`** | `avg = 0.448 ms` / **`p50 = 0.405 ms`** / `p95 = 0.932 ms` / **`p99 = 1.531 ms`** | ✅（3.7× / 2.3× 余量） |
| 连续打字单键延迟（`blind-500` `n=3,243`, `LRU=512`, 命中率 `79.4%`） | **`p50 ≤ 1.5 ms` / `p99 ≤ 3.5 ms`** | `avg = 0.437 ms` / **`p50 = 0.398 ms`** / `p95 = 0.982 ms` / **`p99 = 1.312 ms`** | ✅ |
| 零缓存全冷 Trie 延迟（`dev-2000` `n=2,000`, 节点 `avg=31.3, p99=52`） | 仅作首键/整串粘贴最坏上界参考 | `avg = 3.119 ms` / `p50 = 3.028 ms` / `p99 = 5.687 ms` | 参考基线 |

4. **构建与单测门禁**：`rustfmt --edition 2024 --check`（新增 Rust 文件）✅、`cargo test --manifest-path engine/Cargo.toml --lib` **471 passed / 0 failed** ✅、`cargo build --release --target i686-pc-windows-msvc --manifest-path engine/Cargo.toml` 0 errors / 0 代码告警 ✅、`cargo test --target i686-pc-windows-msvc --lib neural_lm` 32 位真机实跑 **5/5 PASS**（`tiny_fp32 4.77e-7`, `tiny_hybrid 9.54e-7`）✅。
5. **G3 唯一剩余阻塞项**：人工完成 `<项目根>/tmp/lm_g3_eval/review/blind_reviewer.html` 审核并运行 `build_eval_sets.py finalize` 封板 `blind-2000.tsv` 后，执行单次封板评测即完结 G3 并进入 G4（接入 `sentence::decode_meta` 与同步 `ref_score`）。

### M11：G3 `blind-2000` 封板（人工 123 句 + AI 逐条判定，`9924417`）【实测】

1. **审核构成**：用户人工判定 `123` 句（`PASS 84 / DROP 17 / EDIT 22`）；剩余 `2,576` 句由 AI 按「病句/错字/碎片/广告/不良内容」逐条判定（`PASS 1,888 / DROP 688`）；配额守卫对 `work_office` / `tech_dev` / `news_knowledge` 回填 `81` 条（`soft` 优先）。
2. **数据修复**：`EDIT` 行中 `22` 条把 `segments` 误填进 `edited_pinyin`——`12` 条按 `edited_expected` 重注音、`10` 条清空回退原拼音；`finalize` 二次反向去污染扫 `lccc`（命中 `1`）/`c4`/`wiki`，剔除 `1` 条 `tech_dev` 编辑后条目。
3. **封板产物** `<项目根>/tmp/lm_g3_eval/final/blind-2000.tsv`：`2,000` 句，8 域精确配额（`400/320/300/300/180/150/150/200`），SHA256 `176d8dff577c0c22...`；`eval_manifest.json` 记录 `status_counts`（`PASS 2,052 / DROP 625 / EDIT 22`）、`reverse_decontam` 与 `train_corpus_used`（三份语料自动探测生效）。
4. **口径与残留（必须随 G3 结论披露）**：
   - 仅 `123` 句经人工校验，其余由 AI 判定，**非严格人工盲审**；LM 重排的统计结论需注明该限制，若门禁要求纯人工口径需另建子集复核；
   - 少量「广告/软文但通顺」句因人工 `PASS` 或配额回填保留（如 `B0001`「贵阳有机肥厂家为你解答」）；
   - 完整判定与理由见 `<项目根>/tmp/lm_g3_eval/review/blind_reviewed.csv` 与 `AI-REVIEW-LOG.md`。
5. **下一步**：对 `blind-2000.tsv` 执行**单次**封板评测（G3 只允许跑一次），结论回填本节。

### M12：Plan A 二次逐条审校重建 `blind-2000` v2 与 G3 单次封板盲测全绿过门（`1459145`）【实测】

1. **Plan A 二次独立逐条审计与净版 `blind-2000.tsv` v2 封板（封板评测前执行，全程不触碰模型打分）**：
   - 对 M11 产出的 `blind-2000.tsv` v1（SHA256 `176d8dff577c0c22...`，已留存备份 `blind-2000.v1_pre_plan_a.tsv`）开展 10 切片 × 200 句全量独立二次复审，检出 **`330` 条 P0**（含 18 条真实多音字/状语「地」标错、B2B 广告/SEO 标题、截断残句、机翻语病）与 **`372` 条 P1**（含 91 条无实操意义的任意长句纯声母简拼与域错配），保留 `1,298` 条无瑕原句；
   - 执行方案 A 重建：保留原句 `1,298` + 修正错别字/多音字/状语「地」 `31` + 修正域错配重分类 `102` + 非惯用纯声母转真实混拼 `63`（仅保留 `3` 条高频惯用纯声母）+ 从未入训的本地 C4-zh 14 分片以强文档级反垃圾规则补掘并 100% 逐条核验 `506` 条净替补句 = 精确 `2,000` 句；
   - **封板终版与独立零泄露复检**：`<项目根>/tmp/lm_g3_eval/final/blind-2000.tsv`（`172,171 B`，UTF-8 LF 无 BOM，SHA256 `32d4ab20b1d11848...`），8 域精确配额（`400/320/300/300/180/150/150/200`，字长 `6..16` / 均值 `11.03`；`homophone_de` 含 `的93/地62/得69`、`homophone_zai` 含 `再87/在66`；`abbrev_mixed` 含 `197` 混拼 + `3` 惯用纯声母、`0` 异常）；`vocab` `UNK=0`、`0` 重复；对 `dev-2000` / `blind-500` / `exam-cases` 6-gram 碰撞全为 **`0`**；独立流式重扫 `lccc.txt`（`11,702,618` 行）+ `c4.txt`（`571,240` 行）+ `wiki.txt`（`10,290,299` 行），块内与跨标点双口径碰撞均为 **`0`**（耗时 `140.30s`，覆盖 `12,061` 个唯一 6-gram）。
   - **披露口径**：本 v2 集经两轮独立全量逐条 AI 审计 + 初始 `123` 句人工校验 + 终版零泄露/多音字自动化全检，较 v1 彻底清除了广告/SEO/残句/多音字错误与纯声母噪声，仍注明为「人工抽检 + 双重独立全模型逐条审校」口径。
2. **G3 单次封板盲测总结果（严格锁定 `dev-2000` 权重 `w_nn = 1.2`，`B=12, N=16`, `TAISHEN_TUNING=tuning-eval-lm.json`，盲测零调参）**：

| 系统 | 整句 Top-1 | `DecTop-16` 池内率 | `1-CER` | 相对 `B2_multi`（`b/c`, $p$） | 相对现网 `B0`（`b/c`, $p$） |
|---|---:|---:|---:|---|---|
| **`B0`（现网 `legacy`）** | `50.20%` (`1,004/2,000`) | `70.60%` | `90.27%` | — | 基线 |
| **`B2_multi`（自建多域 n-gram）** | `51.00%` (`1,020/2,000`) | `72.45%` | `90.30%` | 基线 | `+0.80pp` (`201/185`, $p=0.445$) |
| **`B2_multi + E5 FP32`（`w=1.2`）** | `59.30%` (`1,186/2,000`) | `72.45%` | `92.51%` | `+8.30pp`（池回收 `38.69%`） | `+9.10pp` |
| **`B2_multi + E5 hybrid`（`TSNL0001`, `5.47 MB`, `w=1.2`）** | **`59.25%` (`1,185/2,000`)** | `72.45%` | **`92.51%`** | **`+8.25pp / +165`**（`b=219/c=54`, $\chi^2=98.5$, **$p=9.75\times 10^{-25}$**） | **`+9.05pp / +181`**（`b=315/c=134`, $\chi^2=72.2$, **$p=7.06\times 10^{-18}$**） |
| **Rust `neural_lm.rs`（`Avx2FmaF16c`, `w=1.2`）** | **`59.25%` (`1,185/2,000`)** | `72.45%` | — | **与 Python `TSNL0001` 精确零偏差一致** | 连续打字 `p50=0.388 ms / p99=1.230 ms`（`LRU=512` 命中 `78.5%`） |
| `PureNN`（`w=inf`，仅作诊断） | `57.35%` (`1,147/2,000`) | `72.45%` | `92.09%` | `+6.35pp` | `+7.15pp` |

   - **量化损耗门禁**：`E5 hybrid (59.25%)` 相对 `E5 FP32 (59.30%)` 仅差 **`-0.05pp`（`1/2,000` 句差异：`b=0/c=1`, $p=1.0$）**，远严于 `≤ 0.20pp` 硬门槛 ✅；
   - **分层拆解**：全拼 1,800 句 `B0 52.67% → B2_multi 52.94% → E5_hybrid 60.78%`（`+8.11pp` vs `B0` / `+7.84pp` vs `B2_multi`）；简拼 200 句 `B0 28.00% → B2_multi 33.50% → E5_hybrid 45.50%`（`+17.50pp` vs `B0` / `+12.00pp` vs `B2_multi`）。
3. **8 分域明细（全部 8 个域均同时高于 `B2_multi` 与 `B0`，零显著退化）**：

| 分域 | N | `B0` | `B2_multi` | `E5_hybrid (w=1.2)` | 池内率 (`B2`) | vs `B2_multi` (`b/c`, $p$) | vs `B0` (`b/c`, $p$) |
|---|---:|---:|---:|---:|---:|---|---|
| `abbrev_mixed` | 200 | `28.00%` | `33.50%` | **`45.50%`** | `52.50%` | **`+12.00pp`** (`25/1`, $8.05\times 10^{-7}$) | **`+17.50pp`** (`39/4`, $3.11\times 10^{-8}$) |
| `daily_chat` | 400 | `52.25%` | `54.75%` | **`60.25%`** | `74.75%` | **`+5.50pp`** (`39/17`, $4.56\times 10^{-3}$) | **`+8.00pp`** (`59/27`, $7.32\times 10^{-4}$) |
| `homophone_de` | 180 | `30.00%` | `35.00%` | **`42.22%`** | `65.56%` | **`+7.22pp`** (`19/6`, $0.0146$) | **`+12.22pp`** (`33/11`, $1.26\times 10^{-3}$) |
| `homophone_misc` | 150 | `48.00%` | `50.00%` | **`54.67%`** | `64.00%` | **`+4.67pp`** (`8/1`, $0.0391$) | `+6.67pp` (`20/10`, $0.0987$) |
| `homophone_zai` | 150 | `44.00%` | `46.67%` | **`58.67%`** | `78.67%` | **`+12.00pp`** (`21/3`, $2.77\times 10^{-4}$) | **`+14.67pp`** (`27/5`, $1.13\times 10^{-4}$) |
| `news_knowledge` | 300 | `49.33%` | `49.00%` | **`58.67%`** | `69.67%` | **`+9.67pp`** (`37/8`, $1.54\times 10^{-5}$) | **`+9.33pp`** (`47/19`, $7.56\times 10^{-4}$) |
| `tech_dev` | 300 | `66.33%` | `63.33%` | **`71.00%`** | `84.67%` | **`+7.67pp`** (`35/12`, $1.09\times 10^{-3}$) | `+4.67pp` (`45/31`, $0.135$) |
| `work_office` | 320 | `62.50%` | `59.06%` | **`68.12%`** | `78.12%` | **`+9.06pp`** (`35/6`, $4.87\times 10^{-6}$) | **`+5.62pp`** (`45/27`, $0.0444$) |

4. **Rust `neural_lm.rs` 真机盲测延迟复核（`blind-2000`, `top_n=16`, `Avx2FmaF16c`）**：前缀 Trie 内部节点 `avg=29.5 / p50=29 / p99=50 / max=63`；零缓存全冷 Trie `avg=2.846 ms / p50=2.789 ms / p99=4.894 ms`；连续打字（`LRU=512`, `n=2,979`, 命中率 `78.5%`）**`avg=0.374 ms / p50=0.388 ms / p95=0.772 ms / p99=1.230 ms / max=1.744 ms`**，内存占用 `mmap 5.47 MB + total_heap 3.26 MB`（§8.1 四项硬预算全绿）。
5. **阶段门裁定**：G3 全部通过判据（显著超越 `B2_multi`、显著超越现网 `B0`、`hybrid` vs FP32 退化 `0.05pp ≤ 0.20pp`、8 分域无一退化、Rust vs Python 零偏差与 §8.1 性能全绿）**一次性封板通过，正式解锁 G4**（将 `neural_lm.rs` 接入 `sentence::decode_meta`、同步更新单块精确词 `ref_score`、新增默认关闭的 `Tuning` 开关、重标定严格模式 `sentence_lm_floor` 并跑全套 `exam`/`corpus_eval`/`i686`/性能门禁）。

### M13：G4 引擎主链路集成、双量纲严格地板标定与全量门禁过门（`b57701b`）【实测】

1. **引擎主链路集成与工程防呆**：
   - [tuning.rs](../../engine/src/tuning.rs) 升级至 `schema_version = 3`（向后兼容 v1/v2），新增默认关闭的 `neural_lm_weight = 0.0`（`0.0..=10.0`）、`neural_rerank_top_n = 16`（`1..=64`）、`neural_beam_width = 12`（`4..=64`）与神经整句专用严格地板 `neural_sentence_lm_floor = -12.5`（`-60.0..=0.0`）；
   - [neural_lm.rs](../../engine/src/neural_lm.rs) 新增 `NeuralLmOverride`（`TAISHEN_NEURAL_LM_FILE` fail-closed / `off` / 默认 `<lm_dir>/neural_lm.bin`）、`TS_NEURAL_LM_OFF`、`init(lm_dir)`（**`neural_lm_weight <= 0.0` 时零文件 IO、零 `mmap`、零 LRU 堆分配**）、单锁复用 512 槽 LRU 会话、`sanitize_context`（提取尾部 ≤16 连续汉字，标点/英文结尾自动置空且绝不入日志）与 `clear_global_cache`，并挂入 [dictionary/mod.rs](../../engine/src/dictionary/mod.rs) 启动链；
   - [sentence.rs](../../engine/src/sentence.rs) 在 `decode_meta_with_boundaries` 内完成 Top-N 融合重排，把 `char_graph` 因 `words < min_words` 跳过的单块精确词参照（最多 4 条）并入同一次前缀 Trie 批量打分并同步更新 `ref_score`（杜绝 §7.1 跨量纲 `sentence_delta_limit` 误剪枝），超 `DEFAULT_MAX_TRIE_NODES=128` 熔断静默回退粗排；仅在 `entries[..rerank_n]` 内排序并打标 `neural_scored = true`；
   - [lib.rs](../../engine/src/lib.rs) 实施**双量纲严格模式地板**（`sentence_neural_scored=true` 走 `neural_sentence_lm_floor`，2 音节 `decode_two_syllables` 与未重排/熔断整句仍走 `sentence_lm_floor = -6.5`），放宽 `RankKey` 的 `score_freq` 映射至 `(sc + 1000.0).clamp(0.0, 2000.0)` 防超长句触底，并在切入英文/密码框模式（`set_ascii_mode(false→true)`）或关闭上下文联想时清空神经 LRU 缓存（对齐 §4.5 隐私边界）。
2. **默认关闭等价性与纯排序模式（`english_prefix_demote_oov = 0`）真实 `Engine` 端到端实测**：
   - **默认关闭（`w=0.0`，即使显式传入模型路径）**：`blind-500` `297/500 (59.4%)`、`exam` `284/290`、`corpus_eval` `word/full 82.8% / word/mixed 86.4% / neg T1-OOV 7.3%`，与 M5 `B2_multi` 100% 一致且零 `[neural_lm]` 日志/分配 ✅；
   - **开启 `w=1.2`（`B2_multi + E5_hybrid`，真实 `Engine::process_key`）**：
     - **`dev-2000`**：真实 `Engine Eng T1` = **`992 / 2,000 (49.60%)`**（8 分域全口径与离线 Python / Rust `bench_neural_lm` **逐句零流失 `0/2,000` 偏差**，`1-CER = 89.0%`）；
     - **`blind-500`**：`Eng T1` 从 `59.4% (297/500)` → **`72.4% (362/500, +13.0pp)`**，`Eng T3` `76.8% → 79.8%`，`1-CER` `92.4% → 95.0%`，8 分域全正（`Eng T1 72.4% ≥ Dec T1 72.2%`）；
     - **全局护栏**：`exam` **`284/290 → 285/290`**（修复 `mamama`，`0` 新增失败）；`corpus_eval` `word/full 82.8%`（多字 `98.3%`）、`word/mixed 86.4%`（Top-3 `97.9% → 98.1%`）、负例 `T1-OOV 7.3% → 7.1%`。
3. **严格模式（`english_prefix_demote_oov = 2`）双量纲地板标定（仅用 `corpus_eval` + `exam`，严禁触碰封板 `blind-2000`）**：

| 严格模式配置 | `blind-500` Top-1 | `exam` (290) | `word/full` / `mixed` | 负例 `T1-OOV` | 负例 `T5-OOV` | `en_prefix` | `code_ident` | `keyboard` |
|---|---:|---:|---|---:|---:|---:|---:|---:|
| `B0`（现网 `legacy`, `floor=-6.5`, `w=0`） | `63.2%` (`316/500`) | `288/290` | `82.8% / 86.4%` | `1.3%` | `2.2%` | `0.4%` | `17.9%` | `8.5%` |
| `B2_multi`（`floor=-6.5`, `w=0`） | `59.4%` (`297/500`) | `282/290` | `82.8% / 86.4%` | `2.0%` | `2.9%` | `1.1%` | `19.1%` | `8.5%` |
| `E5_hybrid`（未重标定单一 `-6.5` 反例） | `4.0%` (`20/500`) ❌ | `274/290` | `82.8% / 86.4%` | `0.5%` | `1.6%` | — | `3.5%` | `0.0%` |
| `E5_hybrid`（双量纲 `nf=-11.0`） | `68.8%` (`344/500`) | `280/290` | `82.8% / 86.4%` | `0.7%` | `1.6%` | `0.4%` | `5.8%` | `7.0%` |
| `E5_hybrid`（双量纲 `nf=-12.0`） | `71.8%` (`359/500`) | `283/290` | `82.8% / 86.4%` | `1.0%` | `1.9%` | `0.5%` | `10.4%` | `8.5%` |
| **`E5_hybrid`（双量纲 `nf=-12.5`，默认锁定）** | **`72.0%` (`360/500`)** | **`283/290`** | **`82.8% / 86.4%`** | **`1.1%`** | **`2.0%`** | **`0.5%`** | **`12.1%`** | **`8.5%`** |
| `E5_hybrid`（双量纲 `nf=-13.0`） | `72.0%` (`360/500`) | `283/290` | `82.8% / 86.4%` | `1.2%` | `2.1%` | `0.6%` | `12.7%` | `11.3%` |

   - **锁定 `neural_sentence_lm_floor = -12.5` + `sentence_lm_floor = -6.5`**：严格模式下整句较 `B0` 净增 **`+8.8pp`**、较 `B2_multi` 净增 **`+12.6pp`**，同时总负例 `T1-OOV (1.1%)` 与 `T5-OOV (2.0%)` 双双**优于现网 `B0 (1.3%/2.2%)` 与 `B2_multi (2.0%/2.9%)`**（`neg/code_ident` 从 `19.1%` 骤降至 `12.1%`），`exam` 相对 `B2_multi` `+1`（`282→283/290`），单词零退化。
4. **真机端到端延迟、OS 实测内存与跨目标构建门禁（全部过门）**：
   - **Windows OS 进程私密内存实测**（`GetProcessMemoryInfo` 跑 `probe_perf` 长短句）：`w=0.0` `peak_private = 11.51 MB / peak_ws = 41.34 MB` → `w=1.2` `peak_private = 13.39 MB / peak_ws = 48.37 MB`，**私密内存增量 `+1.88 MB`（`≤ 16.0 MB` 硬预算，8.5× 余量）**，总工作集含 `5.47 MB` 只读 mmap 页仅 `+7.04 MB` ✅；
   - **空载 CPU 实时打字延迟**：`probe_perf`（200 轮）2 音节词（`zhongguo/beijing/nihao/women`）零开销，`dianjishiyong`（13 键整句）`24.28 → 24.89 ms`（热 LRU 合计仅 `+0.61 ms`）；`lat_stage` 冷启动逐键 `jintiantianqi` 稳态每键增量 `+0.05 ~ +0.76 ms`（末键 `3.304 → 3.351 ms`）、`womenyiqi` 末键 `1.049 → 1.567 ms`、`zhongguorenmin` 末键 `2.459 → 3.785 ms` ✅；
   - **构建与单测全绿**：`rustfmt --edition 2024 --check` ✅、Python `tools/lm_train` 单测 **20/20 PASS** ✅、`cargo test --manifest-path engine/Cargo.toml --lib -- --test-threads=1` **476 passed / 0 failed** ✅、`cargo build --release --target i686-pc-windows-msvc --manifest-path engine/Cargo.toml` 0 errors / 0 代码告警 ✅、32 位 `i686` 真机运行 `neural_lm`（7/7）+ `tuning`（10/10）+ `neural_rerank`（2/2）**19/19 PASS** ✅。
5. **阶段门裁定**：G4 全部门禁通过，**正式解锁 G5**（将 `lm_b2_multi.bin` → `lm_ours.bin` 与 `neural_lm_e5_hybrid.bin` → `neural_lm.bin` 及 `tuning.json` 纳入本机原子部署，严格遵守 `AGENTS.md` 隔离桌面收尾约束开展 ≥ 1 周日常 Dogfood）。

### M14：G5 本机原子部署完成（`v0.1.97`，进入 ≥ 1 周真实打字 Dogfood）（`f7b0700`）【实测】

1. **打包与安装链升级**：
   - [engine/Cargo.toml](../../engine/Cargo.toml) 版本号由 `0.1.96` 升至 **`0.1.97`**；
   - [package.ps1](../../package.ps1)、[install/install_latest.ps1](../../install/install_latest.ps1)、[install/install.ps1](../../install/install.ps1) 与 [install/install.nsi](../../install/install.nsi) 补齐 `lm_ours.bin`（`B2_multi`）与 `neural_lm.bin`（`E5_hybrid`）的映射防冲突改名（`Move-Aside-Mapped` / `.old.<ts>`）、AppContainer/LPAC 只读 ACL 授权与卸载清理；
   - `.\package.ps1` 全链路通过：词库对账（`2026.11.26.2`）✅、x64 + i686 Release 静态库 ✅、CMake x64 + x86 Release + `uiAccess="true"` 清单校验 ✅、5 项二进制与 NSIS 安装包 `TaishenIME-Setup-0.1.97.exe`（`134.8 MB`）本机自签证书签名全部 `Valid` ✅。
2. **本机原子部署与全量校验（`<ProgramFiles>\TaishenIME`）**：
   - 五产物版本号、签名与 `platform/windows/out` SHA256 100% 一致：`taishen_server.exe`（`0.1.97.0`, `Valid`, `FD89D015...`）、`taishen_ime.dll`（`3E18C8D6...`）、`taishen_ime_x86.dll`（`16F46B08...`）、`taishen_ime_imm32.ime`（`5C644055...`）、`taishen_ime_imm32_x86.ime`（`1EFAE7EC...`）；
   - 双自建模型部署与 SHA256 精确一致：`lm\lm_ours.bin`（`31.54 MiB`, `209505E7F1546F3F...`）、`lm\neural_lm.bin`（`5.47 MiB`, `C9536CD5583102CE...`），AppContainer/LPAC ACL 14 项就绪；
   - TSF CLSID 注册表 x64 与 x86（`WOW6432Node`）均指向 `<ProgramFiles>\TaishenIME\taishen_ime*.dll`；
   - **G5 Dogfood 可逆开关**：写入 `<ProgramFiles>\TaishenIME\tuning.json`（`schema_version=3`, `english_prefix_demote_oov=2`, `sentence_lm_floor=-6.5`, `neural_lm_weight=1.2`, `neural_rerank_top_n=16`, `neural_beam_width=12`, `neural_sentence_lm_floor=-12.5`），既对安装版 `taishen_server.exe` 自动生效又与开发仓 `cargo test` 零干扰；删除或改名该文件即可一键退回纯 n-gram（`w=0.0`）。
3. **Windows 隔离桌面收尾（严格遵循 `AGENTS.md`）**：
   - 检测到终端运行于隐藏桌面 `exebox-*`（非 `Default`），已立即结束脚本误启的 `taishen_server.exe` 并确认残留进程数 `0`、命名管道 `\\.\pipe\taishen-ime-render` 已释放（`exists=False`）；由用户在交互桌面任意应用中直接打字自愈拉起新版服务端（或手动启动 `<ProgramFiles>\TaishenIME\taishen_server.exe`）。
4. **G5 观察期重点关注项（≥ 1 周 Dogfood 后决定是否过 G6 默认开启）**：
   - 首选整句质量、响应体感延迟、无崩溃/无候选窗失踪；
   - `sentence_delta_limit = 2.0` 在 `w=1.2` 下对次优备选句（如异边界结构歧义 `tahuilai` 的 `#2 他会来`）是否偏紧——若实测需要，可在 `tuning.json` 免重编微调至 `3.0~3.5`。

### M15：G6 默认开启切换与二期 §5.4 / §5.5 训练管线及 28.4 万难负例套件就绪（`248f1ed`）【实测】

1. **G6 默认开启切换与量纲修复（用户明确跳过单人 DF 直接推进 G6 与二期）**：
   - [engine/src/tuning.rs](../../engine/src/tuning.rs)：`Tuning::default()` 与 `FIELDS` 将 `neural_lm_weight` 默认值由 `0.0` 切换为 **`1.2`**、`neural_sentence_lm_floor` 精调锁定为 **`-13.1`**；保留三路一键回退（`tuning.json` 置 `0.0` / `TS_NEURAL_LM_OFF=1` / `TAISHEN_NEURAL_LM_FILE=off`）；
   - [engine/src/lib.rs](../../engine/src/lib.rs)：修复神经融合态两处量纲错位——① `sentence_delta_limit` 次优剪枝分差按 `1 + w_nn` 归一回纯 n-gram 尺度（恢复 `tahuilai -> 他会来` 及大量合法 `#2/#3` 整句）；② 短混拼共识破平加分（`0.6`）按同比例缩放（保障 `shurus / shurushi -> 输入时` 与 `haisyouxi -> 还是有些 / 还是游戏`）。
   - **G6 零配置默认开启全量门禁实测**（无任何 `TAISHEN_TUNING`/`LM`/`NEURAL_LM` 环境变量覆盖）：
     - **`blind-500`（严格模式默认态）**：`Eng T1 = 361/500 (72.2%)`（vs G4 `72.0%` +0.2pp）、**`Eng T3 = 82.0%`（vs G4 `79.8%` +2.2pp，`Oracle 399→411/500`）**；一键回退 `TS_NEURAL_LM_OFF=1` 精确回落 `297/500 (59.4%)`；
     - **`dev-2000`（纯排序 `w=1.2`）**：`Eng T1 = 994/2,000 (49.7%)`（vs G4 `992` +2）、**`Eng T3 = 58.4% (1,168/2,000)`（vs G4 `55.1%` +3.3pp / +65 句）**；
     - **全局护栏**：`exam` **`283/290 (97.6%)`**（已知缺陷 `11/11`）；`corpus_eval` 正例 `STOTAL T1 72.6% / T3 88.8% (+0.4pp) / T5 93.6% (+0.4pp)`、`word/full 82.8%`（多字 `98.3%`）、`word/mixed 86.4%`；`nf = -13.1` 负例 `STOTAL T1-OOV = 1.3% / T5-OOV = 2.2%`（追平现网 `B0 1.3%/2.2%`，大幅优于 `B2_multi 2.0%/2.9%`；`neg/code_ident = 13.3%` vs `B0 17.9%`）；
     - **构建与单测**：`rustfmt --edition 2024 --check` ✅、`cargo test --release --lib -- --test-threads=1` **`476 passed / 0 failed`** ✅、`cargo build --release --target i686-pc-windows-msvc` 零错误零代码告警 ✅。
2. **二期机会诊断（只读 `dev-2000` + `blind-500`，严禁触碰封板 `blind-2000`）**：
   - `dev-2000` 池内错题 `256/2,000 (12.80pp)` 中，**`69.1%`（177 条）正确答案排 `#2`**、**`84.8%`（217 条）排 `#2–3`**；**`60.2%`（154 条）为单字同音混淆**、`93.8%` 为 1–2 字混淆（Top 单字混淆：`他/她/它 23`、`的/地/得 22`、`哪/那 8`、`再/在 8`、`与/于 4`）；
   - `dec_top1` 正确但被 `RankKey` 压到非首位的跨层损失在 `dev-2000` 与 `blind-500` 上均为 **`0`**（`0/256`、`0/500`），证实当前阶段 §7.2 全局 LTR 边际收益近乎为零，二期聚焦 **§5.4 判别微调 + §5.5 软标签蒸馏**（零延迟/零体积增量）。
3. **二期工具链与 28.4 万真实难负例池产出（`<项目根>/tmp/lm_p2/`，不入库）**：
   - [build_disc_dataset.py](../../tools/lm_train/build_disc_dataset.py)：仅从商用合规 `lccc.txt + c4.txt` 蓄水池挖掘并并行同源注音 **`360,000`** 句（`general_chat 105,733`、`general_web 91,384`、`homophone_de 39,020`［含 `得 17,640 / 地 5,543`］、`homophone_pronoun 36,000`［含 `她 12,600 / 它 9,000 / 哪 5,400`］、`homophone_misc 30,263`、`homophone_zai 28,800`［含 `再 17,280`］、`abbrev_mixed 28,800`），四重去污染词表 `27,730` 条 6-gram 零泄露；
   - [dump_disc_pool.rs](../../engine/examples/dump_disc_pool.rs)：10 线程纯 `B2_multi`（`TS_NEURAL_LM_OFF=1, beam=12, top_n=16`）实跑 `360,000` 句（`1,342s` / `268 sent/s`），产出 **`284,062` 条可达多候选竞争池**（可达率 `78.9%`，`202.3 MB`，其中 `B2_multi` 错题 `79,404` 条，含 `homophone_pronoun` 错题 `15,105` 条 / `B2` 命中仅 `38.4%`）；独立复核 `284,062/284,062` 对四套评测集 **0 泄露**；
   - [train_disc.py](../../tools/lm_train/train_disc.py) + [score_teacher_local.py](../../tools/lm_train/score_teacher_local.py) + [run_p2_gpu.sh](../../tools/lm_train/run_p2_gpu.sh) + [pack_train_kit.py](../../tools/lm_train/pack_train_kit.py)：Python 工具链单测 **`22/22 PASS`**（含 `score_disc_batch` 与逐条打分 `1e-5` 精确一致、§5.4/§5.5 全模式梯度与 `TSNL0001` 兼容导出验证）；真 `E5_d256_400M/best.pt` 局部 2 步冒烟验证 Step-0 与 G3/G4 精确 0 差（`dev-2000 992/2,000`, `T0_150 74.00%`），1 步微调即抬升至 `993` / `74.67%`；
   - **GPU 训练套件就绪**：`<项目根>/tmp/lm_p2/p2_train_kit.tar`（`43` 文件、`1,438.9 MB`，`kit_manifest.json` SHA256 全验通过，`run_p2_gpu.sh` 纯 Unix LF），可直接拷贝至独立 GPU 训练机运行 `P2_D1..D5` 消融实验。

### M16：二期 7 槽位 GPU 消融、`P2_D2` 冠军模型零损导出与 `v0.1.98` 本机原子部署（待提交）【实测】

1. **云端 GPU 消融总览（Google Colab Pro：T4 高 RAM + L4 24GB，累计仅耗 `~17 CU`，全程严守红线未触碰封板 `blind-2000.tsv`）**：
   - 阶段 A（§5.5 老师打分）：使用 Apache-2.0 开源基座 **`Qwen/Qwen3-8B-Base`** 在 L4（`batch_cands=128`，显存 `20.0/22.5 GB`）完成全部 **`284,062`** 组（`4,498,094` 条候选句）精确对数似然打分（耗时 `18,453.7s` / `5.13h`）；
   - 阶段 B（§5.4 判别微调 + §5.5 软标签蒸馏，全部 7 槽位从一期 `E5_d256_400M/best.pt` 热启动，`w_nn=1.2, ce_alpha=0.25, epochs=2`）：

| 槽位 | 策略摘要 | 最优步 | `val_ppl` 漂移 | `dev-2000@w1.2` | `dev OOF` (`best_w`) | `blind-500@w1.2` |
|---|---|---:|---:|---:|---:|---:|
| 一期 `E5` 基线 | 预训练基线 | `0` | `47.37 (×1.000)` | `49.60% (992)` | `49.60% (1.2)` | `72.00% (360)` |
| `P2_D1_disc_lr5e5` | 纯判别 `lr=5e-5` | `1479` | `51.37 (×1.084)` | `51.20% (1,024, +32)` | `51.20% (1.2)` | `73.80% (369)` |
| **`P2_D2_disc_lr2e5_upw`** | **纯判别 `lr=2e-5` + 误差域加权 + `hard_boost=1.3`** | **`2958`** | **`51.35 (×1.084)`** | **`51.40% (1,028, +36)`** | **`51.40% (1.2)`** | **`74.00% (370)`** |
| `P2_D3_kd_pure` | 强 KL `β=0.50, T=2, lr=5e-5` | `1479` | `55.00 (×1.161)` | `50.00% (1,000, +8)` | `49.55% (1.2)` | `73.00% (365)` |
| `P2_D4_kd_fused` | 强融合 KL `β=0.50, T=2, lr=5e-5` | `1479` | `57.32 (×1.210)` | `49.70% (994, +2)` | `49.35% (2.5)` | `72.20% (361)` |
| `P2_D6_upw_kd010_T3` | 轻 KL `β=0.10, T=3` + `D2` 配方 | `7395` | `52.14 (×1.101)` | `51.15% (1,023, +31)` | `51.15% (1.2)` | `74.20% (371)` |
| `P2_D7_upw_kd015_T4` | 轻 KL `β=0.15, T=4` + `D2` 配方 | `4437` | `51.56 (×1.089)` | `50.95% (1,019, +27)` | `50.80% (1.2)` | `74.00% (370)` |
| `P2_D8_upw_kd010_fused` | 轻融合 KL `β=0.10, T=3, tw=0.6` + `D2` 配方 | `4437` | `56.11 (×1.185)` | `51.20% (1,024, +32)` | `51.15% (1.2)` | `73.40% (367)` |

   - **选模结论**：锁定 **`P2_D2_disc_lr2e5_upw`（`s2958`）** 为二期正式交付模型；在 `3.5M` 字级小模型 + 28.4 万精确标注可达难负例池上，纯判别微调配合低学习率与同音域加权已将判别容量推至极值，额外叠加 8B BPE 大模型 KL 软标签会引入轻微 PPL 漂移与次优候选噪声（降权至 `β=0.10` 后虽由 `+2/+8` 回升至 `+31/+32`，仍略低于纯判别 `P2_D2` 的 `+36`）。
2. **容器零损导出与真实 Rust 引擎门禁实测（零延迟增量 / 零体积增量）**：
   - `export_tsnl.py` 导出 `<项目根>/tmp/lm_p2/runs/P2_D2_disc_lr2e5_upw/neural_lm_p2_d2_hybrid.bin`（`5,734,080 B / 5.468 MB ≤ 6.0 MB`，SHA256 `32475b2e4823039d...`，`verify` 通过）；FP32 vs `hybrid` 回读 **`dev-2000 0.000pp`**（`51.40%` vs `51.40%`, `b=1/c=1`）、**`blind-500 0.000pp`**（`74.00%` vs `74.00%`, `b=0/c=0` 逐句零差），黄金 RMSE `0.0103`；
   - **真实 Rust `Engine` 端到端实测**：
     - **`dev-2000`（纯排序 `w=1.2`）**：`Eng T1 = 1,030/2,000 (51.5%)`（相对一期 `E5 994` **`+36 句 / +1.8pp`**）、`Eng T3 = 59.2% (1,185, +17 句)`；核心分域 `homophone_de` `38.9% → 47.8% (+8.9pp)`、`homophone_misc` `46.7% → 50.0% (+3.3pp)`、`news_knowledge` `52.7% → 55.0% (+2.3pp)`、`work_office` `56.3% → 58.4% (+2.1pp)`、`homophone_zai` `48.7% → 50.7% (+2.0pp)`；
     - **`blind-500`（默认严格态）**：`Eng T1 = 371/500 (74.2%)`（相对一期 `E5 72.2%` **`+2.0pp / +10 句`**，相对现网 `B0 63.2%` **`+11.0pp`**）、`Eng T3 = 82.8% (+0.8pp)`、`Oracle = 415/500 (83.0%)`；
     - **全局护栏与严格地板微调**：`exam = 283/290 (97.6%)`（已知缺陷 `11/11`）、`corpus_eval` 正例 `STOTAL T1 = 72.9% (+0.3pp) / T3 = 88.9% / T5 = 93.7%`；因 `P2_D2` 的 `val_ppl` 微移 `×1.084` 使短混拼 `shurus -> 输入时` 每字分略低于 `-13.1`，按 `ln(51.35/47.37)×1.2 ≈ 0.1` 将 [engine/src/tuning.rs](../../engine/src/tuning.rs) 默认 `neural_sentence_lm_floor` 由 `-13.1` 精调为 **`-13.2`**，保障 `shurus -> 输入时` 稳居 `#2` 且 `cargo test --lib -- --test-threads=1` **479 passed / 0 failed** 全绿。
3. **`v0.1.98` 打包签名与本机原子部署**：
   - [engine/Cargo.toml](../../engine/Cargo.toml) 升至 **`0.1.98`**，`resources/lm/neural_lm.bin` 切换为 `P2_D2_hybrid`（SHA256 `32475B2E4823...`）；`package.ps1` 全链路通过，五产物与 `TaishenIME-Setup-0.1.98.exe`（`135.1 MB`）签名全部 `Valid`；
   - `install/install_latest.ps1` 本机原子部署完成：清理 M14 遗留 `<ProgramFiles>\TaishenIME\tuning.json` 令 `v0.1.98` 内置默认值生效；五产物版本号（`0.1.98.0`）、签名与 `platform/windows/out` SHA256、`lm_ours.bin` / `neural_lm.bin` SHA256 及 x64 / x86（`WOW6432Node`）TSF CLSID 注册路径全部校验一致；
   - **Windows 隔离桌面收尾（`AGENTS.md`）**：检测到隐藏桌面 `exebox-*`，已立即结束 `taishen_server.exe` 并确认残留进程 `0`、命名管道 `\\.\pipe\taishen-ime-render` 已释放（`pipe_exists=False`），用户在交互桌面任意应用中直接打字即可自动拉起新版 `v0.1.98` 服务端。

### M17：三期去偏判别微调（`b2_tech20 + P3_D1`）全量门禁验收与 `v0.2.0` 本机原子部署（待提交）【实测】

1. **三期云端 3 槽位并行消融（Colab Pro，4 域 `lccc/c4/tech_industry/office_c4` + `b2_tech20` 粗排池，全程严守红线未触碰封板 `blind-2000.tsv`）**：

| 槽位 | 最优步 | `val_ppl` 漂移 | `dev-2000@w1.2` (`b2_tech`) | `dev OOF` (`best_w`) | `blind-500@w1.2` (`b2_tech`) | 结论 |
|---|---:|---:|---:|---:|---:|---|
| P3 `init` 基线 | `0` | `47.84 (×1.000)` | `50.90% (1,018)` | `50.80% (1.0)` | `74.60% (373)` | 新粗排基线 |
| **`P3_D1_debiased_lr2e5`** | **`10126`** | **`52.05 (×1.088)`** | **`52.70% (1,054, +36)`** | **`52.55% (1.2)`** | **`78.00% (390, +17)`** | 🏆 **全场最优（`OOF` 最高且 `best_w=1.2`、`daily_chat` 仅 `-1` 句）** |
| `P3_D2_debiased_lr3e5_tech` | `8435` | `52.66 (×1.101)` | `52.60% (1,052, +34)` | `52.15% (1.0)` | `78.40% (392, +19)` | `tech_dev 69.67%` 最高，但 `daily_chat` 降 `1.0pp` |
| `P3_D3_debiased_gentle` | `10126` | `50.65 (×1.059)` | `52.45% (1,049, +31)` | `52.45% (1.0)` | `78.00% (390, +17)` | 温和对照 |

2. **容器零损导出、严格地板重标定与真实 Rust 引擎门禁实测**：
   - `export_tsnl.py` 导出 `<项目根>/tmp/lm_p3/runs/P3_D1_debiased_lr2e5/neural_lm_p3_d1_hybrid.bin`（`5,734,080 B / 5.468 MB ≤ 6.0 MB`，SHA256 `b8663507b6af71e4...`，`verify` 通过）；固定生产权重 `w=1.2` 下 FP32 vs `hybrid` 回读 **`dev-2000 52.70% vs 52.70% (0.000pp, b=1/c=1)`**、**`blind-500 78.00% vs 78.00% (0.000pp, b=0/c=0 逐句零差)`**、**`T0_150 81.33% vs 81.33%`**，黄金 RMSE `0.0105`；
   - **严格地板 `nf` 三档标定（`b2_tech20 + P3_D1_hybrid`）**：`-13.2`（`T1-OOV 1.7%`, `code_ident 21.4%`）→ `-12.8`（`1.4%`, `16.2%`）→ `-12.5`（`1.3%`, `15.0%`）→ **`-12.2`（锁定：`blind-500` 稳在 `390/500 = 78.0% / EngT3 88.0%` 零损，`corpus_eval` 正例 `73.4% / 89.6% / 94.5%` 零损，负例 `neg/code_ident 14.5%` / `neg/english_prefix 0.6%` / `neg/keyboard_run 8.5%` / 总 `T1-OOV 1.3% / T5-OOV 2.1%` 全面优于 `B0 1.3%/2.2%`，且 `shurus` 候选干净保 `输入是 / 输入时 / 输入`）**；
   - **真实 Rust `Engine` 全量门禁汇总**：
     - **`blind-500`（默认严格态）**：`Eng T1 = 390/500 (78.0%)`（相对二期 `P2_D2 74.2%` **`+3.8pp / +19 句`**，相对旧 `B0 63.2%` **`+14.8pp`**）、`Eng T3 = 88.0% (+5.2pp)`、`Oracle = 453/500 (90.6%, +7.6pp)`、`1-CER = 96.3%`；分域 `tech_dev 45.7%→60.0% (+14.3pp)`、`work_office 72.5%→80.0% (+7.5pp)`、`homophone_zai 84.0%→88.0%`、`news_knowledge 90.0%→92.0%`；
     - **`dev-2000`（纯排序 `w=1.2`）**：`Eng T1 = 1,054/2,000 (52.7%)`（相对二期 `+24 句`，相对一期 `E5 +60 句`）、`Eng T3 = 60.9% (+1.7pp)`、`Oracle = 1,283/2,000 (64.2%, +5.0pp)`；
     - **全局护栏与构建**：`exam = 285/290 (98.3%)`（L1 `96/96`、L2 `60/60` 双满分，已知缺陷 `11/11`）、`corpus_eval` 正例 `73.4% / 89.6% / 94.5% / Oracle 98.1%`；`rustfmt --check` ✅、`cargo test --lib -- --test-threads=1` **484 passed / 0 failed** ✅。
3. **`v0.2.0` 打包签名与本机原子部署**：
   - [engine/Cargo.toml](../../engine/Cargo.toml) 升至 **`0.2.0`**，[engine/src/tuning.rs](../../engine/src/tuning.rs) 默认 `neural_sentence_lm_floor` 更新为 **`-12.2`**；`resources/lm/lm_ours.bin` 切换为 `lm_b2_tech20.bin`（SHA256 `01C0D768CB4C...`）、`resources/lm/neural_lm.bin` 切换为 `neural_lm_p3_d1_hybrid.bin`（SHA256 `B8663507B6AF...`）；
   - `package.ps1` 全链路通过：五产物与 `TaishenIME-Setup-0.2.0.exe`（`100 MB` 瘦身版）签名全部 `Valid`；
   - `install/install_latest.ps1` 本机原子部署与全量校验通过：五产物版本号（`0.2.0.0`）、签名与 `platform/windows/out` SHA256、`lm_ours.bin` / `neural_lm.bin` SHA256 及 x64 / x86（`WOW6432Node`）TSF CLSID 注册路径全部一致；
   - **Windows 隔离桌面收尾（`AGENTS.md`）**：检测到隐藏桌面 `exebox-*`，已结束并二次复核 `taishen_server.exe` 残留进程 `0`、命名管道 `\\.\pipe\taishen-ime-render` 已释放（`pipe_exists=False`），用户在交互桌面任意应用中直接打字即可自动拉起新版 `v0.2.0` 服务端。

#### 【后续追加模板（完成 G2-R GPU 训练 / G3 / G4 / G5 / G6 时按此格式贴至本节下方）】

```markdown
### M<序号>：<阶段门与一句话结论>（`<commit>`）【实测】
- 语料 / 模型快照：
- 核心指标对比（同池 `B2` vs `B0` vs `T0` vs 本实验，含 McNemar `b/c/p` 与双回收率）：
- 全局护栏 & 性能预算核对（`exam` / `word/full` / `T1-OOV` / 延迟 / 体积 / 内存）：
- 阶段门结论与遗留问题：
```

---

## 五、滚动更新日志

| 日期 | 里程碑 | 提交 | 摘要 |
|---|---|---|---|
| `2026-11-29` | `M1 (G0 / G1-1)` | `179e68d` | 评测基建、`B1.1` 三缺陷修复（`31.2% → 38.2%`）、宽束扫描与 §8.1 硬预算锁定 |
| `2026-11-29` | `M2 (G1-2)` | `3a3af40` | 150 句零泄露 AI 盲测上限 `T0`（`66.67%` vs `40.00%`）、冻结 `B=12, N=16` 与 G2 双判据 |
| `2026-11-29` | `M3 (G2-1 / G2-2 / G2-2b)` | `97e210d` | 字级 LM 全套工具链（11/11 单测）、5 组同语料探针（P5 达 `43.8%`, $p=3.94\times 10^{-4}$）、维基单域壁垒归因与 G2 门拦截 |
| `2026-11-29` | 台账建档 | `03d6ce2` | 建立可逐阶段增量更新的 `LM-DELIVERY-TRACKER.md` 并接入 `docs/index.md` |
| `2026-11-29` | `M4 (G2-R 前置语料)` | `d8f25d3` | 下载 LCCC large + C4-zh 20 分片（`2.00 GB` 压缩 / `7.39 GB` 解压 / gzip 21/21 全绿），实测 C4 可用率 `44.2%`、LCCC 单对话 `37` 汉字，推算可产出约 `9 亿`汉字 |
| `2026-11-29` | `M5 (G2-R 就绪)` | `1db00cd` | 多域清洗与 memmap（开放 `378.1M` + 对照 `77.8M` tok）、`B2_multi` 评测（`59.4%` / `DecT16 85.2%` 反超 `B0`）、`B2_multi_wiki` 对照、`T0_multi_150`（`83.33%`）、锁定 `72.30% / 73.33%` 门禁、`train_kit`（42 文件/`1,449.9 MB`）与 15/15 单测就绪 |
| `2026-11-30` | `M6 (G2-R 过门)` | `2c22ec4` | 独立 GPU 机跑 E1–E5 五槽位；`E5_d256_400M` 在 `350M` 点同时越过双门（`OOF 73.80% / T0_150 74.00%`，$p=5.91\times10^{-13}$，池回收 `55.81%`）；`E2` 续训至 `500M` 因 lr 重启回退判负；G3 解锁 |
| `2026-11-30` | `M7 (G3-0 扩集就绪)` | `81ab3b4` | 交付 `pinyin_align.py`（`blind-500` 低/中风险 `99.73%`）与 `build_eval_sets.py`（18/18 单测）；未训练 C4 14 分片挖掘 + 对 `lccc+c4+wiki` 全量反向去污（剔除 `51.9%` 碰撞），产出零泄露 `dev-2000.tsv` 与 `2,699` 句 `blind` 人工校验包（9 批 CSV + 离线 HTML 工作台） |
| `2026-11-30` | `M8 (G3-2 量化与导出)` | `1866b70` | 交付 `export_tsnl.py`（19/19 单测）；7 组量化消融锁定 `hybrid`（`emb FP16 + 骨干 INT8-g32`，`5.47 MB <= 6.0 MB`），`blind-500` `+0.20pp`（`b=1/c=0`）、`dev-2000` OOF `0.00pp` 零损（`40.75%→49.60%`, `b=237/c=60`, $p=4.84\times 10^{-26}$）；交付 CI 与真模型黄金测试包，解锁 G3-3 `neural_lm.rs` |
| `2026-11-30` | `M9 (G3-0 人工核验)` | `a37d22f` | 独立复检零泄露（`29,188` 个 6-gram 双口径命中 `0`）与注音（整体 `94.67%` / 低中风险 `99.73%`）；补 `dev-2000` 三档分层基线（纯声母 `Oracle 1.10%`）；`finalize` 默认二次反向去污染 + `REVIEW-GUIDE` 键位修正 + 单测 `20/20` |
| `2026-11-30` | `M10 (G3-3 Rust 引擎)` | `8ee9832` | 交付纯 Rust 零依赖 `neural_lm.rs`（`TSNL0001` mmap + SHA-256 + AVX2/FMA/F16C 微核 + 512 槽 LRU）；真机 `E5` 误差 `≤6.68e-6`、`dev-2000`/`blind-500` 与 Python 逐句一致、§8.1 四项硬预算全绿、`cargo test --lib` 471/471 + `i686` Release 零告警通过 |
| `2026-11-30` | `M11 (G3 blind v1 封板)` | `9924417` | 人工 `123` 句 + AI 逐条判定 `2,576` 句（`DROP 625`），配额回填 `81` 条；修复 `22` 条 `EDIT` 行的 `edited_pinyin` 误填；二次去污染剔除 `1` 条；产出 `blind-2000.tsv` v1（SHA256 `176d8dff...`） |
| `2026-12-01` | `M12 (G3 封板过门)` | `1459145` | Plan A 二次逐条审校重建 `blind-2000.tsv` v2（SHA256 `32d4ab20...`，独立三语料双口径零泄露，`197` 混拼 + `3` 惯用纯声母）；**G3 单次封板盲测（锁定 `w=1.2` 零调参）全绿通过**：`B2_multi + E5_hybrid` **`59.25% (1,185/2,000)`**，vs `B2_multi` `+8.25pp` ($p=9.75\times 10^{-25}$)、vs `B0` `+9.05pp` ($p=7.06\times 10^{-18}$)、8 域全正、`hybrid` vs FP32 `-0.05pp`（`≤0.2pp`）、Rust vs Python 精确一致、`p50=0.388 ms / p99=1.230 ms`；正式解锁 G4 |
| `2026-12-01` | `M13 (G4 集成过门)` | `b57701b` | `sentence::decode_meta` 接入 `neural_lm.rs`（同步重排单块参照 `ref_score` + `Tuning` v3 默认关闭 `w=0` + `TAISHEN_NEURAL_LM_FILE` fail-closed + 双量纲严格地板 `neural_sentence_lm_floor=-12.5` + 隐私清缓存）；默认关闭 100% 等价零 IO；开启 `w=1.2` 纯排序 `dev-2000 992/2,000 (49.60%)` 零流失、`blind-500 72.4%`、`exam 285/290`；严格模式 `blind-500 72.0%`、负例 `T1-OOV 1.1%` 优于 `B0 1.3%`；私密内存增量 `+1.88 MB ≤ 16 MB`、`cargo test --lib` 476/476 + `i686` Release 零告警 + 32 位 19/19 全绿；正式解锁 G5 |
| `2026-12-01` | `M14 (G5 本机部署)` | `f7b0700` | 版本升至 `0.1.97`，打包/安装链补齐 `lm_ours.bin` 与 `neural_lm.bin` 部署、AppContainer ACL 与卸载清理；`package.ps1` 五产物 + NSIS 全签通过；`install_latest.ps1` 原子部署并写入 `<ProgramFiles>\TaishenIME\tuning.json`（`w=1.2, nf=-12.5`）且按 `AGENTS.md` 清理隔离桌面服务端与命名管道，进入 ≥ 1 周 Dogfood |
| `2026-12-01` | `M15 (G6 默认开启 + 二期套件)` | `248f1ed` | 跳过单人 DF 完成 G6 默认开启（`neural_lm_weight=1.2, nf=-13.1` + `delta`/共识量纲归一化；`blind-500 72.2% / EngT3 82.0%`、`dev-2000 EngT3 58.4% (+3.3pp)`、`exam 283/290`、负例 `T1-OOV 1.3%` 追平 `B0`、`476/476` + `i686` 全绿）；交付二期 §5.4/§5.5 完整工具链（`22/22` 单测）与四重零泄露 `284,062` 条真实粗排难负例池，打包 `p2_train_kit.tar`（`1,438.9 MB`，SHA256 全验通过）就绪上 GPU 机 |
| `2026-12-02` | `M16 (二期消融验收 + v0.1.98 部署)` | `cc41542` | Colab Pro（T4+L4）完成 `Qwen3-8B-Base` 450 万候选打分与 7 槽位消融（`P2_D1..D4` + `P2_D6..D8`）；冠军 `P2_D2_disc_lr2e5_upw` 导出 `hybrid`（`5.468 MB`，`0.000pp` 零损），真引擎 `dev-2000 51.5% (+36 句)`、`blind-500 74.2% (+2.0pp)`、`exam 283/290`、`corpus_eval T1 72.9%`；`nf` 精调 `-13.2` 保 `479/479` 单测全绿，完成 `v0.1.98` 打包签名与本机原子部署（含隔离桌面清理） |
| `2026-12-03` | `M17 (三期去偏验收 + v0.2.0 部署)` | 待提交 | Colab Pro 三进程并行完成 `P3_D1..D3` 消融；冠军 `P3_D1_debiased_lr2e5` 导出 `hybrid`（`5.468 MB`，`w=1.2` `0.000pp` 零损）配对 `lm_b2_tech20.bin`，真引擎 `blind-500 78.0% (+3.8pp / EngT3 88.0% / Oracle 90.6%)`、`dev-2000 52.7% (+24 句 vs P2 / +60 句 vs E5)`、`exam 285/290 (98.3%)`、`corpus_eval T1 73.4%`；`nf` 重标定 `-12.2` 压低负例至 `T1-OOV 1.3% / T5-OOV 2.1%`（优于 `B0`），`484/484` 单测全绿，完成 `v0.2.0`（`100 MB`）打包签名与本机原子部署（含隔离桌面清理） |
