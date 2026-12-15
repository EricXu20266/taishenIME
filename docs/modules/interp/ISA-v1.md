# `interp` 指令集规格书 — ISA v1（冻结草案）

> **依据**：`docs/ARCHITECTURE-OMNIPLATFORM.md` v1.4.1（§2.4、§3.4、§4.1、§7）、`docs/IMPLEMENTATION-PLAN-OMNIPLATFORM.md`（S0.5-1）
> **目标**：定义宿主侧冻结解释器 `crates/interp`（`#![no_std] + alloc`，`key` 路径零分配）的二进制图格式 `classify.bin` 与求值语义。ISA v1 是未来十年的宿主侧 ABI。
> **状态**：v1.0 试编验证通过（S0.5-2 `crates/interp` 与 S0.5-3 `crates/compiler` 真实试编 + α 空间 102.5M 点穷举翻译验证 100% 等价；按计划 §10 待负责人复核后正式冻结）

## 一、设计约束

1. **结构保证终止**：判定图是有向无环图（DAG），所有跳转目标索引严格大于当前节点索引（`target_idx > current_idx`），从二进制格式上物理排除死循环与回跳，Kani 只需证明零 panic 与边界安全（V4 第③项）。
2. **`key` 路径零分配**：`taishen_interp_key` 在求值期间绝不触发任何堆分配；所有输出字符串（如全角标点、配对符号）直接指向 `classify.bin` 只读字符串池切片。
3. **只读 α(state) + 事件参数**：字节码指令仅允许读取 `EditState` 的 α 抽象字段与 `(code, keypad, mods, caps)` 事件输入，禁止任何平台全局状态或词库查询（N7）。
4. **向后兼容与 N-1 协商**：头部携带 `isa_version: u16` 与 `feature_bits: u32`。server 按宿主上报的 `Capabilities.interp_isa` 推送 `max(共同 ISA)` 的图；不支持时 DLL 降级为同步 IPC classify（50ms 超时即 Pass）。

## 二、二进制容器格式（Little-Endian）

```text
Offset  Size  Field           Description
0x00    4     magic           固定 ASCII "TSCG" (Taishen Classify Graph)
0x04    2     isa_version     当前 = 1；不等于解释器支持版本则 load() 返回 null
0x06    2     flags           保留位（v1 = 0）
0x08    4     feature_bits    已启用特性掩码（bit0=KEYMAP, bit1=MODE_DAG, bit2=PUNCT_MEALY）
0x0C    16    content_hash    BLAKE3/SHA-256 截断 128 位内容哈希（覆盖 0x1C 至文件末尾）
0x1C    4     keymap_off      Keymap 排序表偏移
0x20    4     keymap_len      Keymap 条目数
0x24    4     dag_off         判定 DAG 节点表偏移
0x28    4     dag_len         DAG 节点数（上限 4096）
0x2C    4     mealy_off       Mealy 标点转移表偏移
0x30    4     mealy_len       Mealy 条目数
0x34    4     strpool_off     只读 UTF-8 字符串池偏移
0x38    4     strpool_len     字符串池字节数
```

## 三、状态变量表（`StateVar` ID）

指令通过 8 位 `var_id` 读取 α(state) 字段（覆盖 `v1.4.1` K1/K2 全部字段）：

