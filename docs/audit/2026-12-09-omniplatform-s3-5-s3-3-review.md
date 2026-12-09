# S3-5 与 S3-3 独立审计复核（2026-12-09）

> 审计者：AI（独立于实现会话）。本报告只基于实跑门禁与代码实读，不采信实现方自述。
> 审计对象提交：`c0aac0e`、`ffc772e`、`a4a1524`（S3-5），`0a369c8`、`cb020b2`、`6688ac4`（S3-3）。

---

## 一、结论摘要

| WP | 结论 | 说明 |
|---|---|---|
| **S3-5** `objective.toml` | ✅ **通过** | 三条反证全部生效；运行时读取；校验双入口；行为零漂移 |
| **S3-3** EventLog | ⚠️ **库层通过，生产接线缺失（P1）** | 加密、N11、滚动、清除全部正确且有测试；但 `configure_event_log` 全仓零调用方，运行时默认零记录 |

一句话：S3-5 可以收口。S3-3 的代码质量高，但**目的没达成**——「默认开启、积累 4 周日志」在真实进程里不会发生。

---

## 二、门禁实测

| 项目 | 基线（S6-1） | 本轮实测 | 结果 |
|---|---|---|---|
| `cargo test --workspace --release` | 171 | **198 passed / 0 failed**（新增 27） | ✅ |
| exam | 291/296 | **291/296** | ✅ |
| corpus_invert 三组 | 96.14 / 74.60 / 72.59 | **96.14 / 74.60 / 72.59** | ✅ |
| corpus_invert KSPC | 3.089 / 3.089 / 2.763 | **3.089 / 3.089 / 2.763** | ✅ |
| 确定性哈希 | `f5abd6b070e8b316` | **`f5abd6b070e8b316`**（5 次唯一值） | ✅ |
| `cargo fmt --check` | 0 | **0** | ✅ |
| `cargo clippy -D warnings` | 0 | **0** | ✅ |
| `cargo check -p runtime --target i686` | 通过 | **通过** | ✅ |
| `xtask codegen --check` | 通过 | **通过**（77 settings / wire req=49 resp=16 / keyintent=24 / punct_fst 10-6-0） | ✅ |
| `python tools/check_structure.py` | PASS | **PASS**（含 S3-5 新增项） | ✅ |
| Windows x64 CTest | 15/15 | **15/15 passed**（含 `test_render_ipc` 5.77s，`crypt32` 链接成立） | ✅ |

---

## 三、S3-5 交付核对

### 3.1 反证（全部自己实跑）

| # | 反证操作 | 预期 | 实测 |
|---|---|---|---|
| 1 | `kspc = 0.50` → `0.60`（权重和 1.10） | `check_structure` 与 `report` 均 FAIL | ✅ `check_structure_exit=1`（`权重之和必须为 1.0 … 实际=1.100000`）+ `report_exit=1`（`实际总和=1.100000`） |
| 2 | 删除 `exam_hard_constraint` 整行 | 缺少必填键 → FAIL | ✅ `[FAIL] S3-5 objective.toml [objective] 缺少必填键: ['exam_hard_constraint']`，exit=1 |
| 3 | `kspc = "abc"`（类型错误） | 类型校验 → FAIL | ✅ `[FAIL] S3-5 objective.toml [objective].kspc 必须为数值，实际类型=str`，exit=1 |
| 4 | 改 toml 后不重编译直接跑 `report` | 新值立即生效 | ✅ 反证 1 中 `report` 直接读取到 1.10 并报错，输出无 `Compiling` 行 |

### 3.2 实现质量

- `Objective::load(path)` 运行时读文件（`parse_toml_str` 分离），**无 `include_str!`**。
- `ObjectiveWeightsRaw` / `MetricPolicy` 均带 `#[serde(deny_unknown_fields)]`——拼错字段名会报错而非静默归零。
- 校验覆盖：权重有限非负、和=1（1e-6）、`exam_hard_constraint` 严格 `true`、分桶权重单调不变量 `0 ≤ rank2 ≤ rank3 ≤ rank4_9 ≤ rank10_plus < miss`。
- `score()` 在 `stability = None` 时**按 `kspc+regret` 重新归一并返回 `stability_term: None`**，没有填假值。
- `compute_group_regret()` 校验「分桶总和 == samples」，跨组归一化到 `[0,1]`。
- 门禁双入口：`check_structure.py:check_s3_5_objective_schema()` + `xtask`（故 S1-6 wire 门禁里也会连带触发）。
- `crates/objective` 已纳入 `check_structure.py` 的 crate 依赖矩阵（`"objective": set()`、`"xtask": {"objective"}`）。

