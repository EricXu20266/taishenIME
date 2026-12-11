//! 模型装配：九页导航 + 模糊音页（P1-4 可保存）。
//!
//! 数据来源是 P1-2 的 [`crate::config::Settings`]。本模块是纯函数层：
//! 不读文件、不写 `config.ini`、不碰窗口，便于单元测试。
//!
//! 九页导航与 macOS `settings_model.rs` 的 `PAGES` 一致；模糊音在「输入」页，
//! 与 macOS 的 `input` 页结构对齐（总开关 + 9 组独立开关）。
//!
//! # 交互编码
//!
//! `Row::options` 的 `value` 沿用 macOS 的 `index * STRIDE + 状态` 约定：
//! 视图把 `value` 原样回传 `dispatch(PREFERENCE, value)`，模型据此反解出
//! 「第几行 + 开/关」，不需要视图额外传控件标识。

use crate::config::Settings;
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

/// 模糊音所在页（「输入」）。
pub const FUZZY_PAGE: usize = 1;

/// 控件动作编码步长（与 macOS `settings_model.rs` 的 `STRIDE` 一致）。
pub const STRIDE: i32 = 256;

/// 底部「保存」按钮命令号（`dispatch(COMMAND, SAVE_COMMAND)`）。
pub const SAVE_COMMAND: i32 = 1;

/// 模糊音第 `index` 行的 schema 键：0 = 总开关，1..=9 = 9 组分项。
pub fn fuzzy_row_key(index: usize) -> Option<&'static str> {
    match index {
        0 => Some("fuzzy"),
        1..=9 => FUZZY_GROUPS.get(index - 1).map(|group| group.key),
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

/// 装配完整模型。`current` 超出范围时夹到首页。
pub fn build_model(settings: &Settings, current: usize) -> Model {
    let current = current.min(PAGES.len() - 1);
    Model {
        generation: 1,
        pages: PAGES.iter().map(|page| (*page).to_string()).collect(),
        navigation_title: "设置".to_string(),
        current,
        sections: sections_for(current, settings),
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

/// 某一页的 section 列表。P1-4 只有模糊音页有内容。
pub fn sections_for(page: usize, settings: &Settings) -> Vec<Section> {
    if page == FUZZY_PAGE {
        vec![fuzzy_section(settings)]
    } else {
        vec![Section {
            title: PAGES.get(page).copied().unwrap_or_default().to_string(),
            note: Some("本页在 P2 实现".to_string()),
            rows: Vec::new(),
            buttons: Vec::new(),
        }]
    }
}

/// 当前页的语义标识（启动日志 `current=` 用）。
pub fn current_section_id(page: usize) -> &'static str {
    if page == FUZZY_PAGE {
        "fuzzy"
    } else {
        PAGE_IDS.get(page).copied().unwrap_or("basic")
    }
}

/// 模糊音分项开关数（总开关不计入，与任务单 `switches=9` 的口径一致）。
pub fn fuzzy_group_count() -> usize {
    FUZZY_GROUPS.len()
}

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

/// 把控件回传值反解为 `(行号, 是否开)`。
pub fn decode_preference(action: i32) -> Option<(usize, bool)> {
    if action < 0 {
        return None;
    }
    let index = (action / STRIDE) as usize;
    let on = action % STRIDE != 0;
    Some((index, on))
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
        let idle = rows
            .iter()
            .skip(1)
            .zip(FUZZY_GROUPS.iter())
            .filter(|(row, group)| {
                !toggle_on(row) && !settings.get_bool(group.key).unwrap_or(false)
            })
            .count();
        assert_eq!(idle, 6, "6 组保持关闭");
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
    fn preference_action_roundtrips_to_row_and_key() {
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
            assert_eq!(on, (index, true), "{key} 开");
            let off = decode_preference(index as i32 * STRIDE).unwrap();
            assert_eq!(off, (index, false), "{key} 关");
            assert_eq!(fuzzy_row_key(index), Some(*key), "{key} 行号映射");
        }
        assert_eq!(fuzzy_row_key(10), None);
    }

    #[test]
    fn footer_has_save_action() {
        let model = build_model(&Settings::defaults(), FUZZY_PAGE);
        assert_eq!(model.footer.len(), 1);
        assert_eq!(model.footer[0].title, "保存");
        assert_eq!(model.footer[0].command, SAVE_COMMAND);
        assert!(model.footer[0].enabled && model.footer[0].primary);
    }

    #[test]
    fn other_pages_are_placeholders_with_note() {
        for page in 0..PAGES.len() {
            if page == FUZZY_PAGE {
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