| `var_id` | 字段 | 类型 | 说明 |
|---|---|---|---|
| `0x00` | `mode.ascii` | bool (0/1) | 中英文模式 |
| `0x01` | `mode.ascii_punct` | bool (0/1) | 中英文标点 |
| `0x02` | `mode.full_width` | bool (0/1) | 全/半角 |
| `0x03` | `mode.traditional` | bool (0/1) | 简/繁 |
| `0x04` | `mode.vim_app` | bool (0/1) | Vim 透传应用 |
| `0x05` | `mode.secure` | bool (0/1) | 安全密码框（N11） |
| `0x06` | `special` | u8 (0..=3) | `None/Calculator/NumberUpper/Unicode` |
| `0x07` | `semicolon_active` | bool (0/1) | 双拼分号编码键有效 |
| `0x08` | `in_compose` | bool (0/1) | 组词态 |
| `0x09` | `buffer_empty` | bool (0/1) | `EditState.buffer.is_empty()` |
| `0x0A` | `cursor_at_end` | bool (0/1) | `cursor as usize == buffer.len()` |
| `0x0B` | `page_len` | u8 (0..=10) | 当前页候选数（K1） |
| `0x0C` | `punct.double_quote_open` | bool (0/1) | 双引号开闭奇偶 |
| `0x0D` | `punct.single_quote_open` | bool (0/1) | 单引号开闭奇偶 |
| `0x0E` | `punct.after_digit` | bool (0/1) | 数字后小数点状态 |
| `0x20` | `symbol_prefix` | bool (0/1) | 符号前缀态（`buffer` 首字符为 `v`，大小写不敏感）。FIX-PLAN-OMNIPLATFORM F1 分配：占用预留扩展位 0x20，**派生自 `buffer`**（`read_var` 即时计算），不读 `EditState.symbol_prefix` 存储字段、不进 postcard 线格式（保旧 DLL 混跑不破） |
| `0x21` | `special_prefix` | bool (0/1) | 特殊模式前缀态（`buffer` 为单字符 `R`/`U`/`c`，大小写敏感）。TD-5 分配：占用预留扩展位 0x21，**派生自 `buffer`**（`read_var` 即时计算），不读 `EditState.special_prefix` 存储字段、不进 postcard 线格式（保旧 DLL 混跑不破） |
| `0x10..=0x1F` | 事件输入寄存器 | u32 | `0x10=code`, `0x11=mods`, `0x12=keypad`, `0x13=caps`, `0x14=mapped_intent` |
| `0x22..=0xFF` | 预留扩展 | — | 未来 ISA 扩展位 |

> **小键盘符号键归一化（S0.5-3 翻译验证项）**：Windows 小键盘 `+`（`VK_ADD`）与 `*`（`VK_MULTIPLY`）在现行 `tsf_keyevent.cpp:183-189` 中通过 `KeypadShiftEquivalent` 补齐 Shift 语义。在 ISA v1 中，适配器应将原始键码连同 `Mods::KEYPAD` 标志直接传入 `interp::key`，由 `keymaps/win.toml` 的 `(code, keypad, mods)` 三元组将小键盘 `+`/`*` 显式映射到对应意图或标点键 ID，不在 `Mods` 中另设平台专用 `keypad_shift` 位；S0.5-3 翻译验证须覆盖该分支。

## 四、无回跳判定 DAG 指令集（每节点固定 12 字节）

```text
struct DagNode {
    opcode: u8,
    var_id: u8,
    imm: u32,        // 比较立即数或返回值
    true_next: u16,  // 必须满足 true_next > current_idx 或 == 0xFFFF（终止）
    false_next: u16, // 必须满足 false_next > current_idx 或 == 0xFFFF（终止）
    pad: u16,
}
```

| `opcode` | 助记符 | 语义 |
|---|---|---|
| `0x01` | `EQ` | `read(var_id) == imm` → `true_next` else `false_next` |
| `0x02` | `NE` | `read(var_id) != imm` |
| `0x03` | `GT` | `read(var_id) > imm`（用于 `page_len > digit_index`） |
| `0x04` | `BIT_ALL` | `(read(var_id) & imm) == imm`（修饰键组合匹配） |
| `0x05` | `BIT_NONE` | `(read(var_id) & imm) == 0` |
| `0x06` | `IN_RANGE` | `(imm & 0xFFFF) <= read(var_id) <= (imm >> 16)` |
| `0x10` | `RET_PASS` | 终止，返回 `KeyVerdict::Pass` |
| `0x11` | `RET_EAT` | 终止，返回 `KeyVerdict::Eat`（可选 intent = `imm`） |
| `0x12` | `RET_EAT_STEP` | 终止，返回 `KeyVerdict::EatAndStep` |
| `0x13` | `EXEC_MEALY` | 查 Mealy 表（key = `imm`），输出标点/配对意图并返回 `EatAndStep` |
| `0x20..=0xFF` | 预留操作码 | 未识别操作码由 `load()` 拒绝 |

`load()` 在加载期单遍扫描全部 `DagNode`：验证每条非终止节点的 `true_next > i`、`false_next > i` 且 `< dag_len`，验证 `opcode` 合法与字符串池边界合法。验证通过后，运行期 `key()` 不可能死循环、不可能越界。

