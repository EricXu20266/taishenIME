//! 模型装配：九页导航 + 基础页（迁移预设 / 候选设置 / 输入行为）+ 模糊音页。
//!
//! 数据来源是 P1-2 的 [`crate::config::Settings`]。本模块是纯函数层：
//! 不读文件、不写 `config.ini`、不碰窗口，便于单元测试。
//!
//! 九页导航与 macOS `settings_model.rs` 的 `PAGES` 一致。基础页按 **Windows
//! 现有实现**装配（`settings_usability.cpp:153-182` 的「下拉 + 应用预设」形态，
//! 不是 macOS 的 4 个独立按钮）；模糊音对应 macOS 的 `input` 页。
//!
//! # 交互编码
//!
//! `Row::options` 的 `value` 沿用 macOS 的 `index * STRIDE + 状态` 约定：
//! 视图把 `value` 原样回传 `dispatch(PREFERENCE, value)`，模型据此反解出
//! 「第几行 + 值」，不需要视图额外传控件标识。

use crate::config::{KEY_DEFS, Settings};
use crate::view::{Action, Control, Model, OptionValue, Row, Section};

/// 导航页显示名（九页，顺序固定）。
pub const PAGES: [&str; 9] = [
    "基础", "输入", "外观", "高级", "符号", "语音", "按键", "证书", "词库",
];

/// 导航页标识（与 macOS `PAGES` 逐项对应，用于日志与后续命令路由）。
pub const PAGE_IDS: [&str; 9] = [
    "basic",
    "input",
    "appearance",
    "advanced",
    "symbols",
    "voice",
    "keys",
    "security",
    "dictionary",
];

/// 基础页（启动默认页）。
pub const BASIC_PAGE: usize = 0;

/// 模糊音所在页（「输入」）。
pub const FUZZY_PAGE: usize = 1;

/// 外观页（第 3 项导航）。
pub const APPEARANCE_PAGE: usize = 2;

/// 高级页（第 4 项导航）：应用级规则列表。
pub const ADVANCED_PAGE: usize = 3;

/// 符号速查页（第 5 项导航，纯静态表）。
pub const SYMBOLS_PAGE: usize = 4;

/// 语音页（第 6 项导航）。
pub const VOICE_PAGE: usize = 5;

/// 按键页（第 7 项导航）。
pub const KEYS_PAGE: usize = 6;

/// 证书页（第 8 项导航）。
pub const SECURITY_PAGE: usize = 7;

/// 词库页（第 9 项导航）。
pub const DICTIONARY_PAGE: usize = 8;

/// 控件动作编码步长（与 macOS `settings_model.rs` 的 `STRIDE` 一致）。
pub const STRIDE: i32 = 256;

/// 底部「保存」按钮命令号（`dispatch(COMMAND, SAVE_COMMAND)`）。
pub const SAVE_COMMAND: i32 = 1;
/// 候选窗字体「编辑」按钮（P2-2 接字体弹窗）。
pub const EDIT_FONT_COMMAND: i32 = 2;
/// 候选标签「编辑」按钮（P2-2 接标签弹窗）。
pub const EDIT_LABEL_COMMAND: i32 = 3;
/// 「打开日志」按钮（真实打开留 P2-8/P3）。
pub const OPEN_LOGS_COMMAND: i32 = 4;
/// 「应用预设」按钮。
pub const APPLY_PRESET_COMMAND: i32 = 5;
/// 按键页「恢复按键默认设置」按钮（只改内存）。
pub const RESET_KEYS_COMMAND: i32 = 6;
/// 外观页「恢复默认配色」按钮（只改内存）。
pub const RESET_THEME_COMMAND: i32 = 7;
/// 高级页「拾取进程…」按钮（占位：`EnumWindows` 拾取留 P3）。
pub const PICK_PROCESS_COMMAND: i32 = 8;
/// 高级页「+ 添加规则」按钮。
pub const ADD_APP_ROW_COMMAND: i32 = 9;
/// 高级页「删除规则」命令基址：`command = REMOVE_APP_ROW_BASE + 行号`。
///
/// `Action` 只携带一个 command 号，删除按钮只能把行号编码进命令值。
pub const REMOVE_APP_ROW_BASE: i32 = 1000;

/// 词库页占位命令（P3 接 ShellExecute / 文件对话框 / runtime FFI）。
pub const OPEN_USER_DIR_COMMAND: i32 = 10;
pub const OPEN_DICT_DIR_COMMAND: i32 = 11;
pub const REFRESH_DICT_COMMAND: i32 = 12;
pub const EXPORT_DICT_COMMAND: i32 = 13;
pub const IMPORT_DICT_COMMAND: i32 = 14;
pub const CLEAR_DICT_COMMAND: i32 = 15;
pub const OPEN_PHRASE_COMMAND: i32 = 16;

/// 证书页占位命令（P3 接证书查询 / 提权脚本 / 打开目录）。
pub const IMPORT_CERT_COMMAND: i32 = 17;
pub const OPEN_TOOLS_COMMAND: i32 = 18;
pub const REFRESH_CERT_COMMAND: i32 = 19;

/// 迁移预设下拉项（顺序即枚举值，与 C++ `MigrationPreset` 一致）。
pub const PRESET_LABELS: [&str; 4] = [
    "泰深默认（横排 · 行内预编辑 · -/= 翻页）",
    "微软拼音风格（横排 · 行内预编辑 · 微软双拼）",
    "搜狗拼音风格（横排 · 窗口拼音 · ,/. 与 -/= 翻页）",
    "小狼毫 / RIME 风格（竖排 · 行内预编辑 · [/] 定字）",
];

/// 基础页行索引（预设卡片 3 行 + 候选 6 行 + 行为 4 行 = 13）。
pub const BASIC_PRESET_ROW: usize = 0;
pub const BASIC_HINT_1_ROW: usize = 1;
pub const BASIC_HINT_2_ROW: usize = 2;
pub const BASIC_CANDIDATE_COUNT_ROW: usize = 3;
pub const BASIC_VERTICAL_ROW: usize = 4;
pub const BASIC_FONT_SIZE_ROW: usize = 5;
pub const BASIC_FONT_FACE_ROW: usize = 6;
pub const BASIC_LABEL_PRESET_ROW: usize = 7;
pub const BASIC_LABEL_CURRENT_ROW: usize = 8;
pub const BASIC_INLINE_ROW: usize = 9;
pub const BASIC_TOOLBAR_ROW: usize = 10;
pub const BASIC_DEBUG_ROW: usize = 11;
pub const BASIC_OPEN_LOGS_ROW: usize = 12;

/// 基础页总行数（13 = 预设卡片 3 + 候选设置 6 + 输入行为 4）。
pub const BASIC_ROW_COUNT: usize = 13;

/// 按键页行索引（模式切换 5 + 候选词导航 5 + 默认值 2 = 12）。
pub const KEYS_CTRL_SPACE_ROW: usize = 0;
pub const KEYS_SHIFT_ROW: usize = 1;
pub const KEYS_FULLWIDTH_ROW: usize = 2;
pub const KEYS_PUNCT_ROW: usize = 3;
pub const KEYS_TRADITIONAL_ROW: usize = 4;
/// 候选词导航首行是提示文本（不可点击）。
pub const KEYS_HINT_ROW: usize = 5;
pub const KEYS_PAGE_MINUS_ROW: usize = 6;
pub const KEYS_PAGE_NUMPAD_ROW: usize = 7;
pub const KEYS_PAGE_COMMA_ROW: usize = 8;
pub const KEYS_PAGE_BRACKETS_ROW: usize = 9;
/// 「默认值」首行提示 + 恢复按钮行。
pub const KEYS_RESET_HINT_ROW: usize = 10;
pub const KEYS_RESET_ROW: usize = 11;

/// 按键页总行数（12）。
pub const KEYS_ROW_COUNT: usize = 12;

/// 按键页 9 个按键键（顺序与页面行序一致；恢复默认只动这 9 个）。
pub const KEY_BINDING_KEYS: [&str; 9] = [
    "key_toggle_ascii_ctrl_space",
    "key_toggle_ascii_shift",
    "key_toggle_fullwidth",
    "key_toggle_punct",
    "key_toggle_traditional",
    "page_minus_equal",
    "page_numpad",
    "page_comma_period",
    "page_brackets",
];

/// 符号页总行数（3 + 9 + 16 + 9 = 37，与 `BuildSymbolPage` 四张卡片一致）。
pub const SYMBOLS_ROW_COUNT: usize = 37;

/// 外观页行索引（主题 12 + 窗口 4 = 16）。
pub const APPEARANCE_THEME_MODE_ROW: usize = 0;
/// 10 个颜色行占 1..=10（顺序与 `THEME_COLORS` 一致）。
pub const APPEARANCE_COLOR_FIRST_ROW: usize = 1;
pub const APPEARANCE_RESET_THEME_ROW: usize = 11;
pub const APPEARANCE_CORNER_ROW: usize = 12;
pub const APPEARANCE_HILITE_ROW: usize = 13;
pub const APPEARANCE_PADDING_ROW: usize = 14;
pub const APPEARANCE_SPACING_ROW: usize = 15;

/// 外观页总行数（12 + 4）。
pub const APPEARANCE_ROW_COUNT: usize = 16;

/// 一个主题色配置项。
#[derive(Debug, Clone, Copy)]
pub struct ThemeColor {
    pub key: &'static str,
    pub label: &'static str,
}

/// 10 个主题色，顺序照 `BuildAppearancePage` 的 `kColorNames`（不可调换）。
pub const THEME_COLORS: [ThemeColor; 10] = [
    ThemeColor {
        key: "theme_bg",
        label: "背景",
    },
    ThemeColor {
        key: "theme_text",
        label: "正文",
    },
    ThemeColor {
        key: "theme_label",
        label: "序号",
    },
    ThemeColor {
        key: "theme_comment",
        label: "注释",
    },
    ThemeColor {
        key: "theme_border",
        label: "边框",
    },
    ThemeColor {
        key: "theme_highlight",
        label: "选中背景",
    },
    ThemeColor {
        key: "theme_highlight_text",
        label: "选中文字",
    },
    ThemeColor {
        key: "theme_highlight_label",
        label: "选中序号",
    },
    ThemeColor {
        key: "theme_dim",
        label: "页码/次要",
    },
    ThemeColor {
        key: "theme_mark",
        label: "选中标记",
    },
];

/// 深色预设色板：`config_reader.h:37-47` 的 `CandidateTheme()` 默认构造。
pub const DARK_THEME: [&str; 10] = [
    "#1E1E1E", // bg
    "#E8E8E8", // text
    "#9A9A9A", // label
    "#808080", // comment
    "#333333", // border
    "#4C8DFF", // highlight_bg
    "#FFFFFF", // highlight_text
    "#FFFFFF", // highlight_label
    "#9A9A9A", // dim
    "#3A3A3A", // mark
];

/// 浅色预设色板：`theme.cpp:34-48` 的 `LightTheme()`。
pub const LIGHT_THEME: [&str; 10] = [
    "#FFFFFF", // bg
    "#1A1A1A", // text
    "#8A8A8A", // label
    "#999999", // comment
    "#E5E5E5", // border
    "#0078D4", // highlight_bg
    "#FFFFFF", // highlight_text
    "#FFFFFF", // highlight_label
    "#9A9A9A", // dim
    "#E8F0FE", // mark
];

/// 颜色下拉的候选色：两套官方色板去重（14 色，全部来自 C++，不另编）。
pub const THEME_COLOR_CHOICES: [&str; 14] = [
    "#1E1E1E", "#E8E8E8", "#9A9A9A", "#808080", "#333333", "#4C8DFF", "#FFFFFF", "#3A3A3A",
    "#1A1A1A", "#8A8A8A", "#999999", "#E5E5E5", "#0078D4", "#E8F0FE",
];

/// 当前值不在候选表时追加的占位序号。
pub const THEME_COLOR_CUSTOM: i32 = THEME_COLOR_CHOICES.len() as i32;

/// 「符号输入」3 行（标签, 说明）。
pub const SYMBOLS_INPUT: [(&str, &str); 3] = [
    ("入口", "按 v 立即显示常用符号；v+数字/码 直达更多"),
    ("选词", "数字 1-9 选词，空格选首个，+/- 翻页"),
    ("双拼", "v 为 zh 声母，符号模式自动排除"),
];

/// 「数字模式 v1-v9（QQ 拼音同款）」9 行。
pub const SYMBOLS_DIGITS: [(&str, &str); 9] = [
    ("v1", "序号 ① ⑪ ㉑ · ⑴ ⒈ · ⅰ Ⅰ"),
    ("v2", "数学 ± √ ∞ ∑ · ≈ ≠ ≤ ≥"),
    ("v3", "标点 、 。 「 」 《 》 〖 〗"),
    ("v4", "箭头 → ← ↑ ↓ · ↔ ⇒ ➜"),
    ("v5", "单位货币 ℃ ㎞ ㎡ · ¥ € £"),
    ("v6", "希腊 α β γ · Ω（大小写）"),
    ("v7", "特殊符号 © ® ™ · ☯ ⚡ ⚠"),
    ("v8", "拼音注音 ā á ǎ · ㄅ ㄆ ˉ"),
    ("v9", "部首笔画 一 丨 ㇀ · ⿰"),
];

/// 「分类码模式（rime/雾凇同款，183 分类全量）」16 行。
pub const SYMBOLS_CODES: [(&str, &str); 16] = [
    ("vbd", "标点 、 。 「 」 《 》"),
    ("vjt", "箭头 → ← ↑ ↓（160+）"),
    ("vsx", "数学 ≈ ≠ ≤ · ± × ÷"),
    ("vdw", "单位 ℃ ㎞ ㎡ Å"),
    ("vhb", "货币 ¥ € £ $ ￥"),
    ("vxl/xld", "希腊 α … Ω 大小写"),
    ("vszq", "圆序号 ① ⑪ ⓪"),
    ("vszh/szd", "括号·点 ⑴ ⒈"),
    ("vzmq", "圈字母 ⓐ ⓑ ⓒ"),
    ("vyf", "月份 一月 · ㋀ ㋁"),
    ("vtg/dz/gz", "干支 甲 子 · 甲子"),
    ("vjq", "节气 立春 … 冬至"),
    ("vkx/bh", "部首笔画 一 丨 ㇀"),
    ("vjm/vpjm", "假名 の ノ"),
    ("vbg/lssg", "八卦/六十四卦 ☰ ䷀"),
    ("vxz/xzm", "星座 ♈ 白羊座"),
];

/// 「快捷短码（高频直达）」9 行。
pub const SYMBOLS_SHORTCUTS: [(&str, &str); 9] = [
    ("vdui", "✓ ✔ ✅"),
    ("vcuo", "✗ ✘ ❎ ❌"),
    ("vpi", "π"),
    ("vgenhao", "√"),
    ("vno", "の（之的日文版）"),
    ("vshang/vxia", "↑ ↓"),
    ("vzuo/vyou", "← →"),
    ("vdu", "° °C °F"),
    ("vyinwei/suoyi", "∵ ∴"),
];

/// 候选标签格式预设：(显示名, 写入 `label_format` 的值)。
pub const LABEL_PRESETS: [(&str, &str); 3] = [
    ("数字序号「1.」", "%d."),
    ("圈号「①」", "①"),
    ("数字顿号「1、」", "%s、"),
];

/// 模糊音第 `index` 行的 schema 键：0 = 总开关，1..=9 = 9 组分项。
pub fn fuzzy_row_key(index: usize) -> Option<&'static str> {
    match index {
        0 => Some("fuzzy"),
        1..=9 => FUZZY_GROUPS.get(index - 1).map(|group| group.key),
        _ => None,
    }
}

// ── 输入页（模糊音 10 + 输入模式 11 + 智能候选 3 = 24）──

pub const INPUT_CORRECTION_ROW: usize = 10;
pub const INPUT_MIX_ROW: usize = 11;
pub const INPUT_TRADITIONAL_ROW: usize = 12;
pub const INPUT_SHUANGPIN_ROW: usize = 13;
pub const INPUT_SCHEME_ROW: usize = 14;
pub const INPUT_FULL_PREEDIT_ROW: usize = 15;
/// 双拼键位说明（纯文本，不可点）。
pub const INPUT_SCHEME_HINT_ROW: usize = 16;
pub const INPUT_PHRASE_ROW: usize = 17;
pub const INPUT_ASCII_PUNCT_ROW: usize = 18;
pub const INPUT_PAIR_PUNCT_ROW: usize = 19;
pub const INPUT_EMOJI_ROW: usize = 20;
pub const INPUT_SORT_MODE_ROW: usize = 21;
pub const INPUT_CONTEXT_ASSOC_ROW: usize = 22;
pub const INPUT_COMPLETION_ROW: usize = 23;

/// 输入页总行数（24 = 模糊音 10 + 输入模式 11 + 智能候选 3）。
pub const INPUT_ROW_COUNT: usize = 24;

/// 双拼方案：(显示名, 存储值)。顺序与 C++ `kSchemeKeys` 一致。
pub const SHUANGPIN_SCHEMES: [(&str, &str); 6] = [
    ("微软双拼", "mspy"),
    ("小鹤", "flypy"),
    ("搜狗", "sogou"),
    ("自然码", "zrm"),
    ("紫光(兼容)", "ziguang"),
    ("加加(兼容)", "jiajia"),
];

/// 未知方案值追加的占位序号。
pub const SHUANGPIN_SCHEME_CUSTOM: i32 = SHUANGPIN_SCHEMES.len() as i32;

/// 候选排序：(显示名, 存储值 0/1/2)。
pub const SORT_MODES: [(&str, i32); 3] = [
    ("默认（词频+长词过滤）", 0),
    ("单字优先", 1),
    ("长词优先", 2),
];

/// 输入页第 `index` 行的 schema 键（提示行与两个下拉返回 `None`）。
pub fn input_row_key(index: usize) -> Option<&'static str> {
    if index <= 9 {
        return fuzzy_row_key(index);
    }
    match index {
        INPUT_CORRECTION_ROW => Some("correction"),
        INPUT_MIX_ROW => Some("mix_mode"),
        INPUT_TRADITIONAL_ROW => Some("traditional"),
        INPUT_SHUANGPIN_ROW => Some("shuangpin"),
        INPUT_FULL_PREEDIT_ROW => Some("shuangpin_full_preedit"),
        INPUT_PHRASE_ROW => Some("phrase"),
        INPUT_ASCII_PUNCT_ROW => Some("ascii_punct"),
        INPUT_PAIR_PUNCT_ROW => Some("pair_punct"),
        INPUT_EMOJI_ROW => Some("emoji"),
        INPUT_CONTEXT_ASSOC_ROW => Some("context_assoc"),
        INPUT_COMPLETION_ROW => Some("completion"),
        _ => None,
    }
}

/// 双拼方案序号 → 存储值（越界返回 `None`）。
pub fn scheme_value(slot: i32) -> Option<&'static str> {
    usize::try_from(slot)
        .ok()
        .and_then(|index| SHUANGPIN_SCHEMES.get(index))
        .map(|(_, value)| *value)
}

// ── 语音页（8 行 + 2 提示 = 10）──

pub const VOICE_ENABLED_ROW: usize = 0;
/// 引擎状态（只读文本，真实探测留后续）。
pub const VOICE_STATUS_ROW: usize = 1;
pub const VOICE_MODEL_ROW: usize = 2;
pub const VOICE_FLAVOR_ROW: usize = 3;
pub const VOICE_LANGUAGE_ROW: usize = 4;
pub const VOICE_THRESHOLD_ROW: usize = 5;
pub const VOICE_SILENCE_ROW: usize = 6;
pub const VOICE_MIN_SPEECH_ROW: usize = 7;
pub const VOICE_HINT_1_ROW: usize = 8;
pub const VOICE_HINT_2_ROW: usize = 9;

/// 语音页总行数（8 行 + 2 条说明）。
pub const VOICE_ROW_COUNT: usize = 10;

/// 模型大小：(显示名, 存储值)。照 C++ `kModels`。
pub const VOICE_MODELS: [(&str, &str); 5] = [
    ("tiny（~78MB，最快）", "tiny"),
    ("base（~148MB）", "base"),
    ("small（~488MB）", "small"),
    ("medium（~1.5GB）", "medium"),
    ("large-v3-turbo（~1.5GB，推荐）", "large-v3-turbo"),
];

/// 引擎风格：(显示名, 存储值)。照 C++ `kFlavors`。
pub const VOICE_FLAVORS: [(&str, &str); 3] = [
    ("CPU", "cpu"),
    ("CUDA（NVIDIA GPU）", "cuda"),
    ("BLAS", "blas"),
];

