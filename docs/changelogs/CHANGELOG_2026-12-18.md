# CHANGELOG 2026-12-18

## 修复真机反馈两项（微软输入法卡死根因修正 / CapsLock 与 Shift 字母直出大写）

### ① 切换回微软输入法卡死：真因为微软拼音 UDP 临时文件耗尽

- 现场取证：ctfmon 占满 1 核，线程栈热点为 `MTFServer.dll` / `ChsAdvancedDS.dll`
  （微软拼音模块，泰深 DLL 未加载在 ctfmon 内）；`%APPDATA%\Microsoft\InputMethod\Chs`
  堆积 65535 个 0 字节 `UDP*.tmp`（编号 1..FFFF 全部占满）。
- 处置：备份清单后删除全部 0 字节临时文件（保留 ChsPinyinIH/UDL 用户数据），重启 ctfmon，
  CPU 空转消失。
- 说明：昨日 `8dbdde1` 的 OnChange 隔离修复仍保留（避免 TSF 回调内重入写 Compartment）。

### ② CapsLock / Shift 字母未直出大写（退回中文候选）

- 根因：OMNIPLATFORM 迁移后 classify 规则 18 把所有字母产出 `Char(大写)` 进缓冲，
  旧 V0.5.10 / B-20 的「Shift/CapsLock 直出大写（CapsLock+Shift 反相小写）」丢失。
- 修复：
  - 新增 `KeyIntent::CommitChar(char)`（尾部追加，tag 27）；ISA 编码 `0x0200_0000 | c`；
    `xtask codegen` 重生成 `generated_key_intent_tags.h`；C++ `DecodeKeyIntentPostcard` 支持；
  - `core::classify` + `classify_dag` 规则 18：中文模式 Shift/CapsLock → `CommitChar` 直出；
    其余 → `Char(小写)`；ascii 模式与 Ctrl/Alt 不变；
  - `core::step::handle_commit_char_key`：先上屏待定文本（组词前缀 / 首位候选 / 丢弃未完成拼音），
    再追加字母并清空缓冲；
  - 测试：core classify/step 新增用例；macOS e2e 更新；C++ `test_render_ipc` 更新
    （Shift+R/U 直出断言，TD-5 改用显式 Char intent 覆盖）；wire tag 断言更新。
- 文档：`docs/bugs/BUG_2026-12-18.md`。

### 验证

- Rust：`cargo test --workspace --release -- --test-threads=1` 全部通过
  （含 weight_opt 26 passed，273.18s）。
- `cargo run --release -p compiler -- classify`：穷举等价 100%（总比对点 174,973,440，
  耗时 3.95s，win/mac × 3 配置 6/6 PASS）。
- 候选质量基线：`cargo run --release -p runtime --example exam -- --cases tools/eval/exam-cases.tsv`
  → 291/296（L1 101/101、L2 60/60、L3 12/14、L4 70/72、L5 59/60；已知缺陷 11/11），
  与 `docs/baseline/latest`（12-12）逐级一致。
- C++：x64/x86 `--clean-first` 全量重编通过；x64 ctest 17/17
  （排除需交互桌面的 `test_settings_dialog`）、x86 ctest 2/2。
- `cargo fmt --all -- --check` 通过；`biome check .` 无错误（仅既有 biome.json 告警）；
  `tools/check-structure.ps1` PASS（含 `check_alpha`：17 字段 / 27 规则）。
- 现场：清理 UDP*.tmp 后重启 ctfmon，5 秒 CPU 增量 0s（清理前约 1 核持续占用）；
  待 Eric 切回微软输入法真机复测。