### 3.3 口径设计记录

`regret` 分母为 `samples * regret_miss_weight`（12），因此「全 miss」映射到 1.0。分桶权重 `rank2=1 / rank3=2 / rank4_9=9 / rank10+=10 / miss=12` 是产品价目表，已写进 `objective.toml` 的 `[metrics]` 与 `docs/modules/objective/SPEC.md`。这是可调参数，不属于缺陷。

---

## 四、S3-3 交付核对

### 4.1 加密实现（实读核对）

| 项 | 实现 | 判断 |
|---|---|---|
| 算法 | AES-256-GCM（`aes-gcm 0.10`，`zeroize` 开） | ✅ |
| 容器格式 | `TSEV` 魔数 + 格式版本 + 12B Nonce + 16B GCM Tag，AAD 绑文件头 | ✅ 防篡改 |
| 密钥来源 | `SecretKeyProvider` trait；Windows 走 DPAPI（`win_dpapi.rs`，`#[cfg(windows)]`），非 Windows 走 `unsupported.rs` 返回 `Unsupported` | ✅ unsafe 已隔离 |
| 密钥包裹 | DPAPI 保护 32B 主密钥，落 `%LOCALAPPDATA%\TaishenIME\secrets\event_log.bin` | ✅ |
| 落盘粒度 | 按会话整块（`session-<UTC>.bin`），同秒冲突用后缀防覆盖 | ✅ |

### 4.2 N11 与隐私

- 拦截位置：`EventStreamRecorder::record_at()` **第一行**，条件 `secure || out.next_state.mode.contains(ModeBits::SECURE) || !enabled`，命中即 `clear_selection_state()` 并返回 `Ok(false)`——**绝不进入序列化与写盘路径**。
- 采集点在 `host.rs` 的 step 路径，`log_active` 为 false 时**根本不调用 `record`**（双重保护）。
- 测试 `n11_property_random_secure_and_normal_sequences_have_zero_plaintext_in_ciphertext` 用 `contains_subslice` 在**密文原始字节**里搜明文串（中文候选、拼音、上屏文本、JSON 字段名），断言 0 命中；另有一条篡改单比特必须解密失败的断言。
- 无 `#[ignore]`。

### 4.3 滚动与清除

- `prune_older_than` 走**文件名日期**（`parse_session_filename_utc`），不需要解密即可清理，符合审计期望。
- 有时钟回拨兜底（`prune_falls_back_to_mtime_on_clock_rollback`）。
- `clear_all` 清空 `events/`，并同步清空全部会话内存缓冲。
- 禁用态零写入有测试（`event_log_disabled_performs_zero_writes_and_never_creates_dir`）。

### 4.4 新增测试（11 条，全部通过）

`event_recorder_jsonl_roundtrip_and_n11_secure_suppression`、`legacy_v1_jsonl_without_selection_fields_remains_readable`、`encrypted_session_roundtrip_captures_selected_index_and_elapsed_ms`、`n11_property_random_secure_and_normal_sequences_have_zero_plaintext_in_ciphertext`、`event_log_disabled_performs_zero_writes_and_never_creates_dir`、`utc_filename_roundtrip_and_30_day_rolling_prune_and_clear_all`、`prune_falls_back_to_mtime_on_clock_rollback`、`real_wall_clock_select_elapsed_ms_is_measured`、`drop_flushes_encrypted_session_and_same_second_collisions_never_overwrite`、`windows_dpapi_end_to_end_with_encrypted_event_session` 等。

---

## 五、S3-3 的 P1 缺口：生产路径不激活 EventLog

### 5.1 证据