/// 识别语言：(显示名, 存储值)。
pub const VOICE_LANGUAGES: [(&str, &str); 2] = [("中文", "zh"), ("自动检测", "auto")];

/// `(显示名, 存储值)` 表的序号 → 存储值（越界返回 `None`）。
pub fn table_value(items: &[(&'static str, &'static str)], slot: i32) -> Option<&'static str> {
    usize::try_from(slot)
        .ok()
        .and_then(|index| items.get(index))
        .map(|(_, value)| *value)
}

/// VAD 阈值：存储千分位 → 显示秒（`5` → `0.005`）。
pub fn vad_threshold_seconds(stored: i64) -> f64 {
    stored as f64 / 1000.0
}

/// VAD 阈值：显示秒 → 存储千分位（四舍五入，`0.020` → `20`）。
pub fn vad_threshold_stored(seconds: f64) -> i64 {
    (seconds * 1000.0).round() as i64
}

/// VAD 分秒键：存储分秒 → 显示秒（`18` → `1.8`）。
pub fn vad_deciseconds_seconds(stored: i64) -> f64 {
    stored as f64 / 10.0
}

/// VAD 分秒键：显示秒 → 存储分秒（四舍五入，`1.8` → `18`）。
pub fn vad_deciseconds_stored(seconds: f64) -> i64 {
    (seconds * 10.0).round() as i64
}

/// 基础页第 `index` 行对应的 schema 键（展示行/按钮行返回 `None`）。
pub fn basic_row_key(index: usize) -> Option<&'static str> {
    match index {
        BASIC_PRESET_ROW | BASIC_HINT_1_ROW | BASIC_HINT_2_ROW => None,
        BASIC_CANDIDATE_COUNT_ROW => Some("candidate_count"),
        BASIC_VERTICAL_ROW => Some("vertical_candidates"),
        BASIC_FONT_SIZE_ROW => Some("font_size"),
        BASIC_FONT_FACE_ROW => Some("font_face"),
        BASIC_LABEL_PRESET_ROW | BASIC_LABEL_CURRENT_ROW => Some("label_format"),
        BASIC_INLINE_ROW => Some("inline_preedit"),
        BASIC_TOOLBAR_ROW => Some("toolbar"),
        BASIC_DEBUG_ROW => Some("debug_log"),
        _ => None,
    }
}

/// 按键页第 `index` 行对应的 schema 键（提示行/按钮行返回 `None`）。
pub fn key_row_key(index: usize) -> Option<&'static str> {
    match index {
        KEYS_CTRL_SPACE_ROW => Some("key_toggle_ascii_ctrl_space"),
        KEYS_SHIFT_ROW => Some("key_toggle_ascii_shift"),
        KEYS_FULLWIDTH_ROW => Some("key_toggle_fullwidth"),
        KEYS_PUNCT_ROW => Some("key_toggle_punct"),
        KEYS_TRADITIONAL_ROW => Some("key_toggle_traditional"),
        KEYS_PAGE_MINUS_ROW => Some("page_minus_equal"),
        KEYS_PAGE_NUMPAD_ROW => Some("page_numpad"),
        KEYS_PAGE_COMMA_ROW => Some("page_comma_period"),
        KEYS_PAGE_BRACKETS_ROW => Some("page_brackets"),
        _ => None,
    }
}

/// 简/繁切换键的当前值：`0` = 无，`65..=90` = `'A'..'Z'`（复刻 C++ `ApplyToUI`）。
pub fn traditional_key(settings: &Settings) -> i32 {
    match settings.get_int("key_toggle_traditional").unwrap_or(70) {
        n if (65..=90).contains(&n) => n as i32,
        _ => 0,
    }
}

/// 模糊音 9 组元数据。标签与 C++ `settings_fuzzy.cpp` 的 `kFuzzyGroupMeta` 一致。
#[derive(Debug, Clone, Copy)]
pub struct FuzzyGroup {
    pub key: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
}

pub const FUZZY_GROUPS: [FuzzyGroup; 9] = [
    FuzzyGroup {
        key: "fuzzy_z_zh",
        label: "z↔zh",
        detail: "zh / z 混输",
    },
    FuzzyGroup {
        key: "fuzzy_c_ch",
        label: "c↔ch",
        detail: "ch / c 混输",
    },
    FuzzyGroup {
        key: "fuzzy_s_sh",
        label: "s↔sh",
        detail: "sh / s 混输",
    },
    FuzzyGroup {
        key: "fuzzy_an_ang",
        label: "an↔ang",
        detail: "ang / an 混输",
    },
    FuzzyGroup {
        key: "fuzzy_en_eng",
        label: "en↔eng",
        detail: "eng / en 混输",
    },
    FuzzyGroup {
        key: "fuzzy_in_ing",
        label: "in↔ing",
        detail: "ing / in 混输",
    },
    FuzzyGroup {
        key: "fuzzy_n_l",
        label: "n↔l",
        detail: "l / n 声母混输",
    },
    FuzzyGroup {
        key: "fuzzy_f_h",
        label: "f↔h",
        detail: "h / f 声母混输",
    },
    FuzzyGroup {
        key: "fuzzy_r_l",
        label: "r↔l",
        detail: "l / r 声母混输",
    },
];

/// 装配完整模型（预设下拉默认选中第 0 项）。
pub fn build_model(settings: &Settings, current: usize) -> Model {
    build_model_with_preset(settings, current, 0)
}

/// 装配完整模型，并指定预设下拉的当前选择。
pub fn build_model_with_preset(settings: &Settings, current: usize, preset: usize) -> Model {
    build_model_with_rows(settings, current, preset, None)
}

/// 装配完整模型，并注入高级页的 UI 行模型。
///
/// `app_rows = None` 时高级页从 `Settings` 的 7 个列表实时合并；运行时要保留
/// 「刚添加、进程名还没选」的空行，所以由 `model::State` 持有 `Some(rows)`。
pub fn build_model_with_rows(
    settings: &Settings,
    current: usize,
    preset: usize,
    app_rows: Option<&[AppRow]>,
) -> Model {
    let current = current.min(PAGES.len() - 1);
    Model {
        generation: 1,
        pages: PAGES.iter().map(|page| (*page).to_string()).collect(),
        navigation_title: "设置".to_string(),
        current,
        sections: sections_for_with_rows(current, settings, preset, app_rows),
        footer: vec![Action {
            title: "保存".to_string(),
            command: SAVE_COMMAND,
            enabled: true,
            primary: true,
            destructive: false,
        }],
        status: Some("修改后点「保存」写入 config.ini，server 自动热加载".to_string()),
    }
}

/// 某一页的 section 列表（预设下拉默认选中第 0 项）。
pub fn sections_for(page: usize, settings: &Settings) -> Vec<Section> {
    sections_for_with_preset(page, settings, 0)
}

/// 某一页的 section 列表。
pub fn sections_for_with_preset(page: usize, settings: &Settings, preset: usize) -> Vec<Section> {
    sections_for_with_rows(page, settings, preset, None)
}

/// 某一页的 section 列表，可注入高级页行模型。
pub fn sections_for_with_rows(
    page: usize,
    settings: &Settings,
    preset: usize,
    app_rows: Option<&[AppRow]>,
) -> Vec<Section> {
    match page {
        BASIC_PAGE => basic_sections(settings, preset),
        FUZZY_PAGE => input_sections(settings),
        VOICE_PAGE => voice_sections(settings),
        SYMBOLS_PAGE => symbols_sections(),
        KEYS_PAGE => keys_sections(settings),
        APPEARANCE_PAGE => appearance_sections(settings),
        SECURITY_PAGE => cert_sections(),
        DICTIONARY_PAGE => dict_sections(settings),
        ADVANCED_PAGE => match app_rows {
            Some(rows) => advanced_sections(rows),
            None => advanced_sections(&merge_app_rows(settings)),
        },
        _ => vec![Section {
            title: PAGES.get(page).copied().unwrap_or_default().to_string(),
            note: Some("本页在 P2 实现".to_string()),
            rows: Vec::new(),
            buttons: Vec::new(),
        }],
    }
}

/// 当前页的语义标识（日志 `current=` / `page=` 用）。
pub fn current_section_id(page: usize) -> &'static str {
    if page == FUZZY_PAGE {
        "fuzzy"
    } else {
        PAGE_IDS.get(page).copied().unwrap_or("basic")
    }
}

/// 模糊音分项开关数（总开关不计入，与 P1-3 `switches=9` 的口径一致）。
pub fn fuzzy_group_count() -> usize {
    FUZZY_GROUPS.len()
}

/// 当前页的控件行数（日志 `rows=` 用）。
pub fn row_count(model: &Model) -> usize {
    model
        .sections
        .iter()
        .map(|section| section.rows.len())
        .sum()
}

// ===========================================================================
// 迁移预设
// ===========================================================================

/// 应用迁移预设（复刻 `config_reader.cpp:1146` 的 `ApplyMigrationPreset`）。
///
/// 只改内存 `Settings`，不写盘。返回实际发生变化的 schema 键数。
///
/// 保留：`app_*` 列表、词库路径、语音配置、主题配色、字体、模糊音等未列出的键。
pub fn apply_migration_preset(settings: &mut Settings, preset: usize) -> usize {
    let before = settings.clone();

    // 第一步：统一基线（保留 app_*、词库路径、语音、主题配色）。
    set_int(settings, "candidate_count", 7);
    set_str(settings, "label_format", "%d.");
    set_bool(settings, "pair_punct", true);
    set_bool(settings, "phrase", true);
    // keys 全部重置为 schema 默认值（9 个 key_* / page_* 键）。
    reset_key_defaults(settings);

    // 第二步：按预设覆盖（未列出的键保持基线或用户值）。
    match preset {
        0 => {
            // 泰深默认
            set_bool(settings, "vertical_candidates", false);
            set_bool(settings, "inline_preedit", true);
            set_bool(settings, "page_comma_period", false);
            set_bool(settings, "page_brackets", false);
            set_str(settings, "shuangpin_scheme", "mspy");
            set_bool(settings, "emoji", false);
            set_int(settings, "sort_mode", 0);
            set_bool(settings, "context_assoc", true);
            set_bool(settings, "completion", true);
            set_bool(settings, "correction", true);
            set_bool(settings, "mix_mode", true);
        }
        1 => {
            // 微软拼音风格
            set_bool(settings, "vertical_candidates", false);
            set_bool(settings, "inline_preedit", true);
            set_bool(settings, "page_comma_period", false);
            set_bool(settings, "page_brackets", false);
            set_str(settings, "shuangpin_scheme", "mspy");
            set_bool(settings, "emoji", false);
        }
        2 => {
            // 搜狗拼音风格
            set_bool(settings, "vertical_candidates", false);
            set_bool(settings, "inline_preedit", false);
            set_bool(settings, "page_comma_period", true);
            set_bool(settings, "page_minus_equal", true);
            set_bool(settings, "page_brackets", false);
            set_str(settings, "shuangpin_scheme", "sogou");
            set_bool(settings, "emoji", true);
        }
        3 => {
            // 小狼毫 / RIME 风格
            set_bool(settings, "vertical_candidates", true);
            set_bool(settings, "inline_preedit", true);
            set_bool(settings, "page_comma_period", false);
            set_bool(settings, "page_minus_equal", true);
            set_bool(settings, "page_brackets", true);
            set_str(settings, "shuangpin_scheme", "flypy");
            set_bool(settings, "emoji", true);
        }
        _ => {}
    }

    count_changed(&before, settings)
}

fn set_bool(settings: &mut Settings, key: &'static str, value: bool) {
    let _ = settings.set_bool(key, value);
}

fn set_int(settings: &mut Settings, key: &'static str, value: i64) {
    let _ = settings.set_int(key, value);
}

/// 把 9 个按键键恢复为 schema 默认值（只改内存，返回实际变化的键数）。
///
/// 迁移预设第一步与按键页「恢复按键默认设置」共用此函数，
/// 保证两处重置口径完全一致。
pub fn reset_key_defaults(settings: &mut Settings) -> usize {
    let defaults = Settings::defaults();
    let mut changed = 0;
    for key in KEY_BINDING_KEYS {
        let Some(value) = defaults.get(key) else {
            continue;
        };
        if settings.get(key) == Some(value) {
            continue;
        }
        if settings.set_value(key, value.clone()).is_ok() {
            changed += 1;
        }
    }
    changed
}

fn set_str(settings: &mut Settings, key: &'static str, value: &str) {
    let _ = settings.set_str(key, value);
}

fn count_changed(before: &Settings, after: &Settings) -> usize {
    KEY_DEFS
        .iter()
        .filter(|def| before.get(def.key) != after.get(def.key))
        .count()
}

// ===========================================================================
// 基础页
// ===========================================================================

/// 基础页：迁移预设 3 行 + 候选设置 6 行 + 输入行为 4 行。
fn basic_sections(settings: &Settings, preset: usize) -> Vec<Section> {
    vec![
        preset_section(preset),
        Section {
            title: "候选设置".to_string(),
            note: Some("候选窗外观与数量".to_string()),
            rows: candidate_rows(settings),
            buttons: Vec::new(),
        },
        Section {
            title: "输入行为".to_string(),
            note: None,
            rows: behavior_rows(settings),
            buttons: Vec::new(),
        },
    ]
}

/// 迁移预设卡片（照 `settings_usability.cpp:153-182` 的下拉形态）。
fn preset_section(preset: usize) -> Section {
    let preset = preset.min(PRESET_LABELS.len() - 1);
    Section {
        title: "迁移预设（一键对齐常用输入法习惯）".to_string(),
        note: None,
        rows: vec![
            Row {
                title: "预设".to_string(),
                detail: None,
                control: Some(Control::Select),
                options: PRESET_LABELS
                    .iter()
                    .enumerate()
                    .map(|(index, label)| OptionValue {
                        title: (*label).to_string(),
                        value: index_value(BASIC_PRESET_ROW, index as i32),
                    })
                    .collect(),
                selected: Some(index_value(BASIC_PRESET_ROW, preset as i32)),
                action: Some(Action {
                    title: "应用预设".to_string(),
                    command: APPLY_PRESET_COMMAND,
                    enabled: true,
                    primary: false,
                    destructive: false,
                }),
                minimum: None,
            },
            Row {
                title: "仅调整候选布局、翻页键与输入习惯".to_string(),
                detail: Some("保留应用级配置、词库路径、语音与主题配色".to_string()),
                control: None,
                options: Vec::new(),
                selected: None,
                action: None,
                minimum: None,
            },
            Row {
                title: "点击「保存」后生效".to_string(),
                detail: Some("预设只改内存，保存时才写入 config.ini".to_string()),
                control: None,
                options: Vec::new(),
                selected: None,
                action: None,
                minimum: None,
            },
        ],
        buttons: Vec::new(),
    }
}

/// 候选设置 6 行（与 macOS `section.candidates` 对应）。
fn candidate_rows(settings: &Settings) -> Vec<Row> {
    vec![
        Row {
            title: "候选词数量".to_string(),
            detail: Some("每页候选个数（1–20，默认 7）".to_string()),
            control: Some(Control::Number),
            options: number_options(BASIC_CANDIDATE_COUNT_ROW, 1, 20),
            selected: Some(index_value(
                BASIC_CANDIDATE_COUNT_ROW,
                settings.get_int("candidate_count").unwrap_or(7) as i32,
            )),
            action: None,
            minimum: Some(1),
        },
        Row {
            title: "竖排候选窗".to_string(),
            detail: Some("每行显示一个候选（默认横排）".to_string()),
            control: Some(Control::Toggle),
            options: toggle_options(BASIC_VERTICAL_ROW),
            selected: Some(toggle_selected(
                BASIC_VERTICAL_ROW,
                settings.get_bool("vertical_candidates").unwrap_or(false),
            )),
            action: None,
            minimum: None,
        },
        Row {
            title: "正文字号".to_string(),
            detail: Some("候选文字大小（12–32 px，默认 16）".to_string()),
            control: Some(Control::Number),
            options: number_options(BASIC_FONT_SIZE_ROW, 12, 21),
            selected: Some(index_value(
                BASIC_FONT_SIZE_ROW,
                settings.get_int("font_size").unwrap_or(16) as i32,
            )),
            action: None,
            minimum: Some(12),
        },
        Row {
            title: "候选窗字体".to_string(),
            detail: Some("输入字体名（如 Microsoft YaHei、SimSun），失焦或回车生效".to_string()),
            control: Some(Control::Editable {
                index: BASIC_FONT_FACE_ROW,
                value: settings
                    .get_str("font_face")
                    .unwrap_or_default()
                    .to_string(),
                placeholder: Some("Microsoft YaHei".to_string()),
            }),
            options: Vec::new(),
            selected: None,
            action: None,
            minimum: None,
        },
        Row {
            title: "候选标签格式".to_string(),
            detail: Some("可自由输入，如 %d. / ① / %s、（失焦或回车生效）".to_string()),
            control: Some(Control::Editable {
                index: BASIC_LABEL_PRESET_ROW,
                value: settings
                    .get_str("label_format")
                    .unwrap_or_default()
                    .to_string(),
                placeholder: Some("%d.".to_string()),
            }),
            options: LABEL_PRESETS
                .iter()
                .enumerate()
                .map(|(slot, (title, value))| OptionValue {
                    title: format!("{title}（{value}）"),
                    value: slot as i32,
                })
                .collect(),
            selected: None,
            action: None,
            minimum: None,
        },
        Row {
            title: "当前标签格式".to_string(),
            detail: Some(format!(
                "当前：{}",
                settings.get_str("label_format").unwrap_or_default()
            )),
            control: None,
            options: Vec::new(),
            selected: None,
            action: None,
            minimum: None,
        },
    ]
}

/// 输入行为 4 行（与 macOS `section.inputBehavior` 对应）。
fn behavior_rows(settings: &Settings) -> Vec<Row> {
    vec![
        Row {
            title: "行内预编辑".to_string(),
            detail: Some("拼音写在光标处，候选窗不重复显示".to_string()),
            control: Some(Control::Toggle),
            options: toggle_options(BASIC_INLINE_ROW),
            selected: Some(toggle_selected(
                BASIC_INLINE_ROW,
                settings.get_bool("inline_preedit").unwrap_or(true),
            )),
            action: None,
            minimum: None,
        },
        Row {
            title: "显示工具栏".to_string(),
            detail: Some("屏幕右下角的浮动工具栏".to_string()),
            control: Some(Control::Toggle),
            options: toggle_options(BASIC_TOOLBAR_ROW),
            selected: Some(toggle_selected(
                BASIC_TOOLBAR_ROW,
                settings.get_bool("toolbar").unwrap_or(true),
            )),
            action: None,
            minimum: None,
        },
        Row {
            title: "诊断日志".to_string(),
            detail: Some("调试用，日常使用无需开启".to_string()),
            control: Some(Control::Toggle),
            options: toggle_options(BASIC_DEBUG_ROW),
            selected: Some(toggle_selected(
                BASIC_DEBUG_ROW,
                settings.get_bool("debug_log").unwrap_or(false),
            )),
            action: None,
            minimum: None,
        },
        Row {
            title: "打开日志".to_string(),
            detail: Some("打开诊断日志文件（P2-8 接入真实打开）".to_string()),
            control: None,
            options: Vec::new(),
            selected: None,
            action: Some(Action {
                title: "打开".to_string(),
                command: OPEN_LOGS_COMMAND,
                enabled: true,
                primary: false,
                destructive: false,
            }),
            minimum: None,
        },
    ]
}

/// 标签格式当前值对应的预设索引；不匹配时回落到 0（`%d.`）。
pub fn label_preset_index(current: &str) -> usize {
    LABEL_PRESETS
        .iter()
        .position(|(_, value)| *value == current)
        .unwrap_or(0)
}

/// 标签预设索引 → 写盘值。
pub fn label_preset_value(index: usize) -> &'static str {
    LABEL_PRESETS
        .get(index)
        .map(|(_, value)| *value)
        .unwrap_or("%d.")
}

// ===========================================================================
// 模糊音页
// ===========================================================================

