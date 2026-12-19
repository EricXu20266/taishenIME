# 标点与配对状态机规范（S2 — `punct_fst.toml`）

> **状态**：S2 定稿（对应 `crates/schema/punct_fst.toml` + `crates/schema/classify.toml` + `crates/protocol` v2 `KeyIntent::PunctPair` + ISA v1 `classify.bin`）
> **唯一事实源**：
> - 标点与配对 FST：[punct_fst.toml](../../../crates/schema/punct_fst.toml)（10 组全角配对 + 31 条 Mealy 转移）
> - 吞键分类规则：[classify.toml](../../../crates/schema/classify.toml)（26 条有序规则，Rule 6 `pre_toggle_punct` 与 Rule 14 `chinese_fullwidth_punct`）
> - 平台键位映射：[win.toml](../../../crates/schema/keymaps/win.toml)、[mac.toml](../../../crates/schema/keymaps/mac.toml)
> - 二进制容器规范：[ISA-v1.md](../interp/ISA-v1.md)（零 ISA 扩容，`classify.bin` 保持 ISA v1 ≤ 8KB）

---

## 一、目标与架构边界

S2 将历史分散在 Windows C++（`platform/windows/src/tsf_keyevent.cpp`、`tsf_key_sink.cpp`、`imm32_ime.cpp`）与 macOS Rust（`platform/macos/nsh/src/punctuation.rs`、`input_routing.rs`、`input_session.rs`）两套独立标点逻辑收敛到单一声明式真源 `crates/schema/punct_fst.toml`：

1. **离线/运行时统一编译**：`crates/compiler` 与 `crates/runtime`（消费 `xtask codegen` 生成表）将 `classify.toml` + `punct_fst.toml` + `keymaps/{win,mac}.toml` 编译为同构的 ISA v1 `classify.bin`（TSCG），`pair_punct` 配置项在编译期特化进 Mealy 转移表，运行期零配置分支。
2. **零堆分配意图传递**：`protocol` v2 追加 `KeyIntent::PunctPair { open: char, close: char, caret_delta: i8 }`（`Copy`、postcard 判别值 `23`、栈编码 ≤ 12 字节）。单字符标点由 `interp::key()` 返回 `Some(KeyIntent::Char(ch))`，双字符配对符（`caret_delta = -1`）及双字符标点（`——`/`……`，`caret_delta = 0`）直接返回 `Some(KeyIntent::PunctPair { .. })`。
3. **宿主薄壳零标点表**：Windows 瘦 DLL（TSF / IMM32）与 macOS `nsh` 不再持有任何硬编码标点映射表、配对表或数字小数点映射表，全部经 `interp` 查图求值并执行返回意图。

---

## 二、Win / Mac 历史实现差异审计与并集决策（S2-1 留档）

本节对照 S2-3 删除前的两套历史代码真源：
- **Windows 原实现**：`platform/windows/src/tsf_keyevent.cpp`（`kPairOpenTable`/`kPairCloseTable` L68-74、`DigitFollowHalfWidthPunct` L38-46、`ExpandPairPunct` L123-136、`MapFullWidthPunct` L197-221）及 `tsf_key_sink.cpp`、`tsf_composition.cpp`、`imm32_ime.cpp`。
- **macOS 原实现**：`platform/macos/nsh/src/punctuation.rs`（`taishen_punctuation` L4-78、`taishen_punctuation_pair` L81-91）及 `platform/macos/nsh/src/input_session.rs`（L432-444、L528-586）、`BridgeInputMethod.swift`（L93-102）。

### 2.1 三类差异清单

#### A. Win 有 Mac 无

