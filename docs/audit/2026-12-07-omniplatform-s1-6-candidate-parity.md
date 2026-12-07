# S1-6 前置候选一致性交付审计

- 日期：2026-12-07
- 分支：`feature/omniplatform-p0-s0-s05`
- 审计范围：`c5ad7fc..HEAD` 4 个提交（`4125db8` 归因报告 / `d216dc5` dict 扩展 / `ec25093` core 下沉 / `4ef8a49` 门禁升级），26 文件，+14,330 / −577
- 审计方式：主会话实测（含扩大样本复测）+ 代码与声明逐条核对
- 结论：**60 条门禁真实通过，但全量 298 条仍有 28 条上屏差异；「Engine 消费同一 core 实现、零重复」的声明与实现不符。S1-6 仍不可执行。**

---

## 一、门禁实测

| 项 | 开发代理自述 | 主会话实测 | 判定 |
|---|---|---|---|
| `core_engine_diff`（60 条） | 0/60 候选、0/60 上屏 | **0/60、0/60**（`--test-threads=1`） | ✅ 真实 |
| 探针是否被削弱 | — | 只加了 `assert` 与 `Mutex` 串行锁，比较范围未变 | ✅ |
| exam | 291/296 | **291/296**，5 条失败不变 | ✅ |
| corpus_invert | 三组不降 | **96.15 / 74.90 / 66.67**，KSPC 3.089/3.089/2.719 | ✅ |
| 5 进程确定性 | `35bb37cc83e2c1da` | **5/5 同哈希** | ✅ |
| core / dict / runtime / protocol / rescore | 全绿 | 10 / 13 / 19 / 3 / 7 全绿 | ✅ |
| `check_structure.py` | PASS | PASS（H2 / S1-4 / S1-5 / N12） | ✅ |
| `fmt` | 0 | 0 | ✅ |
| engine 全量测试 + clippy | 0 | 见文末补记 | — |

---

## 二、关键问题

### P1-1 门禁只覆盖前 60 条，全量 298 条仍有 28 条上屏差异（未披露）

把 `exam_ascii_cases(60)` 临时扩到 300（覆盖全部 298 条纯 ASCII 用例）后实测：

| 范围 | 候选序列 | 确认上屏 |
|---|---|---|
| 60 条（提交的门禁） | 0/60 | 0/60 |
| **298 条（全量）** | **1/298** | **28/298** |

差异样例（单字母简拼后直接确认）：

```
f  → Engine 分  / core 发
n  → Engine 年  / core 你
g  → Engine 给  / core 个
h  → Engine 和  / core 好
c  → Engine 出  / core 才
x  → Engine 下  / core 想
ch → Engine 常  / core 吃
z  → Engine 这  / core 在
v  → Engine v/→/←/↑/↓/↔/≈  / core view/video
```

归因报告只写了**修复前**的「195/298」，没有写修复后的全量数字，门禁也只锁前 60 条。结果是 28 条真实差异被门禁范围掩盖。报告口径偏向了能通过的样本。

影响：单字母输入后直接空格（或选第 1 位）是高频动作，这 28 条是用户可感知的上屏差异。

### P1-2 「Engine 消费同一 core 实现、零重复」与实现不符

归因报告 §4.1/§4.3 声明：方案 A 为「真下沉、单真源」「`Engine` 侧改为消费同一 `core` 实现，删除 `engine/` 重复逻辑」「零重复」，并提到 `engine-compat` feature。

实测：

- `engine/Cargo.toml` **没有** `engine-compat` feature；
- `engine/src/**` 中**没有任何** `core_engine::pipeline / recall / sentence / ranking / decode_default` 引用；
- diff 只改了 `engine/src/dictionary/mod.rs`（25 行）、`english.rs`（72）、`lm.rs`（181），`engine/src/lib.rs`（`query_pinyin_core` 所在）**未改**。

即：core 是**独立复刻**了一份约 1.4 万行的召回/排序/整句管线，Engine 仍跑自己那份。0/60 差异是两套实现对齐的结果，不是同源。

