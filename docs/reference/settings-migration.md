# 泰深输入法配置键迁移与兼容对照表（旧 config.ini / macOS NSUserDefaults → settings.toml）

> **定位**：对应 S0-1 与审计项 P0-2，记录现行 Windows `platform/windows/src/config_reader.cpp`（74 个解析键）、macOS `platform/macos/nsh/src/preferences.rs`（51 个偏好键）与全平台单一真源 `crates/schema/settings.toml`（75 项）之间的完整映射、破坏性单位变更与 S1 迁移规则。
> **原则**：S1 切换为 schema 驱动配置加载时，**必须按本表实现一次性平滑读取与向后兼容**，禁止静默忽略既有用户配置。

---

## 一、破坏性单位变更（必须写迁移转换代码）

以下 3 个语音 VAD 配置项在 Windows 旧 `config.ini` 中使用**浮点数**（秒 / 能量比），在 macOS 与新 `settings.toml` 中统一为**整数刻度**（消除浮点配置解析与跨平台精度漂移）：

| 旧 Windows `config.ini` 键 | 旧类型/范围/默认 | 新 `settings.toml` 键 | 新类型/范围/默认 | 迁移换算公式（旧 → 新） | 回退兼容读取策略（S1 必做） |
|---|---|---|---|---|---|
| `voice_vad_threshold` | `float` · `0.005..=0.20` · `0.02` | `voice_vad_threshold` | `int`（千分位）· `5..=200` · `20` | `round(old_float * 1000)`；若值含小数点或 `<= 1.0` 判定为旧浮点 | 读取时若值为浮点或 `<= 1.0` 自动按 `* 1000` 换算并夹紧至 `[5, 200]`；保存时写新整数 |
| `voice_vad_silence_timeout_sec` | `float`（秒）· `0.5..=5.0` · `1.8` | `voice_vad_silence_timeout_ds` | `int`（分秒，0.1s）· `5..=50` · `18` | `round(old_sec * 10)` | 优先读 `voice_vad_silence_timeout_ds`；缺失时回退读 `voice_vad_silence_timeout_sec` 并按 `* 10` 换算，下次保存迁移为新键 |
| `voice_vad_min_speech_sec` | `float`（秒）· `0.3..=2.0` · `0.8` | `voice_vad_min_speech_ds` | `int`（分秒，0.1s）· `3..=20` · `8` | `round(old_sec * 10)` | 优先读 `voice_vad_min_speech_ds`；缺失时回退读 `voice_vad_min_speech_sec` 并按 `* 10` 换算，下次保存迁移为新键 |

> **验收要求（S1）**：单元测试必须覆盖「仅存在旧 `voice_vad_threshold=0.02`、`voice_vad_silence_timeout_sec=1.8`、`voice_vad_min_speech_sec=0.8` 的 `config.ini`」加载后精确得到 `(20, 18, 8)`，且新旧同时存在时新键优先。

---

## 二、键拆分、重命名、别名与废弃项（12 项差异全清账）

| 类别 | 旧 Windows `config.ini` 键 | macOS 对应键 | 新 `settings.toml` 键 | 迁移/兼容处理 | 是否需写迁移代码 |
|---|---|---|---|---|---|
| 组合键拆分 | `key_toggle_ascii`（逗号列表：`ctrl_space,shift`） | `keyControlSpace` + `keyShift` | `key_toggle_ascii_ctrl_space` (`bool`, true) + `key_toggle_ascii_shift` (`bool`, true) | 新键均缺失时解析旧逗号列表展开；两者全空回落 `(true, true)` | **是** |
| 组合键拆分 | `key_page_extra`（逗号列表：`comma_period,minus_equal,brackets,numpad`） | `pagePunctuation` + `pageMain` + `bracketSelect` + `pageKeypad` | `page_comma_period` (`bool`, false) + `page_minus_equal` (`bool`, true) + `page_brackets` (`bool`, false) + `page_numpad` (`bool`, false) | 新键均缺失时解析旧逗号列表展开为 4 个布尔项 | **是** |
| 手写别名 | `candidate_layout`（`vertical`/`v`/`horizontal`/`h`/`1`/`0`） | `VerticalCandidateLayout` | `vertical_candidates` (`bool`, false) | 读时保留兼容别名（`vertical_candidates` 优先），写盘统一只写 `vertical_candidates` | **是**（只读兼容） |
| 废弃键 | `use_server_render` | 无 | 不入新 schema | V4 THIN_DLL 已摘除进程内渲染；加载时静默忽略 | 否 |
| 废弃键 | `use_server_engine` | 无 | 不入新 schema | V4 THIN_DLL 已摘除进程内引擎；加载到 `0`/`false` 时保留 `ForceLog` 告警 | **是**（保留告警） |

---

## 三、编码与格式差异（同名键但旧文件值语法不同）