| # | 差异项 | Windows 原实现 | macOS 原实现 | S2 统一决策 |
|---|---|---|---|---|
| W1 | 4 组扩展全角配对符号：`「」` `『』` `〖〗` `〈〉` | `tsf_keyevent.cpp:68-74` 收录在 10 组配对表 | `punctuation.rs:81-91` 仅 6 组，缺失该 4 组 | **纳入并集**：写入 `punct_fst.toml` 10 组 `[[pair]]` 真源（见 §三） |
| W2 | 11 个半角保底符号显式吞键（对齐 rime-ice `half_shape`）：`/` `\|` `~` `-` `=` `+` `@` `#` `%` `&` `*` | `tsf_keyevent.cpp:201-216` 显式映射并吞键（先提交首位候选再出符号，清 `after_digit`） | `punctuation.rs:35-76` 未收录，返回 `NULL`；`input_session.rs:445-448` 触发 `commit_raw` 交原始拼音后透传 | **纳入统一 Mealy 表**：`/` 位于 `punct_fst.toml` `slash_half`，其余 10 键及小键盘 `+`/`*` 作为 `EXTRA_HALF` 编入 `classify.bin` Mealy 表，双端一致先提交候选再出半角符号 |
| W3 | 小键盘标点键显式支持（`KeypadDecimal` / `KeypadSeparator` / `KeypadDivide` / `KeypadSubtract` / `KeypadAdd` / `KeypadMultiply`） | `tsf_keyevent.cpp:139-190` 归一 + `KeypadShiftEquivalent`（`+`/`*` 免 Shift 等价） | `punctuation.rs` 按字符标量路由，未区分小键盘键码与 Shift 归一化 | **纳入统一 DAG + Mealy**：`classify.toml` 与 `compiler`/`runtime` 统一支持小键盘 6 键（含 `KeypadAdd -> '+'`、`KeypadMultiply -> '*'`） |
| W4 | 拼音串内单引号 `'` 隔音符优先于中文引号 | `classify.toml` Rule 13（原 `tsf_keyevent.cpp:326-333`） | `input_routing.rs` 靠 `taishen_input_composition_character` 特判 | **统一由 `classify.toml` Rule 13 裁决**：位于 Rule 14 之前，返回 `KeyIntent::Char('\'')` |

#### B. Mac 有 Win 无

| # | 差异项 | macOS 原实现 | Windows 原实现 | S2 统一决策 |
|---|---|---|---|---|
| M1 | `ascii_punct = true`（英文标点态）仍由标点函数拦截并返回半角窄字符 | `punctuation.rs:35-77` 当 `ascii=true` 时仍命中 21 个标点键并返回窄字符（提交首位候选 + 英文标点） | `tsf_keyevent.cpp:336` 当 `ascii_punct=true` 时跳过标点分支，直接透传给宿主 | **以 `classify.toml` Rule 14 为准**：`!mode.ascii && !mode.ascii_punct` 时才进入 Mealy 机；`ascii_punct = true` 时 Rule 14 不命中，标点放行（冲突仲裁见 C4） |
| M2 | 光标居中受 macOS Accessibility（AX）权限门控，失败时降级仅插开符号 | `input_session.rs:562-580` 调用 `taishen_host_insert_pair`，无 AX 权限返回 `false` 后降级 `self.insert` 仅插开符号 | TSF 经 `ITfEditSession` 设置选区回退 1 UTF-16 单元；IMM32 经合成 `VK_LEFT` 移动光标 | **语义统一、宿主执行适配**：`interp` 统一返回 `PunctPair { open, close, caret_delta: -1 }`；macOS 宿主若 `taishen_host_insert_pair` 成功则居中，无 AX 权限时安全降级为仅插 `open` |
| M3 | 原配对表条目 | `punctuation.rs:81-91` 仅含 6 组配对 | `tsf_keyevent.cpp:68-74` 含 10 组配对 | **无 Mac 独有配对项**（Mac 6 组完全是 Win 10 组的真子集） |

#### C. 两者冲突与仲裁结论