fn input_sections(settings: &Settings) -> Vec<Section> {
    let mut rows = Vec::with_capacity(FUZZY_GROUPS.len() + 1);
    rows.push(Row {
        title: "模糊音总开关".to_string(),
        detail: Some("9 组独立可选，默认全关".to_string()),
        control: Some(Control::Toggle),
        options: toggle_options(0),
        selected: Some(toggle_selected(
            0,
            settings.get_bool("fuzzy").unwrap_or(false),
        )),
        action: None,
        minimum: None,
    });
    for (index, group) in FUZZY_GROUPS.iter().enumerate() {
        let row_index = index + 1;
        rows.push(Row {
            title: group.label.to_string(),
            detail: Some(group.detail.to_string()),
            control: Some(Control::Toggle),
            options: toggle_options(row_index),
            selected: Some(toggle_selected(
                row_index,
                settings.get_bool(group.key).unwrap_or(false),
            )),
            action: None,
            minimum: None,
        });
    }
    rows.extend(input_mode_rows(settings));

    vec![
        Section {
            title: "输入模式".to_string(),
            note: Some("勾选后点「保存」，server 在 2 秒内热加载生效".to_string()),
            rows,
            buttons: Vec::new(),
        },
        Section {
            title: "智能候选".to_string(),
            note: None,
            rows: smart_rows(settings),
            buttons: Vec::new(),
        },
    ]
}

/// 输入模式后半 11 行（照 `BuildInputPage` 的 card1，模糊音 10 行之后）。
fn input_mode_rows(settings: &Settings) -> Vec<Row> {
    vec![
        input_toggle_row(
            "智能纠错（相邻键容错）",
            INPUT_CORRECTION_ROW,
            "correction",
            settings,
        ),
        input_toggle_row("中英混输", INPUT_MIX_ROW, "mix_mode", settings),
        input_toggle_row("简繁转换", INPUT_TRADITIONAL_ROW, "traditional", settings),
        input_toggle_row("双拼模式", INPUT_SHUANGPIN_ROW, "shuangpin", settings),
        scheme_row(settings),
        input_toggle_row(
            "双拼组合区显示全拼音节（关=显示按键）",
            INPUT_FULL_PREEDIT_ROW,
            "shuangpin_full_preedit",
            settings,
        ),
        Row {
            title: "键位说明：微软与搜狗完全相同；紫光/加加按微软键位兼容，不建议选用。"
                .to_string(),
            detail: None,
            control: None,
            options: Vec::new(),
            selected: None,
            action: None,
            minimum: None,
        },
        input_toggle_row(
            "快捷短语（简码→短语）",
            INPUT_PHRASE_ROW,
            "phrase",
            settings,
        ),
        input_toggle_row(
            "英文标点透传",
            INPUT_ASCII_PUNCT_ROW,
            "ascii_punct",
            settings,
        ),
        input_toggle_row(
            "配对符号成对上屏（《》（）等光标居中）",
            INPUT_PAIR_PUNCT_ROW,
            "pair_punct",
            settings,
        ),
        input_toggle_row("Emoji 候选", INPUT_EMOJI_ROW, "emoji", settings),
    ]
}

/// 智能候选 3 行（照 `BuildInputPage` 的 card2）。
fn smart_rows(settings: &Settings) -> Vec<Row> {
    vec![
        sort_mode_row(settings),
        input_toggle_row(
            "智能联想（学习你的用词习惯）",
            INPUT_CONTEXT_ASSOC_ROW,
            "context_assoc",
            settings,
        ),
        input_toggle_row(
            "前缀补全（单字后跟更长词，如 ji→继续）",
            INPUT_COMPLETION_ROW,
            "completion",
            settings,
        ),
    ]
}

/// 输入页的开关行。
fn input_toggle_row(title: &str, row_index: usize, key: &'static str, settings: &Settings) -> Row {
    Row {
        title: title.to_string(),
        detail: None,
        control: Some(Control::Toggle),
        options: toggle_options(row_index),
        selected: Some(toggle_selected(
            row_index,
            settings.get_bool(key).unwrap_or(false),
        )),
        action: None,
        minimum: None,
    }
}

/// 双拼方案下拉：6 项；未知存储值追加「当前 xxx」并选中，不留空白。
fn scheme_row(settings: &Settings) -> Row {
    let current = settings
        .get_str("shuangpin_scheme")
        .unwrap_or("mspy")
        .to_string();
    let mut options: Vec<OptionValue> = SHUANGPIN_SCHEMES
        .iter()
        .enumerate()
        .map(|(slot, (label, _))| OptionValue {
            title: (*label).to_string(),
            value: index_value(INPUT_SCHEME_ROW, slot as i32),
        })
        .collect();
    let slot = match SHUANGPIN_SCHEMES
        .iter()
        .position(|(_, value)| *value == current.as_str())
    {
        Some(slot) => slot as i32,
        None => {
            options.push(OptionValue {
                title: format!("当前 {current}"),
                value: index_value(INPUT_SCHEME_ROW, SHUANGPIN_SCHEME_CUSTOM),
            });
            SHUANGPIN_SCHEME_CUSTOM
        }
    };
    Row {
        title: "双拼方案".to_string(),
        detail: Some(format!("当前：{current}")),
        control: Some(Control::Select),
        options,
        selected: Some(index_value(INPUT_SCHEME_ROW, slot)),
        action: None,
        minimum: None,
    }
}

/// 候选排序下拉：3 项（存储值 0/1/2）。
fn sort_mode_row(settings: &Settings) -> Row {
    let current = settings.get_int("sort_mode").unwrap_or(0) as i32;
    let options: Vec<OptionValue> = SORT_MODES
        .iter()
        .map(|(label, mode)| OptionValue {
            title: (*label).to_string(),
            value: index_value(INPUT_SORT_MODE_ROW, *mode),
        })
        .collect();
    Row {
        title: "候选排序".to_string(),
        detail: None,
        control: Some(Control::Select),
        options,
        selected: Some(index_value(INPUT_SORT_MODE_ROW, current)),
        action: None,
        minimum: None,
    }
}

// ===========================================================================
// 语音页
// ===========================================================================

/// 语音页：语音输入 2 + 模型管理 2 + 识别参数 4 + 说明 2 = 10 行。
///
/// VAD 三项按**整数刻度**呈现（store 值即显示值），行标题标注换算口径：
/// NSH `NumberInput` 虽支持小数步长，但 `Row` 结构没有 step/precision 字段，
/// 浮点显示需要改视图结构（P2 阶段不允许）。
fn voice_sections(settings: &Settings) -> Vec<Section> {
    let threshold = settings.get_int("voice_vad_threshold").unwrap_or(20) as i32;
    let silence = settings
        .get_int("voice_vad_silence_timeout_ds")
        .unwrap_or(18) as i32;
    let min_speech = settings.get_int("voice_vad_min_speech_ds").unwrap_or(8) as i32;

    vec![
        Section {
            title: "语音输入".to_string(),
            note: None,
            rows: vec![
                Row {
                    title: "启用语音输入（工具栏麦克风按钮）".to_string(),
                    detail: None,
                    control: Some(Control::Toggle),
                    options: toggle_options(VOICE_ENABLED_ROW),
                    selected: Some(toggle_selected(
                        VOICE_ENABLED_ROW,
                        settings.get_bool("voice_enabled").unwrap_or(false),
                    )),
                    action: None,
                    minimum: None,
                },
                Row {
                    title: "引擎状态".to_string(),
                    detail: Some("未检测（引擎状态真实探测留后续）".to_string()),
                    control: None,
                    options: Vec::new(),
                    selected: None,
                    action: None,
                    minimum: None,
                },
            ],
            buttons: Vec::new(),
        },
        Section {
            title: "模型管理".to_string(),
            note: None,
            rows: vec![
                text_select_row(
                    "模型大小",
                    VOICE_MODEL_ROW,
                    "体积越大越准、越慢",
                    &VOICE_MODELS,
                    settings
                        .get_str("voice_model_size")
                        .unwrap_or("large-v3-turbo"),
                ),
                text_select_row(
                    "引擎风格",
                    VOICE_FLAVOR_ROW,
                    "CPU / CUDA / BLAS 后端",
                    &VOICE_FLAVORS,
                    settings.get_str("voice_engine_flavor").unwrap_or("cpu"),
                ),
            ],
            buttons: Vec::new(),
        },
        Section {
            title: "识别参数".to_string(),
            note: None,
            rows: vec![
                text_select_row(
                    "识别语言",
                    VOICE_LANGUAGE_ROW,
                    "中文固定 zh；自动检测交给 whisper",
                    &VOICE_LANGUAGES,
                    settings.get_str("voice_language").unwrap_or("zh"),
                ),
                number_row(
                    "VAD 能量阈值（千分位，20 = 0.020）",
                    VOICE_THRESHOLD_ROW,
                    &format!(
                        "范围 5–200，当前 {:.3}",
                        vad_threshold_seconds(i64::from(threshold))
                    ),
                    5,
                    200,
                    threshold,
                ),
                number_row(
                    "静音超时（分秒，18 = 1.8 秒）",
                    VOICE_SILENCE_ROW,
                    &format!(
                        "范围 5–50，当前 {:.1} 秒",
                        vad_deciseconds_seconds(i64::from(silence))
                    ),
                    5,
                    50,
                    silence,
                ),
                number_row(
                    "最短语音（分秒，8 = 0.8 秒）",
                    VOICE_MIN_SPEECH_ROW,
                    &format!(
                        "范围 3–20，当前 {:.1} 秒",
                        vad_deciseconds_seconds(i64::from(min_speech))
                    ),
                    3,
                    20,
                    min_speech,
                ),
            ],
            buttons: Vec::new(),
        },
        Section {
            title: "说明".to_string(),
            note: None,
            rows: vec![
                text_row("双路径：检测到泰深 whisper-server 时直连复用；否则需自行下载引擎与模型"),
                text_row(
                    "模型：下载管理（v0.5.5）与 server 自启（v0.5.6）即将上线，当前需手动准备",
                ),
            ],
            buttons: Vec::new(),
        },
    ]
}

/// 字符串型下拉：`(显示名, 存储值)` 表；当前值不在表内时追加「当前 xxx」并选中。
fn text_select_row(
    title: &str,
    row_index: usize,
    detail: &str,
    items: &[(&str, &str)],
    current: &str,
) -> Row {
    let mut options: Vec<OptionValue> = items
        .iter()
        .enumerate()
        .map(|(slot, (label, _))| OptionValue {
            title: (*label).to_string(),
            value: index_value(row_index, slot as i32),
        })
        .collect();
    let slot = match items.iter().position(|(_, value)| *value == current) {
        Some(slot) => slot as i32,
        None => {
            options.push(OptionValue {
                title: format!("当前 {current}"),
                value: index_value(row_index, items.len() as i32),
            });
            items.len() as i32
        }
    };
    Row {
        title: title.to_string(),
        detail: Some(detail.to_string()),
        control: Some(Control::Select),
        options,
        selected: Some(index_value(row_index, slot)),
        action: None,
        minimum: None,
    }
}

/// 纯文本行（提示，不可点、不绑定键）。
fn text_row(title: &str) -> Row {
    Row {
        title: title.to_string(),
        detail: None,
        control: None,
        options: Vec::new(),
        selected: None,
        action: None,
        minimum: None,
    }
}

// ===========================================================================
// 外观页
// ===========================================================================

/// 外观页：主题 12 行（模式 + 10 色 + 恢复）+ 窗口 4 行。
///
/// 颜色行的入口是页内 Select（预设色板），不是弹窗：NSH 的 alert_dialog
/// 在 Windows 平台没有文本框（`nsh-base/src/alert_dialog.rs:34-38`），
/// 无法承载十六进制输入。校验函数 `normalize_hex_color` 仍保留给后续输入入口。
fn appearance_sections(settings: &Settings) -> Vec<Section> {
    vec![
        Section {
            title: "主题".to_string(),
            note: Some("切换深/浅色会同步 10 个色板；跟随系统不改色板".to_string()),
            rows: theme_rows(settings),
            buttons: Vec::new(),
        },
        Section {
            title: "窗口".to_string(),
            note: None,
            rows: window_rows(settings),
            buttons: Vec::new(),
        },
    ]
}

/// 主题 12 行：模式 1 + 颜色 10 + 恢复按钮 1。
fn theme_rows(settings: &Settings) -> Vec<Row> {
    let mut rows = Vec::with_capacity(12);
    let mode = settings.get_int("theme_mode").unwrap_or(0).clamp(0, 2) as i32;
    rows.push(Row {
        title: "主题模式".to_string(),
        detail: Some("深色 / 浅色会覆盖 10 个色板".to_string()),
        control: Some(Control::Select),
        options: select_options(
            APPEARANCE_THEME_MODE_ROW,
            &[("跟随系统", 0), ("深色", 1), ("浅色", 2)],
        ),
        selected: Some(index_value(APPEARANCE_THEME_MODE_ROW, mode)),
        action: None,
        minimum: None,
    });

    for (offset, color) in THEME_COLORS.iter().enumerate() {
        let row_index = APPEARANCE_COLOR_FIRST_ROW + offset;
        let current = settings.get_str(color.key).unwrap_or_default().to_string();
        let (options, slot) = color_options(row_index, &current);
        rows.push(Row {
            title: color.label.to_string(),
            detail: Some(format!("当前：{current}")),
            control: Some(Control::Select),
            options,
            selected: Some(index_value(row_index, slot)),
            action: None,
            minimum: None,
        });
    }

    rows.push(Row {
        title: "恢复默认配色".to_string(),
        detail: Some("按当前主题模式填充预设色板（只改内存）".to_string()),
        control: None,
        options: Vec::new(),
        selected: None,
        action: Some(Action {
            title: "恢复".to_string(),
            command: RESET_THEME_COMMAND,
            enabled: true,
            primary: false,
            destructive: false,
        }),
        minimum: None,
    });
    rows
}

/// 窗口 4 行（范围照 `BuildAppearancePage` 的 `SetNumeric`）。
fn window_rows(settings: &Settings) -> Vec<Row> {
    vec![
        number_row(
            "窗口圆角",
            APPEARANCE_CORNER_ROW,
            "候选窗圆角（1–16，默认 8）",
            1,
            16,
            settings.get_int("corner_radius").unwrap_or(8) as i32,
        ),
        number_row(
            "高亮圆角",
            APPEARANCE_HILITE_ROW,
            "选中高亮圆角（1–16，默认 6）",
            1,
            16,
            settings.get_int("hilite_corner_radius").unwrap_or(6) as i32,
        ),
        number_row(
            "内边距",
            APPEARANCE_PADDING_ROW,
            "候选窗内边距（0–20，默认 10）",
            0,
            20,
            settings.get_int("padding").unwrap_or(10) as i32,
        ),
        number_row(
            "候选间距",
            APPEARANCE_SPACING_ROW,
            "候选之间的间距（0–40，默认 12）",
            0,
            40,
            settings.get_int("candidate_spacing").unwrap_or(12) as i32,
        ),
    ]
}

/// 数字行：`minimum..=maximum` 之间的整数值。
fn number_row(
    title: &str,
    row_index: usize,
    detail: &str,
    minimum: i32,
    maximum: i32,
    current: i32,
) -> Row {
    Row {
        title: title.to_string(),
        detail: Some(detail.to_string()),
        control: Some(Control::Number),
        options: number_options(row_index, minimum, maximum - minimum + 1),
        selected: Some(index_value(row_index, current.clamp(minimum, maximum))),
        action: None,
        minimum: Some(minimum),
    }
}

/// 主题模式对应的预设色板：`1` 深色、`2` 浅色、`0`/其它 跟随系统（不覆盖）。
pub fn theme_palette(mode: i32) -> Option<&'static [&'static str; 10]> {
    match mode {
        1 => Some(&DARK_THEME),
        2 => Some(&LIGHT_THEME),
        _ => None,
    }
}

/// 把一套预设色板写进 `Settings`（只改内存），返回实际变化的键数。
pub fn apply_theme_palette(settings: &mut Settings, palette: &[&str; 10]) -> usize {
    let mut changed = 0;
    for (color, value) in THEME_COLORS.iter().zip(palette.iter()) {
        if settings.get_str(color.key) == Some(*value) {
            continue;
        }
        if settings.set_str(color.key, *value).is_ok() {
            changed += 1;
        }
    }
    changed
}

/// 颜色序号 → 色值（越界返回 `None`）。
pub fn theme_color_value(slot: i32) -> Option<&'static str> {
    usize::try_from(slot)
        .ok()
        .and_then(|index| THEME_COLOR_CHOICES.get(index))
        .copied()
}

/// 颜色行的下拉：14 个官方候选色；当前值不在表内时追加一项「当前」占位。
fn color_options(row_index: usize, current: &str) -> (Vec<OptionValue>, i32) {
    let mut options: Vec<OptionValue> = THEME_COLOR_CHOICES
        .iter()
        .enumerate()
        .map(|(slot, value)| OptionValue {
            title: (*value).to_string(),
            value: index_value(row_index, slot as i32),
        })
        .collect();
    let slot = match THEME_COLOR_CHOICES
        .iter()
        .position(|choice| choice.eq_ignore_ascii_case(current))
    {
        Some(slot) => slot as i32,
        None => {
            options.push(OptionValue {
                title: format!("当前 {current}"),
                value: index_value(row_index, THEME_COLOR_CUSTOM),
            });
            THEME_COLOR_CUSTOM
        }
    };
    (options, slot)
}

// ===========================================================================
// 高级页（应用级规则）
// ===========================================================================

/// 高级页表头占 3 行：提示 1 + 两个操作按钮各 1（照 `BuildAdvancedPage` 卡片 1）。
pub const APP_HEADER_ROWS: usize = 3;
/// 每条规则在 UI 上占 6 个元素（进程名 / 中英模式 / 行内 / 自绘 / vim / 删除）。
pub const APP_COLS: usize = 6;
pub const APP_COL_NAME: usize = 0;
pub const APP_COL_MODE: usize = 1;
pub const APP_COL_INLINE: usize = 2;
pub const APP_COL_SELF_DRAW: usize = 3;
pub const APP_COL_VIM: usize = 4;
pub const APP_COL_DELETE: usize = 5;
/// 「出厂默认与字段说明」静态条目数（照 `BuildAdvancedPage` 卡片 2 的 4 条 HintText）。
pub const APP_HINT_ROWS: usize = 4;

/// 中英模式三项（顺序与 `kModes` 一致）。
pub const APP_MODES: [(&str, i32); 3] = [("跟随全局", 0), ("默认英文", 1), ("默认中文", 2)];
/// 行内预编辑三项（顺序与 `kInlineModes` 一致）。
pub const APP_INLINE_MODES: [(&str, i32); 3] =
    [("行内:默认", 0), ("行内:开启", 1), ("行内:禁用", 2)];
/// 自绘策略三项（顺序与 `kSelfDrawModes` 一致）。
pub const APP_SELF_DRAW_MODES: [(&str, i32); 3] =
    [("自绘:默认", 0), ("强制自绘", 1), ("禁止自绘", 2)];

/// 进程名候选（固定顺序，值 1..=20）：前 8 个是 C++ 提示里列出的内置默认英文宿主，
/// 其后是常见编辑器 / 终端 / 浏览器 / 办公 IM。
///
/// 视图契约里没有文本输入控件（`Control` 只有 Number/Select/Toggle，`view/mod.rs`
/// 形状不动，且 NSH on Windows 无文本输入弹窗），所以进程名走页内下拉；
/// 候选表覆盖常见宿主，其余进程名可直接改 `config.ini` 的 7 个列表补齐。
pub const APP_PROCESS_CANDIDATES: [&str; 20] = [
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wt.exe",
    "windowsterminal.exe",
    "conhost.exe",
    "mintty.exe",
    "nvim-qt.exe",
    "code.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "notepad++.exe",
    "sublime_text.exe",
    "idea64.exe",
    "devenv.exe",
    "wechat.exe",
    "qq.exe",
    "dingtalk.exe",
    "feishu.exe",
];

/// 「— 请选择 —」占位项（`apply_app_row_edit` 用它清空进程名）。
pub const APP_PROCESS_UNSET: i32 = 0;

/// 高级页行模型（对应 C++ `AppRowData`）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppRow {
    pub name: String,
    pub mode: i32,
    pub inline_mode: i32,
    pub self_draw: i32,
    pub vim_on: bool,
}

/// 行模型拆出的 7 个 `config.ini` 列表（顺序即写出顺序）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppLists {
    pub ascii: Vec<String>,
    pub cn: Vec<String>,
    pub inline: Vec<String>,
    pub no_inline: Vec<String>,
    pub self_draw: Vec<String>,
    pub no_self_draw: Vec<String>,
    pub vim: Vec<String>,
    /// 实际写入列表的非空规则数。
    pub written: usize,
}

/// 高级页整页行数：提示 1 + 按钮 2 + 每条规则 6 元素 × N + 说明 4。
pub fn app_page_row_count(rule_count: usize) -> usize {
    APP_HEADER_ROWS + rule_count * APP_COLS + APP_HINT_ROWS
}

