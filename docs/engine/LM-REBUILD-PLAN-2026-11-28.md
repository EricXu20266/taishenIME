# 语言模型自建方案（2026-11-28）

> **目标**：把语言模型数据从「外部来源」换成「自建语料统计」，同步换掉源数据布局与解析层。
> **范围**：数据管道 + 引擎解析层 + 打包分发。不动排序逻辑、不动词库。
> **性质**：分两阶段，第一阶段保持旧路径可回退。

---

## 一、现状：两层架构，只有第一层需要替换

| 层 | 位置 | 规模 | 性质 |
|---|---|---|---|
| **源数据解析** | `engine/src/lm.rs` 的 `SourceLm`（L173–390） | ~220 行 | 读外部布局的源文件，转成运行时容器 |
| **运行时容器** | `lm.rs` 的 `Lm` + `mapped.rs` 的 `TSLM0001` | ~1000 行 | **自研格式**，mmap 零拷贝（`SEC_LM_META/SEG_A/SEG_B/W2I`） |

**关键结论**：运行时容器是我们自己的格式，**只有 `SourceLm` 这一层读的是外部布局**。

所以替换范围比想象的小——删掉 `SourceLm`，让自建数据直接产出运行时容器即可。

### 1.1 现有数据流

```
lm_data.bin（源文件，外部布局）
      ↓ SourceLm::load 解析
      ↓ SourceLm::to_container_bytes
lm_cache.bin（TSLM0001 容器）      ← 首次或校验失败时重建
      ↓ Lm::load_from_cache mmap
运行时查询：unigram(id) / backoff(id) / bigram(prev,curr) / id_of(word)
```

`load_from_cache(cache_path, data_len, words_len)` 用源文件长度做失效校验——这是唯一强耦合点。

### 1.2 调用面（替换后必须保持兼容）

| 调用点 | 用途 |
|---|---|
| `lib.rs:721/729/4891` | `lm::unigram(word)` 做低频桶破平与轻量校准 |
| `mod.rs:3387/3413/3504/3544/3829` | 判断词是否在 LM 词表内（准入判断） |
| `sentence.rs` | `bigram_lift` 与整句 Viterbi 转移打分 |

**只要 `lm::unigram` / `id_of` / `bigram` 的语义不变，上层零改动。**

---

## 二、目标数据流（替换后）

```
语料（维基 dump + 论坛 + 对话库）
      ↓ tools/build_lm.py：分词 → 统计 → 平滑 → 量化
lm_ours.bin（TSLM0002 容器，直接可 mmap）
      ↓ Lm::load mmap
运行时查询（接口与现在完全一致）
```

**没有中间源文件，没有解析层，没有缓存重建。**

---

## 三、数据管道

### 3.1 语料

| 来源 | 体积 | 说明 |
|---|---:|---|
| `taishen-dict/tmp/dumps/` | 3.4 GB | 维基原始 dump，主统计源 |
| `taishen-dict/tmp/nga_corpus.txt` | 1.1 MB | 论坛口语 |
| `taishen-dict/tmp/taishen-bak.db` | 368 MB | 真实中文对话 |

### 3.2 词表

**用 `output/system_dict.db` 全量 37.1 万词**，不用外部词表。

理由：词表必须与词库一致——否则会出现「词库有这个候选，但 LM 没有它的 id」的断层。

### 3.3 统计

```python
# unigram
for each 词 in corpus: count[word] += 1

# bigram（仅统计两端都在词表内的词对）
for each 相邻词对 (w1, w2) in segmented_corpus:
    if w1 in vocab and w2 in vocab:
        bigram[(w1, w2)] += 1
```

**剪枝阈值**（关键参数，必须给数据）：

| 参数 | 初值 | 依据 |
|---|---|---|
| bigram `min_count` | 5 | 低于 5 次的共现噪声大；需实测边数与覆盖的权衡 |
| 每前词最多保留后继数 | 64 | 控制出度分布（长尾剪掉） |
| 词表 | 全量 37.1 万 | 与词库对齐 |

**产出预估**：边数 200–500 万（VS 现有 458 万），体积约 10–15MB。

### 3.4 平滑：Katz Backoff