| # | 冲突点 | Windows 原行为 | macOS 原行为 | 仲裁与统一结论 |
|---|---|---|---|---|
| C1 | 全角配对表规模 | 10 组 | 6 组 | **取并集 10 组**定稿于 `punct_fst.toml`（不删减已有 Windows 能力，macOS 同步对齐） |
| C2 | `half_shape` 11 个半角符号在有拼音缓冲时的提交行为 | 提交首位候选 + 半角符号 | `commit_raw` 提交原始拼音串 + 放行符号 | **统一采用 Windows / rime-ice 语义**：全部编入 Mealy 表，命中后提交候选 + 半角符号并清 `after_digit` |
| C3 | `pair_punct = true` 时引号奇偶状态位维护 | 不翻转 `double_quote_open` / `single_quote_open` | 先在 `taishen_punctuation` 翻转，仅在 `taishen_host_insert_pair` 成功时硬置 `false` | **统一采用 `punct_fst.toml` 语义**：`double_quote_open_pair` / `single_quote_open_pair` 仅置 `set_after_digit = false`，不翻转奇偶位；仅当 macOS 无 AX 权限降级插单开引号时由宿主本地维持奇偶语义 |
| C4 | `ascii_punct = true`（`Ctrl+.` 切换后）的吞键裁决 | 跳过标点映射直接放行 | 仍拦截标点并返回半角 ASCII 串 | **统一采用 `classify.toml` Rule 14 语义**：`mode.ascii_punct == true` 时不进入 Mealy 机，直接按后续规则处理或放行，保证 Win/Mac `Outcome` 与 `KeyVerdict` 100% 一致 |
| C5 | 数字后小数点保半角的状态来源 | 全局状态 `g_lastCommitEndsWithDigit` + TSF `IsCharBeforeCaretAsciiDigit` 兜底 | 仅在产出 `"。"` 时临时检查前缀尾字符或 `taishen_host_previous_digit` | **统一采用 `EditState.punct.after_digit` + `period_after_digit`/`period_normal` 双转移**：普通输入通过 `EditState.punct.after_digit` 与 `InputEvent::SurroundingSync` 维护，平台光标前探测（TSF/AppKit）作为同步输入源驱动同一 `after_digit` 寄存器 |

---

## 三、10 组全角配对的选择依据

`crates/schema/punct_fst.toml` 的 `[[pair]]` 固定为 10 组（`meta.pair_count = 10`，由 `crates/compiler/src/schema.rs` 强校验），全部满足 `caret_delta = -1`（插入后光标向左移 1 个字符，落在开/闭符号之间）：

| 序号 | 开符号 | 闭符号 | Unicode 码位 | Win 原表 | Mac 原表 | 归属分类 | 触发路径 |
|---:|:---:|:---:|---|:---:|:---:|---|---|
| 1 | `（` | `）` | `U+FF08` / `U+FF09` | 有 | 有 | 双端交集 | 键盘直达：`Shift+9`（`paren_open_pair`） |
| 2 | `《` | `》` | `U+300A` / `U+300B` | 有 | 有 | 双端交集 | 键盘直达：`Shift+,`（`book_open_pair`） |
| 3 | `【` | `】` | `U+3010` / `U+3011` | 有 | 有 | 双端交集 | 键盘直达：`[`（`bracket_open_pair`） |
| 4 | `｛` | `｝` | `U+FF5B` / `U+FF5D` | 有 | 有 | 双端交集 | 键盘直达：`Shift+[`（`brace_open_pair`） |
| 5 | `「` | `」` | `U+300C` / `U+300D` | 有 | 无 | **并集新增（Win→Mac）** | 符号面板 / `v3`/`vbd` 候选 / 繁中直角引号配对表 |
| 6 | `『` | `』` | `U+300E` / `U+300F` | 有 | 无 | **并集新增（Win→Mac）** | 符号面板 / `v3`/`vbd` 候选 / 繁中双直角引号配对表 |
| 7 | `〖` | `〗` | `U+3016` / `U+3017` | 有 | 无 | **并集新增（Win→Mac）** | 符号面板 / `v3`/`vbd` 候选 / 六角括号配对表 |
| 8 | `〈` | `〉` | `U+3008` / `U+3009` | 有 | 无 | **并集新增（Win→Mac）** | 符号面板 / `v3`/`vbd` 候选 / 单书名号配对表 |
| 9 | `“` | `”` | `U+201C` / `U+201D` | 有 | 有 | 双端交集 | 键盘直达：`Shift+'`（`double_quote_open_pair`） |
| 10 | `‘` | `’` | `U+2018` / `U+2019` | 有 | 有 | 双端交集 | 键盘直达：`'`（`single_quote_open_pair`） |

