# S1-3 / S1-4 / S1-5 审计报告（含 S1-2 的 284/500 口径闭环）

- 日期：2026-12-07
- 分支：`feature/omniplatform-p0-s0-s05`
- 审计范围：未推送的 14 个提交（`2763f6e..364a764`），44 个文件，+15,188 / −3,794
- 审计方式：主会话实测门禁 + 3 个独立 code-auditor 静态审查 + 主会话逐条复核静态结论
- 结论：**门禁全绿，284/500 已闭环；存在 1 个 P0（WAL 崩溃恢复链断裂）、6 个 P1。建议推送触发 CI，同时排期修 P0。**

---

## 一、门禁实测（主会话实跑，不采信自述）

| 门禁 | 声明 | 实测 | 判定 |
|---|---|---|---|
| `core_engine` 单测 | 10/10 | 10 passed | ✅ |
| `dict` 单测 | 11/11 | 11 passed | ✅ |
| `protocol` 契约 | 3/3 | 3 passed | ✅ |
| `rescore` 定点 | 7/7 | 6 + 1 golden = 7 passed | ✅ |
| `runtime`（含 N9/N10/N11/WAL） | 17/17 | 17 passed | ✅ |
| `compiler` / `interp` | 10 / 20 | 10 passed / 19 + 1 zero_alloc | ✅ |
| engine 单测 | 485 | **480 passed + 5 ignored** | ✅（口径应写 480+5） |
| engine 集成套件 | 16 套 37 条 | 16 套全绿，`step_event_diff` **6/6（41s 真跑）** | ✅ |
| `exam` | 291/296 | **291/296**，5 条失败明细与基线逐条一致 | ✅ |
| `corpus_invert` | 96.15 / 74.90 / 66.67 | **96.15 / 74.90 / 66.67**，KSPC 3.089/3.089/2.719 不变 | ✅ |
| 5 进程确定性 | `35bb37cc83e2c1da` | **5/5 全一致，同一哈希** | ✅ |
| `fmt` | 0 | `cargo fmt --all --check` = 0 | ✅ |
| `clippy -D warnings` | 0 | engine + 10 crate + dict `--no-default-features` + `--all-features` 全 0 | ✅ |
| `check_structure` | PASS | H2 / S1-4 / S1-5 / N12 / C1 全 PASS | ✅ |
| `284/500` 复现 | 284/500 | **实跑得 284/500（56.80%），粗排基线 236/500** | ✅ 闭环 |

未验证项（本机条件不具备，需 CI）：

- NEON / aarch64 实跑（需 `engine-arm64` qemu）
- V4 Kani #1/#2（Windows 无 Kani 工具链；**注意 `kani-verify.yml` 只由 `schedule` / `pull_request` / `workflow_dispatch` 触发，feature 分支 push 不会自动跑**）
- i686 target check（CI 跑）

一处未闭环：首次 `cargo test --workspace --release` 并行运行 exit=1，输出被管道吞掉，未能定位具体用例；随后 engine 以 `--test-threads=1` 全绿、各 crate 单独全绿。判断为测试间共享用户词库状态的隔离问题（CI 使用 `--test-threads=1` 规避），但不是确证。

---

## 二、S1-2 的 284/500 口径（已闭环）

复现命令：

```powershell
cargo run --release --example bench_neural_lm --manifest-path engine/Cargo.toml -- `
  --model resources/lm/neural_lm.bin `
  --nbest tmp/lm_p3/eval/dev2000_b2_tech/blind_nbest.jsonl `
  --top-n 16 --weight 1.2 --limit 500
