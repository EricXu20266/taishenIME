# 泰深自建语言模型 — G2-R 独立 GPU 训练机运维与验收手册（Runbook）

> **当前阶段边界声明【实测】**：按本轮工作流分工，本地 15.9 GB 内存主机（无 GPU）已完成多域清洗、去污染、三域二进制 memmap 制备、`B2_multi` / `B2_multi_wiki` n-gram 评测、`T0_multi_150` 盲标上限与训练套件打包校验；**尚未执行任何真实神经 LM 训练**。本手册供用户在独立 GPU 训练机上直接复现、启动与验收 G2-R 实验。
>
> **脱敏约束**：全篇路径统一使用 `<项目根>` 或远端解包目录 `<KIT_ROOT>`，不包含任何本机绝对路径或私有数据标识。

---

## 一、就绪套件资产与打包校验【实测】

本地已通过 `<项目根>/tools/lm_train/pack_train_kit.py` 产出完全自包含的非涉密训练套件：

- **本地路径**：`<项目根>/tmp/lm_runs/g2r/train_kit/`（受 `.gitignore` 保护，不入库）
- **套件体量**：**`42` 个文件，合计 `1,520,288,206` 字节（`1,449.9 MB`）**，已附带完整 SHA256 清单 `kit_manifest.json`
- **已验证完整性**：
  - `pack_train_kit.py verify --kit-dir tmp/lm_runs/g2r/train_kit`：**`PASS: 42 个文件全部一致 (1449.9 MB)`**
  - 独立环境单元测试（以 `<KIT_ROOT>` 为工作目录模拟无 `resources/system_dict.db` 的远端 GPU 机器）：`python -m unittest discover -s tools/lm_train -p "test_*.py" -v` → **`Ran 15 tests in 4.095s, OK (skipped=1)`**（仅 `TestVocab.test_from_system_dict_save_load_and_blind_coverage` 因无字典库跳过，其余 14 项涵盖 `clean_corpus` / `spill_merge` / 多域加权采样 / 预取确定性 / `--resume` 断点续训 / `pack_train_kit` / 前缀 Trie 评估与训练冒烟全部通过）
  - 脚本换行符复检：`tools/lm_train/run_g2r_gpu.sh` 为纯 LF（**`CRLF: 0 LF: 124`**），Linux Bash 可直接执行

### 套件内部目录清单

| 相对路径 | 文件数 | 内容说明 |
|---|---:|---|
| `kit_manifest.json` | 1 | 全量 42 文件的字节数、SHA256、域列表与评测池列表 |
| `tools/lm_train/` | 15 | 完整训练、重排评测、校验与 `run_g2r_gpu.sh` 启动脚本（不含任何词库或原始文本） |
| `data/vocab.json` | 1 | 封闭基础汉字词表（`vocab_size = 7,396`，`vocab_sha256 = 31af62ca2ddecc45...`，文件 SHA256 `50322880cdbccaae...`） |
| `data/lccc/` | 7 | `MIT` 口语语料 memmap（`36,566,503` train spans / **`308,518,108`** train tokens；`182,531` val spans / `1,539,117` tokens） |
| `data/c4/` | 7 | `ODC-BY` 网页散文 memmap（`5,830,485` train spans / **`69,617,935`** train tokens；`29,478` val spans / `352,554` tokens） |
| `data/wiki/` | 7 | `CC-BY-SA-4.0` 隔离对照 memmap（`6,513,918` train spans / **`77,824,214`** train tokens；`32,717` val spans / `391,063` tokens） |
| `eval/b2_multi_beam12/blind_nbest.jsonl` | 1 | 500 句盲测 `B=12` 主评测候选池（4,343,830 B，SHA256 `7217de55354b835b...`） |
| `eval/b2_multi_beam24/blind_nbest.jsonl` | 1 | 500 句盲测 `B=24` 宽束附测候选池（4,344,090 B，SHA256 `27d2fc6f2e30faac...`） |
| `eval/b2_multi_wiki_beam12/blind_nbest.jsonl` | 1 | `E4_all_d192` 专配的含维基对照组 `B=12` 候选池（4,344,744 B，SHA256 `6f53a5c280471426...`） |
| `eval/t0_probe/perm_map.json` | 1 | `T0_multi_150` 150 句分层抽样映射文件 |
| `eval/t0_probe/t0_report_150.json` | 1 | `T0_multi_150` 实测上限基线（`B2_multi 63.33% → T0 83.33%`） |

---

## 二、传输到 GPU 训练机与开机预检

