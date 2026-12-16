# α 完备性清单（ALPHA.md）

> **真源地位**：本文件是「平台可见状态」的权威清单，对应 `crates/schema/classify.toml` 的 `alpha_fields`。
> **由来**：FIX-PLAN-OMNIPLATFORM §零。审计中三次同类缺陷（K1 补 `page_len`、K2 补 `special`/`in_compose`、数字键缺「v 前缀」状态）暴露同一隐变量——没有权威清单时，规则写在谁那里就只看谁需要的字段，缺的字段无人登记。
> **门禁**：`tools/check_alpha.py`（已接入 `tools/check-structure.ps1` 第 5 节），双向对账 `alpha_fields` ↔ `EditState` ↔ 规则 `when`。

---

## 一、什么是 α

α(state) 是 `core::step` 与吞键裁决图（`classify.bin`）唯一允许读取的会话状态投影。架构约束（N7 / ISA-v1 §一.3）：

- 字节码指令只读 `EditState` 的 α 抽象字段与事件参数 `(code, keypad, mods, caps)`；
- 禁止读平台全局按键状态、词库、墙钟；
- α 清单之外的 `EditState` 字段（`compose_stack` / `rolling_cjk` / `page_cursor` / `memory_epoch` / `view_rev` / `last_ts_ms` / `lattice_active`）是**编排态**，不进吞键裁决，也不在 `alpha_fields` 登记。`lattice_active`（F6 语音候选态，`#[serde(skip)]`）只表示 `buffer` 暂存的是语音文本而非拼音；其存在期间 `special` 强制保持 `None`（避免文本首字符 `c`/`R`/`U` 误触发 classify 规则 9/10）。

**判据**：一个 `EditState` 字段要进 `alpha_fields`，当且仅当它可能影响「吞不吞 / 吞了之后意图是什么」的裁决，或影响确定性状态转移（进 `edit_state_hash`）。

---

## 二、三种 α 表示及其关系（勿再「对齐」它们）

α 有三份表示，**数目故意不相等**，不要试图让它们一致：

| 表示 | 位置 | 当前项数 | 角色 |
|---|---|---|---|
| `alpha_fields` | `crates/schema/classify.toml` | 16 | **权威清单**：平台可见状态全集 |
| ISA 状态变量表 | `docs/modules/interp/ISA-v1.md` §三 / `crates/interp/src/format.rs` | 15（0x00–0x0E）+ 扩展位 | **图可读子集**：`classify.bin` DAG 能读的字段 |
| `AlphaView` | `crates/core/src/classify.rs` | 15 | **classify_ref 投影**：参考实现读的字段 |

关系：

- `alpha_fields` ⊇ ISA 状态变量表 ⊇ 实际被规则消费的字段。
- `symbol_prefix` 是 α 状态，F1 给它分配扩展 VAR `0x20`（ISA 预留区 0x20–0xFF），使图能读。
- `buffer_empty` / `cursor_at_end` 是 `buffer` / `cursor` 的**派生投影**，不是独立存储字段。

---

## 三、权威清单（16 项）

| α 字段 | EditState 定义 | ISA VAR | 线格式 | 消费方 |
|---|---|---|---|---|
| `mode.ascii` | `mode` (ModeBits) | 0x00 | 在 | 规则 13/14/15；C++ |
| `mode.ascii_punct` | `mode` | 0x01 | 在 | 规则 14；Mealy |
| `mode.full_width` | `mode` | 0x02 | 在 | 平台呈现（规则未消费，见允许清单） |
| `mode.traditional` | `mode` | 0x03 | 在 | 平台呈现（规则未消费，见允许清单） |
| `mode.vim_app` | `mode` | 0x04 | 在 | 规则 2 |
| `mode.secure` | `mode` | 0x05 | 在 | 规则 1（N11 纵深直通） |
| `special` | `special` (SpecialMode) | 0x06 | 在 | 规则 9/10/13 |
| `semicolon_active` | `semicolon_active` | 0x07 | 在 | 规则 12（双拼分号） |
| `in_compose` | `in_compose` | 0x08 | 在 | 规则 13/20 |
| `buffer_empty` | `buffer`（派生） | 0x09 | 在 | 规则 13/17/20/23 |
| `cursor_at_end` | `cursor`（派生） | 0x0A | 在 | 规则未消费（见允许清单） |
| `page_len` | `page_len` | 0x0B | 在 | 规则 11/18/19/21/22/23/24/25 |
| `punct.double_quote_open` | `punct` (PunctState) | 0x0C | 在 | Mealy 机（`eval_chinese_punct`） |
| `punct.single_quote_open` | `punct` | 0x0D | 在 | Mealy 机 |
| `punct.after_digit` | `punct` | 0x0E | 在 | Mealy 机；TSF/IMM32 探测 |
| `symbol_prefix` | `symbol_prefix`（§零 新增，`#[serde(skip)]`） | 0x20（F1 分配） | **不在** | F1 规则 20；从 `buffer` 派生 |
| `special_prefix` | `special_prefix`（TD-5 新增，`#[serde(skip)]`） | 0x21（TD-5 分配） | **不在** | TD-5 规则 22；从 `buffer` 派生 |

### 线格式说明（为什么新字段 `#[serde(skip)]`）

