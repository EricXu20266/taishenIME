# Q1 · 上下文长度参数化（`neural_context_chars`）

> 风险：中 · 依赖：无 · 预计改动：7 个文件 + 1 份生成物 · 交付物：参数生效 + 默认档零漂移

---

## 一、背景

`MAX_NEURAL_CONTEXT_CHARS = 16` 在两处各写一份：
`crates/core/src/sentence.rs:86` 与 `crates/runtime/src/neural_lm.rs:63`。
`sanitize` 也有两份等价实现：`sentence.rs:89` 与 `neural_lm.rs:103` 附近。

这导致三件事做不到：调上下文长度、统一行为、把参数纳入确定性哈希。

---

## 二、目标与非目标

**目标**

1. 新增调优键 `neural_context_chars`，默认 16，钳制 `0..=32`，`0` = 关闭上下文。
2. 两份 `sanitize` 合成一份（`core::sentence` 为唯一实现，runtime 转发）。
3. 新字段进入 `DecodeOptions::hash`，并有单测锁死。

**非目标**

- 不改 `MIN_SYLLABLES`。
- 不改 `neural_lm_weight_milli` 默认值（现值 800）。
- 不改任何候选生成或排序逻辑。
- 不做短输入路径（那是 Q2）。

---

## 三、白名单

| 文件 | 允许改动 |
|---|---|
| `crates/core/src/sentence.rs` | 常量改为参数消费；新增 `sanitize_neural_context_len(prev, chars)`；`SentenceTuning` 加字段 |
| `crates/core/src/memory.rs` | `DecodeOptions` 加 `neural_context_chars: u8`；`hash()` 写入该字段 |
| `crates/core/src/pipeline.rs` | 两处 `sanitize_neural_context` 调用（596、676 行附近）改传新长度 |
| `crates/runtime/src/tuning.rs` | `Tuning` 字段 + `FIELDS` 规格 + 转 `SentenceTuning` |
| `crates/runtime/src/neural_lm.rs` | 删本地 `sanitize` 实现，改为转发 core；常量改引用 core |
| `crates/schema/ranking_weights.toml` | 新增 `neural_context_chars` + `[bounds.neural_context_chars]` |
| 生成物（`xtask codegen` 产出） | 只允许由 codegen 重新生成，禁止手改 |

**禁止**：`crates/core/src/sentence.rs:24` 的 `MIN_SYLLABLES`、`crates/dict/**`、`platform/**`、`tools/eval/**`。

---

## 四、实现要点

### 4.1 core 侧签名

```rust
pub const MAX_NEURAL_CONTEXT_CHARS: usize = 32;   // 硬上限
pub const DEFAULT_NEURAL_CONTEXT_CHARS: usize = 16;

pub fn sanitize_neural_context(prev: Option<&str>) -> String {
    sanitize_neural_context_len(prev, DEFAULT_NEURAL_CONTEXT_CHARS)
}

pub fn sanitize_neural_context_len(prev: Option<&str>, max_chars: usize) -> String {
    let cap = max_chars.min(MAX_NEURAL_CONTEXT_CHARS);
    if cap == 0 { return String::new(); }
    // 原实现逻辑，把 16 换成 cap
}
```

保留无长度参数的旧函数，作为默认 16 的薄封装。这样原有调用点零改动也能编译。

### 4.2 参数表

`tuning.rs` 的 `FIELDS` 追加：

```rust
FieldSpec {
    key: "neural_context_chars",
    kind: FieldKind::Int,
    min: 0,
    max: 32,
    default: 16,
},
```

`Tuning` 加 `pub neural_context_chars: usize;`，转换时 `clamp(0, 32) as u8` 写入 `DecodeOptions` 与 `SentenceTuning`。

### 4.3 哈希

`crates/core/src/memory.rs:117` 起的 `hash()` 增加一行：

```rust
h.update(&[self.neural_context_chars]);
```

字段顺序固定追加在末尾，不许插到中间（会改变既有哈希）。

### 4.4 schema 与 codegen

`crates/schema/ranking_weights.toml` 的 `[neural_lm]` 节加 `neural_context_chars = 16`，`[bounds.neural_context_chars]` 加 `min = 0 / max = 32`。
然后跑 `cargo run -p xtask -- codegen`，把生成物一起提交。

---

## 五、验收判据

| # | 判据 | 读法 |
|---|---|---|
| 1 | 默认档零漂移 | `sentence_eval --file tools/eval/sentence-blind-500.tsv` 输出 T1 389/500、Oracle@20 453/500、1-CER 96.14% |
| 2 | 哈希覆盖 | 新增单测：`DecodeOptions::hash()` 在 `neural_context_chars` 16→8 后必须变化 |
| 3 | 参数生效 | `TAISHEN_TUNING` 写 `{"schema_version":3,"neural_context_chars":8}` 跑 `ctx_long`，T1 必须与默认档不同 |
| 4 | 上限生效 | 写 `64` 应被钳到 32，日志/输出可见钳制提示 |
| 5 | 确定性 | `python tools/baseline/collect_baseline.py --diff` 确定性哈希一致 |
| 6 | 结构门禁 | `pwsh -File tools/check-structure.ps1` PASS |

判据 1 是硬门禁：数字有任何一位不同即驳回。

---

## 六、交付

回执模板 + 以下额外两项：

- 判据 3 的两次输出（默认档 / 8 档）原始数字。
- 判据 4 的钳制日志原文。

---

## 七、禁止事项（重申）

不要为了让判据 3 出现差异，去改默认值或改评测器。差异必须来自参数本身。
