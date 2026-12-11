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
    let current = current.min(PAGES.len() - 1);
    Model {
        generation: 1,
        pages: PAGES.iter().map(|page| (*page).to_string()).collect(),
        navigation_title: "设置".to_string(),
        current,
        sections: sections_for_with_preset(current, settings, preset),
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
    match page {
        BASIC_PAGE => basic_sections(settings, preset),
        FUZZY_PAGE => vec![fuzzy_section(settings)],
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
    let defaults = Settings::defaults();
    for def in KEY_DEFS
        .iter()
        .filter(|def| def.key.starts_with("key_") || def.key.starts_with("page_"))
    {
        if let Some(value) = defaults.get(def.key) {
            let _ = settings.set_value(def.key, value.clone());
        }
    }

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
    let label_index = label_preset_index(settings.get_str("label_format").unwrap_or_default());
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
            detail: Some(format!(
                "当前：{}",
                settings.get_str("font_face").unwrap_or_default()
            )),
            control: None,
            options: Vec::new(),
            selected: None,
            action: Some(Action {
                title: "编辑".to_string(),
                command: EDIT_FONT_COMMAND,
                enabled: true,
                primary: false,
                destructive: false,
            }),
            minimum: None,
        },
        Row {
            title: "候选标签格式".to_string(),
            detail: Some("序号样式预设".to_string()),
            control: Some(Control::Select),
            options: LABEL_PRESETS
                .iter()
                .enumerate()
                .map(|(preset, (title, _))| OptionValue {
                    title: (*title).to_string(),
                    value: index_value(BASIC_LABEL_PRESET_ROW, preset as i32),
                })
                .collect(),
            selected: Some(index_value(BASIC_LABEL_PRESET_ROW, label_index as i32)),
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
            action: Some(Action {
                title: "编辑".to_string(),
                command: EDIT_LABEL_COMMAND,
                enabled: true,
                primary: false,
                destructive: false,
            }),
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

fn fuzzy_section(settings: &Settings) -> Section {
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
    Section {
        title: "模糊音".to_string(),
        note: Some("勾选后点「保存」，server 在 2 秒内热加载生效".to_string()),
        rows,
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
        assert_eq!(
            rows[BASIC_FONT_FACE_ROW].detail.as_deref(),
            Some("当前：Microsoft YaHei")
        );
        assert_eq!(
            rows[BASIC_LABEL_PRESET_ROW].selected,
            Some(index_value(BASIC_LABEL_PRESET_ROW, 0))
        );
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
        assert_eq!(model.sections.len(), 1);

        let section = &model.sections[0];
        assert_eq!(section.title, "模糊音");
        assert_eq!(section.rows.len(), 10, "总开关 1 + 分项 9");
        assert_eq!(toggle_row_count(&model), 10);
        assert_eq!(fuzzy_group_count(), 9);

        assert_eq!(section.rows[0].title, "模糊音总开关");
        let labels: Vec<&str> = section.rows[1..]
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
        for (index, row) in model.sections[0].rows.iter().enumerate() {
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
            if page == BASIC_PAGE || page == FUZZY_PAGE {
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
    fn section_id_reports_fuzzy_for_input_page() {
        assert_eq!(current_section_id(FUZZY_PAGE), "fuzzy");
        assert_eq!(current_section_id(0), "basic");
        assert_eq!(current_section_id(PAGES.len() - 1), "dictionary");
    }
}
