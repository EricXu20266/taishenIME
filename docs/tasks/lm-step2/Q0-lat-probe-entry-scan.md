# Q0 · 延迟探针：1–2 字词条候选神经打分档

> 风险：低 · 依赖：无 · 预计改动：1 个文件 · 交付物：探针输出 + 一段结论

---

## 一、背景

Q2a / Q2b 要在 1–2 音节词条路径上调用 `LexiconSnapshot::score_neural_candidates`。
现在没有任何工具能单独测这条调用的耗时。`lat_probe` 只测按键端到端延迟，无法把神经打分从整句解码里剥出来。

**没有这个数字，Q2b 的延迟预算就是猜的。**

---

## 二、目标与非目标

**目标**：在 `lat_probe` 里增加一档独立计时，输出「1–2 字候选 × 16 条」的 `score_neural_candidates` p50 / p99。

**非目标**：不改引擎、不改 core、不改任何排序行为。

---

## 三、白名单

只允许改：

- `crates/runtime/examples/lat_probe.rs`

**禁止**：改 `crates/runtime/src/**`、`crates/core/**`、`crates/dict/**`、`resources/**`。

---

## 四、实现要点

### 4.1 取词库快照

```rust
let lex = host.store().snapshot();   // Arc<dyn LexiconSnapshot + Send + Sync>
```

`snapshot()` 定义在 `crates/runtime/src/lexicon_store.rs:989`。
方法签名见 `crates/dict/src/snapshot.rs:514`：

```rust
fn score_neural_candidates(
    &self,
    context: &str,
    candidates: &[&str],
    max_trie_nodes: usize,
) -> Option<Vec<LogProb>>
```

### 4.2 前置断言

```rust
assert!(lex.neural_lm_available(), "neural_lm.bin 未加载，探针无意义");
```

`neural_lm_available()` 在 `crates/dict/src/snapshot.rs:511`。
默认 `init_blocking` 应已加载 `resources/lm/neural_lm.bin`；若断言失败，先查文件是否存在，不要改断言。

### 4.3 两档计时（必须都测）

| 档 | context | 含义 |
|---|---|---|
| 热 | 固定 `"我们今天下午"`，循环 500 次 | LRU 命中后的稳态成本 |
| 冷 | 每次换一个不同前缀（`"我们今天下午"` / `"他昨天说"` / `"这个项目的"` … 至少 8 个轮换） | 首次建 KV 的成本 |

候选固定 16 条，混合单字与双字：

```rust
let cands: Vec<&str> = vec![
    "的", "地", "得", "在", "再", "是", "事", "时",
    "他的", "其它", "它的", "现在", "正在", "事实", "时候", "实际",
];
```

### 4.4 输出格式（照此打印，便于贴进报告）

```
[neural-entry] warm n=500 p50=0.83ms p99=1.42ms
[neural-entry] cold n=8   p50=2.10ms p99=3.05ms
```

`p50/p99` 计算方法照搬本文件已有的 `percentile` 逻辑（没有就按排序取索引 `(len-1)*q`）。

### 4.5 不影响原有输出

原 7 个输入的延迟行必须原样保留，输出顺序与现在一致。

---

## 五、验收判据

| 项 | 判据 |
|---|---|
| 程序退出 | exit = 0 |
| 热档 p99 | **< 1.0 ms** |
| 冷档 p99 | < 5.0 ms（记录即可，不作硬门禁） |
| 原有输出 | 7 个输入 × 2 档 limit 全部存在，数字量级与改动前一致（±10%） |

热档 p99 ≥ 1.0 ms 时：**不要优化代码**，直接如实报告数字并停止。Q2b 是否继续由泰深决定。

---

## 六、交付

1. commit（`[AI:Qwen]` 前缀）。
2. 回执模板（见 `README.md` 第四节）。
3. 把两行 `[neural-entry]` 原始输出贴进回执的「关键数字」。

---

## 七、失败处置

| 现象 | 处置 |
|---|---|
| `neural_lm_available()` 为 false | 查 `resources/lm/neural_lm.bin` 是否存在；不存在则报告并停止，不要伪造 |
| `score_neural_candidates` 返回 `None` | 同上，报告后停止 |
| 热档 p99 超标 | 只报告，不优化 |