/// 规则行某列的页面行号（`index * STRIDE + value` 里的 index）。
pub fn app_row_index(row: usize, col: usize) -> usize {
    APP_HEADER_ROWS + row * APP_COLS + col
}

/// 页面行号 → (规则行号, 列号)。非规则行返回 `None`。
pub fn decode_app_row(index: usize) -> Option<(usize, usize)> {
    let offset = index.checked_sub(APP_HEADER_ROWS)?;
    let row = offset / APP_COLS;
    let col = offset % APP_COLS;
    (col < APP_COLS).then_some((row, col))
}

fn app_list(settings: &Settings, key: &str) -> Vec<String> {
    settings
        .get_list(key)
        .map(<[String]>::to_vec)
        .unwrap_or_default()
}

fn upsert_app_row<'a>(rows: &'a mut Vec<AppRow>, name: &str) -> &'a mut AppRow {
    if let Some(position) = rows.iter().position(|row| row.name == name) {
        return &mut rows[position];
    }
    rows.push(AppRow {
        name: name.to_string(),
        ..AppRow::default()
    });
    rows.last_mut().expect("刚 push 的行必然存在")
}

/// 7 个列表 → 行模型（逐行复刻 `settings_config_io.cpp:115-157`）。
///
/// 顺序决定冲突优先级：`app_ascii` 先于 `app_cn`，`app_inline` 先于
/// `app_no_inline`，`app_self_draw` 先于 `app_no_self_draw`。
pub fn merge_app_rows(settings: &Settings) -> Vec<AppRow> {
    let mut rows: Vec<AppRow> = Vec::new();
    for name in app_list(settings, "app_ascii") {
        rows.push(AppRow {
            name,
            mode: 1,
            ..AppRow::default()
        });
    }
    for name in app_list(settings, "app_cn") {
        if !rows.iter().any(|row| row.name == name) {
            rows.push(AppRow {
                name,
                mode: 2,
                ..AppRow::default()
            });
        }
    }
    for name in app_list(settings, "app_inline") {
        upsert_app_row(&mut rows, &name).inline_mode = 1;
    }
    for name in app_list(settings, "app_no_inline") {
        let row = upsert_app_row(&mut rows, &name);
        if row.inline_mode == 0 {
            row.inline_mode = 2;
        }
    }
    for name in app_list(settings, "app_self_draw") {
        upsert_app_row(&mut rows, &name).self_draw = 1;
    }
    for name in app_list(settings, "app_no_self_draw") {
        let row = upsert_app_row(&mut rows, &name);
        if row.self_draw == 0 {
            row.self_draw = 2;
        }
    }
    for name in app_list(settings, "app_vim") {
        upsert_app_row(&mut rows, &name).vim_on = true;
    }
    rows
}

/// 行模型 → 7 个列表（逐行复刻 `settings_config_io.cpp:285-311`）。
///
/// 进程名转小写、空名跳过；`0` 态一律不写任何列表。
pub fn split_app_rows(rows: &[AppRow]) -> AppLists {
    let mut lists = AppLists::default();
    for row in rows {
        let name = row.name.to_lowercase();
        if name.is_empty() {
            continue;
        }
        lists.written += 1;
        match row.mode {
            1 => lists.ascii.push(name.clone()),
            2 => lists.cn.push(name.clone()),
            _ => {}
        }
        match row.inline_mode {
            1 => lists.inline.push(name.clone()),
            2 => lists.no_inline.push(name.clone()),
            _ => {}
        }
        match row.self_draw {
            1 => lists.self_draw.push(name.clone()),
            2 => lists.no_self_draw.push(name.clone()),
            _ => {}
        }
        if row.vim_on {
            lists.vim.push(name);
        }
    }
    lists
}

/// 行模型写回 `Settings` 的 7 个列表（只改内存），返回写入的规则数。
pub fn write_app_rows(settings: &mut Settings, rows: &[AppRow]) -> usize {
    let lists = split_app_rows(rows);
    let written = lists.written;
    let _ = settings.set_list("app_ascii", lists.ascii);
    let _ = settings.set_list("app_cn", lists.cn);
    let _ = settings.set_list("app_inline", lists.inline);
    let _ = settings.set_list("app_no_inline", lists.no_inline);
    let _ = settings.set_list("app_self_draw", lists.self_draw);
    let _ = settings.set_list("app_no_self_draw", lists.no_self_draw);
    let _ = settings.set_list("app_vim", lists.vim);
    written
}

/// 规则行的控件编辑：按 (行, 列) 改行模型，返回被改的字段名（日志/状态文案用）。
///
/// 选中「当前 xxx」（自定义项）或越界值时不改值，返回 `None`。
pub fn apply_app_row_edit(
    rows: &mut [AppRow],
    row: usize,
    col: usize,
    raw: i32,
) -> Option<&'static str> {
    let target = rows.get_mut(row)?;
    match col {
        APP_COL_NAME => {
            if raw == APP_PROCESS_UNSET {
                target.name.clear();
            } else {
                let slot = usize::try_from(raw - 1)
                    .ok()
                    .and_then(|index| APP_PROCESS_CANDIDATES.get(index))?;
                target.name = (*slot).to_string();
            }
            Some("app_name")
        }
        APP_COL_MODE => {
            target.mode = raw.clamp(0, 2);
            Some("app_mode")
        }
        APP_COL_INLINE => {
            target.inline_mode = raw.clamp(0, 2);
            Some("app_inline")
        }
        APP_COL_SELF_DRAW => {
            target.self_draw = raw.clamp(0, 2);
            Some("app_self_draw")
        }
        APP_COL_VIM => {
            target.vim_on = raw != 0;
            Some("app_vim")
        }
        _ => None,
    }
}

/// 高级页两个 section（照 `BuildAdvancedPage` + `RebuildAppList`）。
pub fn advanced_sections(rows: &[AppRow]) -> Vec<Section> {
    let header_hint = if rows.is_empty() {
        "尚未添加自定义规则。点「+ 添加规则」并从候选列表选择进程名；你手动切换的中英状态也会按进程独立记忆。"
    } else {
        "按进程名（如 cmd.exe、code.exe）覆盖首次进入时的中英状态、行内预编辑、自绘策略与 vim 模式。"
    };
    let mut rule_area: Vec<Row> = vec![
        text_row(&format!("{header_hint}（当前 {} 条规则）", rows.len())),
        Row {
            title: "从当前打开的程序拾取进程".to_string(),
            detail: Some("P3 接入 EnumWindows 拾取；当前为占位按钮".to_string()),
            action: Some(Action {
                title: "拾取进程…".to_string(),
                command: PICK_PROCESS_COMMAND,
                enabled: true,
                primary: false,
                destructive: false,
            }),
            ..Row::default()
        },
        Row {
            title: "手动添加一条规则".to_string(),
            detail: Some("新增行默认为空进程名，保存时自动跳过".to_string()),
            action: Some(Action {
                title: "+ 添加规则".to_string(),
                command: ADD_APP_ROW_COMMAND,
                enabled: true,
                primary: false,
                destructive: false,
            }),
            ..Row::default()
        },
    ];

    for (row_index, row) in rows.iter().enumerate() {
        let label = row_index + 1;
        rule_area.push(Row {
            title: format!("规则 {label}：进程名"),
            detail: Some("可自由输入任意进程名（失焦或回车生效）".to_string()),
            control: Some(Control::Editable {
                index: app_row_index(row_index, APP_COL_NAME),
                value: row.name.clone(),
                placeholder: Some("进程名（如 cmd.exe）".to_string()),
            }),
            options: APP_PROCESS_CANDIDATES
                .iter()
                .enumerate()
                .map(|(slot, candidate)| OptionValue {
                    title: (*candidate).to_string(),
                    value: slot as i32,
                })
                .collect(),
            selected: None,
            action: None,
            minimum: None,
        });

        let mode_index = app_row_index(row_index, APP_COL_MODE);
        rule_area.push(Row {
            title: format!("规则 {label}：中英模式"),
            control: Some(Control::Select),
            options: select_options(mode_index, &APP_MODES),
            selected: Some(index_value(mode_index, row.mode)),
            ..Row::default()
        });

        let inline_index = app_row_index(row_index, APP_COL_INLINE);
        rule_area.push(Row {
            title: format!("规则 {label}：行内预编辑"),
            control: Some(Control::Select),
            options: select_options(inline_index, &APP_INLINE_MODES),
            selected: Some(index_value(inline_index, row.inline_mode)),
            ..Row::default()
        });

        let self_draw_index = app_row_index(row_index, APP_COL_SELF_DRAW);
        rule_area.push(Row {
            title: format!("规则 {label}：自绘策略"),
            control: Some(Control::Select),
            options: select_options(self_draw_index, &APP_SELF_DRAW_MODES),
            selected: Some(index_value(self_draw_index, row.self_draw)),
            ..Row::default()
        });

        let vim_index = app_row_index(row_index, APP_COL_VIM);
        rule_area.push(Row {
            title: format!("规则 {label}：vim 模式"),
            detail: Some("Esc / Ctrl+C / Ctrl+[ 自动切回英文并透传".to_string()),
            control: Some(Control::Toggle),
            options: toggle_options(vim_index),
            selected: Some(toggle_selected(vim_index, row.vim_on)),
            ..Row::default()
        });

        rule_area.push(Row {
            title: format!("规则 {label}：删除该规则"),
            action: Some(Action {
                title: "×".to_string(),
                command: REMOVE_APP_ROW_BASE + row_index as i32,
                enabled: true,
                primary: false,
                destructive: true,
            }),
            ..Row::default()
        });
    }

    vec![
        Section {
            title: "应用级配置".to_string(),
            note: None,
            rows: rule_area,
            buttons: Vec::new(),
        },
        Section {
            title: "出厂默认与字段说明".to_string(),
            note: None,
            rows: vec![
                text_row(
                    "内置默认英文：cmd.exe、powershell.exe、pwsh.exe、wt.exe、windowsterminal.exe、conhost.exe、mintty.exe、nvim-qt.exe（在上方显式设为「默认中文」可覆盖）。",
                ),
                text_row(
                    "中英模式：仅决定首次进入该进程时的默认状态，手动切换后会按进程独立记忆。",
                ),
                text_row(
                    "行内 / 自绘：兼容特殊宿主用（游戏吞组合串选「行内:禁用」；双候选窗选「禁止自绘」；无候选窗选「强制自绘」）。",
                ),
                text_row("vim：按 Esc / Ctrl+C / Ctrl+[ 自动切回英文并透传。"),
            ],
            buttons: Vec::new(),
        },
    ]
}

// ===========================================================================
// 词库页（P2-8）与证书页（P2-9）
// ===========================================================================

/// 词库页行索引（概览 4 + 目录按钮 3 + 管理 4 + 路径 4 = 15）。
pub const DICT_SYS_ROW: usize = 0;
pub const DICT_EXTRA_ROW: usize = 1;
pub const DICT_LOCATION_ROW: usize = 2;
pub const DICT_STATS_ROW: usize = 3;
pub const DICT_OPEN_USER_ROW: usize = 4;
pub const DICT_OPEN_SYS_ROW: usize = 5;
pub const DICT_REFRESH_ROW: usize = 6;
pub const DICT_HINT_ROW: usize = 7;
pub const DICT_EXPORT_ROW: usize = 8;
pub const DICT_IMPORT_ROW: usize = 9;
pub const DICT_CLEAR_ROW: usize = 10;
pub const DICT_USER_PATH_ROW: usize = 11;
pub const DICT_PHRASE_PATH_ROW: usize = 12;
pub const DICT_OPEN_PHRASE_ROW: usize = 13;
pub const DICT_SAVE_HINT_ROW: usize = 14;

/// 词库页总行数（15）。
pub const DICT_ROW_COUNT: usize = 15;

/// 证书页行索引（状态 1 + 提示 4 + 按钮 3 + 脚注 1 = 9）。
pub const CERT_STATUS_ROW: usize = 0;
pub const CERT_IMPORT_ROW: usize = 5;
pub const CERT_OPEN_TOOLS_ROW: usize = 6;
pub const CERT_REFRESH_ROW: usize = 7;
pub const CERT_FOOTNOTE_ROW: usize = 8;

/// 证书页总行数（9）。
pub const CERT_ROW_COUNT: usize = 9;

fn action_row(title: &str, detail: Option<&str>, action_title: &str, command: i32) -> Row {
    Row {
        title: title.to_string(),
        detail: detail.map(str::to_string),
        action: Some(Action {
            title: action_title.to_string(),
            command,
            enabled: true,
            primary: false,
            destructive: false,
        }),
        ..Row::default()
    }
}

/// 词库页：3 个 section / 15 行（照 `settings_dict_tab.cpp:114-207`）。
///
/// 4 项统计、3 个「打开目录」、导入/导出/清空、打开短语文件全部是占位
/// （P3 接 SQLite / ShellExecute / 文件对话框 / runtime FFI）；路径两项是真实配置键。
pub fn dict_sections(settings: &Settings) -> Vec<Section> {
    vec![
        Section {
            title: "词库与数据概览".to_string(),
            note: None,
            rows: vec![
                Row {
                    title: "系统词库".to_string(),
                    detail: Some("未检测（P3 接入）".to_string()),
                    ..Row::default()
                },
                Row {
                    title: "扩展词库".to_string(),
                    detail: Some("未检测（P3 接入）".to_string()),
                    ..Row::default()
                },
                Row {
                    title: "用户词库位置".to_string(),
                    detail: Some("默认 %APPDATA%\\taishen-ime\\user_dict.db".to_string()),
                    ..Row::default()
                },
                Row {
                    title: "学习数据统计".to_string(),
                    detail: Some("未统计（P3 接入）".to_string()),
                    ..Row::default()
                },
                action_row(
                    "用户词库与学习数据所在目录",
                    None,
                    "打开用户数据目录",
                    OPEN_USER_DIR_COMMAND,
                ),
                action_row(
                    "内置词库文件所在目录",
                    None,
                    "打开词库目录",
                    OPEN_DICT_DIR_COMMAND,
                ),
                action_row(
                    "重新统计词库条目与学习数据",
                    None,
                    "刷新统计",
                    REFRESH_DICT_COMMAND,
                ),
            ],
            buttons: Vec::new(),
        },
        Section {
            title: "用户词库管理".to_string(),
            note: None,
            rows: vec![
                text_row(
                    "支持 UTF-8 文本词表导入导出（每行「词条<Tab>拼音<Tab>词频」或「词条 拼音」），导入或清空立即生效。",
                ),
                action_row(
                    "导出为 UTF-8 文本",
                    None,
                    "导出用户词库…",
                    EXPORT_DICT_COMMAND,
                ),
                action_row("从文本词表导入", None, "导入用户词库…", IMPORT_DICT_COMMAND),
                action_row(
                    "清空学习记录（不可撤销）",
                    None,
                    "清空学习记录",
                    CLEAR_DICT_COMMAND,
                ),
            ],
            buttons: Vec::new(),
        },
        Section {
            title: "路径配置（高级）".to_string(),
            note: None,
            rows: vec![
                Row {
                    title: "用户词库路径".to_string(),
                    detail: None,
                    control: Some(Control::Editable {
                        index: DICT_USER_PATH_ROW,
                        value: settings
                            .get_str("user_dict_path")
                            .unwrap_or_default()
                            .to_string(),
                        placeholder: Some(
                            "留空 = 默认 %APPDATA%\\taishen-ime\\user_dict.db".to_string(),
                        ),
                    }),
                    options: Vec::new(),
                    selected: None,
                    action: None,
                    minimum: None,
                },
                Row {
                    title: "自定义短语文件".to_string(),
                    detail: None,
                    control: Some(Control::Editable {
                        index: DICT_PHRASE_PATH_ROW,
                        value: settings
                            .get_str("phrase_path")
                            .unwrap_or_default()
                            .to_string(),
                        placeholder: Some("留空 = 仅内置快捷短语（每行 code=text）".to_string()),
                    }),
                    options: Vec::new(),
                    selected: None,
                    action: None,
                    minimum: None,
                },
                action_row(
                    "用系统默认程序打开已配置的短语文件",
                    None,
                    "打开短语文件",
                    OPEN_PHRASE_COMMAND,
                ),
                text_row(
                    "修改「用户词库路径」需点击「确定」保存并重启输入法服务生效；导出/导入/清空即时写入。",
                ),
            ],
            buttons: Vec::new(),
        },
    ]
}

/// 证书页：1 个 section / 9 行（照 `settings_cert_page.cpp:189-237` 的卡片 1）。
///
/// 状态查询、一键导入、打开 tools、刷新全部占位（P3 接注册表查询 / 提权脚本）。
pub fn cert_sections() -> Vec<Section> {
    vec![Section {
        title: "开发版签名证书（任务栏搜索 / 管理员窗口支持）".to_string(),
        note: None,
        rows: vec![
            Row {
                title: "状态".to_string(),
                detail: Some("未检测（P3 接入）".to_string()),
                ..Row::default()
            },
            text_row(
                "Windows 要求任务栏搜索框、开始菜单及管理员权限窗口内的输入法候选窗具备受信任代码签名（uiAccess）。不导入证书不影响日常桌面软件与游戏中的中文输入；导入后本机会信任该开发者自签证书签名的程序。",
            ),
            text_row("证书主题：CN=Taishen IME Dev    有效期：2026-11-23 至 2031-11-23"),
            text_row(
                "SHA-256 指纹：F8D7 4FAE F3C4 A510 A89E F950 9A79 84D5 81AA 6D42 8F2B E0E1 8190 3B5B 3FB7 01C0",
            ),
            text_row("脚本位置：（P3 接入，届时显示实际路径）"),
            action_row(
                "以管理员终端运行导入脚本",
                None,
                "一键导入证书",
                IMPORT_CERT_COMMAND,
            ),
            action_row(
                "在资源管理器中打开证书脚本目录",
                None,
                "打开 tools 文件夹",
                OPEN_TOOLS_COMMAND,
            ),
            action_row(
                "重新检查本机是否已信任该证书",
                None,
                "刷新状态",
                REFRESH_CERT_COMMAND,
            ),
            text_row(
                "点击「一键导入证书」将以可见管理员终端运行 tools\\enable-uiaccess.ps1，全程展示指纹校验与导入结果。",
            ),
        ],
        buttons: Vec::new(),
    }]
}

// ===========================================================================
// 按键页
// ===========================================================================

/// 按键页：模式切换 5 行 + 候选词导航 5 行 + 默认值 2 行（照 `BuildKeyPage`）。
fn keys_sections(settings: &Settings) -> Vec<Section> {
    vec![
        Section {
            title: "模式切换".to_string(),
            note: None,
            rows: mode_rows(settings),
            buttons: Vec::new(),
        },
        Section {
            title: "候选词导航".to_string(),
            note: None,
            rows: navigation_rows(settings),
            buttons: Vec::new(),
        },
        Section {
            title: "默认值".to_string(),
            note: None,
            rows: reset_rows(),
            buttons: Vec::new(),
        },
    ]
}

/// 模式切换 5 行：两个开关 + 三个下拉（全/半角、标点、简繁）。
fn mode_rows(settings: &Settings) -> Vec<Row> {
    vec![
        toggle_row(
            "Ctrl + 空格：中英文模式切换",
            KEYS_CTRL_SPACE_ROW,
            settings
                .get_bool("key_toggle_ascii_ctrl_space")
                .unwrap_or(true),
        ),
        toggle_row(
            "Shift：中英文模式切换（快速点按）",
            KEYS_SHIFT_ROW,
            settings.get_bool("key_toggle_ascii_shift").unwrap_or(true),
        ),
        Row {
            title: "全/半角切换".to_string(),
            detail: None,
            control: Some(Control::Select),
            options: select_options(KEYS_FULLWIDTH_ROW, &[("无", 0), ("Shift + 空格", 1)]),
            selected: Some(index_value(
                KEYS_FULLWIDTH_ROW,
                if settings.get_int("key_toggle_fullwidth").unwrap_or(1) == 1 {
                    1
                } else {
                    0
                },
            )),
            action: None,
            minimum: None,
        },
        Row {
            title: "中/英文标点切换".to_string(),
            detail: None,
            control: Some(Control::Select),
            options: select_options(KEYS_PUNCT_ROW, &[("无", 0), ("Ctrl + 句点", 1)]),
            selected: Some(index_value(
                KEYS_PUNCT_ROW,
                if settings.get_int("key_toggle_punct").unwrap_or(1) == 1 {
                    1
                } else {
                    0
                },
            )),
            action: None,
            minimum: None,
        },
        Row {
            title: "简/繁切换".to_string(),
            detail: None,
            control: Some(Control::Select),
            options: traditional_options(KEYS_TRADITIONAL_ROW),
            selected: Some(index_value(KEYS_TRADITIONAL_ROW, traditional_key(settings))),
            action: None,
            minimum: None,
        },
    ]
}