```
configure_event_log           定义 host.rs:~750    调用方：0（全仓 crates/platform/tools/xtask）
set_event_log_enabled         定义 host.rs:800     调用方：0
set_event_log_retention_days  定义 host.rs:824     调用方：0
clear_event_log               定义 host.rs:892     调用方：仅测试（host.rs:2452）
prune_event_log               定义 host.rs:883     调用方：0
event_log: Mutex<Option<...>> 初始 host.rs:688     None
event_log_active: AtomicBool  初始 host.rs:688     false
```

`RuntimeHost::with_store()`（含 `new()` / `empty()` / `global()`）**没有任何一行**尝试加载密钥或安装 `EventLogController`。

### 5.2 后果链

1. `event_log = None` → `flush_event_log()` 早退（`event_log_active == false`）。
2. `set_event_log_enabled(true)` 在 controller 为 `None` 时算出 `active_now = false`，**无法自救**（它只改标志，不加载密钥）。
3. 于是 `host.rs` 的 `log_active` 恒为 false → step 路径根本不调用 `record` → **零内存入队、零落盘**。
4. `settings.toml` 里 `event_log_enabled = true` 成了**死配置**：`generated_settings_keys.h` 有常量，但 C++ 侧无任何读取与传递（全仓 grep `EventLogEnabled` 仅命中生成头）。
5. 净效果：**V3 需要的 4 周日志永远不会积累**，V3 会一直卡在时间门槛，而不是工作量。

### 5.3 这不是「安全默认关闭」，是设计落空

零写入本身是安全的（不会泄露）。但 S3-3 的立项理由是「尽早开始积累日志给 V3」，审计要求的默认值是 `true`。当前状态属于「能力齐备、开关悬空」。

### 5.4 建议修法（交下一轮实现）

1. `RuntimeHost::with_store()`（或 `global()` 首次初始化）读取 `default_config.event_log_enabled`，为 true 时调用 `configure_event_log(default_events_dir(), PlatformSecretProvider, true, retention)`。
2. 非 Windows 上 `PlatformSecretProvider::load_or_create` 会返回 `Unsupported` → 必须**优雅降级**（记一条 warn、保持 disabled、不阻塞启动、不 panic）。
3. `clear_event_log()` 暴露一个可调用入口（设置 UI 或命令），否则「一键清除」只是库函数。
4. 可选：C++ 侧把 `event_log_enabled` / `event_log_retention_days` 传到 runtime（若默认值已由 runtime 自初始化，可后置）。

---

## 六、未闭环项

1. **Linux 编译未在本机验证**：`cargo check -p runtime --target x86_64-unknown-linux-gnu` 卡在 `rusqlite bundled` 需要 `x86_64-linux-gnu-gcc`（本机无）。代码层面 `#[cfg(windows)]` 隔离已逐处核对（`secret/mod.rs:14-20`、`crates/runtime/src/lib.rs:63-64`），但**必须由 `engine-arm64` CI 给出实证**。
2. **S3-3 六个提交未推送**（`origin` 仍停在 `cd3e764`），三条 CI 均未跑。
3. Windows x64 CTest 已实测 15/15（`nmake clean` 后全量重编，`crypt32` 链接成立）。x86 CTest 本轮未跑，S3-3 的 Rust 改动对 x86 无影响，推送后由 CI 覆盖。
4. 默认日志开启后，**首日真实写入路径**未在实机验证（需要一次真实打字会话后检查 `%LOCALAPPDATA%\TaishenIME\events\` 是否出现密文文件）。

---

## 七、建议下一步

1. 先补 S3-3 的 P1（激活路径 + 优雅降级 + 清除入口），这是**几十行的工作**，不补则整个 WP 白做。
2. 补齐后推送，让 `engine-arm64` 验证 Linux、`windows-ctest` 验证 crypt32 链接。
3. S3-3 真正闭环后再进 S3-1（XL，先出设计）。理由：S3-1 的 `ScoreTrace` 会消费 EventLog 的日志语料，日志不产出则 S3-1 的验收缺一半样本。

---

## 八、S3-3 补口复核（第二轮，2026-12-09）

补口提交：`41c9cac`（D1 激活）、`d0946f7`（D2 CLI）、`3cd75e6`（D3 测试）。

### 8.1 P1 已修复

| 项 | 补口前 | 补口后 |
|---|---|---|
| 激活入口 | `configure_event_log` 零调用方 | `with_store_and_config` 在 `#[cfg(not(test))]` 且 `cfg.event_log_enabled` 时调用 `activate_default_event_log()`（`host.rs:724-727`） |
| `global()` 路径 | 未激活 | `global() → new() → with_store() → with_store_and_config(default)` 全覆盖 |
| 降级 | 不适用 | `Unsupported` / `Io` / `Platform` / 目录缺失四种失败均只记一条 `warn`，`event_log_active` 保持 false，不 panic、不阻塞启动 |
| 清除入口 | 仅测试调用 | `crates/runtime/examples/event_log_cli.rs` 提供 `clear` / `prune` / `status`，**不动 `wire.rs`、不动 FFI**（FFI 仍 4 个） |