**选择依据**：
1. **交集 6 组**（#1–#4、#9–#10）直接对应 ANSI-US 键盘上 6 个高频中文配对按键，由 31 条 Mealy 转移直接产出 `KeyIntent::PunctPair { open, close, caret_delta: -1 }`。
2. **并集新增 4 组**（#5–#8：`「」` `『』` `〖〗` `〈〉`）源自 Windows 原 `kPairOpenTable` 及 `crates/core/src/symbol.rs`（`v3`/`vbd` 符号集），覆盖中文出版/公文/繁中语境高频括号；由 `xtask codegen` 一并生成为 `runtime::PUNCT_PAIRS` 真源表供全平台消费，保证两端配对能力完全对齐且无半角符号混入。

---

## 四、数字后小数点保半角：原实现位置与统一后行为

### 4.1 原实现位置（S2-3 清理对象）

- **Windows 原实现**：
  - `platform/windows/src/tsf_keyevent.cpp:23`：`bool g_lastCommitEndsWithDigit`（C1 登记红项）
  - `platform/windows/src/tsf_keyevent.cpp:38-52`：`DigitFollowHalfWidthPunct` / `IsDigitFollowPunctKey`（硬编码 `VK_OEM_PERIOD` / `VK_DECIMAL` → `"."`）
  - `platform/windows/src/tsf_keyevent.cpp:54-63`：`UpdateDigitFollowOnPassthrough`（透传数字键时更新全局标志）
  - `platform/windows/src/tsf_composition.cpp:181-225`：`IsCharBeforeCaretAsciiDigit`（针对 Chromium/Electron 等宿主透传数字后状态不同步的光标前字符探测兜底）
  - `platform/windows/src/tsf_key_sink.cpp` & `platform/windows/src/imm32/imm32_ime.cpp`：在标点路径手工判断 `hadDigitBefore` 并分支调用 `DigitFollowHalfWidthPunct`
- **macOS 原实现**：
  - `platform/macos/nsh/src/input_session.rs:546-556`：判断 `mark == "。"` 时检查候选前缀尾字符或调用 `taishen_host_previous_digit`
  - `platform/macos/Sources/TaishenIME/BridgeInputMethod.swift:93-102`：`taishen_host_previous_digit`（读取 `IMKTextInput` 选区前 1 个字符判断 `'0'..'9'`）

### 4.2 统一后行为

1. **收敛范围**：**仅小数点**（`LogicalKey::Period` 主键盘 `.` 与 `LogicalKey::KeypadDecimal` 小键盘 `.`，且 `!mods.shift`）在 `after_digit == true` 时保半角输出 `"."`；逗号 `，`、冒号 `：`、分号 `；`、感叹号 `！`、`Shift+.` 右书名号 `》` 等其他一切标点在数字后一律输出中文全角。
2. **状态驱动**：
   - `EditState.punct.after_digit` 作为 α 抽象状态之一参与 `classify.bin` Mealy 守卫求值：
     - `period_after_digit`：`on = "Period", shift = false, guard = "after_digit == true"` → `out = "."`, `set_after_digit = false`
     - `period_normal`：`on = "Period", shift = false, guard = "after_digit == false"` → `out = "。"`, `set_after_digit = false`
   - 触发置位（`after_digit = true`）：
     - 透传/提交任何以 ASCII 数字 `'0'..'9'` 结尾的输入（含主键盘与小键盘数字）；
     - 候选前缀提交后若前缀尾字符为 ASCII 数字（如数字候选后直接敲 `.`），按 `after_digit = true` 重新求值；
     - `InputEvent::SurroundingSync`（及 Windows TSF `IsCharBeforeCaretAsciiDigit` / macOS `taishen_host_previous_digit`）检测到光标紧邻 ASCII 数字。
   - 触发清零（`after_digit = false`）：任意标点转移执行（31 条转移及 12 条 `EXTRA_HALF` 均置 `set_after_digit = false`）、非数字上屏、空格/回车等非纯修饰透传键。
   - **纯修饰键豁免**：`Shift`/`Ctrl`/`Alt`/`CapsLock`/`NumLock`/`Win`/`VK_PROCESSKEY`/`VK_PACKET` 不清空 `after_digit`。