/// 候选词导航 5 行：提示文本 + 4 个可勾选的额外翻页键。
fn navigation_rows(settings: &Settings) -> Vec<Row> {
    vec![
        Row {
            title: "翻页：PgUp / PgDn 固定生效。以下按键可同时勾选作为额外翻页键：".to_string(),
            detail: None,
            control: None,
            options: Vec::new(),
            selected: None,
            action: None,
            minimum: None,
        },
        toggle_row(
            "主键盘 + / −",
            KEYS_PAGE_MINUS_ROW,
            settings.get_bool("page_minus_equal").unwrap_or(true),
        ),
        toggle_row(
            "小键盘 + / −",
            KEYS_PAGE_NUMPAD_ROW,
            settings.get_bool("page_numpad").unwrap_or(false),
        ),
        toggle_row(
            "逗号 / 句号",
            KEYS_PAGE_COMMA_ROW,
            settings.get_bool("page_comma_period").unwrap_or(false),
        ),
        toggle_row(
            "左 / 右方括号：取候选首 / 末字（非翻页）",
            KEYS_PAGE_BRACKETS_ROW,
            settings.get_bool("page_brackets").unwrap_or(false),
        ),
    ]
}

/// 默认值 2 行：写盘提示 + 恢复按钮。
fn reset_rows() -> Vec<Row> {
    vec![
        Row {
            title: "恢复后需点右下角「确定」才会写入 config.ini".to_string(),
            detail: None,
            control: None,
            options: Vec::new(),
            selected: None,
            action: None,
            minimum: None,
        },
        Row {
            title: "按键绑定".to_string(),
            detail: Some("仅重置 9 个按键键，其余设置不变".to_string()),
            control: None,
            options: Vec::new(),
            selected: None,
            action: Some(Action {
                title: "恢复按键默认设置".to_string(),
                command: RESET_KEYS_COMMAND,
                enabled: true,
                primary: false,
                destructive: false,
            }),
            minimum: None,
        },
    ]
}

/// 开关行（标题 + Toggle，选中态由 `row_index` 编码）。
fn toggle_row(title: &str, row_index: usize, on: bool) -> Row {
    Row {
        title: title.to_string(),
        detail: None,
        control: Some(Control::Toggle),
        options: toggle_options(row_index),
        selected: Some(toggle_selected(row_index, on)),
        action: None,
        minimum: None,
    }
}

/// 下拉行的选项：`(显示名, 原始值)` 逐项编码为 `index * STRIDE + 值`。
fn select_options(index: usize, items: &[(&str, i32)]) -> Vec<OptionValue> {
    items
        .iter()
        .map(|(title, value)| OptionValue {
            title: (*title).to_string(),
            value: index_value(index, *value),
        })
        .collect()
}

/// 简/繁切换下拉：`无` + 26 项 `Ctrl + Shift + <A..Z>`，值取 ASCII 65..=90。
fn traditional_options(index: usize) -> Vec<OptionValue> {
    let mut items: Vec<(&str, i32)> = Vec::with_capacity(27);
    items.push(("无", 0));
    for code in 65..=90u8 {
        items.push(("", i32::from(code)));
    }
    items
        .into_iter()
        .map(|(title, value)| OptionValue {
            title: if title.is_empty() {
                format!("Ctrl + Shift + {}", (value as u8) as char)
            } else {
                title.to_string()
            },
            value: index_value(index, value),
        })
        .collect()
}

// ===========================================================================
// 符号页（纯静态表，零配置绑定）
// ===========================================================================

/// 符号页：4 张卡片 37 行，全部只读文本（照 `BuildSymbolPage`）。
fn symbols_sections() -> Vec<Section> {
    vec![
        static_section("符号输入", &SYMBOLS_INPUT),
        static_section("数字模式 v1-v9（QQ 拼音同款）", &SYMBOLS_DIGITS),
        static_section("分类码模式（rime/雾凇同款，183 分类全量）", &SYMBOLS_CODES),
        static_section("快捷短码（高频直达）", &SYMBOLS_SHORTCUTS),
    ]
}

/// 静态表卡片：每行「标签 → 说明」，不绑定配置键、无控件、无按钮。
fn static_section(title: &str, rows: &[(&str, &str)]) -> Section {
    Section {
        title: title.to_string(),
        note: None,
        rows: rows
            .iter()
            .map(|(label, text)| Row {
                title: (*label).to_string(),
                detail: Some((*text).to_string()),
                control: None,
                options: Vec::new(),
                selected: None,
                action: None,
                minimum: None,
            })
            .collect(),
        buttons: Vec::new(),
    }
}

// ===========================================================================
// 编码辅助
// ===========================================================================

fn index_value(index: usize, value: i32) -> i32 {
    index as i32 * STRIDE + value
}

/// 数字控件的候选值：`value = index * STRIDE + n`（n 从 `minimum` 起）。
fn number_options(index: usize, minimum: i32, count: i32) -> Vec<OptionValue> {
    (0..count)
        .map(|offset| OptionValue {
            title: (minimum + offset).to_string(),
            value: index_value(index, minimum + offset),
        })
        .collect()
}

/// 开关控件的两个取值：`index * STRIDE + 0/1`（视图原样回传）。
fn toggle_options(index: usize) -> Vec<OptionValue> {
    let base = index as i32 * STRIDE;
    vec![
        OptionValue {
            title: "关".to_string(),
            value: base,
        },
        OptionValue {
            title: "开".to_string(),
            value: base + 1,
        },
    ]
}

fn toggle_selected(index: usize, on: bool) -> i32 {
    index as i32 * STRIDE + i32::from(on)
}

/// 行当前是否处于「开」。视图契约是 `selected == options[1].value`。
pub fn toggle_on(row: &Row) -> bool {
    match (&row.selected, row.options.get(1)) {
        (Some(selected), Some(on)) => *selected == on.value,
        _ => false,
    }
}

/// 把控件回传值反解为 `(行号, 原始值)`。
pub fn decode_preference(action: i32) -> Option<(usize, i32)> {
    if action < 0 {
        return None;
    }
    Some(((action / STRIDE) as usize, action % STRIDE))
}