### 8.2 测试隔离（四层，实测零污染）

1. `RuntimeHost::empty()` 强制 `event_log_enabled: false`。
2. crate 内单测经 `#[cfg(not(test))]` 门控——runtime 的 54 条单测零外部写入。
3. 离线工具与集成测试改用 `new_without_event_log()`：`exam.rs:730`、`lat_probe.rs:17`、`corpus_invert/src/main.rs:271`、`tests/ffi_step.rs`（4 处）、`tests/quality_regressions.rs`（4 处）、`event_log_cli.rs`（2 处）。
4. `tests/event_log_activation.rs` 用 `IsolatedDataDirGuard`：进程内 `ENV_LOCK` Mutex 串行化 `set_var`（Rust 2024 下为 unsafe，已带 SAFETY 注释）+ RAII 恢复原值 + 临时目录 + Drop 删除。

**实测**：跑完 203 条 release 测试 + `exam.exe` + 5 次确定性回归后，`%LOCALAPPDATA%\TaishenIME\events` 与 `secrets` **均不存在**（`events=False`、`secrets=False`，前后两次检查一致）。

### 8.3 独立反证（由审计方执行，非采信实现方报告）

注释 `host.activate_default_event_log();` 后运行 `d3_1_default_activation_path_with_store_and_global`：

```text
thread 'd3_1_default_activation_path_with_store_and_global' panicked at crates\runtime\tests\event_log_activation.rs:
Windows 上默认构造 RuntimeHost::with_store 必须自动激活 EventLog
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 2 filtered out
EXIT=101
```

恢复后 `restored=True`（内容逐字节一致）。

### 8.4 门禁（第二轮实测）

| 项目 | 补口前 | 补口后 | 结果 |
|---|---|---|---|
| workspace 测试 | 198 | **203 passed / 0 failed**（+5：2 单测 + 3 集成） | ✅ |
| exam | 291/296 | **291/296**（L4 70/72，与基线一致） | ✅ |
| 确定性 | `f5abd6b070e8b316` | **`f5abd6b070e8b316`**（5 次唯一值） | ✅ |
| fmt / clippy / i686 / codegen / check_structure | 全 0 | **全 0，codegen `Req 49 / Resp 16 / 77 settings`** | ✅ |
| `%LOCALAPPDATA%` 污染 | — | **零**（events / secrets 均不存在） | ✅ |

### 8.5 遗留下来

1. **Linux 编译仍未在本机验证**：`cargo check --target x86_64-unknown-linux-gnu` 卡在 `rusqlite bundled` 缺 `x86_64-linux-gnu-gcc`。必须由 `engine-arm64` CI 给出实证。
2. **9 个提交未推送**（S3-5 三个 + S3-3 六个 + 本轮补口三个，`origin` 停在 `cd3e764`），三条 CI 未跑。
3. **跨会话风险**：未跟踪文件 `crates/runtime/examples/sentence_eval.rs:365` 使用 `RuntimeHost::new()`。该文件一旦合入，运行它就会往真实 `%LOCALAPPDATA%` 写加密日志并创建 DPAPI 密钥。合并时须改为 `new_without_event_log()`。
4. 默认开启后**首日真实写入**仍需一次实机打字验证：打几个词 → 关闭宿主 → 检查 `%LOCALAPPDATA%\TaishenIME\events\` 出现 `session-*.bin`（头部应含 `TSEV` 魔数）。

### 8.6 结论

S3-3 的 P1 已实质修复，不再是「能力齐备、开关悬空」。库层 + 生产接线 + 测试隔离 + 降级容错四项齐全，可以随 CI 一并收口。