## 五、Mealy 转移表（每条目固定 16 字节）

```text
struct MealyEntry {
    key_code: u16,       // 归一化标点键 ID
    guard_mask: u8,      // bit0=shift, bit1=double_quote_open, bit2=single_quote_open, bit3=after_digit
    guard_val: u8,       // 匹配目标位值
    str_off: u32,        // 字符串池偏移
    str_len: u16,        // UTF-8 字节长
    caret_delta: i8,     // 字素簇光标偏移（配对符 = -1，其余 = 0）
    state_xor: u8,       // 触发翻转的 punct 状态位（双引号/单引号奇偶翻转）
    state_clear: u8,     // 需清零的状态位（如清除 after_digit）
    pad: [u8; 3],
}
```

## 六、S2 `punct_fst.toml` 试编与翻译验证结论（S0.5-3 已实跑）

本节在 S0.5-1 完成静态推演后，已于 S0.5-3 通过真实 `crates/compiler` 自动编译 `classify.toml`（26 条规则）+ `punct_fst.toml`（10 组配对 / 31 条转移）+ `keymaps/{win,mac}.toml` 并经 `crates/interp` 加载与 α 空间穷举翻译验证（已接入 CI `Classify translation verification gate`）：

1. **10 组全角配对符号**（`（）` `《》` `【】` `｛｝` `「」` `『』` `〖〗` `〈〉` `“”` `‘’`）：
   - 编译期 `pair_punct_enabled = true` 时，每组生成 1 条 `MealyEntry`：`str = "（）"`、`caret_delta = -1`、`state_clear = AFTER_DIGIT`。
   - `pair_punct_enabled = false` 时，直接生成单符号输出 `str = "（"`、`caret_delta = 0`。配置变更触发 `compiler` 重编并推送新图，运行期零配置分支。
2. **引号奇偶翻转**：
   - `pair_punct_enabled = false` 时，双引号生成两条互斥 `MealyEntry`：`guard_mask = SHIFT | DOUBLE_QUOTE_OPEN`，`guard_val = SHIFT` 输出 `“` 且 `state_xor = DOUBLE_QUOTE_OPEN`；`guard_val = SHIFT | DOUBLE_QUOTE_OPEN` 输出 `”` 且 `state_xor = DOUBLE_QUOTE_OPEN`。单引号同理。
3. **数字后小数点保半角**：
   - `Period` 无 Shift 生成两条互斥 `MealyEntry`：`guard_mask = SHIFT | AFTER_DIGIT`，`guard_val = AFTER_DIGIT` 输出 `.`；`guard_val = 0` 输出 `。`；两者均置 `state_clear = AFTER_DIGIT`。
4. **实测编译与验证结果（2026-12-06，`cargo run --release -p compiler -- classify`）**：
   - Windows 默认配置：`5,145 B`（`353 / 4096` DAG 节点、`16` Keymap、`35` Mealy、`97 B` strpool）；`pair_punct = false` 全开配置：`5,345 B`（`366` DAG 节点、`37` Mealy）。
   - macOS 默认配置：`5,517 B`（`386 / 4096` DAG 节点、`14` Keymap、`35` Mealy、`97 B` strpool）；`pair_punct = false` 全开配置：`5,693 B`（`399` DAG 节点、`37` Mealy）。
   - 穷举翻译验证（Win/Mac × 3 组配置 × 全部 α 状态 × 全部物理键含 `VK_ADD`/`VK_MULTIPLY` × 全 16 组修饰键 × 全 `CapsMode`）：共 **102,523,392** 个比对点 **100% 等价**，总耗时 **~1.9s（≤ 10s）**。
   - **S2 契约闭环（未扩 ISA，ISA 保持 v1）**：已在 `protocol v2` 补齐 `KeyIntent::PunctPair { open: char, close: char, caret_delta: i8 }`，双字符配对符（`（）`/`《》`/`【】`/`｛｝`/`“”`/`‘’`，`caret_delta = -1`）与双字符标点（`——`/`……`，`caret_delta = 0`）均由 `interp::key()` 直接零堆分配返回，宿主薄壳不再保留任何硬编码标点/配对表。