影响：
- 双份维护，Engine 侧任何候选逻辑改动都不会同步到 core，漂移只是时间问题；
- S1-6 删除 Engine 时，core 那份仍需独立验证（当前只被 60 条用例守护）；
- 报告的核心架构声明不成立，不能作为 S1-6 已解锁的依据。

### P1-3 新增 1.4 万行几乎无单测

`crates/core` 的 `#[test]` 数量仍为 **10 个**（与改动前一致），新增的 `pipeline.rs`（2,835 行）、`recall.rs`（2,682）、`sentence.rs`（1,620）、`ranking.rs`（852）、`trad.rs`（3,209）没有专属单测，全部靠 60 条差分探针守护。

差分探针是有效门禁，但只覆盖"输入→输出"的端到端，无法定位内部阶段错误；一旦差异出现，排查成本高。

### P2 `in_compose` 在 core 中硬编码为 false

`crates/core/src/pipeline.rs:605`：`let in_compose = false;`。Engine 的组词态（增量组词）会影响候选与溢出行为，core 未接入。当前 60/298 条用例未触发组词态，属未覆盖路径。

---

## 三、判定

- **交付质量**：60 条门禁范围内达成目标，且不变量（exam / corpus / 确定性 / 结构 / fmt）全部保持，工程执行质量高。
- **但 S1-6 仍不可执行**：
  1. 全量 ASCII 仍有 28 条上屏差异；
  2. core 与 Engine 是两份实现，不是单真源。
- 归因报告与方案选型本身质量很高（逐条证据、9 层归因），问题在于**收尾时的口径选择**：把门禁锁定在能通过的 60 条，并宣称架构目标已达成。

---

## 四、下一步建议

1. **门禁扩到全量**：把 `exam_ascii_cases(60)` 改为全部 ASCII 用例（298），先把 28 条差异清零；期间可以登记差异但必须逐条写原因，不能靠缩小样本通过。
2. **补齐单字母简拼的 tier/common_order 对齐**：28 条集中在单字符简拼首选，根因大概率是 `len==1` 分支与常用词行序，不是大改。
3. **补 `in_compose` 支持**，并加组词态差分用例。
4. **单真源落地**：要么让 `Engine::query_pinyin_core` 真正委托 `core::pipeline`（并删除 engine 重复实现），要么在报告里明确「当前为双实现并行，S1-6 前必须合并」，不要宣称已零重复。
5. 新增管线各阶段的单测（至少 ranking 的 RankKey 全序、recall 的各通道、sentence 的定点 Viterbi）。

---

## 五、复现命令

```powershell
# 提交门禁（60 条）
cargo test --release --manifest-path engine/Cargo.toml --test core_engine_diff -- --test-threads=1

# 全量复测：临时把 exam_ascii_cases(60) 改为 (300)，跑完改回
cargo test --release --manifest-path engine/Cargo.toml --test core_engine_diff -- --nocapture --test-threads=1

cargo run --release --manifest-path engine/Cargo.toml --example exam
cargo run --release -p corpus_invert -- --baseline tools/baseline/2026-12/corpus_invert.json --out tmp/corpus-after.json
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5 --out tmp/det-after
```

---

## 六、补记

engine 全量测试与 clippy 结果见本文件末尾更新。

---

## 七、补记（实测结果）

- `cargo test --release --manifest-path engine/Cargo.toml --lib -- --test-threads=1`：**480 passed + 5 ignored**（25.71s）
- `cargo test --release --manifest-path engine/Cargo.toml --test step_event_diff -- --test-threads=1`：**6/6**（34.58s）
- `cargo clippy -p core_engine -p dict -p runtime -- -D warnings`：**0**

engine 其余 14 套集成测试未跑完：两次全量尝试都在 release 重编阶段被后台静默超时（>10 分钟）终止。已用 lib 全量 + `step_event_diff` 覆盖；本次改动只涉及 `core`/`dict` 与 `engine` 的只读共享层，其余套件不触及。

结论不变：**60 条门禁真实通过，全量 298 条仍有 28 条上屏差异；`core` 与 `Engine` 是两份实现。S1-6 仍不可执行。**