3. **无 C++ 标点表兜底**：Windows TSF 应对 Chromium/Electron 光标前已有数字的场景时，直接在 `after_digit = true` 的探针快照上再查一次 `interp`；若与正常输出不同，即以 `interp` 返回值作为 `digitFollowText` 传入编辑会话，C++ 侧零硬编码 `'.'` 或 `VK_OEM_PERIOD`。

---

## 五、31 条 Mealy 转移表与 `classify.toml` 规则衔接

### 5.1 与 `classify.toml`（尤其是 Rule 6 `pre_toggle_punct`）的衔接链路

`crates/schema/classify.toml` 按自顶向下短路优先级编译为无回跳 DAG；与标点相关的关键优先级链如下：

```text
Rule  1: secure_passthrough            (mode.secure == true -> Pass，密码框永不吞键)
Rule  2: vim_escape_passthrough        (mode.vim_app && Esc/Ctrl+C/Ctrl+[ -> Pass)
Rule  6: pre_toggle_punct              (Ctrl+Period && setting.key_toggle_punct == 1 -> EatAndStep(TogglePunct))
Rule  9: special_mode_digits           (Calculator/NumberUpper/Unicode 优先吞数字与小数点 '.')
Rule 10: special_calculator_ops        (Calculator 优先吞 + - * / = . ' \ 与小键盘运算符)
Rule 11: page_comma_period             (page_len > 0 && setting.page_comma_period && !shift && !keypad -> PagePrev/PageNext)
Rule 12: shuangpin_semicolon           (semicolon_active && !shift && Semicolon -> Char(';'))
Rule 13: pinyin_apostrophe_separator   (!buffer_empty && !in_compose && special==None && !mode.ascii && !shift/ctrl/alt && !setting.shuangpin && Quote -> Char('\''))
Rule 14: chinese_fullwidth_punct       (!mode.ascii && !mode.ascii_punct && key in PunctSet -> EXEC_MEALY)
```

**`Rule 6 (pre_toggle_punct)` 与 `Rule 14 (chinese_fullwidth_punct)` 的衔接机制**：
1. 在中文模式或英文模式下按下 `Ctrl+.`（`setting.key_toggle_punct == 1`）：Rule 6 位于 Rule 14 之前，优先短路返回 `(EatAndStep, Some(KeyIntent::TogglePunct))`（不会误落入 `period_normal` 输出 `"。"`）。
2. `core::step`（及宿主会话）处理 `KeyIntent::TogglePunct` 时翻转 `EditState.mode` 中的 `ModeBits::ASCII_PUNCT` 位。
3. 当 `ModeBits::ASCII_PUNCT == 1` 时，后续标点按键在 DAG 中到达 Rule 14 前置守卫 `VAR_MODE_ASCII_PUNCT == 0` 失败，跳过全部 `EXEC_MEALY` 节点，按后续规则（如 `page_minus_equal`、`page_brackets`）或最终 `Rule 26 default_pass` 放行给宿主直接输出半角英文标点。
4. 再次按下 `Ctrl+.`，Rule 6 再次命中并将 `ModeBits::ASCII_PUNCT` 翻回 `0`，Rule 14 立即恢复路由至 `punct_fst.toml` Mealy 机。