1. **传输目录或归档打包**：
   - 直接使用 `rsync` / `scp` 将 `<项目根>/tmp/lm_runs/g2r/train_kit/` 同步至 GPU 机器目标目录 `<KIT_ROOT>`；
   - 如需单文件 tar 打包传输，可在本地再次执行 `pack_train_kit.py pack ... --archive tmp/lm_runs/g2r/g2r_train_kit.tar`（不压缩打 tar 约 1.45 GB，传输后 `tar -xf` 解出即可）。
2. **远端软件依赖**：Linux + NVIDIA CUDA 驱动 + Python 3.10+ + PyTorch（支持 CUDA，建议 `torch >= 2.1`，支持 `bf16` 或 `fp16`）+ `numpy`。
3. **强制一键预检（必须通过后再开训）**：

```bash
cd <KIT_ROOT>
bash tools/lm_train/run_g2r_gpu.sh check
```

预检脚本按序执行三步：
1. `pack_train_kit.py verify --kit-dir "$KIT_ROOT"`（确认 42 个文件零损坏）；
2. 打印 `torch` 版本、CUDA 可用性、GPU 型号与 `bf16` 支持状态；
3. 运行 `unittest`（15 项测试应报 `OK (skipped=1)`）。

---

## 三、四组 GPU 实验槽位矩阵【代码实证】

`<项目根>/tools/lm_train/run_g2r_gpu.sh` 固化了四组正交对照实验（支持按槽位名单独执行或 `all` 顺序全跑）：

| 槽位名 | 语料域配比 | 许可证性质 | 模型结构 (`--arch tf`) | 训练预算 / 评估步频 | 初始学习率 | 默认评测对象 |
|---|---|---|---|---:|---:|---|
| **`E1_open_d192`**（主验证组） | `lccc=0.50, c4=0.50` | `MIT + ODC-BY`（可商用） | `d=192, L=2, H=6`, `drop=0.05` | `200M` tok / 每 `20M` | `2.5e-3` | `b2_multi_beam12` + `beam24` + `T0_multi_150` |
| **`E2_open_d256`**（加宽对照） | `lccc=0.50, c4=0.50` | `MIT + ODC-BY`（可商用） | `d=256, L=2, H=8`, `drop=0.05` | `250M` tok / 每 `25M` | `2.0e-3` | `b2_multi_beam12` + `beam24` + `T0_multi_150` |
| **`E3_open_d192_l4`**（加深对照） | `lccc=0.50, c4=0.50` | `MIT + ODC-BY`（可商用） | `d=192, L=4, H=6`, `drop=0.05` | `250M` tok / 每 `25M` | `2.0e-3` | `b2_multi_beam12` + `beam24` + `T0_multi_150` |
| **`E4_all_d192`**（科学对照） | `lccc=0.45, c4=0.35, wiki=0.20` | 含 **`CC-BY-SA-4.0`**（禁发行） | `d=192, L=2, H=6`, `drop=0.05` | `200M` tok / 每 `20M` | `2.5e-3` | `b2_multi_wiki_beam12` + `b2_multi_beam12` + `T0_multi_150` |

> **训练与评测精度机制【代码实证】**：
> - 训练前向由 `--amp` 控制（`auto` 在 CUDA 上优先选 `bf16`，其次带 `GradScaler` 的 `fp16`；`--device auto` 自动选中 GPU）；
> - 每个评估检查点的前缀 Trie 重排评测在 `rerank_eval.py` 内部显式包裹 `torch.amp.autocast(device_type=device.type, enabled=False)`，**强制使用 FP32 精确全字表 `log_softmax`**，确保跨机器/跨精度的候选取词得分零误差。
> - `train.py` 默认使用 `--prefetch 4`（CUDA 异步确定性批次预取，支持固定 `seed` 精确复现采样序列），且在每个 `eval_every_tokens` 触发点同时刷新 `last.pt`（含 `model` / `optimizer` / `scaler` / `scheduler` / `rng_state`），避免断连丢失整次训练。

---

## 四、常用启动、环境变量覆盖与断点续训

### 4.1 推荐执行顺序

先跑通主验证组 `E1_open_d192`（观察前 2 个评估点 20M/40M 确认吞吐、`val_ppl`、8 域 `charPPL` 与回收率斜率后，再按需决定跑 `E2` / `E3` / `E4` 或直接 `all`）：

