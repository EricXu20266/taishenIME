# LM Step 2 审计报告（Q0 / Q1 / Q2a）

> 日期：2026-12-12
> 分支：`feature/omniplatform-p0-s0-s05`
> 审计对象：`be3aaf5`（Q0）· `8f6fcb1`（Q2a）· `3f55f96`（Q1）
> 审计人：泰深 · 执行人：Qwen
> 依据：[`docs/tasks/lm-step2/`](../tasks/lm-step2/README.md) · [`lm-routes/REVIEW.md`](../modules/lm-routes/REVIEW.md)

---

## 一、总判定

| 包 | 门禁 | 结论 |
|---|---|---|
| Q0 延迟探针 | 热档 p99 0.13ms < 1.0ms | **通过**，附 3 条 P2 |
| Q1 上下文参数化 | 全量测试 / fmt / clippy / check-structure / exam | **通过**，附 2 条 P2 + 1 条环境发现 |
| Q2a 影子探针 | 产出 1,800 条配对表，saved/hurt/p 齐全 | **通过**，结论需要改：只做单字 |

三个 commit 均未越出白名单。Q1 有两处白名单微扩展，属编译必需，已核。

---

## 二、Q0 延迟探针

### 2.1 实测数据

```
[neural-entry] warm n=500 p50=0.10ms p99=0.13ms
[neural-entry] cold n=8   p50=2.492ms p99=2.585ms
```

判据 1（热档 p99 < 1.0ms）达成，余量 7.7 倍。

### 2.2 发现

| # | 问题 | 严重度 | 说明 |
|---|---|---|---|
| 1 | `assert!(lex.neural_lm_available())` 会让 `lat_probe` 整体 panic | **P1** | `lat_probe` 是既有基线采集工具。缺 `neural_lm.bin` 的环境下整个工具挂掉，`collect_baseline.py` 连带失败。应改为打印后 `return` |
| 2 | 冷档 n=8，p99 实际取第 7 个值 | P2 | 样本不足以支撑 p99，输出应标 `max` |
| 3 | 热档无预热，首轮冷启动值被计入 | P2 | n=500 时首值排末尾，p99 取 494 位，反而低估；建议先跑 5 次预热 |

### 2.3 结论

热档 0.1ms 意味着 Q2b 的延迟预算充足。冷档 2.5ms 可接受，但真实接入时同一上文会命中 LRU，绝大多数按键走热档。

---

## 三、Q1 上下文参数化

### 3.1 合规检查

| 项 | 结果 |
|---|---|
| 白名单文件 | 9 个，全部在允许范围内 |
| `MIN_SYLLABLES` | 未改 ✓ |
| 默认 `neural_lm_weight_milli` | 仍为 800 ✓ |
| `DecodeOptions::hash` | 新字段**追加在末尾** ✓，有单测 |
| `sanitize` 合并 | core 为唯一实现，runtime 转发 ✓ |
| pipeline 两处调用 | 均已改为传参 ✓，无双重截断 |
| codegen | `check-structure.ps1` 内含 `xtask codegen --check`，PASS ✓ |

### 3.2 白名单微扩展

`crates/core/src/lib.rs`（re-export 常量与函数）与 `crates/core/src/pipeline/n10_tests.rs`（补字段初始化）不在原白名单内。两者都是编译必需，未改变逻辑，**接受**。

### 3.3 默认档漂移的归因（重要）

Q1 后 `blind-500` 实测：

| 项 | 基线（12-08） | 现在 |
|---|---|---|
| T1 | 389（77.8%） | 393（78.6%） |
| Oracle@20 | 453（90.6%） | 453 |
| 1-CER | 96.14% | 96.38% |

**不是 Q1 引起的。** 排查过程：

1. 用干净 `APPDATA` 隔离用户词库重跑，仍为 393 → 排除用户词库污染。
2. 对比词库哈希：`system_dict.db` 与 `bigram.db` 与基线逐字节一致。
3. `common.db` 哈希不同：基线 `88356d…` → 现在 `0368cc…`，词条 **2729 → 2730**。
4. 文件修改时间 2026-12-11 23:55，正是 0.2.4 打包前后。

结论：多出一条常用词，导致 `tech_dev`（+3）、`work_office`（+2）等分域浮动，净 +4 条。

**这条判据本身要改**：Q1 的「零漂移」不能用历史数字判，因为词库在动。正确口径是「同词库下 Q1 前后 A/B 一致」，或退化为「参数 16 与 32 在无上下文场景下完全一致」。

### 3.4 发现

| # | 问题 | 严重度 |
|---|---|---|
| 1 | `runtime/src/neural_lm.rs:64` 常量名为 `MAX_NEURAL_CONTEXT_CHARS`，值却是默认值 16 | P2 |
| 2 | 该常量与 `core::MAX_NEURAL_CONTEXT_CHARS`（32）同名不同值，易误用 | P2 |

