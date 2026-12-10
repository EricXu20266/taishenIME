# S3-1 三段管线 · 收口审计（B1–B7）

> 收口日期：2026-12-10
> 分支：`feature/omniplatform-p0-s0-s05`
> 提交范围：`af86110..d8c2d9a`（19 个提交）
> 设计文档：`docs/reviews/S3-1-PIPELINE-DESIGN.md`

## 一、结论

S3-1 的 B1–B7 全部落地并按 D6 退出判据验收通过：行为零漂移（exam、语料反演、确定性哈希三项全部与基线逐位一致），旧管线与双结构已彻底清除，权重与信道数据外置为 schema 单一真源并由 `xtask codegen` 闭环。

## 二、退出判据（2026-12-10 实测）

| 判据 | 要求（D6/D7.1） | 实测 | 结论 |
|---|---|---|---|
| `exam` | 291/296，通过/失败题号集合不变 | 291/296，5 条失败明细与基线一字不差 | ✅ |
| `corpus_invert` full_pinyin | 96.14%，KSPC 3.089 | 96.14%，KSPC 3.089 | ✅ |
| `corpus_invert` typo_injected | 74.60%，KSPC 3.089 | 74.60%，KSPC 3.089 | ✅ |
| `corpus_invert` article_words | 72.59%，KSPC 2.763 | 72.59%，KSPC 2.763 | ✅ |
| 确定性哈希 | `f5abd6b070e8b316` | `f5abd6b070e8b316`（2 轮，307 用例，`full_candidate_list`，top_n=9，`unique_hashes=1`） | ✅ |
| 全量测试 | 全绿 | 222 passed / 0 failed | ✅ |
| 960 组双拼金标 | 逐字节相等、无 skip | 1 passed，无 skip | ✅ |
| `clippy -D warnings` / `fmt --check` | 0 | 0 / 0 | ✅ |
| `check_structure.py` | PASS | PASS（含 C4 零 `pub mod`） | ✅ |
| `xtask codegen --check` | 幂等 | exit 0，连跑两次 diff 为空 | ✅ |

复跑命令：

```powershell
cargo test --workspace --release -- --test-threads=1
cargo test --release -p runtime --test shuangpin_golden
cargo run --release --example exam
cargo run --release -p corpus_invert -- --out tmp/corpus.json --baseline tools/baseline/2026-12/corpus_invert.json
python tools/baseline/collect_baseline.py --out tmp/baseline
cargo clippy --workspace --all-targets --release -- -D warnings
cargo fmt --all -- --check
python tools/check_structure.py
cargo run -p xtask -- codegen --check
```

## 三、批次与交付

| 批次 | 提交 | 内容 | 净改动 |
|---|---|---|---|
| B1–B5 | `a2759e8`…`610c4d6`（6 个） | 四段管线（Channel/Recall → Score → Filter+Present）、`CandidateRecord`/`ScoreTrace`、双拼降为信道 | 云端产出，另见 `S3-1-B1-B5-AUDIT.md` |
| B6-0 | `13e862d` `cfeb19f` | 960 组双拼金标夹具入库（SHA256 `6EFEABB7…877D`） | +33,196 行夹具 |
| B6a | `46ecafb` | 删除旧双拼解码入口 | −451 |
| P2 修复 | `88d2cf4` | 位移归因补 `POSITION_SHIFTED`、`DATETIME_HEAD_PLACE` 接入 | — |
| B6b | `4043326` | 删除旧全拼死代码簇（14 函数 + 2 字段 + 2 临时桥 + 8 单测 + 10 import） | −1,766 |
| B6b-2 | `bd7ab47` | 删除 `Candidate`/`PipelineOutput`/`capture_shadow` 空壳 | −249 |
| B6c | `e47ff03` | `PipelineCandidate` ↔ `DecodedCandidate` 双结构合并 | +36 / −82 |
| B7a | `ff071de` | `ranking_weights.toml` + codegen 生成 `RankingWeights`/`BASELINE_RANKING_WEIGHTS`/`WEIGHT_BOUNDS` | +970 |
| B7b-1 | `cdc0c31` | `runtime::Tuning` 零浮点化（10 个 f64 → Q20/milli 整数） | — |
| B7b-2 | `ed712bc` | 加载器 JSON → TOML，读 `ranking_weights.toml` | +281 / −87 |
| B7c-1 | `de8d534` | 双拼 3 套键位表 → `channels/shuangpin.toml` + 生成静态表 | +687 / −206 |
| B7c-2 | `d8c2d9a` | 412 条音节表 + 双信道阶段位图 → schema + 静态校验门 | +645 / −81 |