```

实测输出：

```
Offline Rerank Top-1  base=236/500 (47.20%) -> rust_nn=284/500 (56.80%)
```

`284/500` 是 `dev2000_b2_tech` 前 500 句的离线重排命中，与 FP32 基线持平，**不是退化**。开发代理补充的 dev2000 全量、b500、端到端三组数据与本次实测方向一致。

---

## 三、问题清单

### P0（建议发布前修复）

**P0-1 WAL 的 epoch 会脱离链与帧单独推进，崩溃恢复时整条 WAL 被删除**

- `crates/runtime/src/user_memory.rs:1820`（`reset_domain_heat`）、`:1842`（`set_context_prior`）、`:1810`（`detach_sqlite`）直接 `prev.epoch + 1` 并插入内存版本，但**不产生 `WalEntry`**。
- 下一次 `apply_op_inner`（`:1278-1318`）以 `prev_snap.epoch + 1` 写帧，于是相对 checkpoint meta 出现 epoch 空洞。
- 恢复时 `replay_wal`（`crates/runtime/src/wal.rs:301-307`）要求 `entry.epoch == expected_epoch + 1`，不满足即 `Err`；`user_memory.rs:1746-1751` 收到 `Err` 后**直接删除 `.mwal`**。
- 触发路径：`engine/src/dictionary/mod.rs:1200`（`merge_domains`，域词库异步加载）与 `:1254`（`clear_domain`）。两处都不带 checkpoint。
- 影响：崩溃发生在域词库加载/停用之后，未落 SQLite 的用户词、pin、短语增量静默丢失，且此后 `Provenance.memory` 与可恢复内容不一致。
- 建议：`reset_domain_heat` / `set_context_prior` 必须走与 `apply_op` 相同的链推进（落 WAL 帧或先 checkpoint 再推进）；重放失败改为保留 WAL + 显式告警，不得删文件。

### P1

| # | 范围 | 事实 | 影响 |
|---|---|---|---|
| P1-1 | S1-4 | 重放失败即 `remove_file(wal_path)`（`user_memory.rs:1746-1751`），无返回值、无中断 | CRC/链校验失败时销毁唯一增量副本，与 fail-closed 相反 |
| P1-2 | S1-4 | 中段 CRC 不匹配被当作残尾：`wal.rs:266-274` 直接 `truncated_tail_bytes = raw.len()-last_good` 并 `set_len` 回写 | 文件中部损坏会静默丢弃其后全部有效帧，且「只读」replay 实际改写 WAL |
| P1-3 | S1-4 | `checkpoint()` 先 `flush` 再写 meta，但 `flush(true)` 无返回值，写失败只回队 + log（`write_back.rs:290-301`），meta 仍推进 | SQLite 锁死/磁盘满时 meta 领先真实数据，重启后跳过对应 epoch，永久丢词 |
| P1-4 | S1-4 | `write_back.rs:305-310` 超限时 `truncate(FLUSH_ENTRIES)` **保留最旧、丢弃最新**，日志却写「已丢弃最旧条目」 | 极端情况下最新学习丢失，且日志误导排查方向 |
| P1-5 | S1-4 | `secure_mode` 在 `engine/src/lib.rs` 仅定义与初始化（743/744/1014），经典 `learn` / `record_domain_hit` / `learn_context_pair` 路径无 secure 门控；`apply_*_guarded` 在生产无调用方 | 若宿主在密码框仍走旧学习路径，N11 被绕过。core::step 路径是正确的，缺口在兼容路径 |
| P1-6 | S1-5 | `Engine::step` 首帧 `last_ts_ms == 0` → `with_tick_secs(None)` → `unix_now()` 回退 `SystemTime::now()`（`step_bridge.rs:295`、`dictionary/mod.rs:404`） | N9「生产路径零墙钟」字面不成立；`rq/sj/dt/ts`、上下文超时首帧仍抖 |
| P1-7 | S1-5 | `core::step` 与 `Engine::step` 是两套独立实现：候选导航 core 改 `page_cursor` 且 `highlight` 恒 0（`step.rs:417/541-573`），Engine 改 `highlight`（`step_bridge.rs:631-661`）；`StepOutput.epoch` 语义不同（单步 bump vs `session_epoch`）；`SurroundingSync` 空串行为不同 | S1-6 切换宿主时行为静默变化，A1「同一语义事件同一候选」不成立 |
| P1-8 | S1-5 | 事件流差分测试的两条路径同源：`apply_legacy_key` 复刻 `step_key_intent`，两者都调 `process_key`；且只比 `Outcome{composition,commit,candidates,grid}`，不比 `memory`/`next_state`/`epoch`/`preedit` | 学习泄漏、epoch 漂移、core↔engine 分歧全部判不出；「0 未登记差异」只覆盖展示面 |
| P1-9 | S1-5 | K4 溢出测试注释称「全量重建等于原始输入」，实际只断言 `!committed_all.is_empty() && !tail.is_empty()`（`step_event_diff.rs:573-586`） | 「零丢键」无测试守卫，注释强于代码 |
| P1-10 | S1-3 | 旧版 `.bin` 缺扩展段时，engine `rebuild_extended_indexes` 对 suffix 用「前缀长度升序 + freq 降序」（`dictionary/mod.rs:754-758`），dict 的 SQL 路径只用 freq 降序（`crates/dict/src/system.rs:464`） | 同一词库因容器是否含扩展段而产生不同候选集合或截断结果 |
| P1-11 | S1-3 | `initial_heat` 不参与 `DomainLexicon::content_hash128`（`domain.rs:453-469`），但它会注入 `UserMemory` 作为领域排序基准 | 只改热度时 `Provenance.lexicon` 不变而排序变化，N6 复现锚点不完整 |

### P2

- `Provenance.memory` 与可恢复内容脱钩：`RecordDomainHit`/`SetPhrase`/`ApplyAutoPolicy`/`ClearUserWords` 不落盘却推进链头（`user_memory.rs:2219-2222`）。
- 哈希链无密钥，锚点只校验 `epoch == start_epoch` 一帧；可整体重算后缀或在帧边界截断。
- `apply_op` 在释放 `inner` 锁后才 `enqueue` WAL（`:1946-1955`），并发下帧序可能乱；当前由 engine 侧锁串行化，属潜在风险。
- WAL 写错误 `last_err.take()` 只报一次，`close()` 吞错，随后 `checkpoint` 仍 `truncate_clean`。
- 录制器会把 `SurroundingSync` / `LatticeInput` 宿主文本原样落 JSONL（`event_recorder.rs:76-102`），隐私面宽于 N11 声明。
- `core` 硬编码 `DEFAULT_PAGE_SIZE = 7`，Engine 的 `page_size` 可配置；`page_size != 7` 时 `CandidateOp.index` 与 `digit_slots` 语义分叉。
- `H2` 门禁（`check_structure.py:341-460`）可绕过：类型名白名单、`impl crate::system::SystemLexicon`、`use std::fs; fs::write`、跨行 `.write(true)`、生产代码上方出现 `#[cfg(test)]` 都会失效（当前代码未触发，属 fail-open）。
- `engine/src/dictionary/mod.rs:1265/1442/1611` 仍直接写 `user_dict.db`，与 `runtime::write_back` 双写路径并存。
- V4 #2（`prove_step_verdict_independent_of_lexicon`）断言由 `step_key` 的结构恒真，只等价于有界 panic-free，门禁价值低于表述。
- `check_structure.py` 的 S1-4 墙钟门禁只扫 `user_memory.rs`，`write_back.rs` 的 `Instant::now()`（节流）与 `user_io.rs:44` 的 `SystemTime::now()` 未覆盖。
- `plan` 里「485 单测」应写「480 passed + 5 ignored」。