`EditState` 的 postcard 线格式由 `platform/windows/include/interp_host.h::EncodeEditStatePostcard` **手写镜像**（14 个线字段）。若新增线字段：

- 旧 DLL(v5) 的 14 字段编码器 → 新 server 的 16 字段解码器 → ClassifySync 解码失败 → 旧 DLL 混跑即破，违反「旧 DLL 混跑不破」原则。

因此新字段不进线格式：

- `symbol_prefix` 由 `buffer` 派生（`buffer` 在线上），图 VAR 与 `classify_ref` 都从 `buffer` 首字符派生，不读线值。
- `special_prefix` 同理由 `buffer` 派生（单字符 R/U/c），图 VAR 0x21 与 `classify_ref` 都从 `buffer` 派生，不读线值。

---

## 四、state-only 允许清单（`check_alpha.py::STATE_ONLY_ALLOWLIST`）

门禁「覆盖」检查要求：每个 `alpha_fields` 项要么被某条规则 `when` 引用，要么在允许清单。允许清单分三类（每类都是合法的「非规则输入」α 状态）：

| 类别 | 字段 | 理由 |
|---|---|---|
| 模式位（平台输入） | `mode.full_width` / `mode.traditional` | 平台呈现与决策输入，当前吞键规则不消费 |
| 光标投影 | `cursor_at_end` | 当前规则不消费 |
| Mealy 机输入 | `punct.double_quote_open` / `punct.single_quote_open` / `punct.after_digit` | 由 `punct_fst` Mealy 机消费，不在 classify `when` 里 |

> `symbol_prefix` 曾以「待接线」身份登记，F1 规则 20 收窄后已被 `when` 引用，已从允许清单移出（门禁覆盖检查改走「被规则引用」路径）。

**维护纪律**：新增 state-only α 字段必须同时（a）进 `alpha_fields`、（b）进允许清单并写理由、（c）更新本文件第三节表格。三者缺一，门禁或评审会拦下。

---

## 五、从三处现有分支反推所需状态（§零 溯源表）

| 来源 | 行数 | 需要的状态 | 对应 α 字段 |
|---|---|---|---|
| `platform/windows/src/server_keyinput.cpp` | 82–380（16 条路由） | 组词态、候选数、符号前缀、特殊模式、双拼、模式位 | `in_compose` / `page_len` / `symbol_prefix` / `special` / `semicolon_active` / `mode.*` / `buffer_empty` |
| `platform/windows/src/tsf_key_sink.cpp` | 503–582（标点探测） | `after_digit`、缓冲非空、引号开合 | `punct.after_digit` / `buffer_empty` / `punct.double_quote_open` / `punct.single_quote_open` |
| `platform/macos/nsh/src/input_routing.rs` | 193–217（字符准入） | 缓冲首字符、页大小、高亮 | `buffer`（首字符→`symbol_prefix`）/ `page_len` / 高亮（呈现事实，非 α） |

注：macOS 的「高亮」是 `PresentationFact`（呈现事实，§3.2），不进 step，也不属 α。

---

## 六、门禁运行方式

```powershell
# 单独跑
python tools/check_alpha.py
# 随架构边界自检一起跑
pwsh -NoProfile -File tools/check-structure.ps1
```

门禁三项检查：

- **A 正向**：`alpha_fields` 每项解析到 `EditState` 定义字段（直接字段或派生投影：`buffer_empty`→`buffer`、`cursor_at_end`→`cursor`、`mode.X`→`mode`、`punct.X`→`punct`）。
- **B 反向**：规则 `when` 引用的状态标识符必须 ∈ `alpha_fields`（剔除 `key`/`keypad`/`setting.*`/`mods.*`/区间/枚举值/裸键名）。
- **C 覆盖**：`alpha_fields` 每项被规则引用或在允许清单；允许清单条目不得是僵尸（必须仍在 `alpha_fields`）。

---

## 七、变更历史

| 日期 | 变更 | 触发 |
|---|---|---|
| 2026-12-13 | 建立清单；新增 `symbol_prefix` / `page_advances`；落地 `check_alpha.py` | FIX-PLAN-OMNIPLATFORM §零 |
| （F1） | `symbol_prefix` 分配 VAR 0x20，规则 20 收窄引用，移出允许清单 | 数字选词意图修正 |
| （TD-5） | `special_prefix` 分配 VAR 0x21，规则 22 引用（R/U/c 单字符前缀态数字吞字符） | 特殊模式前缀死锁修复 |
| （F2） | `page_advances` 由 `core::step` 维护（PageNext 累加/非 PageNext 清零，修 PagePrev 豁免 bug）；**不进 `edit_state_hash`**（serde(skip) 进哈希会破 SpecFrame 序列化自洽）；「翻页计数进组词」触发按产品决策废除（测试为准，BUG 判据 #2），组词入口保留部分选词增量组词 | 翻页进组词归位 |
| （C3） | `page_advances` 僵尸字段清理：F2 启发式已废除、字段只写不读，从 `alpha_fields` / `EditState` / 允许清单移除（17→16 项）；`edit_state_hash` 收敛至 `protocol::EditState::feed_hash` 单源 | 任务单 C3 结构整洁化 |