### 5.2 全部 31 条 `punct_fst.toml` Mealy 转移清单

> 下表全部条目在 `set_after_digit` 列均为 `false`（标点输出后清零 `after_digit`）。

| # | 转移 ID | 逻辑键 `on` | `shift` | Guard 守卫 | 输出 `out` | `caret_delta` | 状态翻转 | `KeyIntent` |
|---:|---|---|:---:|---|:---:|:---:|---|---|
| 1 | `period_after_digit` | `Period` (+`KeypadDecimal`) | `false` | `after_digit == true` | `.` | `0` | — | `Char('.')` |
| 2 | `period_normal` | `Period` (+`KeypadDecimal`) | `false` | `after_digit == false` | `。` | `0` | — | `Char('。')` |
| 3 | `double_quote_open_pair` | `Quote` | `true` | `pair_punct == true` | `“”` | `-1` | — | `PunctPair('“','”',-1)` |
| 4 | `double_quote_open_single` | `Quote` | `true` | `pair_punct == false && double_quote_open == false` | `“` | `0` | `^dq` | `Char('“')` |
| 5 | `double_quote_close_single` | `Quote` | `true` | `pair_punct == false && double_quote_open == true` | `”` | `0` | `^dq` | `Char('”')` |
| 6 | `single_quote_open_pair` | `Quote` | `false` | `pair_punct == true` | `‘’` | `-1` | — | `PunctPair('‘','’',-1)` |
| 7 | `single_quote_open_single` | `Quote` | `false` | `pair_punct == false && single_quote_open == false` | `‘` | `0` | `^sq` | `Char('‘')` |
| 8 | `single_quote_close_single` | `Quote` | `false` | `pair_punct == false && single_quote_open == true` | `’` | `0` | `^sq` | `Char('’')` |
| 9 | `comma_cn` | `Comma` (+`KeypadSeparator`) | `false` | — | `，` | `0` | — | `Char('，')` |
| 10 | `book_open_pair` | `Comma` (+`KeypadSeparator`) | `true` | `pair_punct == true` | `《》` | `-1` | — | `PunctPair('《','》',-1)` |
| 11 | `book_open_single` | `Comma` (+`KeypadSeparator`) | `true` | `pair_punct == false` | `《` | `0` | — | `Char('《')` |
| 12 | `book_close` | `Period` (+`KeypadDecimal`) | `true` | — | `》` | `0` | — | `Char('》')` |
| 13 | `paren_open_pair` | `Digit9` (+`Numpad9`) | `true` | `pair_punct == true` | `（）` | `-1` | — | `PunctPair('（','）',-1)` |
| 14 | `paren_open_single` | `Digit9` (+`Numpad9`) | `true` | `pair_punct == false` | `（` | `0` | — | `Char('（')` |
| 15 | `paren_close` | `Digit0` (+`Numpad0`) | `true` | — | `）` | `0` | — | `Char('）')` |
| 16 | `bracket_open_pair` | `LeftBracket` | `false` | `pair_punct == true` | `【】` | `-1` | — | `PunctPair('【','】',-1)` |
| 17 | `bracket_open_single` | `LeftBracket` | `false` | `pair_punct == false` | `【` | `0` | — | `Char('【')` |
| 18 | `bracket_close` | `RightBracket` | `false` | — | `】` | `0` | — | `Char('】')` |
| 19 | `brace_open_pair` | `LeftBracket` | `true` | `pair_punct == true` | `｛｝` | `-1` | — | `PunctPair('｛','｝',-1)` |
| 20 | `brace_open_single` | `LeftBracket` | `true` | `pair_punct == false` | `｛` | `0` | — | `Char('｛')` |
| 21 | `brace_close` | `RightBracket` | `true` | — | `｝` | `0` | — | `Char('｝')` |
| 22 | `question_cn` | `Slash` (+`KeypadDivide`) | `true` | — | `？` | `0` | — | `Char('？')` |
| 23 | `slash_half` | `Slash` (+`KeypadDivide`) | `false` | — | `/` | `0` | — | `Char('/')` |
| 24 | `colon_cn` | `Semicolon` | `true` | — | `：` | `0` | — | `Char('：')` |
| 25 | `semicolon_cn` | `Semicolon` | `false` | — | `；` | `0` | — | `Char('；')` |
| 26 | `dunhao_cn` | `Backslash` | `false` | — | `、` | `0` | — | `Char('、')` |
| 27 | `middledot_cn` | `Backquote` | `false` | — | `·` | `0` | — | `Char('·')` |
| 28 | `dash_cn` | `Minus` (+`KeypadSubtract`) | `true` | — | `——` | `0` | — | `PunctPair('—','—',0)` |
| 29 | `ellipsis_cn` | `Digit6` (+`Numpad6`) | `true` | — | `……` | `0` | — | `PunctPair('…','…',0)` |
| 30 | `exclaim_cn` | `Digit1` (+`Numpad1`) | `true` | — | `！` | `0` | — | `Char('！')` |
| 31 | `yuan_cn` | `Digit4` (+`Numpad4`) | `true` | — | `¥` | `0` | — | `Char('¥')` |