---

## 四、值得肯定的设计

- `LexiconSnapshot` / `MemoryView` 全部 `&self` + 对象安全，`Arc` 快照不可变，N9 的线程不变性有真实测试（8 组种子 × 4 线程 + 人工写盘抖动）。
- SHA-256 走 FIPS 向量、词库哈希五层域分离、`Provenance.lexicon/memory/models` 均填真值并各有「改一字节必变」的测试。
- `quantize_multiplier` 用位级解码（不调 libm），跨平台加载期确定性处理正确。
- `dict` 关闭 `std` 时 `forbid(unsafe_code)`、开启时仅放行只读 `Mmap::map`。
- 事件流差分确实在真实词库上逐键跑（>2,500 步、41 秒），不是空跑。

---

## 四之二、S1-6 前置差分实测（2026-12-07 补充）

新增 `engine/tests/core_engine_diff.rs`（探针，`#[ignore]` 不阻塞 CI）：用同一 `ReadOnlyLexicon` 与同一 `UserMemoryView` 驱动 `core::step` 与 `Engine::step`，逐键比对。

实测（`exam-cases.tsv` 前 60 条纯字母用例，303 步）：

| 维度 | 结果 |
|---|---|
| 候选序列 | **60/60 用例首字符即分叉**（`s` → Engine `是/时/使…` vs core `傻/沙/啥…`） |
| 确认上屏文本 | **25/60 用例不同**（`是`→`什`、`的`→`得`、`不`→`补`、`家`→`架`、`去`→`取`） |

