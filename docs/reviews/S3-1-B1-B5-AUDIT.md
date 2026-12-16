# S3-1 B1–B5 审计报告（云端产出并入前核查）

> 审计对象：`af86110..610c4d6` 六个原子提交（B1 / B2 / B3 / B4a / B4b / B5）
> 审计方式：隔离副本实测 + 基线副本对照 + 独立代码审计（code-auditor，只读）
> 结论：**可合并**，已于 2026-12-09 fast-forward 并入 `feature/omniplatform-p0-s0-s05`

## 1. 审计对象

| 提交 | 内容 | 净改动 |
|---|---|---|
| `a2759e8` B1 | `pipeline/record.rs` 数据契约骨架（`CandidateRecord` / `ScoreTrace` / `PageGuardTrace` / `RecallOutput`） | +1023 |
| `c2b6bc5` B2 | 独立打分段 `score.rs` 与 `SentenceEntry` 分项留痕 | +894 / −9 |
| `18eecc4` B3 | 独立过滤与呈现段 `filter.rs`，`CandidateDiag.score_trace` | +678 / −2 |
| `325a19a` B4a | 全拼信道 `channel.rs` + 前半段召回阶段表（阶段 0..=14） | +1470 / −587 |
| `32e7181` B4b | 后半段召回阶段表 `recall_post.rs` + 统一四段管线 `pipeline::decode` | +1456 / −681 |
| `610c4d6` B5 | 双拼降为 `ShuangpinChannel` 合流 + 960 组四方案金标测试 | +1136 / −26 |

## 2. 门禁实测

全部命令在隔离副本执行（词库、语料与基线副本逐字节同源）。

| 判据 | 结果 |
|---|---|
| `cargo build --workspace --release` | PASS（4m11s） |
| `cargo test --workspace --release -- --test-threads=1` | **217 passed / 0 failed**（基线 203，B1 要求 ≥209） |
| `cargo test -p core_engine --lib`（debug，激活 RankKey 交叉断言） | 73/73 PASS |
| `exam`（release 与 debug 双跑） | **291/296**，5 条失败明细逐字不变 |
| 960 组双拼金标（旧实现导出 vs 新实现） | **100% 逐候选逐字段相等** |
| `corpus_invert`（新旧实现输出对照） | 两份 JSON **SHA256 完全相同** |
| 跨进程确定性（5 轮，307 用例 × 前 9 候选） | `129a69fc763d750b` ×5，基线 `af86110` 同值 |
| `cargo check -p core_engine --target i686-pc-windows-msvc` | 零警告 |
| `cargo clippy --workspace --all-targets --release -- -D warnings` | 0 |
| `cargo fmt --all -- --check` | 0 |
| `python tools/check_structure.py` | PASS（C4 / FFI=4 / no_std / N5 / N9 / H2） |
| `filter.rs` 物理隔离（零 `dict::*` / `MemoryView` / `EditState`） | PASS |

### 2.1 两项数字与历史文档不一致的归因

| 项 | 文档基线 | 本次实测 | 原因 |
|---|---|---|---|
| 确定性哈希 | `f5abd6b070e8b316` | `129a69fc763d750b` | 词库版本演进（当前 `VERSION.json` = 2026.12.03.1）。**基线提交 `af86110` 在本机同词库下同为 `129a69fc763d750b`**，非回归 |
| `corpus_invert` 三组 | 96.14 / 74.60 / 72.59 | 85.17 / 66.33 / 73.33 | 同上。旧 JSON 基线在当前词库下不可复现；**新旧实现输出逐字节相同**才是本轮的判据 |

### 2.2 对照实验的资源陷阱（重要）

`resources/lm/`（`lm_ours.bin` 31.5 MB、`neural_lm.bin` 5.47 MB 等）被 gitignore，克隆副本天然缺失。
`lexicon_store.rs` 以 `dict.parent()/lm` 加载，缺模型时候选池不同（差异集中在 `Sentence` 句法候选数）。

- 无 lm 环境：旧实现 = 新实现 = `21DEA286…`
- 全 lm 环境：旧实现 = 新实现 = `6EFEABB7…`

两种配置下新旧均逐字节相等，但**跨副本做行为对照必须同步 `resources/lm`**，否则会把资源差异误判为代码回归。

## 3. 代码审计发现与处置

### 3.1 已在本轮修复（P2）

| 项 | 处置 |
|---|---|
| `recall_stages.rs` 复用 `StageId::DATETIME_SHORTCODE` 承载日期前置阶段，`stage_mask` 溯源失真 | 新增 `StageId::DATETIME_HEAD_PLACE(28)`，加入 `FULL_PINYIN_ENABLED_STAGES`，阶段表改指新 id |
| `filter.rs` 位移归因测试只断言全局 `any`，符号插入位即可满足 | 改为逐条断言「`rank_final != rank_after_score` ⇒ `moves != 0`」，并额外要求位移候选带位移类 `GuardMoves` 位 |
| `step.rs` N11 测试在空集合上 `all(...)`，两条断言恒真 | 增加对 `pipeline::decode` 入口的直接断言（SECURE 下返回空 model、零 ScoreTrace） |
| 8 处 `#[allow(dead_code)]` 下未接线字段语义不明 | `ScoreTrace` 六个诊断预留字段、`ChannelSpace` 三个预留字段、`PositionHint.slot` 补文档注释，标明消费者与接线批次 |

### 3.2 遗留（B6 处理）

| 级别 | 项 |
|---|---|
| P1 | ✅ 已固化为 `crates/runtime/tests/data/shuangpin_golden_960.txt`（旧实现 af86110 导出，SHA256=6EFEABB7…；默认测试路径在 `resources/lm` 与 `system_dict.db` 齐备时自动逐字节比对，缺资源则跳过） |
| P1 | `decode_shuangpin_candidates`（旧双拼）在仓库内零调用点，对比证据不可重放 |
| P1 | Score 段未被金标覆盖：`rank_and_truncate` 的新旧 `RankKey` 等价断言仅在 `debug_assertions` 下生效，release 测试不执行 |
| P2 | `decode_pinyin_full` shim 与 `decode` 两套编排并存，`reposition_english` 条件已分叉（当前无行为差异） |

## 4. 流程偏差

| 项 | 设计文档要求 | 实际 |
|---|---|---|
| 每批净改动 | ≤ 500 行 | 1023 / 894 / 678 / 1470 / 1456 / 1136 |
| B4 单文件行数 | < 1200 行 | `recall_stages.rs` 1343 行、`recall_post.rs` 1231 行 |
| B5 金标快照 | 入场前固化、可重放 | 未入库 |

功能等价性不受影响，但回滚粒度从「单批」退化为「大块」。后续 B6/B7 建议恢复 ≤500 行切分。

## 5. 合并记录

- 方式：`git bundle` 导入 → 隔离副本审计 → `git merge --ff-only`
- 合并后 HEAD：`610c4d6`
- 合并后复验：`cargo build --workspace --release` PASS、960 金标 verify PASS、`exam` 291/296
