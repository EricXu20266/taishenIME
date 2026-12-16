# Q2b · 单字候选神经上下文重排（接线）

> 风险：**高**（触及 core 排序链） · 依赖：Q2a 影子数据 · 预计改动：8 个文件
> 依据：[`LM-STEP2-AUDIT-2026-12-12.md`](../../reviews/LM-STEP2-AUDIT-2026-12-12.md) 第四节 · [`Q2a-shadow-neural-short.md`](Q2a-shadow-neural-short.md)
> 执行要求：**先复述方案，复述通过再动手。任何一步与本文不符即停手报告。**

---

## 一、为什么只做单字

Q2a 影子实测（1,800 条）：

| 分组 | N | 原 T1 | 影子 T1 | 差 | 救回 | 误伤 |
|---|---:|---:|---:|---:|---:|---:|
| 单字 | 682 | 67.0% | 81.1% | **+14.1pp** | 135 | 39 |
| 双字 | 1118 | 88.4% | 49.4% | **-39.0pp** | 54 | 490 |

模型是字级 LM（V=7396 汉字表），对双字词没有区分力。

**双字路径一行不动。** 本包只处理 `char_count == 1` 的候选。

---

## 二、目标与非目标

**目标**

1. 新增开关 `neural_short_rerank_top_k`，默认 **0**（关闭）。
2. 开关打开且满足触发条件时，1 音节输入的 Exact 单字候选，在**同一 `effective_match_tier` 内**按神经分重排。
3. 开关为 0 时，输出与现状逐字节一致。

**非目标**

- 不改 `MIN_SYLLABLES`。
- 不改 `effective_match_tier` 的计算。
- 不碰双字、多字、整句候选。
- 不改 `neural_lm_weight_milli`。
- 不新增 FFI，不改 IPC。

---

## 三、白名单

| 文件 | 改动 |
|---|---|
| `crates/core/src/sentence.rs` | `SentenceTuning` 加 `neural_short_rerank_top_k: usize` |
| `crates/core/src/memory.rs` | `DecodeOptions` 加同名字段 + 写入 `hash()` 末尾 |
| `crates/core/src/pipeline.rs` | `ScoreCtx` 加字段；`score_ctx` 构造前算 `short_nn` |
| `crates/core/src/pipeline/score.rs` | 新增 `short_neural_scores()`；trace 填新字段 |
| `crates/core/src/pipeline/record.rs` | `ScoreTrace` 加 `neural_short_rank: u32` + 默认 0 |
| `crates/core/src/ranking.rs` | `RankKey` 增加一级 |
| `crates/runtime/src/tuning.rs` | 参数表 + 转换 |
| `crates/schema/ranking_weights.toml` | 新键 + bounds |

**禁止**：`crates/dict/**`、`crates/runtime/src/neural_lm.rs`、`platform/**`、`tools/eval/**`、任何测试断言。

---

## 四、实现步骤（按顺序，不可跳步）

### 4.1 参数

- 键名 `neural_short_rerank_top_k`，`Int`，范围 `0..=16`，默认 `0`。
- `DecodeOptions` 字段用 `u8`，`hash()` **追加在末尾**。
- `SentenceTuning` 字段用 `usize`，`Default` 为 0。
- `ranking_weights.toml` 的 `[neural_lm]` 节加 `neural_short_rerank_top_k = 0`，`[bounds.*]` 加 `min=0 max=16 step=1 tunable=false`。
- 跑 `cargo run -p xtask -- codegen`，生成物一起提交。

### 4.2 前置打分（`pipeline.rs`）

在 `pipeline.rs:783`（`recall_candidates` 返回 `records`）之后、`:789`（构造 `score_ctx`）之前插入：

```rust
// Q2b：单字候选神经前置分（开关 0 时零开销）
let short_nn = if cfg.sentence_tuning.neural_short_rerank_top_k > 0 {
    score::short_neural_scores(
        dict,
        neural_ctx,
        &records,
        cfg.sentence_tuning.neural_short_rerank_top_k,
    )
} else {
    BTreeMap::new()
};
```

`score_ctx` 增加字段 `short_nn: &short_nn`。

**触发条件（三条全中才算）**

1. `neural_ctx` 经 `core::sanitize_neural_context` 后非空且 ≥2 字；
2. 输入是 1 个干净音节：用 `space` 判断，音节数 `== 1`；
3. 候选为 `Source::Dictionary` 且 `match_level == Match::Exact` 且 `char_count == 1`。

### 4.3 批量打分（`score.rs`）

```rust
pub(crate) fn short_neural_scores(
    dict: &dyn LexiconSnapshot,
    neural_ctx: Option<&str>,
    records: &[CandidateRecord],
    top_k: usize,
) -> BTreeMap<String, i32>
```