/// 供日志与验收统计：当前模型里 Toggle 行的数量。
pub fn toggle_row_count(model: &Model) -> usize {
    model
        .sections
        .iter()
        .flat_map(|section| section.rows.iter())
        .filter(|row| matches!(row.control, Some(Control::Toggle)))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    /// 构造一份「用户已改过多处」的配置，用于验证预设的覆盖与保留边界。
    fn user_settings() -> Settings {
        let mut settings = Settings::defaults();
        settings.set_int("candidate_count", 15).unwrap();
        settings.set_str("label_format", "%s、").unwrap();
        settings.set_bool("pair_punct", false).unwrap();
        settings.set_bool("phrase", false).unwrap();
        settings.set_bool("vertical_candidates", true).unwrap();
        settings.set_bool("inline_preedit", false).unwrap();
        settings.set_bool("page_comma_period", true).unwrap();
        settings.set_bool("page_minus_equal", false).unwrap();
        settings.set_bool("page_brackets", true).unwrap();
        settings.set_bool("page_numpad", true).unwrap();
        settings
            .set_bool("key_toggle_ascii_ctrl_space", false)
            .unwrap();
        settings.set_bool("key_toggle_ascii_shift", false).unwrap();
        settings.set_int("key_toggle_fullwidth", 0).unwrap();
        settings.set_int("key_toggle_punct", 0).unwrap();
        settings.set_int("key_toggle_traditional", 0).unwrap();
        settings.set_str("shuangpin_scheme", "zrm").unwrap();
        settings.set_bool("emoji", true).unwrap();
        settings.set_int("sort_mode", 2).unwrap();
        settings.set_bool("context_assoc", false).unwrap();
        settings.set_bool("completion", false).unwrap();
        settings.set_bool("correction", false).unwrap();
        settings.set_bool("mix_mode", false).unwrap();
        // 预设不得触碰的四类
        settings
            .set_str("user_dict_path", "custom_user.db")
            .unwrap();
        settings.set_str("domain_dicts", "tech.db").unwrap();
        settings.set_str("font_face", "SimSun").unwrap();
        settings.set_int("font_size", 24).unwrap();
        settings.set_str("theme_bg", "#123456").unwrap();
        settings.set_int("voice_server_port", 9999).unwrap();
        settings
            .set_list("app_ascii", vec!["cmd.exe".to_string()])
            .unwrap();
        settings.set_bool("fuzzy_z_zh", true).unwrap();
        settings
    }

    fn assert_baseline(settings: &Settings) {
        assert_eq!(settings.get_int("candidate_count"), Some(7));
        assert_eq!(settings.get_str("label_format"), Some("%d."));
        assert_eq!(settings.get_bool("pair_punct"), Some(true));
        assert_eq!(settings.get_bool("phrase"), Some(true));
        // keys 回到 schema 默认
        assert_eq!(settings.get_bool("key_toggle_ascii_ctrl_space"), Some(true));
        assert_eq!(settings.get_bool("key_toggle_ascii_shift"), Some(true));
        assert_eq!(settings.get_int("key_toggle_fullwidth"), Some(1));
        assert_eq!(settings.get_int("key_toggle_punct"), Some(1));
        assert_eq!(settings.get_int("key_toggle_traditional"), Some(70));
        // page_comma_period / page_brackets 会被预设覆盖，不在此断言。
        assert_eq!(settings.get_bool("page_numpad"), Some(false));
    }

    /// 基线本身（不被任何预设覆盖的键）：用未知预设号只跑第一步。
    #[test]
    fn baseline_applies_with_unknown_preset() {
        let mut settings = user_settings();
        apply_migration_preset(&mut settings, 99);
        assert_eq!(settings.get_int("candidate_count"), Some(7));
        assert_eq!(settings.get_str("label_format"), Some("%d."));
        assert_eq!(settings.get_bool("pair_punct"), Some(true));
        assert_eq!(settings.get_bool("phrase"), Some(true));
        assert_eq!(settings.get_bool("page_comma_period"), Some(false));
        assert_eq!(settings.get_bool("page_minus_equal"), Some(true));
        assert_eq!(settings.get_bool("page_brackets"), Some(false));
        assert_eq!(settings.get_bool("page_numpad"), Some(false));
        assert_eq!(settings.get_int("key_toggle_traditional"), Some(70));
        // 未知预设不做第二步覆盖：候选布局/双拼/emoji 保持用户值
        assert_eq!(settings.get_bool("vertical_candidates"), Some(true));
        assert_eq!(settings.get_str("shuangpin_scheme"), Some("zrm"));
        assert_eq!(settings.get_bool("emoji"), Some(true));
    }

    fn assert_preserved(settings: &Settings) {
        // app_* / 词库 / 语音 / 主题 / 字体 / 模糊音必须原样保留
        assert_eq!(settings.get_str("user_dict_path"), Some("custom_user.db"));
        assert_eq!(settings.get_str("domain_dicts"), Some("tech.db"));
        assert_eq!(settings.get_str("font_face"), Some("SimSun"));
        assert_eq!(settings.get_int("font_size"), Some(24));
        assert_eq!(settings.get_str("theme_bg"), Some("#123456"));
        assert_eq!(settings.get_int("voice_server_port"), Some(9999));
        assert_eq!(
            settings.get_list("app_ascii"),
            Some(["cmd.exe".to_string()].as_slice())
        );
        assert_eq!(settings.get_bool("fuzzy_z_zh"), Some(true));
    }

    #[test]
    fn preset_0_taishen_default() {
        let mut settings = user_settings();
        let changed = apply_migration_preset(&mut settings, 0);
        assert!(changed > 0);

        assert_baseline(&settings);
        assert_preserved(&settings);
        assert_eq!(settings.get_bool("vertical_candidates"), Some(false));
        assert_eq!(settings.get_bool("inline_preedit"), Some(true));
        assert_eq!(settings.get_bool("page_comma_period"), Some(false));
        assert_eq!(settings.get_bool("page_minus_equal"), Some(true));
        assert_eq!(settings.get_bool("page_brackets"), Some(false));
        assert_eq!(settings.get_str("shuangpin_scheme"), Some("mspy"));
        assert_eq!(settings.get_bool("emoji"), Some(false));
        assert_eq!(settings.get_int("sort_mode"), Some(0));
        assert_eq!(settings.get_bool("context_assoc"), Some(true));
        assert_eq!(settings.get_bool("completion"), Some(true));
        assert_eq!(settings.get_bool("correction"), Some(true));
        assert_eq!(settings.get_bool("mix_mode"), Some(true));
    }

    #[test]
    fn preset_1_microsoft_pinyin() {
        let mut settings = user_settings();
        apply_migration_preset(&mut settings, 1);

        assert_baseline(&settings);
        assert_preserved(&settings);
        assert_eq!(settings.get_bool("vertical_candidates"), Some(false));
        assert_eq!(settings.get_bool("inline_preedit"), Some(true));
        assert_eq!(settings.get_bool("page_comma_period"), Some(false));
        assert_eq!(settings.get_bool("page_minus_equal"), Some(true));
        assert_eq!(settings.get_bool("page_brackets"), Some(false));
        assert_eq!(settings.get_str("shuangpin_scheme"), Some("mspy"));
        assert_eq!(settings.get_bool("emoji"), Some(false));
        // 微软预设不重置这 5 项：保持用户原值
        assert_eq!(settings.get_int("sort_mode"), Some(2));
        assert_eq!(settings.get_bool("context_assoc"), Some(false));
        assert_eq!(settings.get_bool("completion"), Some(false));
        assert_eq!(settings.get_bool("correction"), Some(false));
        assert_eq!(settings.get_bool("mix_mode"), Some(false));
    }

    #[test]
    fn preset_2_sogou_pinyin() {
        let mut settings = user_settings();
        apply_migration_preset(&mut settings, 2);

        assert_baseline(&settings);
        assert_preserved(&settings);
        assert_eq!(settings.get_bool("vertical_candidates"), Some(false));
        assert_eq!(settings.get_bool("inline_preedit"), Some(false));
        assert_eq!(settings.get_bool("page_comma_period"), Some(true));
        assert_eq!(settings.get_bool("page_minus_equal"), Some(true));
        assert_eq!(settings.get_bool("page_brackets"), Some(false));
        assert_eq!(settings.get_str("shuangpin_scheme"), Some("sogou"));
        assert_eq!(settings.get_bool("emoji"), Some(true));
        // 搜狗预设不重置这 5 项
        assert_eq!(settings.get_int("sort_mode"), Some(2));
        assert_eq!(settings.get_bool("context_assoc"), Some(false));
        assert_eq!(settings.get_bool("completion"), Some(false));
        assert_eq!(settings.get_bool("correction"), Some(false));
        assert_eq!(settings.get_bool("mix_mode"), Some(false));
    }

    #[test]
    fn preset_3_rime_weasel() {
        let mut settings = user_settings();
        apply_migration_preset(&mut settings, 3);

        assert_baseline(&settings);
        assert_preserved(&settings);
        assert_eq!(settings.get_bool("vertical_candidates"), Some(true));
        assert_eq!(settings.get_bool("inline_preedit"), Some(true));
        assert_eq!(settings.get_bool("page_comma_period"), Some(false));
        assert_eq!(settings.get_bool("page_minus_equal"), Some(true));
        assert_eq!(settings.get_bool("page_brackets"), Some(true));
        assert_eq!(settings.get_str("shuangpin_scheme"), Some("flypy"));
        assert_eq!(settings.get_bool("emoji"), Some(true));
        // RIME 预设不重置这 5 项
        assert_eq!(settings.get_int("sort_mode"), Some(2));
        assert_eq!(settings.get_bool("context_assoc"), Some(false));
        assert_eq!(settings.get_bool("completion"), Some(false));
        assert_eq!(settings.get_bool("correction"), Some(false));
        assert_eq!(settings.get_bool("mix_mode"), Some(false));
    }

    #[test]
    fn preset_only_touches_memory_not_disk() {
        let path = std::env::temp_dir().join(format!(
            "taishen-settings-preset-mtime-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, "candidate_count=7\nsettings_ui=nsh\n").unwrap();
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();

        let mut store =
            crate::config::ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        for preset in 0..4 {
            apply_migration_preset(&mut store.settings, preset);
        }

        let after = std::fs::metadata(&path).unwrap().modified().unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(before, after, "应用预设不得写盘");
    }

    #[test]
    fn preset_then_save_writes_keys_and_keeps_unknown() {
        let path = std::env::temp_dir().join(format!(
            "taishen-settings-preset-save-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, "candidate_count=15\nsettings_ui=nsh\nfoo_bar=123\n").unwrap();

        let mut store =
            crate::config::ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        apply_migration_preset(&mut store.settings, 3);
        assert_eq!(
            store.settings.get_bool("page_brackets"),
            Some(true),
            "RIME 预设应把 page_brackets 置 true"
        );
        assert_eq!(
            crate::config::keys::ini_entries(&store.settings).len(),
            73,
            "canonical entries 应为 73 项"
        );
        store.save().unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("vertical_candidates=1"), "RIME 竖排:\n{text}");
        // page_* 四个开关在 config.ini 里由 key_page_extra 承载（RIME = -/= 与 [/]）。
        assert!(
            text.contains("key_page_extra=minus_equal,brackets"),
            "RIME 翻页键:\n{text}"
        );
        assert!(text.contains("shuangpin_scheme=flypy"));
        assert!(text.contains("settings_ui=nsh"), "未知键必须保留:\n{text}");
        assert!(text.contains("foo_bar=123"), "未知键必须保留:\n{text}");
        assert_eq!(
            text.matches("candidate_count=").count(),
            1,
            "不得重复写出:\n{text}"
        );

        let reloaded =
            crate::config::ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        assert_eq!(reloaded.settings.get_str("shuangpin_scheme"), Some("flypy"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn nine_pages_are_in_fixed_order() {
        let model = build_model(&Settings::defaults(), 0);
        assert_eq!(model.pages.len(), 9);
        assert_eq!(
            model.pages,
            vec![
                "基础".to_string(),
                "输入".to_string(),
                "外观".to_string(),
                "高级".to_string(),
                "符号".to_string(),
                "语音".to_string(),
                "按键".to_string(),
                "证书".to_string(),
                "词库".to_string(),
            ]
        );
        assert_eq!(PAGE_IDS.len(), model.pages.len());
    }

    #[test]
    fn basic_page_has_preset_candidate_and_behavior_rows() {
        let model = build_model(&Settings::defaults(), BASIC_PAGE);
        assert_eq!(model.current, BASIC_PAGE);
        assert_eq!(model.sections.len(), 3, "预设 + 候选设置 + 输入行为");
        assert_eq!(
            model.sections[0].title,
            "迁移预设（一键对齐常用输入法习惯）"
        );
        assert_eq!(model.sections[1].title, "候选设置");
        assert_eq!(model.sections[2].title, "输入行为");
        assert_eq!(model.sections[0].rows.len(), 3);
        assert_eq!(model.sections[1].rows.len(), 6);
        assert_eq!(model.sections[2].rows.len(), 4);
        assert_eq!(row_count(&model), 13, "预设 3 + 候选 6 + 行为 4");
        assert_eq!(BASIC_ROW_COUNT, 13);

        let titles: Vec<&str> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .map(|row| row.title.as_str())
            .collect();
        assert_eq!(
            titles,
            vec![
                "预设",
                "仅调整候选布局、翻页键与输入习惯",
                "点击「保存」后生效",
                "候选词数量",
                "竖排候选窗",
                "正文字号",
                "候选窗字体",
                "候选标签格式",
                "当前标签格式",
                "行内预编辑",
                "显示工具栏",
                "诊断日志",
                "打开日志",
            ]
        );
    }

    #[test]
    fn preset_row_shows_four_options_and_apply_button() {
        let model = build_model_with_preset(&Settings::defaults(), BASIC_PAGE, 2);
        let row = &model.sections[0].rows[0];
        assert_eq!(row.control, Some(Control::Select));
        assert_eq!(row.options.len(), 4);
        assert_eq!(
            row.options
                .iter()
                .map(|option| option.title.as_str())
                .collect::<Vec<_>>(),
            PRESET_LABELS.to_vec()
        );
        assert_eq!(row.selected, Some(index_value(BASIC_PRESET_ROW, 2)));
        assert_eq!(
            row.action.as_ref().map(|action| action.command),
            Some(APPLY_PRESET_COMMAND)
        );
        assert_eq!(
            row.action.as_ref().map(|action| action.title.as_str()),
            Some("应用预设")
        );
    }

    #[test]
    fn basic_page_selection_matches_settings() {
        let mut settings = Settings::defaults();
        settings.set_int("candidate_count", 9).unwrap();
        settings.set_bool("vertical_candidates", true).unwrap();
        settings.set_int("font_size", 22).unwrap();
        settings.set_bool("inline_preedit", false).unwrap();
        settings.set_bool("toolbar", false).unwrap();
        settings.set_bool("debug_log", true).unwrap();

        let model = build_model(&settings, BASIC_PAGE);
        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();

        assert_eq!(
            rows[BASIC_CANDIDATE_COUNT_ROW].selected,
            Some(index_value(BASIC_CANDIDATE_COUNT_ROW, 9))
        );
        assert!(toggle_on(rows[BASIC_VERTICAL_ROW]));
        assert_eq!(
            rows[BASIC_FONT_SIZE_ROW].selected,
            Some(index_value(BASIC_FONT_SIZE_ROW, 22))
        );
        if let Some(Control::Editable { value, .. }) = &rows[BASIC_FONT_FACE_ROW].control {
            assert_eq!(value, "Microsoft YaHei", "字体行携带当前值");
        } else {
            panic!("字体行应为 Editable");
        }
        if let Some(Control::Editable { value, .. }) = &rows[BASIC_LABEL_PRESET_ROW].control {
            assert_eq!(value, "%d.", "标签格式行携带当前值");
        } else {
            panic!("标签格式行应为 Editable");
        }
        assert_eq!(
            rows[BASIC_LABEL_CURRENT_ROW].detail.as_deref(),
            Some("当前：%d.")
        );
        assert!(!toggle_on(rows[BASIC_INLINE_ROW]));
        assert!(!toggle_on(rows[BASIC_TOOLBAR_ROW]));
        assert!(toggle_on(rows[BASIC_DEBUG_ROW]));
    }

    #[test]
    fn basic_candidate_count_roundtrip_writes_single_key() {
        let path = std::env::temp_dir().join(format!(
            "taishen-settings-basic-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, "candidate_count=7\n").unwrap();

        let mut store =
            crate::config::ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        let (index, value) = decode_preference(index_value(BASIC_CANDIDATE_COUNT_ROW, 9)).unwrap();
        assert_eq!((index, value), (BASIC_CANDIDATE_COUNT_ROW, 9));
        store
            .settings
            .set_int("candidate_count", i64::from(value))
            .unwrap();
        store.save().unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text.matches("candidate_count=").count(),
            1,
            "不得重复写出:\n{text}"
        );

        let reloaded =
            crate::config::ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        assert_eq!(reloaded.settings.get_int("candidate_count"), Some(9));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn label_preset_maps_to_string_values() {
        assert_eq!(label_preset_index("%d."), 0);
        assert_eq!(label_preset_index("①"), 1);
        assert_eq!(label_preset_index("%s、"), 2);
        assert_eq!(label_preset_index("自定义"), 0, "未知值回落首个预设");
        assert_eq!(label_preset_value(1), "①");
        assert_eq!(label_preset_value(99), "%d.");
    }

    #[test]
    fn basic_row_keys_cover_thirteen_rows() {
        let expected = [
            None,
            None,
            None,
            Some("candidate_count"),
            Some("vertical_candidates"),
            Some("font_size"),
            Some("font_face"),
            Some("label_format"),
            Some("label_format"),
            Some("inline_preedit"),
            Some("toolbar"),
            Some("debug_log"),
            None,
        ];
        for (index, key) in expected.iter().enumerate() {
            assert_eq!(basic_row_key(index), *key, "第 {index} 行");
        }
        assert_eq!(basic_row_key(13), None);
    }

    #[test]
    fn fuzzy_page_has_one_master_plus_nine_groups() {
        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        assert_eq!(model.current, FUZZY_PAGE);
        assert_eq!(model.sections.len(), 2);

        let section = &model.sections[0];
        assert_eq!(section.title, "输入模式");
        assert_eq!(section.rows.len(), 21, "模糊音 10 + 输入模式 11");
        assert_eq!(
            toggle_row_count(&model),
            21,
            "10 模糊音 + 9 输入模式 + 2 智能候选"
        );
        assert_eq!(fuzzy_group_count(), 9);

        assert_eq!(section.rows[0].title, "模糊音总开关");
        let labels: Vec<&str> = section.rows[1..10]
            .iter()
            .map(|row| row.title.as_str())
            .collect();
        assert_eq!(
            labels,
            vec![
                "z↔zh", "c↔ch", "s↔sh", "an↔ang", "en↔eng", "in↔ing", "n↔l", "f↔h", "r↔l"
            ]
        );
    }

    #[test]
    fn fuzzy_page_selection_matches_settings() {
        let mut settings = Settings::defaults();
        settings.set_bool("fuzzy", true).unwrap();
        settings.set_bool("fuzzy_z_zh", true).unwrap();
        settings.set_bool("fuzzy_an_ang", true).unwrap();
        settings.set_bool("fuzzy_r_l", true).unwrap();

        let model = build_model(&settings, FUZZY_PAGE);
        let rows = &model.sections[0].rows;

        assert!(toggle_on(&rows[0]), "总开关跟随 fuzzy");
        for (index, group) in FUZZY_GROUPS.iter().enumerate() {
            assert_eq!(
                toggle_on(&rows[index + 1]),
                settings.get_bool(group.key).unwrap_or(false),
                "{} 选中态",
                group.key
            );
        }
    }

    #[test]
    fn fuzzy_page_reads_all_defaults_as_off() {
        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        for (index, row) in model.sections[0].rows[..10].iter().enumerate() {
            assert!(!toggle_on(row), "{} 默认关", row.title);
            assert_eq!(row.control, Some(Control::Toggle));
            assert_eq!(row.options.len(), 2);
            assert_eq!(row.options[0].value, index as i32 * STRIDE);
            assert_eq!(row.options[1].value, index as i32 * STRIDE + 1);
        }
    }

    #[test]
    fn preference_action_roundtrips_to_row_and_raw_value() {
        for (index, key) in [
            "fuzzy",
            "fuzzy_z_zh",
            "fuzzy_c_ch",
            "fuzzy_s_sh",
            "fuzzy_an_ang",
            "fuzzy_en_eng",
            "fuzzy_in_ing",
            "fuzzy_n_l",
            "fuzzy_f_h",
            "fuzzy_r_l",
        ]
        .iter()
        .enumerate()
        {
            let on = decode_preference(index as i32 * STRIDE + 1).unwrap();
            assert_eq!(on, (index, 1), "{key} 开");
            let off = decode_preference(index as i32 * STRIDE).unwrap();
            assert_eq!(off, (index, 0), "{key} 关");
            assert_eq!(fuzzy_row_key(index), Some(*key), "{key} 行号映射");
        }
        assert_eq!(fuzzy_row_key(10), None);
    }

    #[test]
    fn footer_has_save_action() {
        let model = build_model(&Settings::defaults(), BASIC_PAGE);
        assert_eq!(model.footer.len(), 1);
        assert_eq!(model.footer[0].title, "保存");
        assert_eq!(model.footer[0].command, SAVE_COMMAND);
        assert!(model.footer[0].enabled && model.footer[0].primary);
    }

    #[test]
    fn untouched_pages_are_placeholders_with_note() {
        for page in 0..PAGES.len() {
            if page == BASIC_PAGE
                || page == FUZZY_PAGE
                || page == SYMBOLS_PAGE
                || page == KEYS_PAGE
                || page == APPEARANCE_PAGE
                || page == VOICE_PAGE
                || page == ADVANCED_PAGE
                || page == SECURITY_PAGE
                || page == DICTIONARY_PAGE
            {
                continue;
            }
            let model = build_model(&Settings::defaults(), page);
            assert_eq!(model.sections.len(), 1, "第 {page} 页");
            let section = &model.sections[0];
            assert!(section.rows.is_empty(), "第 {page} 页不应有控件");
            assert_eq!(section.note.as_deref(), Some("本页在 P2 实现"));
            assert_eq!(section.title, PAGES[page]);
        }
    }

    #[test]
    fn out_of_range_page_clamps_to_last() {
        let model = build_model(&Settings::defaults(), 99);
        assert_eq!(model.current, PAGES.len() - 1);
    }

    #[test]
    fn input_page_has_24_rows_in_two_sections() {
        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        assert_eq!(model.current, FUZZY_PAGE);
        assert_eq!(model.sections.len(), 2);
        assert_eq!(model.sections[0].title, "输入模式");
        assert_eq!(model.sections[1].title, "智能候选");
        assert_eq!(model.sections[0].rows.len(), 21, "模糊音 10 + 输入模式 11");
        assert_eq!(model.sections[1].rows.len(), 3);
        assert_eq!(row_count(&model), INPUT_ROW_COUNT);
        assert_eq!(INPUT_ROW_COUNT, 24);
    }

    #[test]
    fn input_rows_11_to_24_match_cpp() {
        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();
        assert_eq!(rows.len(), INPUT_ROW_COUNT);

        let expected: [(&str, Option<Control>); 14] = [
            ("智能纠错（相邻键容错）", Some(Control::Toggle)),
            ("中英混输", Some(Control::Toggle)),
            ("简繁转换", Some(Control::Toggle)),
            ("双拼模式", Some(Control::Toggle)),
            ("双拼方案", Some(Control::Select)),
            (
                "双拼组合区显示全拼音节（关=显示按键）",
                Some(Control::Toggle),
            ),
            (
                "键位说明：微软与搜狗完全相同；紫光/加加按微软键位兼容，不建议选用。",
                None,
            ),
            ("快捷短语（简码→短语）", Some(Control::Toggle)),
            ("英文标点透传", Some(Control::Toggle)),
            (
                "配对符号成对上屏（《》（）等光标居中）",
                Some(Control::Toggle),
            ),
            ("Emoji 候选", Some(Control::Toggle)),
            ("候选排序", Some(Control::Select)),
            ("智能联想（学习你的用词习惯）", Some(Control::Toggle)),
            (
                "前缀补全（单字后跟更长词，如 ji→继续）",
                Some(Control::Toggle),
            ),
        ];
        for (offset, (title, control)) in expected.iter().enumerate() {
            let row = rows[INPUT_CORRECTION_ROW + offset];
            assert_eq!(row.title, *title, "第 {} 行标题", 11 + offset);
            assert_eq!(
                row.control.clone(),
                control.clone(),
                "第 {} 行控件",
                11 + offset
            );
        }

        // 提示行不可点、不绑定键
        let hint = &rows[INPUT_SCHEME_HINT_ROW];
        assert!(hint.action.is_none());
        assert!(hint.options.is_empty());
        assert_eq!(hint.selected, None);
        assert_eq!(input_row_key(INPUT_SCHEME_HINT_ROW), None);
        assert_eq!(input_row_key(INPUT_SCHEME_ROW), None);
        assert_eq!(input_row_key(INPUT_SORT_MODE_ROW), None);

        // 11 个 Toggle 行的键
        let expected_keys = [
            (INPUT_CORRECTION_ROW, "correction"),
            (INPUT_MIX_ROW, "mix_mode"),
            (INPUT_TRADITIONAL_ROW, "traditional"),
            (INPUT_SHUANGPIN_ROW, "shuangpin"),
            (INPUT_FULL_PREEDIT_ROW, "shuangpin_full_preedit"),
            (INPUT_PHRASE_ROW, "phrase"),
            (INPUT_ASCII_PUNCT_ROW, "ascii_punct"),
            (INPUT_PAIR_PUNCT_ROW, "pair_punct"),
            (INPUT_EMOJI_ROW, "emoji"),
            (INPUT_CONTEXT_ASSOC_ROW, "context_assoc"),
            (INPUT_COMPLETION_ROW, "completion"),
        ];
        for (index, key) in expected_keys {
            assert_eq!(input_row_key(index), Some(key), "第 {index} 行");
        }
    }

    #[test]
    fn shuangpin_scheme_select_encodes_six_schemes() {
        let expected = [
            ("微软双拼", "mspy"),
            ("小鹤", "flypy"),
            ("搜狗", "sogou"),
            ("自然码", "zrm"),
            ("紫光(兼容)", "ziguang"),
            ("加加(兼容)", "jiajia"),
        ];

        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        let row = &model.sections[0].rows[INPUT_SCHEME_ROW];
        assert_eq!(row.control, Some(Control::Select));
        assert_eq!(row.options.len(), 6);
        for (slot, (label, value)) in expected.iter().enumerate() {
            assert_eq!(row.options[slot].title, *label, "第 {slot} 项显示名");
            assert_eq!(
                scheme_value(slot as i32),
                Some(*value),
                "第 {slot} 项存储值"
            );
            assert_eq!(
                row.options[slot].value,
                index_value(INPUT_SCHEME_ROW, slot as i32)
            );
        }
        assert_eq!(
            row.selected,
            Some(index_value(INPUT_SCHEME_ROW, 0)),
            "默认 mspy"
        );

        let mut settings = Settings::defaults();
        settings.set_str("shuangpin_scheme", "zrm").unwrap();
        let model = build_model(&settings, FUZZY_PAGE);
        assert_eq!(
            model.sections[0].rows[INPUT_SCHEME_ROW].selected,
            Some(index_value(INPUT_SCHEME_ROW, 3)),
            "zrm 指向 idx 3"
        );

        settings.set_str("shuangpin_scheme", "xxx").unwrap();
        let model = build_model(&settings, FUZZY_PAGE);
        let row = &model.sections[0].rows[INPUT_SCHEME_ROW];
        assert_eq!(row.options.len(), 7, "未知值追加一项");
        assert_eq!(row.options[6].title, "当前 xxx");
        assert_eq!(
            row.selected,
            Some(index_value(INPUT_SCHEME_ROW, SHUANGPIN_SCHEME_CUSTOM)),
            "未知值选中兜底项，不留空白"
        );
    }

    #[test]
    fn sort_mode_select_encodes_three_values() {
        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        let row = &model.sections[1].rows[0];
        assert_eq!(row.control, Some(Control::Select));
        assert_eq!(row.options.len(), 3);
        assert_eq!(row.options[0].title, "默认（词频+长词过滤）");
        assert_eq!(row.options[1].title, "单字优先");
        assert_eq!(row.options[2].title, "长词优先");
        for (mode, option) in row.options.iter().enumerate() {
            assert_eq!(option.value, index_value(INPUT_SORT_MODE_ROW, mode as i32));
        }
        assert_eq!(row.selected, Some(index_value(INPUT_SORT_MODE_ROW, 0)));

        let mut settings = Settings::defaults();
        settings.set_int("sort_mode", 2).unwrap();
        let model = build_model(&settings, FUZZY_PAGE);
        assert_eq!(
            model.sections[1].rows[0].selected,
            Some(index_value(INPUT_SORT_MODE_ROW, 2)),
            "sort_mode=2 指向 idx 2"
        );
    }

    #[test]
    fn section_id_reports_fuzzy_for_input_page() {
        assert_eq!(current_section_id(FUZZY_PAGE), "fuzzy");
        assert_eq!(current_section_id(0), "basic");
        assert_eq!(current_section_id(PAGES.len() - 1), "dictionary");
    }

    // ── 按键页（12 行，照 BuildKeyPage）──

    #[test]
    fn keys_page_has_twelve_rows_in_three_sections() {
        let model = build_model(&Settings::defaults(), KEYS_PAGE);
        assert_eq!(model.current, KEYS_PAGE);
        assert_eq!(model.sections.len(), 3);
        assert_eq!(model.sections[0].title, "模式切换");
        assert_eq!(model.sections[1].title, "候选词导航");
        assert_eq!(model.sections[2].title, "默认值");
        let counts: Vec<usize> = model.sections.iter().map(|s| s.rows.len()).collect();
        assert_eq!(counts, vec![5, 5, 2]);
        assert_eq!(row_count(&model), KEYS_ROW_COUNT);
        assert_eq!(KEYS_ROW_COUNT, 12);

        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Ctrl + 空格：中英文模式切换",
                "Shift：中英文模式切换（快速点按）",
                "全/半角切换",
                "中/英文标点切换",
                "简/繁切换",
                "翻页：PgUp / PgDn 固定生效。以下按键可同时勾选作为额外翻页键：",
                "主键盘 + / −",
                "小键盘 + / −",
                "逗号 / 句号",
                "左 / 右方括号：取候选首 / 末字（非翻页）",
                "恢复后需点右下角「确定」才会写入 config.ini",
                "按键绑定",
            ]
        );
    }

    #[test]
    fn keys_page_rows_have_expected_controls_and_keys() {
        let model = build_model(&Settings::defaults(), KEYS_PAGE);
        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();

        let controls: Vec<Option<Control>> = rows.iter().map(|row| row.control.clone()).collect();
        assert_eq!(
            controls,
            vec![
                Some(Control::Toggle),
                Some(Control::Toggle),
                Some(Control::Select),
                Some(Control::Select),
                Some(Control::Select),
                None,
                Some(Control::Toggle),
                Some(Control::Toggle),
                Some(Control::Toggle),
                Some(Control::Toggle),
                None,
                None,
            ]
        );

        assert_eq!(key_row_key(KEYS_HINT_ROW), None, "提示行不绑定键");
        assert_eq!(
            key_row_key(KEYS_RESET_HINT_ROW),
            None,
            "默认值提示行不绑定键"
        );
        assert_eq!(key_row_key(KEYS_RESET_ROW), None, "恢复按钮行不绑定键");
        assert_eq!(key_row_key(KEYS_ROW_COUNT), None, "越界行");

        let expected = [
            Some("key_toggle_ascii_ctrl_space"),
            Some("key_toggle_ascii_shift"),
            Some("key_toggle_fullwidth"),
            Some("key_toggle_punct"),
            Some("key_toggle_traditional"),
            None,
            Some("page_minus_equal"),
            Some("page_numpad"),
            Some("page_comma_period"),
            Some("page_brackets"),
            None,
            None,
        ];
        for (index, key) in expected.iter().enumerate() {
            assert_eq!(key_row_key(index), *key, "第 {index} 行");
        }

        assert_eq!(
            rows[KEYS_RESET_ROW]
                .action
                .as_ref()
                .map(|action| (action.command, action.title.as_str())),
            Some((RESET_KEYS_COMMAND, "恢复按键默认设置"))
        );
    }

    #[test]
    fn keys_page_select_options_encode_expected_values() {
        let model = build_model(&Settings::defaults(), KEYS_PAGE);
        let rows = &model.sections[0].rows;

        let fullwidth = &rows[KEYS_FULLWIDTH_ROW];
        assert_eq!(
            fullwidth
                .options
                .iter()
                .map(|option| (option.title.as_str(), option.value))
                .collect::<Vec<_>>(),
            vec![
                ("无", index_value(KEYS_FULLWIDTH_ROW, 0)),
                ("Shift + 空格", index_value(KEYS_FULLWIDTH_ROW, 1))
            ]
        );
        assert_eq!(
            fullwidth.selected,
            Some(index_value(KEYS_FULLWIDTH_ROW, 1)),
            "默认开启 Shift + 空格"
        );

        let punct = &rows[KEYS_PUNCT_ROW];
        assert_eq!(
            punct
                .options
                .iter()
                .map(|option| (option.title.as_str(), option.value))
                .collect::<Vec<_>>(),
            vec![
                ("无", index_value(KEYS_PUNCT_ROW, 0)),
                ("Ctrl + 句点", index_value(KEYS_PUNCT_ROW, 1))
            ]
        );

        let traditional = &rows[KEYS_TRADITIONAL_ROW];
        assert_eq!(traditional.options.len(), 27, "无 + A..Z 共 27 项");
        assert_eq!(traditional.options[0].title, "无");
        assert_eq!(
            traditional.options[0].value,
            index_value(KEYS_TRADITIONAL_ROW, 0)
        );
        for (offset, code) in (65u8..=90).enumerate() {
            let option = &traditional.options[offset + 1];
            assert_eq!(
                option.title,
                format!("Ctrl + Shift + {}", code as char),
                "第 {offset} 项标题"
            );
            assert_eq!(
                option.value,
                index_value(KEYS_TRADITIONAL_ROW, i32::from(code)),
                "value 必须是 ASCII 码 65..90，不是 1..26"
            );
            assert_eq!(option.value % STRIDE, i32::from(code));
        }
        assert_eq!(
            traditional.selected,
            Some(index_value(KEYS_TRADITIONAL_ROW, 70)),
            "默认 Ctrl+Shift+F"
        );
    }

    #[test]
    fn keys_page_traditional_selection_follows_settings() {
        for (stored, shown) in [(0, 0), (65, 65), (70, 70), (90, 90), (55, 0), (64, 0)] {
            let mut settings = Settings::defaults();
            settings.set_int("key_toggle_traditional", stored).unwrap();
            let model = build_model(&settings, KEYS_PAGE);
            assert_eq!(
                model.sections[0].rows[KEYS_TRADITIONAL_ROW].selected,
                Some(index_value(KEYS_TRADITIONAL_ROW, shown)),
                "存储值 {stored} 应显示为 {shown}"
            );
        }
    }

    #[test]
    fn reset_key_defaults_touches_only_nine_keys() {
        let mut settings = Settings::defaults();
        settings
            .set_bool("key_toggle_ascii_ctrl_space", false)
            .unwrap();
        settings.set_bool("key_toggle_ascii_shift", false).unwrap();
        settings.set_int("key_toggle_fullwidth", 0).unwrap();
        settings.set_int("key_toggle_punct", 0).unwrap();
        settings.set_int("key_toggle_traditional", 0).unwrap();
        settings.set_bool("page_minus_equal", false).unwrap();
        settings.set_bool("page_numpad", true).unwrap();
        settings.set_bool("page_comma_period", true).unwrap();
        settings.set_bool("page_brackets", true).unwrap();
        // 非按键键的用户值，必须原样保留
        settings.set_int("candidate_count", 15).unwrap();
        settings.set_str("font_face", "SimSun").unwrap();
        settings.set_bool("fuzzy", true).unwrap();
        settings.set_str("shuangpin_scheme", "zrm").unwrap();
        let before = settings.clone();

        assert_eq!(reset_key_defaults(&mut settings), 9, "9 个按键键全部变化");

        let defaults = Settings::defaults();
        for key in KEY_BINDING_KEYS {
            assert_eq!(settings.get(key), defaults.get(key), "{key} 应回到默认值");
        }

        let diff: Vec<&str> = KEY_DEFS
            .iter()
            .filter(|def| settings.get(def.key) != before.get(def.key))
            .map(|def| def.key)
            .collect();
        assert_eq!(diff.len(), 9, "只允许 9 个键变化，实际：{diff:?}");
        for key in KEY_BINDING_KEYS {
            assert!(diff.contains(&key), "{key} 应在变化集合里");
        }
    }

    // ── 符号页（37 行，照 BuildSymbolPage）──

    #[test]
    fn symbols_page_has_thirty_seven_static_rows() {
        let model = build_model(&Settings::defaults(), SYMBOLS_PAGE);
        assert_eq!(model.current, SYMBOLS_PAGE);
        assert_eq!(model.sections.len(), 4);
        assert_eq!(model.sections[0].title, "符号输入");
        assert_eq!(model.sections[1].title, "数字模式 v1-v9（QQ 拼音同款）");
        assert_eq!(
            model.sections[2].title,
            "分类码模式（rime/雾凇同款，183 分类全量）"
        );
        assert_eq!(model.sections[3].title, "快捷短码（高频直达）");
        assert_eq!(
            model
                .sections
                .iter()
                .map(|section| section.rows.len())
                .collect::<Vec<_>>(),
            vec![3, 9, 16, 9]
        );
        assert_eq!(row_count(&model), SYMBOLS_ROW_COUNT);
        assert_eq!(SYMBOLS_ROW_COUNT, 37);
    }

    #[test]
    fn symbols_page_rows_bind_no_configuration() {
        let model = build_model(&Settings::defaults(), SYMBOLS_PAGE);
        for section in &model.sections {
            assert!(section.buttons.is_empty(), "{} 不应有按钮", section.title);
            for row in &section.rows {
                assert_eq!(
                    row.control, None,
                    "{} / {} 不应有控件",
                    section.title, row.title
                );
                assert!(
                    row.options.is_empty(),
                    "{} / {} 不应有选项",
                    section.title,
                    row.title
                );
                assert_eq!(
                    row.selected, None,
                    "{} / {} 不应有选中态",
                    section.title, row.title
                );
                assert!(
                    row.action.is_none(),
                    "{} / {} 不应有动作",
                    section.title,
                    row.title
                );
                assert!(
                    row.detail.as_deref().is_some_and(|text| !text.is_empty()),
                    "{} / {} 必须有说明文本",
                    section.title,
                    row.title
                );
            }
        }
    }

    #[test]
    fn symbols_page_text_matches_cpp_tables() {
        let model = build_model(&Settings::defaults(), SYMBOLS_PAGE);

        // 关键行用字面量独立断言（防常量与模型一起写错）
        assert_eq!(model.sections[0].rows[0].title, "入口");
        assert_eq!(
            model.sections[0].rows[0].detail.as_deref(),
            Some("按 v 立即显示常用符号；v+数字/码 直达更多")
        );
        assert_eq!(model.sections[1].rows[0].title, "v1");
        assert_eq!(
            model.sections[1].rows[0].detail.as_deref(),
            Some("序号 ① ⑪ ㉑ · ⑴ ⒈ · ⅰ Ⅰ")
        );
        assert_eq!(
            model.sections[1].rows[8].detail.as_deref(),
            Some("部首笔画 一 丨 ㇀ · ⿰")
        );
        assert_eq!(
            model.sections[2].rows[15].detail.as_deref(),
            Some("星座 ♈ 白羊座")
        );
        assert_eq!(model.sections[3].rows[8].title, "vyinwei/suoyi");
        assert_eq!(model.sections[3].rows[8].detail.as_deref(), Some("∵ ∴"));

        // 全量逐行：模型装配不得漏行/改序
        let expected: Vec<(&str, &str)> = SYMBOLS_INPUT
            .iter()
            .chain(SYMBOLS_DIGITS.iter())
            .chain(SYMBOLS_CODES.iter())
            .chain(SYMBOLS_SHORTCUTS.iter())
            .copied()
            .collect();
        assert_eq!(expected.len(), 37);
        let actual: Vec<(&str, &str)> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .map(|row| (row.title.as_str(), row.detail.as_deref().unwrap_or("")))
            .collect();
        assert_eq!(actual, expected);
    }

    // ── 外观页（16 行：主题 12 + 窗口 4）──

    #[test]
    fn appearance_page_has_sixteen_rows() {
        let model = build_model(&Settings::defaults(), APPEARANCE_PAGE);
        assert_eq!(model.current, APPEARANCE_PAGE);
        assert_eq!(model.sections.len(), 2);
        assert_eq!(model.sections[0].title, "主题");
        assert_eq!(model.sections[1].title, "窗口");
        assert_eq!(
            model.sections[0].rows.len(),
            12,
            "模式 1 + 颜色 10 + 恢复 1"
        );
        assert_eq!(model.sections[1].rows.len(), 4);
        assert_eq!(row_count(&model), APPEARANCE_ROW_COUNT);
        assert_eq!(APPEARANCE_ROW_COUNT, 16);
    }

    #[test]
    fn appearance_color_rows_follow_cpp_order() {
        let model = build_model(&Settings::defaults(), APPEARANCE_PAGE);
        let rows = &model.sections[0].rows;
        assert_eq!(rows[APPEARANCE_THEME_MODE_ROW].title, "主题模式");

        let expected = [
            ("背景", "theme_bg"),
            ("正文", "theme_text"),
            ("序号", "theme_label"),
            ("注释", "theme_comment"),
            ("边框", "theme_border"),
            ("选中背景", "theme_highlight"),
            ("选中文字", "theme_highlight_text"),
            ("选中序号", "theme_highlight_label"),
            ("页码/次要", "theme_dim"),
            ("选中标记", "theme_mark"),
        ];
        assert_eq!(THEME_COLORS.len(), expected.len());
        for (offset, (label, key)) in expected.iter().enumerate() {
            let row = &rows[APPEARANCE_COLOR_FIRST_ROW + offset];
            assert_eq!(row.title, *label, "第 {offset} 个颜色行标签");
            assert_eq!(THEME_COLORS[offset].label, *label);
            assert_eq!(THEME_COLORS[offset].key, *key, "第 {offset} 个颜色键");
        }

        let reset = &rows[APPEARANCE_RESET_THEME_ROW];
        assert_eq!(reset.title, "恢复默认配色");
        assert_eq!(
            reset.action.as_ref().map(|action| action.command),
            Some(RESET_THEME_COMMAND)
        );
    }

    #[test]
    fn dark_theme_matches_schema_and_cpp_defaults() {
        let expected = [
            "#1E1E1E", "#E8E8E8", "#9A9A9A", "#808080", "#333333", "#4C8DFF", "#FFFFFF", "#FFFFFF",
            "#9A9A9A", "#3A3A3A",
        ];
        assert_eq!(DARK_THEME, expected, "深色板 = config_reader.h:37-47");

        let settings = Settings::defaults();
        for (color, value) in THEME_COLORS.iter().zip(expected.iter()) {
            assert_eq!(settings.get_str(color.key), Some(*value), "{}", color.key);
        }
    }

    #[test]
    fn light_theme_matches_cpp() {
        let expected = [
            "#FFFFFF", "#1A1A1A", "#8A8A8A", "#999999", "#E5E5E5", "#0078D4", "#FFFFFF", "#FFFFFF",
            "#9A9A9A", "#E8F0FE",
        ];
        assert_eq!(LIGHT_THEME, expected, "浅色板 = theme.cpp:34-48");
    }

    #[test]
    fn theme_palette_maps_modes() {
        assert_eq!(theme_palette(0), None, "跟随系统不覆盖色板");
        assert_eq!(theme_palette(9), None);
        assert_eq!(theme_palette(1).unwrap(), &DARK_THEME);
        assert_eq!(theme_palette(2).unwrap(), &LIGHT_THEME);
    }

    #[test]
    fn appearance_color_select_lists_official_choices() {
        let model = build_model(&Settings::defaults(), APPEARANCE_PAGE);
        let row = &model.sections[0].rows[APPEARANCE_COLOR_FIRST_ROW];
        assert_eq!(row.control, Some(Control::Select));
        assert_eq!(
            row.options.len(),
            THEME_COLOR_CHOICES.len(),
            "默认值在候选表内，不追加自定义项"
        );
        assert_eq!(row.options[0].title, "#1E1E1E");
        assert_eq!(
            row.selected,
            Some(index_value(APPEARANCE_COLOR_FIRST_ROW, 0))
        );
        assert_eq!(row.detail.as_deref(), Some("当前：#1E1E1E"));

        let mut settings = Settings::defaults();
        settings.set_str("theme_bg", "#123456").unwrap();
        let model = build_model(&settings, APPEARANCE_PAGE);
        let row = &model.sections[0].rows[APPEARANCE_COLOR_FIRST_ROW];
        assert_eq!(
            row.options.len(),
            THEME_COLOR_CHOICES.len() + 1,
            "自定义值追加一项"
        );
        assert_eq!(row.options[THEME_COLOR_CHOICES.len()].title, "当前 #123456");
        assert_eq!(
            row.selected,
            Some(index_value(APPEARANCE_COLOR_FIRST_ROW, THEME_COLOR_CUSTOM))
        );
    }

    #[test]
    fn hex_validation_accepts_and_rejects() {
        use crate::config::keys::normalize_hex_color;
        assert_eq!(normalize_hex_color("#abcdef").as_deref(), Some("#ABCDEF"));
        assert_eq!(normalize_hex_color("abcdef").as_deref(), Some("#ABCDEF"));
        assert_eq!(normalize_hex_color("#xyz"), None);
        assert_eq!(normalize_hex_color("#12345"), None);
        assert_eq!(normalize_hex_color("xyz"), None);
    }

    #[test]
    fn appearance_window_rows_have_cpp_ranges() {
        let model = build_model(&Settings::defaults(), APPEARANCE_PAGE);
        let rows = &model.sections[1].rows;
        let expected = [
            ("窗口圆角", 1, 16, 8),
            ("高亮圆角", 1, 16, 6),
            ("内边距", 0, 20, 10),
            ("候选间距", 0, 40, 12),
        ];
        for (offset, (title, minimum, maximum, current)) in expected.iter().enumerate() {
            let row = &rows[offset];
            assert_eq!(row.title, *title);
            assert_eq!(row.control, Some(Control::Number));
            assert_eq!(row.minimum, Some(*minimum));
            assert_eq!(
                row.options.len(),
                (maximum - minimum + 1) as usize,
                "{title} 选项数"
            );
            assert_eq!(
                row.selected,
                Some(index_value(APPEARANCE_CORNER_ROW + offset, *current)),
                "{title} 当前值"
            );
        }
    }

    // ── 语音页（10 行：8 行 + 2 提示）──

    #[test]
    fn voice_page_has_ten_rows_in_four_sections() {
        let model = build_model(&Settings::defaults(), VOICE_PAGE);
        assert_eq!(model.current, VOICE_PAGE);
        assert_eq!(model.sections.len(), 4);
        assert_eq!(model.sections[0].title, "语音输入");
        assert_eq!(model.sections[1].title, "模型管理");
        assert_eq!(model.sections[2].title, "识别参数");
        assert_eq!(model.sections[3].title, "说明");
        assert_eq!(
            model
                .sections
                .iter()
                .map(|section| section.rows.len())
                .collect::<Vec<_>>(),
            vec![2, 2, 4, 2]
        );
        assert_eq!(row_count(&model), VOICE_ROW_COUNT);
        assert_eq!(VOICE_ROW_COUNT, 10);
    }

    #[test]
    fn voice_rows_match_cpp() {
        let model = build_model(&Settings::defaults(), VOICE_PAGE);
        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();
        assert_eq!(rows.len(), VOICE_ROW_COUNT);

        let expected: [(&str, Option<Control>); 10] = [
            ("启用语音输入（工具栏麦克风按钮）", Some(Control::Toggle)),
            ("引擎状态", None),
            ("模型大小", Some(Control::Select)),
            ("引擎风格", Some(Control::Select)),
            ("识别语言", Some(Control::Select)),
            ("VAD 能量阈值（千分位，20 = 0.020）", Some(Control::Number)),
            ("静音超时（分秒，18 = 1.8 秒）", Some(Control::Number)),
            ("最短语音（分秒，8 = 0.8 秒）", Some(Control::Number)),
            (
                "双路径：检测到泰深 whisper-server 时直连复用；否则需自行下载引擎与模型",
                None,
            ),
            (
                "模型：下载管理（v0.5.5）与 server 自启（v0.5.6）即将上线，当前需手动准备",
                None,
            ),
        ];
        for (index, (title, control)) in expected.iter().enumerate() {
            assert_eq!(rows[index].title, *title, "第 {} 行标题", index + 1);
            assert_eq!(
                rows[index].control.clone(),
                control.clone(),
                "第 {} 行控件",
                index + 1
            );
        }

        assert_eq!(
            rows[VOICE_STATUS_ROW].detail.as_deref(),
            Some("未检测（引擎状态真实探测留后续）")
        );
        assert_eq!(rows[VOICE_HINT_1_ROW].selected, None);
        assert_eq!(rows[VOICE_HINT_2_ROW].selected, None);
    }

    #[test]
    fn voice_model_and_flavor_options() {
        let model = build_model(&Settings::defaults(), VOICE_PAGE);
        let model_row = &model.sections[1].rows[0];
        assert_eq!(model_row.options.len(), 5);
        for (slot, (label, _)) in VOICE_MODELS.iter().enumerate() {
            assert_eq!(
                model_row.options[slot].title, *label,
                "模型第 {slot} 项显示名"
            );
            assert_eq!(
                model_row.options[slot].value,
                index_value(VOICE_MODEL_ROW, slot as i32)
            );
        }
        for (slot, value) in ["tiny", "base", "small", "medium", "large-v3-turbo"]
            .iter()
            .enumerate()
        {
            assert_eq!(table_value(&VOICE_MODELS, slot as i32), Some(*value));
        }
        assert_eq!(
            model_row.selected,
            Some(index_value(VOICE_MODEL_ROW, 4)),
            "默认 large-v3-turbo"
        );

        let flavor_row = &model.sections[1].rows[1];
        assert_eq!(flavor_row.options.len(), 3);
        for (slot, value) in ["cpu", "cuda", "blas"].iter().enumerate() {
            assert_eq!(table_value(&VOICE_FLAVORS, slot as i32), Some(*value));
            assert_eq!(
                flavor_row.options[slot].value,
                index_value(VOICE_FLAVOR_ROW, slot as i32)
            );
        }
        assert_eq!(
            flavor_row.selected,
            Some(index_value(VOICE_FLAVOR_ROW, 0)),
            "默认 cpu"
        );

        // 未知存储值：追加「当前 xxx」并选中
        let mut settings = Settings::defaults();
        settings.set_str("voice_model_size", "xxx").unwrap();
        settings.set_str("voice_engine_flavor", "yyy").unwrap();
        let model = build_model(&settings, VOICE_PAGE);
        let model_row = &model.sections[1].rows[0];
        assert_eq!(model_row.options.len(), 6);
        assert_eq!(model_row.options[5].title, "当前 xxx");
        assert_eq!(
            model_row.selected,
            Some(index_value(VOICE_MODEL_ROW, VOICE_MODELS.len() as i32))
        );
        let flavor_row = &model.sections[1].rows[1];
        assert_eq!(flavor_row.options.len(), 4);
        assert_eq!(flavor_row.options[3].title, "当前 yyy");
        assert_eq!(
            flavor_row.selected,
            Some(index_value(VOICE_FLAVOR_ROW, VOICE_FLAVORS.len() as i32))
        );
    }

    #[test]
    fn voice_language_selection_follows_settings() {
        let model = build_model(&Settings::defaults(), VOICE_PAGE);
        assert_eq!(
            model.sections[2].rows[0].selected,
            Some(index_value(VOICE_LANGUAGE_ROW, 0)),
            "默认 zh"
        );

        let mut settings = Settings::defaults();
        settings.set_str("voice_language", "auto").unwrap();
        let model = build_model(&settings, VOICE_PAGE);
        assert_eq!(
            model.sections[2].rows[0].selected,
            Some(index_value(VOICE_LANGUAGE_ROW, 1)),
            "auto 指向 idx 1"
        );
    }

    #[test]
    fn vad_display_roundtrip_covers_boundaries() {
        for stored in [5, 20, 200] {
            let seconds = vad_threshold_seconds(stored);
            assert_eq!(vad_threshold_stored(seconds), stored, "阈值 {stored} 往返");
        }
        for stored in [5, 18, 50] {
            let seconds = vad_deciseconds_seconds(stored);
            assert_eq!(
                vad_deciseconds_stored(seconds),
                stored,
                "静音 {stored} 往返"
            );
        }
        for stored in [3, 8, 20] {
            let seconds = vad_deciseconds_seconds(stored);
            assert_eq!(
                vad_deciseconds_stored(seconds),
                stored,
                "最短 {stored} 往返"
            );
        }

        assert!((vad_threshold_seconds(20) - 0.020).abs() < 1e-9);
        assert!((vad_threshold_seconds(5) - 0.005).abs() < 1e-9);
        assert!((vad_threshold_seconds(200) - 0.200).abs() < 1e-9);
        assert!((vad_deciseconds_seconds(18) - 1.8).abs() < 1e-9);
        assert!((vad_deciseconds_seconds(8) - 0.8).abs() < 1e-9);

        assert_eq!(vad_threshold_stored(0.005), 5);
        assert_eq!(vad_threshold_stored(0.020), 20);
        assert_eq!(vad_threshold_stored(0.200), 200);
        assert_eq!(vad_deciseconds_stored(0.5), 5);
        assert_eq!(vad_deciseconds_stored(1.8), 18);
        assert_eq!(vad_deciseconds_stored(5.0), 50);
        assert_eq!(vad_deciseconds_stored(0.3), 3);
        assert_eq!(vad_deciseconds_stored(0.8), 8);
        assert_eq!(vad_deciseconds_stored(2.0), 20);
    }

    // ── 高级页（S6-3g）──

    fn app_settings(lists: &[(&'static str, Vec<&str>)]) -> Settings {
        let mut settings = Settings::defaults();
        for (key, items) in lists {
            settings
                .set_list(key, items.iter().map(|item| (*item).to_string()).collect())
                .unwrap();
        }
        settings
    }

    #[test]
    fn advanced_page_row_count_follows_rule_count() {
        for rules in [0usize, 1, 2, 5] {
            let rows: Vec<AppRow> = (0..rules)
                .map(|index| AppRow {
                    name: format!("app{index}.exe"),
                    mode: 1,
                    ..AppRow::default()
                })
                .collect();
            let model = build_model_with_rows(&Settings::defaults(), ADVANCED_PAGE, 0, Some(&rows));
            assert_eq!(
                row_count(&model),
                app_page_row_count(rules),
                "{rules} 条规则的行数"
            );
            assert_eq!(
                app_page_row_count(rules),
                7 + rules * 6,
                "1 提示 + 2 按钮 + 6N + 4 说明"
            );
            assert_eq!(model.sections.len(), 2);
            assert_eq!(
                model.sections[0].rows.len(),
                APP_HEADER_ROWS + rules * APP_COLS
            );
            assert_eq!(model.sections[1].rows.len(), APP_HINT_ROWS);
        }
        let model = build_model(&Settings::defaults(), ADVANCED_PAGE);
        assert_eq!(row_count(&model), 7, "默认无规则 = 7 行");
    }

    #[test]
    fn advanced_rule_rows_match_cpp_columns() {
        let rows = vec![AppRow {
            name: "cmd.exe".to_string(),
            mode: 1,
            inline_mode: 2,
            self_draw: 1,
            vim_on: true,
        }];
        let model = build_model_with_rows(&Settings::defaults(), ADVANCED_PAGE, 0, Some(&rows));
        let section = &model.sections[0];
        assert_eq!(section.rows[0].control, None, "首行是提示");
        assert_eq!(
            section.rows[1].action.as_ref().unwrap().command,
            PICK_PROCESS_COMMAND
        );
        assert_eq!(
            section.rows[2].action.as_ref().unwrap().command,
            ADD_APP_ROW_COMMAND
        );

        let base = APP_HEADER_ROWS;
        let name_row = &section.rows[base + APP_COL_NAME];
        assert!(
            matches!(name_row.control, Some(Control::Editable { .. })),
            "进程名是可编辑文本"
        );
        if let Some(Control::Editable {
            index,
            value,
            placeholder,
        }) = &name_row.control
        {
            assert_eq!(*index, app_row_index(0, APP_COL_NAME));
            assert_eq!(value, "cmd.exe");
            assert!(placeholder.is_some());
        }
        assert_eq!(
            name_row.options.len(),
            APP_PROCESS_CANDIDATES.len(),
            "候选表保留为可选项"
        );
        assert_eq!(name_row.options[0].title, "cmd.exe");
        assert_eq!(name_row.options[0].value, 0, "候选值只作下标");
        assert_eq!(
            section.rows[base + APP_COL_MODE].selected,
            Some(index_value(app_row_index(0, APP_COL_MODE), 1))
        );
        assert_eq!(
            section.rows[base + APP_COL_INLINE].selected,
            Some(index_value(app_row_index(0, APP_COL_INLINE), 2))
        );
        assert_eq!(
            section.rows[base + APP_COL_SELF_DRAW].selected,
            Some(index_value(app_row_index(0, APP_COL_SELF_DRAW), 1))
        );
        let vim_row = &section.rows[base + APP_COL_VIM];
        assert_eq!(vim_row.control, Some(Control::Toggle), "vim 是 Toggle");
        assert_eq!(
            vim_row.selected,
            Some(index_value(app_row_index(0, APP_COL_VIM), 1))
        );
        assert_eq!(
            section.rows[base + APP_COL_DELETE]
                .action
                .as_ref()
                .unwrap()
                .command,
            REMOVE_APP_ROW_BASE
        );
    }

    #[test]
    fn merge_app_rows_reproduces_cpp_priority() {
        let settings = app_settings(&[
            ("app_ascii", vec!["cmd.exe", "code.exe"]),
            ("app_cn", vec!["cmd.exe", "wechat.exe"]),
            ("app_inline", vec!["cmd.exe", "code.exe"]),
            ("app_no_inline", vec!["code.exe", "qq.exe"]),
            ("app_self_draw", vec!["cmd.exe"]),
            ("app_no_self_draw", vec!["cmd.exe", "wechat.exe"]),
            ("app_vim", vec!["code.exe"]),
        ]);
        let rows = merge_app_rows(&settings);
        let find = |name: &str| {
            rows.iter()
                .find(|row| row.name == name)
                .unwrap_or_else(|| panic!("缺少 {name}"))
        };
        assert_eq!(find("cmd.exe").mode, 1, "ascii 优先于 cn");
        assert_eq!(find("wechat.exe").mode, 2, "cn 独有条目");
        assert_eq!(find("code.exe").mode, 1);
        assert_eq!(find("cmd.exe").inline_mode, 1, "inline 优先于 no_inline");
        assert_eq!(find("code.exe").inline_mode, 1);
        assert_eq!(find("qq.exe").inline_mode, 2, "只在 no_inline → 2");
        assert_eq!(
            find("cmd.exe").self_draw,
            1,
            "self_draw 优先于 no_self_draw"
        );
        assert_eq!(find("wechat.exe").self_draw, 2);
        assert!(find("code.exe").vim_on);
        assert!(!find("cmd.exe").vim_on);
        assert_eq!(rows.len(), 4, "cmd.exe / code.exe / wechat.exe / qq.exe");
    }

    #[test]
    fn split_app_rows_writes_seven_lists_and_skips_empty() {
        let rows = vec![
            AppRow {
                name: "CMD.EXE".to_string(),
                mode: 1,
                inline_mode: 1,
                self_draw: 2,
                vim_on: true,
            },
            AppRow {
                name: "code.exe".to_string(),
                mode: 2,
                inline_mode: 2,
                self_draw: 1,
                vim_on: false,
            },
            AppRow {
                name: String::new(),
                mode: 1,
                inline_mode: 1,
                self_draw: 1,
                vim_on: true,
            },
        ];
        let lists = split_app_rows(&rows);
        assert_eq!(lists.ascii, vec!["cmd.exe".to_string()], "大写转小写");
        assert_eq!(lists.cn, vec!["code.exe".to_string()]);
        assert_eq!(lists.inline, vec!["cmd.exe".to_string()]);
        assert_eq!(lists.no_inline, vec!["code.exe".to_string()]);
        assert_eq!(lists.self_draw, vec!["code.exe".to_string()]);
        assert_eq!(lists.no_self_draw, vec!["cmd.exe".to_string()]);
        assert_eq!(lists.vim, vec!["cmd.exe".to_string()]);
        assert_eq!(lists.written, 2, "空名行被跳过");
    }

    #[test]
    fn app_rows_roundtrip_twenty_processes() {
        // 20 个进程名，互不冲突（同一进程不会同时出现在互斥的两列里）。
        let names = [
            "app01.exe",
            "app02.exe",
            "app03.exe",
            "app04.exe",
            "app05.exe",
            "app06.exe",
            "app07.exe",
            "app08.exe",
            "app09.exe",
            "app10.exe",
            "app11.exe",
            "app12.exe",
            "app13.exe",
            "app14.exe",
            "app15.exe",
            "app16.exe",
            "app17.exe",
            "app18.exe",
            "app19.exe",
            "app20.exe",
        ];
        let mut settings = Settings::defaults();
        let mut ascii = Vec::new();
        let mut cn = Vec::new();
        let mut inline = Vec::new();
        let mut no_inline = Vec::new();
        let mut self_draw = Vec::new();
        let mut no_self_draw = Vec::new();
        let mut vim = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let pick = index % 4;
            match pick {
                0 => ascii.push((*name).to_string()),
                1 => cn.push((*name).to_string()),
                2 => ascii.push((*name).to_string()),
                _ => {}
            }
            match index % 3 {
                0 => inline.push((*name).to_string()),
                1 => no_inline.push((*name).to_string()),
                _ => {}
            }
            match index % 2 {
                0 => self_draw.push((*name).to_string()),
                1 => no_self_draw.push((*name).to_string()),
                _ => {}
            }
            if index % 5 == 0 {
                vim.push((*name).to_string());
            }
        }
        settings.set_list("app_ascii", ascii).unwrap();
        settings.set_list("app_cn", cn).unwrap();
        settings.set_list("app_inline", inline).unwrap();
        settings.set_list("app_no_inline", no_inline).unwrap();
        settings.set_list("app_self_draw", self_draw).unwrap();
        settings.set_list("app_no_self_draw", no_self_draw).unwrap();
        settings.set_list("app_vim", vim).unwrap();

        let rows = merge_app_rows(&settings);
        assert_eq!(rows.len(), names.len(), "20 个进程各一行");

        // 第一轮：7 列表 → 行模型 → 7 列表（顺序按行模型，因此与原列表顺序可能不同）。
        let first = split_app_rows(&rows);
        // 第二轮：把第一轮结果写回，再走一遍，两次必须逐项相同（幂等）。
        let mut second_settings = settings.clone();
        second_settings
            .set_list("app_ascii", first.ascii.clone())
            .unwrap();
        second_settings
            .set_list("app_cn", first.cn.clone())
            .unwrap();
        second_settings
            .set_list("app_inline", first.inline.clone())
            .unwrap();
        second_settings
            .set_list("app_no_inline", first.no_inline.clone())
            .unwrap();
        second_settings
            .set_list("app_self_draw", first.self_draw.clone())
            .unwrap();
        second_settings
            .set_list("app_no_self_draw", first.no_self_draw.clone())
            .unwrap();
        second_settings
            .set_list("app_vim", first.vim.clone())
            .unwrap();
        let second = split_app_rows(&merge_app_rows(&second_settings));
        assert_eq!(second, first, "20 个进程名的 7 列表往返逐项相同");
        assert_eq!(first.written, names.len(), "20 条规则全部写入");
    }

    #[test]
    fn advanced_row_edits_map_to_columns() {
        let mut rows = vec![AppRow::default()];
        let name_slot = app_row_index(0, APP_COL_NAME);
        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_NAME, 1),
            Some("app_name")
        );
        assert_eq!(rows[0].name, "cmd.exe", "候选 1 = cmd.exe");
        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_NAME, APP_PROCESS_UNSET),
            Some("app_name")
        );
        assert_eq!(rows[0].name, "", "占位项清空进程名");

        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_MODE, 2),
            Some("app_mode")
        );
        assert_eq!(rows[0].mode, 2);
        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_INLINE, 2),
            Some("app_inline")
        );
        assert_eq!(rows[0].inline_mode, 2);
        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_SELF_DRAW, 1),
            Some("app_self_draw")
        );
        assert_eq!(rows[0].self_draw, 1);
        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_VIM, 1),
            Some("app_vim")
        );
        assert!(rows[0].vim_on);

        assert_eq!(apply_app_row_edit(&mut rows, 0, APP_COL_DELETE, 1), None);
        assert_eq!(apply_app_row_edit(&mut rows, 9, APP_COL_MODE, 1), None);
        assert_eq!(
            apply_app_row_edit(&mut rows, 0, APP_COL_NAME, 99),
            None,
            "越界候选值不改名"
        );
        assert_eq!(decode_app_row(name_slot), Some((0, APP_COL_NAME)));
        assert_eq!(decode_app_row(1), None, "按钮行不是规则行");
    }

    #[test]
    fn write_app_rows_updates_settings_lists() {
        let mut settings = Settings::defaults();
        let rows = vec![AppRow {
            name: "code.exe".to_string(),
            mode: 2,
            inline_mode: 1,
            self_draw: 0,
            vim_on: true,
        }];
        assert_eq!(write_app_rows(&mut settings, &rows), 1);
        assert_eq!(
            settings.get_list("app_cn"),
            Some(["code.exe".to_string()].as_slice())
        );
        assert_eq!(
            settings.get_list("app_inline"),
            Some(["code.exe".to_string()].as_slice())
        );
        assert_eq!(
            settings.get_list("app_vim"),
            Some(["code.exe".to_string()].as_slice())
        );
        assert_eq!(
            settings.get_list("app_ascii"),
            Some([].as_slice()),
            "mode=2 不写 ascii"
        );
        assert_eq!(settings.get_list("app_self_draw"), Some([].as_slice()));
    }

    // ── 可编辑控件（S6-3h）──

    fn editable_of(row: &Row) -> (&usize, &str, Option<&str>) {
        match &row.control {
            Some(Control::Editable {
                index,
                value,
                placeholder,
            }) => (index, value.as_str(), placeholder.as_deref()),
            other => panic!("期望 Editable，实际 {other:?}"),
        }
    }

    #[test]
    fn editable_rows_expose_current_values() {
        // 基础页：字体（无候选）+ 标签格式（3 候选）
        let mut settings = Settings::defaults();
        settings.set_str("font_face", "SimSun").unwrap();
        settings.set_str("label_format", "①").unwrap();
        let model = build_model(&settings, BASIC_PAGE);
        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();
        let (font_index, font_value, font_placeholder) = editable_of(&rows[BASIC_FONT_FACE_ROW]);
        assert_eq!(*font_index, BASIC_FONT_FACE_ROW);
        assert_eq!(font_value, "SimSun");
        assert!(font_placeholder.is_some());
        assert!(rows[BASIC_FONT_FACE_ROW].options.is_empty(), "字体无候选");

        let (label_index, label_value, _) = editable_of(&rows[BASIC_LABEL_PRESET_ROW]);
        assert_eq!(*label_index, BASIC_LABEL_PRESET_ROW);
        assert_eq!(label_value, "①");
        assert_eq!(
            rows[BASIC_LABEL_PRESET_ROW].options.len(),
            LABEL_PRESETS.len(),
            "标签格式保留 3 个候选"
        );

        // 高级页：进程名 Editable + 20 候选
        let app_rows = vec![AppRow {
            name: "mytool.exe".to_string(),
            ..AppRow::default()
        }];
        let model = build_model_with_rows(&Settings::defaults(), ADVANCED_PAGE, 0, Some(&app_rows));
        let name_row = &model.sections[0].rows[APP_HEADER_ROWS + APP_COL_NAME];
        let (name_index, name_value, _) = editable_of(name_row);
        assert_eq!(*name_index, app_row_index(0, APP_COL_NAME));
        assert_eq!(name_value, "mytool.exe");
        assert_eq!(name_row.options.len(), APP_PROCESS_CANDIDATES.len());
    }

    #[test]
    fn keys_page_control_sequence_is_unchanged() {
        let model = build_model(&Settings::defaults(), KEYS_PAGE);
        let controls: Vec<Option<&Control>> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .map(|row| row.control.as_ref())
            .collect();
        let expected: [Option<Control>; 12] = [
            Some(Control::Toggle),
            Some(Control::Toggle),
            Some(Control::Select),
            Some(Control::Select),
            Some(Control::Select),
            None,
            Some(Control::Toggle),
            Some(Control::Toggle),
            Some(Control::Toggle),
            Some(Control::Toggle),
            None,
            None,
        ];
        assert_eq!(controls.len(), 12, "按键页 12 行不变");
        for (index, (actual, expected)) in controls.iter().zip(expected.iter()).enumerate() {
            assert_eq!(*actual, expected.as_ref(), "第 {} 行控件", index + 1);
        }
    }

    // ── 词库页与证书页（S6-3i）──

    #[test]
    fn dict_page_has_fifteen_rows_in_three_sections() {
        let model = build_model(&Settings::defaults(), DICTIONARY_PAGE);
        assert_eq!(model.current, DICTIONARY_PAGE);
        assert_eq!(model.sections.len(), 3);
        assert_eq!(model.sections[0].title, "词库与数据概览");
        assert_eq!(model.sections[1].title, "用户词库管理");
        assert_eq!(model.sections[2].title, "路径配置（高级）");
        assert_eq!(
            model
                .sections
                .iter()
                .map(|section| section.rows.len())
                .collect::<Vec<_>>(),
            vec![7, 4, 4]
        );
        assert_eq!(row_count(&model), DICT_ROW_COUNT);
        assert_eq!(DICT_ROW_COUNT, 15);

        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();
        let expected_titles = [
            "系统词库",
            "扩展词库",
            "用户词库位置",
            "学习数据统计",
            "用户词库与学习数据所在目录",
            "内置词库文件所在目录",
            "重新统计词库条目与学习数据",
            "支持 UTF-8 文本词表导入导出（每行「词条<Tab>拼音<Tab>词频」或「词条 拼音」），导入或清空立即生效。",
            "导出为 UTF-8 文本",
            "从文本词表导入",
            "清空学习记录（不可撤销）",
            "用户词库路径",
            "自定义短语文件",
            "用系统默认程序打开已配置的短语文件",
            "修改「用户词库路径」需点击「确定」保存并重启输入法服务生效；导出/导入/清空即时写入。",
        ];
        for (index, title) in expected_titles.iter().enumerate() {
            assert_eq!(rows[index].title, *title, "第 {} 行标题", index + 1);
        }

        // 概览 4 行只读
        for index in DICT_SYS_ROW..=DICT_STATS_ROW {
            assert_eq!(rows[index].control, None, "第 {} 行只读", index + 1);
            assert!(rows[index].action.is_none());
        }
        assert_eq!(
            rows[DICT_SYS_ROW].detail.as_deref(),
            Some("未检测（P3 接入）")
        );
        assert_eq!(
            rows[DICT_LOCATION_ROW].detail.as_deref(),
            Some("默认 %APPDATA%\\taishen-ime\\user_dict.db")
        );

        // 3 + 3 + 1 = 7 个占位按钮
        let commands: Vec<i32> = rows
            .iter()
            .filter_map(|row| row.action.as_ref().map(|action| action.command))
            .collect();
        assert_eq!(
            commands,
            vec![
                OPEN_USER_DIR_COMMAND,
                OPEN_DICT_DIR_COMMAND,
                REFRESH_DICT_COMMAND,
                EXPORT_DICT_COMMAND,
                IMPORT_DICT_COMMAND,
                CLEAR_DICT_COMMAND,
                OPEN_PHRASE_COMMAND,
            ]
        );
    }

    #[test]
    fn dict_path_rows_are_editable_and_bound() {
        let mut settings = Settings::defaults();
        settings
            .set_str("user_dict_path", "D:\\ime\\user.db")
            .unwrap();
        settings
            .set_str("phrase_path", "D:\\ime\\phrases.txt")
            .unwrap();
        let model = build_model(&settings, DICTIONARY_PAGE);
        let rows: Vec<&Row> = model
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .collect();

        let (user_index, user_value, user_placeholder) = editable_of(&rows[DICT_USER_PATH_ROW]);
        assert_eq!(*user_index, DICT_USER_PATH_ROW, "绑定 user_dict_path 行号");
        assert_eq!(user_value, "D:\\ime\\user.db");
        assert!(
            user_placeholder
                .unwrap_or_default()
                .contains("user_dict.db"),
            "占位提示指向默认路径"
        );

        let (phrase_index, phrase_value, phrase_placeholder) =
            editable_of(&rows[DICT_PHRASE_PATH_ROW]);
        assert_eq!(*phrase_index, DICT_PHRASE_PATH_ROW, "绑定 phrase_path 行号");
        assert_eq!(phrase_value, "D:\\ime\\phrases.txt");
        assert!(phrase_placeholder.unwrap_or_default().contains("code=text"));
    }

    #[test]
    fn cert_page_has_nine_rows_in_one_section() {
        let model = build_model(&Settings::defaults(), SECURITY_PAGE);
        assert_eq!(model.current, SECURITY_PAGE);
        assert_eq!(model.sections.len(), 1);
        assert_eq!(
            model.sections[0].title,
            "开发版签名证书（任务栏搜索 / 管理员窗口支持）"
        );
        assert_eq!(row_count(&model), CERT_ROW_COUNT);
        assert_eq!(CERT_ROW_COUNT, 9);

        let rows = &model.sections[0].rows;
        assert_eq!(rows[CERT_STATUS_ROW].title, "状态");
        assert_eq!(
            rows[CERT_STATUS_ROW].detail.as_deref(),
            Some("未检测（P3 接入）")
        );
        assert!(rows[1].title.contains("uiAccess"));
        assert!(rows[2].title.contains("CN=Taishen IME Dev"));
        assert!(rows[3].title.contains("SHA-256"));
        assert!(rows[4].title.contains("脚本位置"));
        assert_eq!(
            rows[CERT_IMPORT_ROW].action.as_ref().unwrap().command,
            IMPORT_CERT_COMMAND
        );
        assert_eq!(
            rows[CERT_IMPORT_ROW].action.as_ref().unwrap().title,
            "一键导入证书"
        );
        assert_eq!(
            rows[CERT_OPEN_TOOLS_ROW].action.as_ref().unwrap().command,
            OPEN_TOOLS_COMMAND
        );
        assert_eq!(
            rows[CERT_REFRESH_ROW].action.as_ref().unwrap().command,
            REFRESH_CERT_COMMAND
        );
        assert!(
            rows[CERT_FOOTNOTE_ROW]
                .title
                .contains("enable-uiaccess.ps1")
        );
    }
}