### 5.3 12 条半角保底 Mealy 条目（`EXTRA_HALF`，对齐 `half_shape`）

与 31 条 `punct_fst.toml` 转移一并编译进 `classify.bin` Mealy 表，全部 `caret_delta = 0`、`state_clear = AFTER_DIGIT`：

- `Shift+Backslash` → `|`、`Shift+Backquote` → `~`、`Minus`/`KeypadSubtract`（无 Shift）→ `-`、`Equal`（无 Shift）→ `=`、`Shift+Equal` → `+`
- `Shift+2/3/5/7/8`（含小键盘数字）→ `@` / `#` / `%` / `&` / `*`
- `KeypadAdd`（任意 Shift）→ `+`、`KeypadMultiply`（任意 Shift）→ `*`

---

## 六、Mealy 16 态状态可达性检查与无害不可达状态登记（S2-2 R2）

### 6.1 检查口径与工具链位置

- **校验实现**：
  - `crates/compiler/src/schema.rs`：`analyze_punct_fst_reachability()` 与 `validate_punct_fst()`
  - `xtask/src/main.rs`：`validate_all_schemas()` 第 4b 节（随 `cargo run -q -p xtask -- codegen --check` 自动执行）
- **状态空间**：`pair_punct × double_quote_open × single_quote_open × after_digit`，共 $2^4 = 16$ 个状态。
- **双初态**：会话启动默认 `PunctState::default()`，在两类编译期配置下对应两个初态：
  - `S0 = (pair=false, dq=false, sq=false, ad=false)`
  - `S8 = (pair=true,  dq=false, sq=false, ad=false)`
- **转移边模型**：
  1. **完整会话模型**（主判定口径）：31 条 `punct_fst.toml` 转移边 + 外部数字输入边（任意态输入数字后仅将 `after_digit` 置 `true`）。
  2. **纯 FST 内部边模型**（参考对照）：仅沿 31 条 `punct_fst.toml` 转移边。
- **判据**：
  - 任意 `(state, on, shift)` 命中 ≥ 2 条转移（转移冲突）→ **FAIL**；
  - 任意可达状态的 `punct_fst.toml` 有效出边数为 `0`（死状态）→ **FAIL**；
  - 状态不可达但无害（不违反冲突检查且自身拥有完整有效出边）→ **允许存在并在此登记，严禁为追求全可达而篡改 `punct_fst.toml`**。

### 6.2 16 态实测结果与完整登记表