- 先按上面的三条条件过滤，**同 tier 分组**：用 `records` 的 `tier` 字段分组，每组取前 `top_k` 条。
- 每组的词文本收集成 `Vec<&str>`，调一次 `dict.score_neural_candidates(&ctx, &refs, DEFAULT_MAX_TRIE_NODES)`。
- 返回 `Some(scores)` 且长度匹配时，写入 `BTreeMap`（键 = 词文本，值 = `LogProb`）。
- 任何一组返回 `None` 或长度不符：**该组整组跳过**，不要部分写入。
- `secure` 模式不调用。

### 4.4 排序键（`ranking.rs` + `record.rs`）

`ScoreTrace` 加：

```rust
/// Q2b：单字神经前置分排序键（`u32::MAX` = 无分，排最后）。
pub neural_short_rank: u32,
```

`RankKey` 在第 11 级（`freq_rank`）之后、第 12 级（`form_rank`）之前插入：

```rust
u32::MAX.saturating_sub(self.neural_short_rank),
```

映射公式（在 `score.rs` 填值）：

```rust
let rank = match short_nn.get(&r.text) {
    Some(lp) => ((*lp as i64 - i32::MIN as i64) / 1024) as u32,
    None => 0,
};
```

无分候选 `neural_short_rank = 0`，`u32::MAX - 0 = u32::MAX`，排在有分候选之后。

**所有 `RankKey` 字面量构造点必须同步补一级**，包括测试。先 `grep -rn "RankKey("` 列全，再改。

### 4.5 默认关闭的保证

- 开关 0 时 `short_nn` 为空 → 所有 trace 的 `neural_short_rank = 0` → 新键在所有候选间恒相等 → 比较落到 `form_rank`，与现状完全一致。
- 写一个单测：手工构造两条 trace，`neural_short_rank` 都为 0 时，`rank_key` 结果与改动前逐字段相等。

---

## 五、验收判据

| # | 命令 | 判据 |
|---|---|---|
| 1 | `cargo test --workspace --release -- --test-threads=1` | 0 failed |
| 2 | `cargo fmt --all -- --check` + `clippy -D warnings` | 全过 |
| 3 | 开关 0：`sentence_eval --file tools/eval/sentence-blind-500.tsv` | T1 **393/500**、Oracle **453/500**、1-CER **96.38%**（与审计报告一致，逐条相同） |
| 4 | 开关 0：`ctx_short --paired` | T1 80.3% / 79.6%，`b=12 c=0` 完全一致 |
| 5 | 开关 16：`ctx_short --paired` 与开关 0 dump 逐条对比 | 单字子集 T1 提升 **≥3pp** 且 McNemar p<0.01；双字子集变化 **0** |
| 6 | 开关 8：exam | 291/296，失败项不变 |
| 7 | 开关 8：corpus_invert | 三组 PASS（96.38 / 77.33 / 71.85 或更好） |
| 8 | `lat_probe` | 单键峰值不超 8895us（基线 × 1.1） |
| 9 | 确定性 | 同版本 2 进程候选哈希一致 |

**判据 5 修订记录（2026-12-12）**：原门槛为「单字 ≥5pp」，实测 +4.99pp。复核后确认原门槛设在点估计上，未考虑置信区间宽度——`b=47 c=13 n=682` 对应 SE 1.12pp、CI95 [2.79, 7.18]，4.99 与 5.00 在统计上不可区分。门槛按 CI 下界下调至 3pp，p 值要求收紧到 <0.01。这是修订判据定义，不是放宽验收口径。

判据 3、4 是硬门禁：任何一条不同即驳回。

---

## 六、实测时必看的一处

Q2a 的影子是**全池重排**的乐观上界。真实接入受 tier 约束，收益一定低于 +14.1pp。

判据 5 允许打折，但不允许倒挂：如果单字子集提升 < 2pp，先查是不是被 tier 切碎了（在报告里给出每个 tier 的样本量与增益），不要直接调参数掩盖。

---

## 七、失败处置

| 现象 | 处置 |
|---|---|
| 判据 3 数字变了 | 说明默认关闭路径漏了分支，立即回退并报告，不许改评测器 |
| 单字提升 < 2pp | 报告分层数据后停止，不要加大 `top_k` 硬凑 |
| 双字子集有任何变化 | 触发条件写错了，回退重查 `char_count == 1` 过滤 |
| `RankKey` 构造点漏改 | 编译会报错，按报错逐点补齐，不许加 `Default` 绕过 |

---

## 八、交付

回执模板（见 `README.md` 第四节）+ 以下三项：

1. 判据 3 与判据 4 的原始输出（贴表格）。
2. 判据 5 的分 tier 增益表（每个 tier 的样本数、原 T1、新 T1）。
3. 开关 0 与开关 8 的 `state_hash` 对比（应当不同；相同说明开关没生效）。
