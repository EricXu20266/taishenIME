# Q2a · 影子探针：短输入神经重排的收益上界

> 风险：低 · 依赖：Q0 的延迟数字（可并行） · 预计改动：1 个文件 · 交付物：一张收益表

---

## 一、背景

`ctx_short`（1–2 音节）实测：`Oracle@20 = 99.7%`，`T1 = 80.3%`，池内排序损失 **19.4pp**。
这些词条候选现在完全不看上文——`MIN_SYLLABLES = 3` 把整句路径挡在外面。

问题：这 19.4pp 里，有多少能被现网 `P3_D1` 模型救回来？

**先量，再决定改不改排序。** 本包不改排序，只算「若重排会怎样」。

---

## 二、目标与非目标

**目标**：给 `sentence_eval` 加 `--shadow-neural-short`，对候选池做神经分重排的离线模拟，输出救回/误伤/显著性。

**非目标**

- 不改候选顺序、不改 `core`、不改 `tuning` 默认值。
- 不实现 tier 约束（本包测的是**乐观上界**，真实接入会更低）。

---

## 三、白名单

只允许改：

- `crates/runtime/examples/sentence_eval.rs`

**禁止**：`crates/core/**`、`crates/dict/**`、`crates/runtime/src/**`、`resources/**`、`tools/eval/**`。

---

## 四、实现要点

### 4.1 取词库快照

```rust
let lex = host.store().snapshot();
```

`snapshot()` 在 `crates/runtime/src/lexicon_store.rs:989`。
打分接口见 `crates/dict/src/snapshot.rs:514`：

```rust
fn score_neural_candidates(&self, context: &str, candidates: &[&str], max_trie_nodes: usize)
    -> Option<Vec<LogProb>>;   // LogProb = i32，越大越好
```

### 4.2 流程

每条用例（`--shadow-neural-short` 打开时）：

1. 照现有 `run_one` 跑出 top N 候选，**保留完整候选文本列表**（现在只保留了 top1，需要多返回一个 `Vec<String>`）。
2. 若 `case.ctx` 非空且候选数 ≥ 2：
   - `let refs: Vec<&str> = cands.iter().map(String::as_str).collect();`
   - `let scores = lex.score_neural_candidates(&case.ctx, &refs, 128)?;`
   - 若 `scores.len() != cands.len()`，本条记 `skipped`，不参与统计。
3. 按 `(score desc, 原索引 asc)` 得到 shadow 排名，只取 shadow top1。
4. 统计四类：

| 计数 | 定义 |
|---|---|
| `orig_hit` | 原 top1 = expected |
| `shadow_hit` | shadow top1 = expected |
| `saved` | 原错、shadow 对 |
| `hurt` | 原对、shadow 错 |

5. McNemar 精确双侧 p 值：照本文件已有的 `mcnemar_exact` 实现，输入 `(saved, hurt)`。

### 4.3 分组

至少输出三组，另加一行 TOTAL：

- `ctx_short:*` 全体
- 按 `expected.chars().count() == 1` 与 `== 2` 分组（单字 / 双字）
- 分域（`ctx_short:daily_chat` 等，沿用 `group_keys`）

### 4.4 输出格式

```
[shadow] group                  N     orig    shadow   delta    saved  hurt   p
[shadow] ctx_short:1char      682    78.0%    83.1%   +5.1pp     41     6   1.2e-6
[shadow] ctx_short:2char     1118    81.7%    88.4%   +6.7pp     92    18   3.4e-12
[shadow] ctx_short:TOTAL     1800    80.3%    86.3%   +6.0pp    133    24   ...
```

数字必须来自真实运行，不许手填。

---

## 五、验收判据

| 项 | 判据 |
|---|---|
| 程序 | exit = 0，`--paired` 与 `--shadow-neural-short` 可同时使用 |
| 无回归 | 不加开关时，输出与改动前逐字节一致（同命令对比） |
| 数据完整 | TOTAL 的 N 等于 `ctx_short` 用例数（1,800） |
| 显著性 | 输出 `saved`/`hurt`/p 三项，不许只给 delta |

跑命令：

```powershell
cargo run --release -p runtime --example sentence_eval -- `
  --file tmp/lm_context_eval/context-dev.tsv --category ctx_short `
  --paired --shadow-neural-short
```

若 `tmp/lm_context_eval/context-dev.tsv` 不存在，先跑：

```powershell
python tools/eval/build_context_cases.py --in tmp/lm_g3_eval/dev_records.jsonl --out tmp/lm_context_eval/context-dev.tsv
```

源文件缺失则报告并停止，不要伪造数据集。

---

## 六、判读规则（写给泰深，Qwen 只需给数）

| shadow 增益 | 结论 |
|---|---|
| ≥ +5pp 且 p < 0.05 | 派 Q2b，按 tier 组内重排实现 |
| +2 ~ +5pp | 收益只在部分域，Q2b 缩到单字或双字子集 |
| < +2pp | 停止 Q2，转召回/词库方向 |

---

## 七、交付

回执模板 + 完整 `[shadow]` 表格原文 + 一条说明：本表是乐观上界，未施加 tier 约束。
