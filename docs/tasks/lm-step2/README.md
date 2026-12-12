# LM Step 2 任务派单（Qwen 执行 · 泰深审计）

> 生成：2026-12-12 · 分支 `feature/omniplatform-p0-s0-s05`
> 依据：[`lm-routes/REVIEW.md`](../../modules/lm-routes/REVIEW.md) Step 0–4 · [`lm-context/SPEC.md`](../../modules/lm-context/SPEC.md) · [`lm-eval/SPEC.md`](../../modules/lm-eval/SPEC.md)
> 目标：把「1–2 音节词条候选不吃上下文」这个 19.4pp 池内空白，用最小改动量化并接入。

---

## 一、派单纪律（违反任一条即驳回该包）

1. **只改任务单「白名单」列出的文件**。白名单外哪怕一行也算越界。
2. **禁止改动**：`tools/eval/exam-cases.tsv` 任何断言、`crates/schema/ranking_weights.toml` 的默认值、`crates/core/src/sentence.rs` 的 `MIN_SYLLABLES`、`platform/**` 任何文件、`.github/**`。
3. **不 push、不建分支、不装依赖、不改 CI**。
4. 一包一 commit，message 前缀 `[AI:Qwen]`。
5. 交付必须带「回执模板」，没有原始命令输出视为未完成。
6. 改动涉及 `crates/**` 时，禁止引入浮点运算与 `std::collections::HashMap`。

---

## 二、通用门禁（每包都要跑，缺一不算过）

| # | 命令 | 判据 |
|---|---|---|
| 1 | `cargo test --workspace --release -- --test-threads=1` | 0 failed |
| 2 | `cargo fmt --all -- --check` | 无输出 |
| 3 | `cargo clippy --workspace --all-targets -- -D warnings` | 0 告警 |
| 4 | `cargo run --release -p runtime --example exam -- --cases tools/eval/exam-cases.tsv` | 291/296，失败项与基线逐条相同 |
| 5 | `cargo run --release -p corpus_invert -- --baseline tools/baseline/2026-12/corpus_invert.json` | 三组 PASS（96.14 / 74.60 / 72.59） |
| 6 | `pwsh -File tools/check-structure.ps1` | PASS |
| 7 | `python tools/baseline/collect_baseline.py --diff` | 四项 PASS（确定性哈希、内存、延迟、语料） |

**Q0/Q1/Q2a 若只动 example 或参数默认值，第 6/7 项可标「未触发」并说明理由。其余包不可豁免。**

---

## 三、包清单与依赖

| 包 | 文件 | 风险 | 依赖 | 是否交 Qwen |
|---|---|---|---|---|
| [Q0 延迟探针](Q0-lat-probe-entry-scan.md) | `crates/runtime/examples/lat_probe.rs` | 低 | 无 | 是 |
| [Q1 上下文长度参数化](Q1-neural-context-chars.md) | core / runtime / schema | 中 | 无 | 是，泰深逐行审计 |
| [Q2a 影子探针](Q2a-shadow-neural-short.md) | `crates/runtime/examples/sentence_eval.rs` | 低 | Q0 的延迟结论 | 是 |
| [Q2b 单字神经重排](Q2b-single-char-neural-rerank.md) | core 排序链 8 个文件 | **高** | Q2a 数据 | 是，须泰深逐行审计 |
| [Q3 报告入库](Q3-report.md) | `docs/modules/lm-context/reports/` | 低 | Q1、Q2a | 是 |

Q2b 只做 `char_count == 1` 的候选：影子实测单字 +14.1pp、双字 -39.0pp，双字路径必须一行不动。
Q2b 实施前必须先读 [`LM-STEP2-AUDIT-2026-12-12.md`](../../reviews/LM-STEP2-AUDIT-2026-12-12.md) 第四节。

Q2b（真正接入排序）**不在本批派单范围**。等 Q2a 数字出来，由泰深定方案后再派。

**推荐顺序**：Q0 → Q1 → Q2a → Q3。Q0 与 Q2a 互不阻塞，可并行。

---

## 四、回执模板（每包交付时贴在回复末尾）

```
包号: Q0
commit: <hash>
改动文件: <逐文件列出，含行数变化>
新增函数/参数: <名字 + 位置>
门禁结果:
  test        : <x passed / y failed>
  fmt/clippy  : <结果>
  exam        : <通过数>/296
  corpus      : <三组数字>
  structure   : <PASS/未触发>
  baseline    : <PASS/未触发>
关键数字: <本包要求的判据数字>
未决问题: <没有就写「无」>
```

---

## 五、审计口径（泰深按此验收）

1. 先看 `git diff` 是否越出白名单。
2. 再核「默认档零漂移」：开关关闭 / 参数默认值下，输出必须与基线逐字节一致。
3. 再核确定性：`DecodeOptions::hash` 是否覆盖新增字段。
4. 再看判据数字是否可复现：同一命令再跑一次，结果必须相同。
5. 判据未达 = 驳回，不讨论「接近达标」。