```python
# 折扣（Good-Turing 简化版，D = 0.75）
if bigram_count(w1, w2) > 0:
    P(w2|w1) = D * count(w1,w2) / count(w1)
else:
    P(w2|w1) = alpha(w1) * P_unigram(w2)

# backoff 权重
alpha(w1) = (1 - sum(折扣保留的概率)) / (1 - sum(所有已知后继的 P_unigram))
```

**为什么选 Katz 而不是 Kneser-Ney**：KN 需要绝对折扣与续接概率修正，实现复杂、边界情况多；Katz 在 bigram 上效果足够，且量化后精度差距被 16 档吃掉。

### 3.5 量化

沿用现有档位（已实测够用，P6 证明 8-bit 无提升空间）：

| 表 | 档位 | 区间 | 步长 |
|---|---:|---|---:|
| unigram | 256 | 按实际分布定 | 自适应 |
| bigram | 16 | 按实际分布定 | 自适应 |
| backoff | 256 | 按实际分布定 | 自适应 |

**注意**：区间不要照抄现有值，按我们的实际统计分布重新定（min/max 由数据决定）。

---

## 四、新容器格式 TSLM0002

### 4.1 布局

```
[header: magic "TSLM0002" (8B) + version (4B) + flags (4B)]
[sec 30: meta]     node_count(4) + src_hash(8) + 三张量化表(1024 + 64 + 1024)
[sec 31: seg_a]    node_count × 5B：23-bit 边起始 + 8-bit unigram idx + 8-bit backoff idx
[sec 32: seg_b]    edge_count × 3B：20-bit 后继 id + 4-bit bigram idx
[sec 33: w2i]      词 → id 映射（复用现有格式：有序词表 + 二分）
[sec 34: neural]   预留段（当前空；将来放 embedding + 投影矩阵）
[toc]
```

### 4.2 相对旧格式的三处变化

| 项 | 旧（TSLM0001） | 新（TSLM0002） |
|---|---|---|
| 数据来源 | 解析外部源文件后转存 | **自建统计直出** |
| 缓存校验 | 依赖源文件长度 | 依赖 `src_hash`（语料指纹），源文件概念消失 |
| neural 段 | 无 | **预留 sec 34**（空段也写 TOC 项，避免将来改格式） |

**为什么保留位布局**：seg_a/seg_b 的位打包是「大词表 + 量化」的通用做法（23-bit 索引 + 8-bit 档位索引），不是某家特有。改它会波及 `Lm` 全层，收益为零。

---

## 五、引擎改造清单

| 文件 | 改动 | 规模 |
|---|---|---|
| `engine/src/lm.rs` | **删除 `SourceLm` 整层**（L173–390，约 220 行）+ 相关单测 | −220 行 |
| `engine/src/lm.rs` | `Lm::load` 改为直接读 `lm_ours.bin`；`load_from_cache` 删除 | −80 行 |
| `engine/src/dictionary/mapped.rs` | 新增 `LM_CONTAINER_MAGIC_V2 = "TSLM0002"`、`SEC_LM_NEURAL = 34` | +3 行 |
| `engine/src/dictionary/mod.rs` | `init` 里 LM 加载路径改为 `resources/lm/lm_ours.bin` | ~5 行 |
| `engine/src/lm.rs` | 保留 `unigram/backoff/bigram/id_of/ids_of` 签名不变 | 0 |

**净减约 300 行**（删解析层，加新魔数）。

### 5.1 兼容性

- `lm::unigram` 返回 `Option<f32>`：语义不变（词不在 LM 词表 → None）
- `lm::id_of` / `ids_of`：不变
- `bigram(prev, curr) -> (f32, bool)`：不变（bool = 是否命中边）
- `TS_LM_OFF=1` 降级开关：保留

---

## 六、打包与分发

| 文件 | 改动 |
|---|---|
| `install/install.nsi` | L74–76 三个 `!define` 换成一个 `SRC_LM = ..\resources\lm\lm_ours.bin`；L247 只打这一个文件 |
| `install/install.nsi` | 卸载段删 `lm_cache.bin` / `lm_data.bin` 的清理，改为 `lm_ours.bin` |
| `package.ps1` | 校验清单里加 `lm_ours.bin`（存在性 + 大小下限） |
| `.gitignore` | 保持 `resources/lm/`（数据不入库） |

**同时**：从仓库 release 页删除已发布包（已完成，`v0.1.90` 已删）。

---

## 七、分阶段实施

