# CHANGELOG 2026-12-19

## OMNIPLATFORM 迁移丢失的旧按键逻辑补回（5 项）

对照迁移前基线 `ddf4c3d` 的 `tsf_keyevent.cpp` / `server_keyinput.cpp` / `tsf_key_sink.cpp`
逐条核对当前 `classify.toml` + `core::step` + `tsf_key_sink`，补回以下 5 项：

1. **组词态按标点/配对符丢已选前缀**：`core::step::handle_char_key`（非缓冲字符路径）与
   `handle_punct_pair_key` 在 `state.in_compose` 时改为 `resolve_compose_prefix()` 提交已选前缀 +
   标点并结束组词（不消费剩余音节候选），对齐旧版 B-22 修复。
2. **输入进行中的小键盘数字不再吞键**：classify 规则 23 增加兜底分支
   `NumpadDigit0..9 && (in_compose || !buffer_empty) → SelectDigit(0)`
   （映射槽 9 恒越界 → 吞键无操作）；`classify_ref` 与 `classify_dag` 同步。
3. **末页翻页键不再回落标点**：`runtime::host` 的 `step_event` / `report_consumed` 在
   `PagePrev/PageNext` 未移动 `page_cursor`（首/末页边界）时返回 `consumed=false`，
   按键回退宿主（`-`/`=` 输出标点，PgUp/PgDn 与小键盘透传）。
4. **双拼模式隔音符 `'` 丢双拼守卫**：`ClassifyConfig` 新增 `shuangpin: bool`（默认 false），
   规则 13 增加 `!cfg.shuangpin` 门（双拼下 Quote 落规则 16 中文标点 Mealy）；
   链路同步 `ClassifyConfigWire`、C++ `EncodeClassifyConfig` / `BuildServerClassifyConfig`、
   macOS `current_classify_config`。
5. **英文态透传后 `after_digit` 状态不更新**：`ReportSurroundingPassthrough` 去掉
   `IsAscii() || IsAsciiPunct()` 早退（保留 `IsSecure()` N11 早退），对齐旧版
   `UpdateDigitFollowOnPassthrough` 不看中英态的口径。

### 文档

- `docs/bugs/BUG_2026-12-19.md`

### 验证

- `cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 0 告警。
- `cargo test --release --workspace -- --test-threads=1`：全部通过（含 compiler 18 tests /
  core_engine 94 tests / dict 37 / interp 26 / weight_opt 26 等）。
- 编译器穷举等价：`cargo run --release -p compiler -- classify` →
  **100%**（总比对点 174,973,440，耗时 3.876s ≤ 10s）。
- 候选质量基线：`exam` 291/296（已知缺陷 11/11），与 12-12 基线一致。
- `tools/check-structure.ps1` + `tools/check_alpha.py` PASS（17 字段 / 27 规则）。
- `npx biome check .`：无错误（仅既有 biome.json 配置告警）。
- C++：x64/x86 `--clean-first` 全量重编通过；x64 ctest 17/17
  （排除需交互桌面的 `test_settings_dialog`）、x86 ctest 2/2。

### 独立审计（code-auditor）后修正

- 确认并修复 2 项：组词态标点/配对符补 `append_rolling_cjk(frozen_prefix)`；
  `in_compose && compose_stack.is_empty()` 时回落 `had_buf` 路径避免静默丢缓冲。
- 更新 `docs/modules/punct/SPEC.md` Rule 13 描述（补 `!setting.shuangpin`）。
- 判为误报 1 项：翻页边界 `consumed=false` 已由 TSF `OnTestKeyDown` → `OnKeyDown`
  `finish(false)` 放行宿主（旧版同机制）。
- 记录既有缺口 1 项：IMM32 未同步 secure 到镜像（非本次引入）。