实跑结论（`xtask codegen --check` + `compiler::punct_fst_reachability_reports_harmless_unreachable_and_rejects_dead_state`）：
- **转移冲突数**：`0`
- **可达死状态数**：`0`（全部 16/16 状态各自均拥有 **22 条** `punct_fst.toml` 有效出边）
- **不可触发转移数**：`0`（31/31 条转移在可达状态上全部可触发）
- **完整会话可达态**：`10 / 16` 可达、**`6 / 16` 不可达但无害（正式登记）**
- **纯 FST 内部可达态**：`5 / 16` 可达、`11 / 16` 不可达（其中 8 态 `after_digit=true` 依赖外部数字输入置位）

| 状态编号 | `pair_punct` | `double_quote_open` | `single_quote_open` | `after_digit` | FST 出边数 | 会话模型可达 | 纯 FST 可达 | 分类与处置说明 |
|---:|:---:|:---:|:---:|:---:|---:|:---:|:---:|---|
| S0 | `false` | `false` | `false` | `false` | 22 | **可达（初态）** | 可达 | 正常可达态 |
| S1 | `false` | `false` | `false` | `true` | 22 | **可达** | 不可达（需数字） | 经外部数字输入可达，触发 `period_after_digit` |
| S2 | `false` | `false` | `true` | `false` | 22 | **可达** | 可达 | 经 `single_quote_open_single` 可达 |
| S3 | `false` | `false` | `true` | `true` | 22 | **可达** | 不可达（需数字） | 单引号开启后输入数字可达 |
| S4 | `false` | `true` | `false` | `false` | 22 | **可达** | 可达 | 经 `double_quote_open_single` 可达 |
| S5 | `false` | `true` | `false` | `true` | 22 | **可达** | 不可达（需数字） | 双引号开启后输入数字可达 |
| S6 | `false` | `true` | `true` | `false` | 22 | **可达** | 可达 | 双/单引号均开启时可达 |
| S7 | `false` | `true` | `true` | `true` | 22 | **可达** | 不可达（需数字） | 双/单引号均开启后输入数字可达 |
| S8 | `true` | `false` | `false` | `false` | 22 | **可达（初态）** | 可达 | 正常可达态（默认配置） |
| S9 | `true` | `false` | `false` | `true` | 22 | **可达** | 不可达（需数字） | 默认配置下输入数字可达，触发 `period_after_digit` |
| **S10** | **`true`** | **`false`** | **`true`** | **`false`** | 22 | **不可达（已登记）** | 不可达 | **无害**：配对态引号直接输出 `‘’` 不翻转 `sq` |
| **S11** | **`true`** | **`false`** | **`true`** | **`true`** | 22 | **不可达（已登记）** | 不可达 | **无害**：同 S10，且仍具 22 条完整无冲突出边 |
| **S12** | **`true`** | **`true`** | **`false`** | **`false`** | 22 | **不可达（已登记）** | 不可达 | **无害**：配对态引号直接输出 `“”` 不翻转 `dq` |
| **S13** | **`true`** | **`true`** | **`false`** | **`true`** | 22 | **不可达（已登记）** | 不可达 | **无害**：同 S12，且仍具 22 条完整无冲突出边 |
| **S14** | **`true`** | **`true`** | **`true`** | **`false`** | 22 | **不可达（已登记）** | 不可达 | **无害**：同 S10/S12 |
| **S15** | **`true`** | **`true`** | **`true`** | **`true`** | 22 | **不可达（已登记）** | 不可达 | **无害**：同 S10/S12 |

**无害性证明**：S10–S15 仅在用户会话中途将设置项 `pair_punct` 从 `false` 热切换为 `true`（且此前恰有未闭合单/双引号）时可能被观测到；而 `punct_fst.toml` 中全部 `pair_punct == true` 的守卫均**不依赖** `double_quote_open` / `single_quote_open`，且这 6 个状态同样通过了 16 态无冲突检查并保持完整的 22 条出边（零死态），行为与 S8/S9 完全同构。