### 阶段 1 · 数据管道（不动引擎）

| 步骤 | 内容 | 产出 |
|---|---|---|
| 1.1 | 写 `tools/build_lm.py`：分词 → unigram/bigram 统计 → Katz → 量化 → 写 TSLM0002 | 脚本 |
| 1.2 | 小规模试跑（500 页 dump）验证产物可解析 | `lm_ours.tiny.bin` |
| 1.3 | 全量跑（3.4GB dump，预计 20–40 分钟） | `lm_ours.bin` |
| 1.4 | **产物自检**：边数、出度分布、词表覆盖率、量化 RMSE | 报告 |

**阶段 1 结束判据**：
- 边数 ≥ 200 万
- 词表覆盖 ≥ 词库的 95%
- 量化 RMSE < 0.05 nats
- 文件体积 ≤ 25MB

### 阶段 2 · 引擎接入（可回退）

| 步骤 | 内容 |
|---|---|
| 2.1 | `Lm` 支持读 TSLM0002（先双格式并存：优先新格式，缺失则回退旧路径） |
| 2.2 | 跑 `corpus_eval` / `exam`，对比基线 |
| 2.3 | 达标 → 删旧路径；不达标 → 关掉新路径回退 |

**阶段 2 结束判据（对比基线）**：

| 指标 | 基线 | 门槛 |
|---|---:|---|
| 负例 T1-OOV | 0.1% | ≤ 0.5% |
| 正例多字 Top-1 | 64.4% | **允许下降，但不能垮**（建议 ≥ 58%） |
| `exam` | 274/290 | ≥ 270 |
| LM 加载耗时 | — | ≤ 100ms |
| 单次查询延迟 | < 1μs | 保持量级 |

**预期会掉**：自建 bigram 边数少于现在，整句指标可能下降 2–6pp。这是洗白的必然代价，只要不垮到 50% 以下就接受。

### 阶段 3 · 清理

- 删 `SourceLm` 与相关测试
- 删 `resources/lm/` 下的旧文件
- 更新 `docs/engine/` 与 `docs/index.md`

---

## 八、验证与回滚

### 8.1 验证命令

```powershell
# 阶段 1：产物自检
& python tools/build_lm.py --check resources/lm/lm_ours.bin

# 阶段 2：引擎回归
cargo build --release --manifest-path engine/Cargo.toml
cargo test --manifest-path engine/Cargo.toml -- --test-threads=1
cargo run --release --manifest-path engine/Cargo.toml --example corpus_eval
cargo run --release --manifest-path engine/Cargo.toml --example exam
```

### 8.2 回滚

| 场景 | 回滚方式 |
|---|---|
| 新数据质量不行 | 保留旧路径（阶段 2 双格式并存期），`TAISHEN_LM=old` 切回 |
| 引擎崩溃 | `git revert` 引擎改动 |
| 已发布 | 删 release + 回滚版本号 |

**阶段 2 必须双格式并存至少一个版本**，否则一旦新数据有问题就没有退路。

---

## 九、风险

| 风险 | 说明 | 应对 |
|---|---|---|
| **自建 bigram 覆盖不足** | 语料统计的边数可能只有现在的一半 | 剪枝阈值放宽（min_count 5 → 3）；语料扩到全量 dump |
| **整句指标明显下降** | 边少 → 未命中多 → 走 backoff → 判别力弱 | 接受 2–6pp 下降；靠 v3 词表扩张补「词块命中」 |
| **量化边界定错** | min/max 不对 → 大量值挤在一个档 | 阶段 1 必须输出量化 RMSE 和档位使用分布 |
| **分词与词库不一致** | 分词用了别的词表 → 统计出的词库缺 id | 严格用 `system_dict` 全量做分词词表 |
| **加载耗时上升** | 新容器解析逻辑变了 | 保持 mmap 零拷贝，实测加载 < 100ms |
| **过渡期两套数据并存** | 体积翻倍 | 阶段 2 只保留一个版本，验证后立即删旧 |

---

## 十、与其它工作的关系

| 工作 | 关系 |
|---|---|
| **v3 词表扩张** | 并行。词表变大后 LM 词表也要跟着重建（用新 `system_dict` 跑 `build_lm.py`） |
| **神经 LM 探针** | 已暂停（3/7 未通过）。容器已预留 `sec 34 neural`，将来数据够了直接填 |
| **bigram.db（context_prior）** | 保留。它走的是另一条链路（`context_prior_max_weight`），不与 LM 冲突 |