当前只有测试引用它，生产路径无影响，但命名必须改。

---

## 四、Q2a 影子探针

### 4.1 实测数据

| 分组 | N | 原 T1 | 影子 T1 | 差 | 救回 | 误伤 | p |
|---|---:|---:|---:|---:|---:|---:|---|
| **单字** | 682 | 67.0% | **81.1%** | **+14.1pp** | 135 | 39 | 1.4e-13 |
| **双字** | 1118 | 88.4% | **49.4%** | **-39.0pp** | 54 | 490 | 5.9e-89 |
| 合计 | 1800 | 80.3% | 61.4% | -18.9pp | 189 | 529 | 4.2e-38 |

七个分域全部负向，只有单字子集全正。

### 4.2 判读

模型是字级 LM（V=7396 封闭汉字表）。对双字词，上下文条件概率区分不了「事实 / 实时」这类同音组合；原排序里的词频与常用词序被神经分盖掉，所以崩坏。

**Q2b 的范围必须收窄到 1 字候选，双字路径一行不动。**

单字 682 条、+14.1pp、救回 135 误伤 39，收益基数足够大。注意这是乐观上界（全池重排、无 tier 约束），真实接入要打折。

### 4.3 发现

| # | 问题 | 严重度 |
|---|---|---|
| 1 | 传 `score_neural_candidates` 的上下文未过 `sanitize`，与生产路径口径不一致 | P2 |

测试集 ctx 均为纯汉字且 ≤14 字，影响可忽略，但报告要注明。

---

## 五、环境与配置发现

### 5.1 `common.db` 与版本清单不一致（P1，归属词库仓库）

`resources/VERSION.json` 记录 `common.db` 的 sha256 为 `88356d…`，词条 2729。
实际文件为 `0368cc…`，词条 2730。

按项目宪法，db 的哈希会随 SQLite 布局变化，不能只看哈希；但词条数差 1 说明内容也变了。版本清单需要重新同步。

处理：回溯 `taishen-dict`，确认 2026-12-11 23:55 的 common.db 重建来源，然后重新走 `sync_to_ime.py`。

### 5.2 评测器污染共享用户词库（P2）

`sentence_eval` 用 `RuntimeHost::new()`，默认读写 `%APPDATA%\taishen-ime\user_dict.db`。每次评测都会学习，写入真实用户词库。

本次 `user_dict.db` 在 19:19 被写入，`-wal` 涨到 4.1MB。

建议：评测器增加 `--user-db <path>`，或默认走临时目录。这与 `exam --user-db` 的既有约定一致。

### 5.3 确定性哈希变化属预期

`state_hash` 从 `f5abd6b070e8b316` 变为 `a6b745b406eff471`，因为 `neural_context_chars` 写进了 `DecodeOptions::hash`。同一版本多进程仍一致（baseline 报「唯一哈希数 1」）。

我在 Q1 任务单里把判据写成「`--diff` 哈希一致」，是我写错了，不算 Qwen 的问题。

---

## 六、Bug 复现确认（BUG-2026-12-12）

`page_advance_compose.rs` 在 `#[ignore]` 下运行，红在核心断言：

```
BUG-2026-12-12：连续翻页不应静默进入组词态（in_compose=true）
```

根因 `crates/runtime/src/host.rs:1913-1966`：连续三次 `PageNext` 进入组词态并把 `page_cursor` 归零。

测试文件已按实际行为调整：第二次翻页是否推进取决于候选页数，不作硬断言；核心断言保留。

---

## 七、语料反演复测

```
[PASS] full_pinyin    top1_char_acc=96.38%  >= 95.37%（KSPC 3.089 = 基线）
[PASS] typo_injected  top1_char_acc=77.33%  >= 73.27%（KSPC 3.089 = 基线）
[PASS] article_words  top1_char_acc=71.85%  >= 48.20%（KSPC 2.763，基线 2.719）
```

三组全 PASS。`full_pinyin` 的 96.38% 与 `sentence_eval` 的 1-CER 96.38% 完全一致，两条独立路径交叉验证成立。

`article_words` 的 KSPC 从 2.719 升到 2.763，仍在门禁内，属 `common.db` 变化带来的轻微波动。

---

## 八、下一步

| 优先 | 动作 | 负责 |
|---|---|---|
| 1 | Q2b 收窄为「仅 1 字候选神经重排」，双字不动 | 泰深定方案，Qwen 执行 |
| 2 | 修 Q0 的 `assert` 为 `return`，冷档标 `max`，加热身 | Qwen |
| 3 | `sentence_eval` 加 `--user-db` 隔离 | Qwen |
| 4 | `common.db` 与 VERSION.json 对账 | 词库仓库侧 |
| 5 | 改 `neural_lm.rs` 常量命名 | Qwen |
| 6 | 长句翻页 bug 按方向 A/B 修复 | 待产品决策 |