```bash
cd <KIT_ROOT>
# 单跑 E1（建议用 tmux / nohup 挂起，日志重定向到 runs/E1.log）
bash tools/lm_train/run_g2r_gpu.sh E1_open_d192 2>&1 | tee runs/E1_open_d192.log

# 依次全量跑 E1..E4
bash tools/lm_train/run_g2r_gpu.sh all 2>&1 | tee runs/g2r_all.log
```

### 4.2 显存与吞吐调节环境变量

`run_g2r_gpu.sh` 支持直接通过环境变量覆盖默认配置（默认值见括号）：

| 环境变量 | 默认值 | 用途说明 |
|---|---|---|
| `PYTHON_BIN` | `python3`（回退 `python`） | 指定虚拟环境解释器路径 |
| `BATCH_SIZE` | `512` | 若小显存卡 OOM，可降至 `256` 并配合 `EXTRA_ARGS="--grad-accum 2"` 保持等效总批大小 |
| `SEQ_LEN` | `32` | 默认上下文窗口长度 32 汉字 |
| `AMP_MODE` | `auto` | 可显式指定 `bf16` / `fp16` / `none` |
| `TOP_N` | `16` | 重排候选池截断上限（已冻结为 16） |
| `SEED` | `42` | 训练采样、权重初始化与 OOF 随机种子 |
| `EXTRA_ARGS` | `""` | 透传额外 CLI 参数给 `train.py`（如 `--compile`、`--grad-accum 2`、`--resume ...`） |

示例（开启 `torch.compile` 加速）：

```bash
EXTRA_ARGS="--compile" bash tools/lm_train/run_g2r_gpu.sh E1_open_d192
```

### 4.3 意外中断断点续训

因每次评估检查点均会保存完整恢复态 `runs/<slot>/last.pt`，中断后只需通过 `EXTRA_ARGS` 指定 `--resume`（注意 `--tokens` 应仍为该槽位总预算）：

```bash
EXTRA_ARGS="--resume runs/E1_open_d192/last.pt" bash tools/lm_train/run_g2r_gpu.sh E1_open_d192
```

---

## 五、实验回传物与 G2-R 过门验收核对清单

### 5.1 需从 GPU 训练机取回的产物（放至本地 `<项目根>/tmp/lm_runs/g2r/runs/`，禁止入库）

每个已完成槽位 `<slot>` 下必须回传：
- `runs/<slot>/best.pt`（按 OOF Top-1 择优保留；若 `E1`–`E3` 过门，将作为 `G3` 导出 `TSNL0001` 与量化黄金包输入）
- `runs/<slot>/last.pt`（最终完整状态）
- `runs/<slot>/history.jsonl`（每轮 `eval_every_tokens` 的 `val_ppl`、分域 `val_ppl_by_domain`、8 域 `charPPL`、`OOF T1`、`best_w`、`T0_150` 回收与分位延迟轨迹）
- `runs/<slot>/summary.json`（最终全量结果摘要，注意确认末尾存在正常结束时间戳与最终评测段落）

### 5.2 G2-R 双条件门禁验收表（对照 [EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md](EXP-G2R-CORPUS-AND-B2-MULTI-2026-11-29.md)）

对**开源商用主线槽位**（`E1` / `E2` / `E3` 中表现最佳者，必须在 `b2_multi_beam12` 同池上同时达标，**不得事后更改**）：

- [ ] **门禁 ①**：500 句全量（`best_w`）与 5-Fold OOF 相对 `B2_multi (w=0, 59.40%)` 均满足 McNemar 精确 **$p < 0.05$**
- [ ] **门禁 ②-A（500 句 `DecTop-16` 回收率 $\ge 50\%$）**：OOF `T1` 达 **$\ge 72.30\%$**（整句 **$\ge 362/500 = 72.40\%$**，相对 `B2_multi` 净增 **$\ge +65$** 句，同步大幅高于 `B0 63.20%`）
- [ ] **门禁 ②-B（`T0_multi_150` 回收率 $\ge 50\%$）**：150 句 `T0` 子集 OOF 达 **$\ge 73.33\%$**（**$\ge 110/150$**，净增 **$\ge +15$** 句）
- [ ] **许可证合规复核**：入选拟交付 `G3` 的模型权重**不得**来源于含 `wiki` 的 `E4_all_d192` 槽位（仅作科学对比参考）
- [ ] **后续动作**：全部通过后解锁 **G3**（扩集至 `>= 2,000` 句并人工校验 + 确定模型结构与 INT8 量化导出 `TSNL0001` + 编写 `neural_lm.rs` + 跨端黄金一致性单测 + 验证 §8.1 四项硬预算）