---

## 十一、已拍板（2026-11-28）

| 项 | 结论 |
|---|---|
| 量化区间 | **按我们自己统计的实际分布定**（0.1% / 99.9% 分位取边界，等距）|
| 整句指标下降容忍度 | **暂不设地板线**——等自建 LM 搭配完再看实际数字 |

### 实施进度

- 统计脚本已写并在跑：`tmp/lm_build/build_lm.py`（验证后固化到 `tools/`）
- 产线：Python 统计 → 中间产物（vocab.txt / seg_a.bin / seg_b.bin / tables.json）→ Rust example 调 `mapped::build_container_with_header` 组容器
- **为什么不让 Python 直接写容器**：`mapped` 模块是 `pub` 的，Rust example 直接调用能保证字节布局 100% 正确，避免在 Python 里复现二进制格式的隐性偏差

---

## 十二、位布局硬约束（实施时新增发现）

`seg_a` 的边起始索引只有 **23 bit**，意味着：

| 上限 | 值 | 当前状态 |
|---|---:|---|
| `node_count`（词数） | 8,388,608 | 37.1 万，安全 |
| `edge_count`（边数） | **8,388,608** | 目标 200–500 万，安全 |
| `word_id` | 1,048,576 | 37.1 万，安全 |

**但要注意**：如果将来语料大幅扩充、剪枝放宽导致边数接近 838 万，start 字段会溢出。
**应对**：构建脚本里已加硬限（`MAX_EDGES = 8_000_000`，超出按频次截断）。

---

## 十三、首轮实测结果（2026-11-28，20 万页语料 / 203.6 万条边）

### 13.1 四组对照

| 配置 | 整句均 | 总多字 | 负例 OOV | `exam` |
|---|---:|---:|---:|---:|
| 旧 LM + 无严格模式 | **63.2%** | 74.3% | 7.0% | **290** |
| 旧 LM + 严格模式 | 0–8% | 64.4% | **0.1%** | 274 |
| **新 LM + 无严格** | **30.9%** | 68.9% | 7.0% | 287 |
| 新 LM + 严格 | ~31% | 68.9% | 1.1% | 283 |

### 13.2 三个结论

**① 管道完全打通**
统计 → Katz 平滑 → 量化 → 容器 → 引擎加载 → 打分，全链路自建可运行。
单词能力纹丝不动（word/full 多字 98.3% / word/mixed 86.4%），`exam` 287/290。

**② 整句腰斩：63.2% → 30.9%（−32pp）**
根因是边数只有 203.6 万（旧数据的 44%），零出度为 77.8% 时查 bigram 大量 MISS。
测试实证：`huiyudao` 从「会遇到」变成「回遇到」，`fuhyuqi` 从「符合预期」变成「符合与其」。

**③ 严格模式在新量纲下失效**
`sentence_lm_floor = -6.5` 是按旧 LM 的分数分布标定的。新 LM 的 unigram 区间是 [−8.24, −3.45]（旧的是 [−11.06, −0.74]），阈值压不动：

| 新 LM 配置 | 整句 | OOV |
|---|---:|---:|
| 无严格 | 30.9% | 7.0% |
| 严格 | ~31% | 1.1% |

整句几乎没变（压不动正确句），OOV 只降到 1.1%（而非 0.1%）。

### 13.3 一个反直觉发现

**负例 OOV 与 LM 无关**：无论新旧 LM，无严格模式下都是 **7.0%**（code_ident 41.0% / keyboard_run 16.9% 完全一致）。
说明 OOV 侵入是「词库外候选的准入控制」问题，不是语言模型问题。LM 只管整句排序。

### 13.4 当前处置

`lm_ours.bin` 已改名为 **`lm_ours.draft.bin`**，引擎自动回退旧路径，lib 测试恢复 463/0。
代码已提交（`c45aaa7`），切换只需改回文件名。

**待办**：
1. 语料扩到 50 万页（进行中，target 边数 ≥ 400 万）
2. 扩完后重标定 `sentence_lm_floor`（按新量纲）
3. 删 `SourceLm` 解析层（等数据质量追上来再删，否则没退路）

---

## 十四、待办