| 键名（分组） | 旧 Windows `config.ini` 格式 | 新 `settings.toml` 规范 | 迁移兼容策略 |
|---|---|---|---|
| `theme_bg` / `theme_text` / `theme_label` / `theme_comment` / `theme_border` / `theme_highlight` / `theme_highlight_text` / `theme_highlight_label` / `theme_dim` / `theme_mark`（10 项） | 6 位无 `#` HEX，如 `1E1E1E` | 带 `#` 标准 HEX，如 `#1E1E1E` | 解析层同时接受 `RRGGBB` 与 `#RRGGBB`，内部归一为 `#RRGGBB` |
| `key_toggle_fullwidth` | 字符串 `none` / `shift_space` | `int`：`0`（无） / `1`（Shift+Space） | 解析层兼容旧字符串：`shift_space` → `1`，`none` → `0` |
| `key_toggle_punct` | 字符串 `none` / `ctrl_period` | `int`：`0`（无） / `1`（Ctrl+句点） | 解析层兼容旧字符串：`ctrl_period` → `1`，`none` → `0` |
| `key_toggle_traditional` | 字符串 `none` / `ctrl_shift_<A-Z>` | `int`：`0`（禁用）或 `65..=90`（ASCII `'A'..'Z'`，默认 `70`=`'F'`）；macOS 为 `0..=26`（`0`=禁用，`1..=26`=`A..Z`） | 解析层兼容 `ctrl_shift_<X>` → `ord(X)`、`none` → `0`；S2 统一跨平台键值编码 |
| `emoji` | `bool` 默认 `false`（Win） | `bool` 默认 `false`（注意：macOS `preferences.rs` 历史默认 `1`） | 迁移期保留用户已保存值，新安装统一以 schema 默认 `false` 为准 |
| `fuzzy` 与 9 组 `fuzzy_*` | 仅写 `fuzzy=1` 未写分项时展开 9 组全开；仅写分项时自动点亮 `fuzzy` | 10 个独立 `bool` 键 | 迁移加载沿用 `config_reader.cpp:753-761` 兼容逻辑 |

---

## 四、其余同名直映键清单（66 项）

以下键在旧 Windows `config.ini` 与 `crates/schema/settings.toml` 中键名、类型、语义与范围完全一致，无需改名迁移：

- **基础与词库（13 项）**：`candidate_count` (`1..=20`, 7)、`sort_mode` (`0..=2`, 0)、`context_assoc` (true)、`completion` (true)、`correction` (true)、`mix_mode` (true)、`traditional` (false)、`phrase` (true)、`phrase_path` (`""`)、`emoji` (false)、`dict_path` (`""`)、`user_dict_path` (`""`)、`domain_dicts` (`""`)
- **模糊音（10 项）**：`fuzzy`、`fuzzy_z_zh`、`fuzzy_c_ch`、`fuzzy_s_sh`、`fuzzy_an_ang`、`fuzzy_en_eng`、`fuzzy_in_ing`、`fuzzy_n_l`、`fuzzy_f_h`、`fuzzy_r_l`（均默认 false）
- **双拼与标点（5 项）**：`shuangpin` (false)、`shuangpin_scheme` (`"mspy"`)、`shuangpin_full_preedit` (false)、`ascii_punct` (false)、`pair_punct` (true)
- **快捷键与翻页（3 项，见 §三格式兼容）**：`key_toggle_fullwidth` (1)、`key_toggle_punct` (1)、`key_toggle_traditional` (70)
- **外观（11 项）**：`inline_preedit` (true)、`vertical_candidates` (false)、`toolbar` (true)、`theme_mode` (`0..=2`, 0)、`font_face` (`"Microsoft YaHei"`)、`font_size` (`12..=32`, 16)、`label_format` (`"%d."`)、`corner_radius` (`1..=16`, 8)、`hilite_corner_radius` (`1..=16`, 6)、`padding` (`0..=20`, 10)、`candidate_spacing` (`0..=40`, 12)
- **主题色（10 项，见 §三 `#` 兼容）**：`theme_bg`、`theme_text`、`theme_label`、`theme_comment`、`theme_border`、`theme_highlight`、`theme_highlight_text`、`theme_highlight_label`、`theme_dim`、`theme_mark`
- **应用级规则（7 项，逗号列表）**：`app_ascii`、`app_cn`、`app_inline`、`app_no_inline`、`app_vim`、`app_self_draw`、`app_no_self_draw`
- **语音基础（6 项，不含 §一 3 项 VAD 单位变更）**：`voice_enabled` (false)、`voice_engine` (`"whisper"`)、`voice_model_size` (`"large-v3-turbo"`)、`voice_server_port` (`1024..=65535`, 9080)、`voice_language` (`"zh"`)、`voice_engine_flavor` (`"cpu"`)
- **高级（1 项）**：`debug_log` (false)

> **精确对账**：
> - Windows 旧 `config_reader.cpp` 解析键 = **74**：66 项同名直映 + 1 项同名改单位（`voice_vad_threshold`）+ 2 项改名改单位（`voice_vad_*_sec`）+ 2 项组合键（`key_toggle_ascii`、`key_page_extra`）+ 1 项别名（`candidate_layout`）+ 2 项 V4 废弃键（`use_server_render`、`use_server_engine`）。
> - 新 `crates/schema/settings.toml` 键 = **75**：66 项同名直映 + 1 项 `voice_vad_threshold` + 2 项 `voice_vad_*_ds` + 6 项拆分后的独立布尔键（`key_toggle_ascii_*` ×2、`page_*` ×4）。全部键逐一闭环，零遗漏。