`crates/` 相对 `af86110` 净删 3,291 行（新增 39,480 行主要为金标夹具与新增管线模块）。

## 四、数据外置后的真源

| 资产 | 单一真源 | 生成物 | 消费方式 |
|---|---|---|---|
| 排序权重 | `crates/schema/ranking_weights.toml`（40 字段 + 30 条 bounds） | `crates/protocol/src/generated_ranking_weights.rs` | 常量默认值 + runtime 运行时 TOML 补丁 |
| 双拼键位 | `crates/schema/channels/shuangpin.toml`（3 套 × 34/26-27 条） | `crates/core/src/generated_channels.rs` | 编译期静态表 |
| 音节表 | `crates/schema/channels/syllables.toml`（412 条） | `crates/dict/src/generated_syllables.rs` | 编译期静态表 |
| 信道阶段位图 | `crates/schema/channels/stages.toml`（26 + 10 项） | 同上（`&[StageId]` + `const fn stage_mask`） | 编译期折叠为 `u32` |

codegen 校验门：ROI 按节校验、`respect_user_pin_demote` 必须 `true`、`schema_version` 必须 1、双拼 y2k/k2y 双向一致、三方案韵母集合相等、音节表有序无重复、阶段名必须在 `StageId` 常量中存在、全音节闭合性（声母+韵母必须可在三套方案编码）、`shuangpin_scheme.default` 必须是已知方案 id。

## 五、偏差与教训（诚实记账）

1. **500 行红线多次破例**：B1 1023 / B2 894 / B3 678 / B4 1470 / B5 1456 / B7a 970 / B7c-1 687 / B7c-2 645。原因是红线与「不拆双轨、可独立回滚」冲突时选择了功能完整性。后续批次应把「数据搬运」与「逻辑接线」拆成两个提交，各自独立计量。
2. **B6a 曾带红提交**：prompt 同时要求「禁止删除 B6b 保护的符号」与「clippy 必须为零」，删入口后旧符号必然变死代码，两条约束互斥。后续 prompt 需先做「删完之后谁会变死代码」的前置推演。
3. **prompt 转述的数字不可信**：B7c-2 的 prompt 写「410 条音节」，实际 412 条；执行会话按真实数据生成并把测试断言改为 412，判断正确。凡数量类断言必须以实测值为准，不得从文档转述。
4. **旧基线 JSON 与设计文档口径不同**：`tools/baseline/2026-12/baseline.json` 记录的确定性哈希是 `7ed2e74cb5750c53`（`base_commit ddf4c3d`，无 `mode`/`top_n` 字段），与 D6 要求的 `f5abd6b070e8b316` 不一致。判据以设计文档为准；旧 JSON 未更新，属已存在的历史口径差异，不在本批修改范围。

## 六、遗留项与下一步

- `StageId` 的枚举编号（0..=28）仍硬编码在 `record.rs`；本次只外置了「哪些阶段被启用」，未外置编号本身。设计文档未要求，暂记为已知边界。
- S3-2（V1 WFST 实验）前置已具备：`crates/schema/channels/*.toml` 就位，`crates/compiler` 可读取同一份 TOML 离线编译 `decode.bin`。
- S3-4（反事实门禁）所需三前置（ScoreTrace、EventLog、objective.toml）均已就绪。