结论：`core::step` 的状态机与契约完整，但**候选召回与排序链尚未对齐生产引擎**，是系统性差异，不是个别导航 bug。

因此 **S1-6（删除旧 `Engine`、宿主切 `runtime`）当前不可执行**——切换会让用户确认上屏的字直接改变。S1-5 的「已完成」应修正为「契约与状态机完成，语义等价未达成」。

收敛建议：把 Engine 的召回/排序链（补全、常用词、领域、bigram、纠错、句子模型）中不可变部分下沉到 `crates/dict` + `core`，或让 `core::step` 通过 trait 注入排序策略；收敛前保持探针，逐步冻结差异清单再清零。

---

## 五、推送建议

1. **建议推送**：14 个提交的 Windows 侧门禁与 arm64（新增 `dict`/`core`/`runtime` 路径触发）都需要远端验证；本机已无阻塞级编译/测试失败。
2. 推送后手动 `workflow_dispatch` 触发 `kani-verify`，否则 V4 #1/#2 不会执行。
3. P0-1 与 P1-1/2/3 属数据持久化安全，建议作为下一批修复的首要项，且必须补一条「域词库加载后崩溃恢复」的回归测试。
4. P1-7/P1-8 是 S1-6 切换宿主的**前置门禁**：先补 core↔Engine 同词库同输入的端到端差分，再允许 S1-6 删除旧引擎。

---

## 六、复现命令

```powershell
cargo test -p core_engine -p runtime -p dict -p protocol -p rescore --release
cargo test --release --manifest-path engine/Cargo.toml -- --test-threads=1
cargo run --release --manifest-path engine/Cargo.toml --example exam
cargo run --release -p corpus_invert -- --baseline tools/baseline/2026-12/corpus_invert.json --out tmp/corpus-invert-latest.json
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5 --out tmp/baseline-det
cargo fmt --all -- --check
cargo clippy -p protocol -p core_engine -p rescore -p interp -p dict -p runtime -p compiler -p trace -p xtask -p corpus_invert -- -D warnings
python tools/check_structure.py
```

---

## 七、推送后 CI 实测（2026-12-07 补充）

首次推送暴露一个长期存在的 CI 缺陷：`tools/check_rescore_no_float.py` 在 GitHub Windows runner（默认 cp1252）上打印中文时抛 `UnicodeEncodeError`，进程 exit 1。该门禁自 S1-2 引入以来在 CI 上**从未真正通过**（本地 chcp 65001 掩盖了问题）。

已修复：脚本启动时强制 `stdout/stderr` 为 UTF-8（与 `check_structure.py` 等其它脚本一致），提交 `6b44d78`。

修复后 CI 结果（`6b44d78`）：

| Workflow | 结果 | 说明 |
|---|---|---|
| `ci-verify` `47817335940` | ✅ success | 全量测试 + rescore 零浮点 + exam + corpus + structure 全过 |
| `engine-arm64` `47817335941` | ✅ success | aarch64 / qemu NEON 逐位一致 |

V4 Kani #1/#2 仍未实跑：`kani-verify.yml` 只由 `schedule` / `pull_request` / `workflow_dispatch` 触发，而 workflow 尚未进入默认分支，`gh workflow run` 返回 404。需开 PR 或等次日 03:30 UTC 定时任务。
