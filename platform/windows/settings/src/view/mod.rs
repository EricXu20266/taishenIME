//! 设置窗渲器（九页导航 + 当前页表单）。
//!
//! # 来源与改动（P1-3）
//!
//! 复制自 `platform/macos/nsh/src/settings_view.rs`（440 行，DESIGN.md §6.1
//! 标注零平台耦合）。实际改动只有以下 5 处，渲染逻辑与数据结构字段逐字保留：
//!
//! 1. 新增本模块文档注释（来源、改动、原因）。
//! 2. 删 `use serde::{Deserialize, Serialize};` 与全部 `#[derive(..., Deserialize,
//!    Serialize)]` / `#[serde(...)]`——Windows crate 未直接依赖 serde（本包不改
//!    `Cargo.toml`），且 P1-3 的 `Model` 只在进程内用 Signal 传递、不走 host JSON。
//!    字段名、类型、顺序与默认值不变。
//! 3. `use crate::{dispatch, surface_colors::{...}}` 改为
//!    `use crate::model::dispatch` + `use crate::view::colors::{...}`。
//! 4. `crate::surface_model::<Model>()`（macOS host 事件桥）改为
//!    `crate::model::surface_model()`（Windows 进程内 Signal，见 `model::runtime`）。
//! 5. 可见性 `pub(crate)` → `pub`，供 `model::pages` 装配与集成测试断言；
//!    `SettingsUi` 由 `main.rs` 直接挂载。
//!
//! 数据结构 `Model` / `Section` / `Row` / `Control` / `OptionValue` / `Action`
//! 是跨平台契约，字段与形状未改。

use nsh_base::{SelectEntry, SelectItem, button, input, number_input, select, switch};
use nsh_core::{
    element::{AdaptiveColor, AnyElement, FontWeight, View},
    prelude::*,
};

pub mod colors;

use crate::{
    model::dispatch,
    view::colors::{ACCENT, BACKGROUND, BORDER, FOREGROUND, HOVER, MUTED},
};

const CANVAS: AdaptiveColor = AdaptiveColor::rgb(0xf5f6f8, 0x17181c);
const SIDEBAR: AdaptiveColor = AdaptiveColor::rgb(0xebeef2, 0x202126);
const SELECTED: AdaptiveColor = AdaptiveColor::rgb(0xe4effc, 0x25394e);
const ACTIVE_TEXT: AdaptiveColor = AdaptiveColor::rgb(0x164c83, 0xb6d9ff);
const TRACK_OFF: AdaptiveColor = AdaptiveColor::rgb(0x858d98, 0x636d79);
const DESTRUCTIVE: AdaptiveColor = AdaptiveColor::rgb(0xb42331, 0xff989e);
const WHITE: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0xffffff);

/// 控件种类（跨平台契约，值语义与 macOS 一致）。
pub const PREFERENCE: i32 = 6;
pub const PAGE: i32 = 7;
pub const COMMAND: i32 = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub generation: u64,
    pub pages: Vec<String>,
    pub navigation_title: String,
    pub current: usize,
    pub sections: Vec<Section>,
    pub footer: Vec<Action>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Section {
    pub title: String,
    pub note: Option<String>,
    pub rows: Vec<Row>,
    pub buttons: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Number,
    Select,
    Toggle,
    /// 可编辑文本（自由输入）。
    ///
    /// `index` 是行号，提交时随 `dispatch_text(generation, index, text)` 回传；
    /// `value` 是当前文本；`placeholder` 是空值提示。若 `Row::options` 非空，
    /// 右侧再渲染一个候选下拉（选中即把候选标题写进输入框并提交）。
    ///
    /// `options` 的 `value` 在这里只作候选下标（不参与 PREFERENCE 编码）。
    Editable {
        index: usize,
        value: String,
        placeholder: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub title: String,
    pub detail: Option<String>,
    pub control: Option<Control>,
    pub options: Vec<OptionValue>,
    pub selected: Option<i32>,
    pub action: Option<Action>,
    pub minimum: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionValue {
    pub title: String,
    pub value: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub title: String,
    pub command: i32,
    pub enabled: bool,
    pub primary: bool,
    pub destructive: bool,
}

#[component]
pub fn SettingsUi() -> impl IntoElement {
    let model = crate::model::surface_model();
    dynamic(move || settings_view(&model.get()))
}

pub fn settings_view(model: &Model) -> View {
    let generation = model.generation;
    let mut sidebar = view()
        .w(px(166.0))
        .flex_shrink(0.0)
        .px(px(12.0))
        .py(px(22.0))
        .gap(px(5.0))
        .bg(SIDEBAR)
        .border_r_1()
        .border_color(BORDER)
        .child(
            view()
                .px(px(10.0))
                .pb(px(14.0))
                .child(heading(&model.navigation_title, 14.0)),
        );
    for (index, page) in model.pages.iter().enumerate() {
        let selected = index == model.current;
        let item = button()
            .selected(selected)
            .h(px(35.0))
            .px(px(10.0))
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(if selected { BORDER } else { SIDEBAR })
            .bg(if selected { SELECTED } else { SIDEBAR })
            .hover(|style| style.bg(HOVER))
            .focus_visible(|style| style.border_color(ACCENT))
            .on_press(move || dispatch(generation, PAGE, index as i32))
            .child(
                view()
                    .w(px(3.0))
                    .h(px(14.0))
                    .rounded(px(2.0))
                    .when(selected, |indicator| indicator.bg(ACCENT)),
            )
            .child(
                text(page.clone())
                    .text_color(if selected { ACTIVE_TEXT } else { FOREGROUND })
                    .text_size(px(14.0)),
            );
        sidebar = sidebar.child(item);
    }

    let mut content = view().w_full().p(px(24.0)).gap(px(18.0));
    if let Some(title) = model.pages.get(model.current) {
        content = content.child(heading(title, 27.0));
    }
    for section in &model.sections {
        content = content.child(section_view(section, generation));
    }

    let mut footer = view()
        .min_h(px(58.0))
        .flex_shrink(0.0)
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(18.0))
        .py(px(8.0))
        .border_t_1()
        .border_color(BORDER)
        .bg(BACKGROUND)
        .child(
            view().flex_1().min_w(px(0.0)).child(
                text(model.status.clone().unwrap_or_default())
                    .text_color(FOREGROUND)
                    .text_size(px(13.0)),
            ),
        );
    for action in &model.footer {
        footer = footer.child(action_button(action, generation));
    }

    view()
        .w_full()
        .h_full()
        .bg(CANVAS)
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(sidebar)
                .child(
                    scroll()
                        .key(model.current.to_string())
                        .flex_1()
                        .min_w(px(0.0))
                        .child(content),
                ),
        )
        .child(footer)
}

fn heading(title: &str, size: f32) -> impl IntoElement {
    text(title.to_owned())
        .text_color(FOREGROUND)
        .text_size(px(size))
        .font_weight(FontWeight::SEMIBOLD)
}

fn section_view(section: &Section, generation: u64) -> View {
    let mut card = view()
        .w_full()
        .px(px(14.0))
        .bg(BACKGROUND)
        .rounded(px(9.0))
        .border_1()
        .border_color(BORDER);
    if !section.buttons.is_empty() {
        let mut actions = view().flex_row().flex_wrap().gap(px(8.0)).py(px(10.0));
        for action in &section.buttons {
            actions = actions.child(action_button(action, generation));
        }
        card = card.child(actions);
    }
    for (index, row) in section.rows.iter().enumerate() {
        let mut line = view()
            .min_h(px(48.0))
            .py(px(8.0))
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .when(index > 0 || !section.buttons.is_empty(), |line| {
                line.border_t_1().border_color(BORDER)
            });
        let mut label = view().flex_1().min_w(px(0.0)).gap(px(3.0)).child(
            text(row.title.clone())
                .text_color(FOREGROUND)
                .text_size(px(14.0)),
        );
        if let Some(detail) = &row.detail {
            label = label.child(text(detail.clone()).text_color(MUTED).text_size(px(13.0)));
        }
        line = line.child(label);
        if let Some(control) = &row.control {
            line = line.child(preference_control(
                row,
                control,
                row.selected.unwrap_or(0),
                generation,
            ));
        }
        if let Some(action) = &row.action {
            line = line.child(action_button(action, generation));
        }
        card = card.child(line);
    }
    let mut section_view = view()
        .w_full()
        .gap(px(7.0))
        .child(heading(&section.title, 15.0));
    if let Some(note) = &section.note {
        section_view = section_view.child(text(note.clone()).text_color(MUTED).text_size(px(13.0)));
    }
    section_view.child(card)
}

fn preference_control(row: &Row, control: &Control, selected: i32, generation: u64) -> AnyElement {
    match control {
        Control::Number => count_control(row, selected, generation),
        Control::Select => select_control(row, selected, generation),
        Control::Editable {
            index,
            value,
            placeholder,
        } => editable_control(row, *index, value, placeholder.as_deref(), generation),
        Control::Toggle => {
            let off = row.options[0].value;
            let on = row.options[1].value;
            let checked = signal(selected == on);
            switch()
                .checked(move || checked.get())
                .accessibility_label(row.title.clone())
                .rounded(px(11.0))
                .focus_visible(|style| {
                    style
                        .outline(px(2.0))
                        .outline_color(ACCENT)
                        .outline_offset(px(2.0))
                })
                .track_style(|style| {
                    style
                        .w(px(36.0))
                        .h(px(21.0))
                        .rounded(px(11.0))
                        .p(px(3.0))
                        .bg(TRACK_OFF)
                        .checked(|style| style.bg(ACCENT))
                })
                .thumb_style(|style| {
                    style
                        .size(px(15.0))
                        .rounded(px(8.0))
                        .bg(WHITE)
                        .checked(|style| style.translate_x(px(15.0)))
                })
                .on_change(move |next: &bool| {
                    checked.set(*next);
                    dispatch(generation, PREFERENCE, if *next { on } else { off });
                })
                .into_element()
        }
    }
}

/// 可编辑文本控件：受控输入框；`Row::options` 非空时右侧追加候选下拉。
///
/// 输入过程中只更新本地 signal（保持光标稳定），失焦 / 回车时经
/// `dispatch_text(generation, index, text)` 提交到模型；选中候选则立即提交。
fn editable_control(
    row: &Row,
    index: usize,
    value: &str,
    placeholder: Option<&str>,
    generation: u64,
) -> AnyElement {
    let draft = signal(value.to_string());
    let commit = move |next: &str| crate::model::dispatch_text(generation, index, next);
    let blur_text = draft.clone();
    let mut wrapper = view().flex_row().items_center().gap(px(6.0));
    wrapper = wrapper.child(
        input()
            .value(move || draft.get())
            .placeholder(placeholder.unwrap_or_default().to_string())
            .w(px(168.0))
            .h(px(32.0))
            .px(px(9.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(BORDER)
            .bg(BACKGROUND)
            .text_size(px(13.0))
            .text_color(FOREGROUND)
            .on_change(move |next: &str| draft.set(next.to_string()))
            .on_submit(move |next: &str| commit(next))
            .on_blur(move || commit(&blur_text.get_untracked()))
            .into_element(),
    );
    if !row.options.is_empty() {
        let options = row.options.clone();
        let chosen = draft.clone();
        wrapper = wrapper.child(
            select()
                .items(
                    options
                        .iter()
                        .map(|option| {
                            SelectItem::new(option.value.to_string(), option.title.clone())
                        })
                        .collect::<Vec<_>>(),
                )
                .value(move || None::<SharedString>)
                .accessibility_label(format!("{}候选", row.title))
                .cover(false)
                .offset(px(4.0))
                .trigger(
                    view()
                        .w(px(28.0))
                        .h(px(32.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(BORDER)
                        .bg(BACKGROUND)
                        .hover(|style| style.bg(HOVER))
                        .focus_visible(|style| style.border_color(ACCENT))
                        .child(text("⌄").text_size(px(14.0)).text_color(MUTED)),
                )
                .popup_style(|style| {
                    style
                        .bg(BACKGROUND)
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(BORDER)
                        .shadow_md()
                })
                .list_style(|style| style.p(px(4.0)))
                .item_class("group focus:bg-blue-500/15 selected:font-semibold")
                .item_style(|style| {
                    style
                        .min_h(px(30.0))
                        .px(px(8.0))
                        .justify_center()
                        .rounded(px(4.0))
                        .text_color(FOREGROUND)
                        .text_size(px(13.0))
                })
                .on_change(move |next: &Option<SharedString>| {
                    let Some(slot) = next.as_ref().and_then(|item| item.parse::<i32>().ok()) else {
                        return;
                    };
                    let Some(option) = options.iter().find(|option| option.value == slot) else {
                        return;
                    };
                    chosen.set(option.title.clone());
                    crate::model::dispatch_text(generation, index, &option.title);
                })
                .into_element(),
        );
    }
    wrapper.into_element()
}

fn count_control(row: &Row, selected: i32, generation: u64) -> AnyElement {
    let minimum = row.minimum.unwrap_or(1);
    let base = row.options[0].value - minimum;
    let maximum = minimum + row.options.len() as i32 - 1;
    let accepted = signal(selected - base);
    let value = signal(Some(f64::from(selected - base)));
    let normalize = move || value.set(Some(f64::from(accepted.get_untracked())));
    let step_style = |style: nsh_core::element::StyleRefinement| {
        style
            .w(px(28.0))
            .h(px(30.0))
            .items_center()
            .justify_center()
    };
    number_input()
        .value(move || value.get())
        .min(Some(f64::from(minimum)))
        .max(Some(f64::from(maximum)))
        .accessibility_label(row.title.clone())
        .flex_row()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(BORDER)
        .bg(BACKGROUND)
        .input_style(|style| {
            style
                .w(px(43.0))
                .h(px(30.0))
                .text_center()
                .text_color(FOREGROUND)
                .text_size(px(14.0))
                .border_l_1()
                .border_r_1()
                .border_color(BORDER)
        })
        .input_class("focus:border-blue-500")
        .decrement_button(text("−").text_color(FOREGROUND).text_size(px(15.0)))
        .increment_button(text("+").text_color(FOREGROUND).text_size(px(15.0)))
        .decrement_button_style(step_style)
        .increment_button_style(step_style)
        .decrement_button_class("hover:bg-blue-500/10 disabled:opacity-35")
        .increment_button_class("hover:bg-blue-500/10 disabled:opacity-35")
        .on_change(move |next: &Option<f64>| {
            value.set(*next);
            if let Some(next) = next {
                let count = (*next as i32).clamp(minimum, maximum);
                if count != accepted.get_untracked() {
                    accepted.set(count);
                    dispatch(generation, PREFERENCE, base + count);
                }
            }
        })
        .on_blur(normalize)
        .on_submit(move |_: &Option<f64>| normalize())
        .into_element()
}

fn select_control(row: &Row, selected: i32, generation: u64) -> AnyElement {
    let value = signal(selected);
    let options = row.options.clone();
    let items = options
        .iter()
        .map(|option| SelectItem::new(option.value.to_string(), option.title.clone()))
        .collect::<Vec<_>>();
    select()
        .items(items)
        .value(move || Some(SharedString::from(value.get().to_string())))
        .accessibility_label(row.title.clone())
        .cover(false)
        .offset(px(4.0))
        .trigger(
            view()
                .w(px(168.0))
                .h(px(32.0))
                .px(px(9.0))
                .flex_row()
                .items_center()
                .justify_between()
                .rounded(px(6.0))
                .border_1()
                .border_color(BORDER)
                .bg(BACKGROUND)
                .hover(|style| style.bg(HOVER))
                .focus_visible(|style| style.border_color(ACCENT))
                .child(
                    text(move || {
                        let selected = value.get();
                        options
                            .iter()
                            .find(|option| option.value == selected)
                            .map(|option| option.title.clone())
                            .unwrap_or_default()
                    })
                    .text_size(px(13.0))
                    .text_color(FOREGROUND)
                    .truncate(),
                )
                .child(text("⌄").text_size(px(14.0)).text_color(MUTED)),
        )
        .popup_style(|style| {
            style
                .bg(BACKGROUND)
                .rounded(px(7.0))
                .border_1()
                .border_color(BORDER)
                .shadow_md()
        })
        .list_style(|style| style.p(px(4.0)))
        .item_class("group focus:bg-blue-500/15 selected:font-semibold")
        .item_style(|style| {
            style
                .min_h(px(30.0))
                .px(px(8.0))
                .justify_center()
                .rounded(px(4.0))
                .text_color(FOREGROUND)
                .text_size(px(13.0))
        })
        .render_item(|entry: &SelectEntry| {
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(text(entry.title.clone()).truncate())
                .child(
                    text("✓")
                        .app_class("opacity-0 group-selected:opacity-100")
                        .accessibility_elements_hidden(true)
                        .text_color(ACTIVE_TEXT),
                )
        })
        .on_change(move |next: &Option<SharedString>| {
            if let Some(next) = next.as_ref().and_then(|item| item.parse::<i32>().ok()) {
                value.set(next);
                dispatch(generation, PREFERENCE, next);
            }
        })
        .into_element()
}

fn action_button(action: &Action, generation: u64) -> impl IntoElement {
    let command = action.command;
    let color = match (action.enabled, action.primary, action.destructive) {
        (false, _, _) => MUTED,
        (_, true, _) => WHITE,
        (_, _, true) => DESTRUCTIVE,
        _ => FOREGROUND,
    };
    button()
        .disabled(!action.enabled)
        .h(px(32.0))
        .flex_shrink(0.0)
        .px(px(11.0))
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(if action.primary { ACCENT } else { BORDER })
        .bg(if action.primary { ACCENT } else { BACKGROUND })
        .when(!action.primary, |item| item.hover(|style| style.bg(HOVER)))
        .focus_visible(|style| {
            style
                .outline(px(2.0))
                .outline_color(ACCENT)
                .outline_offset(px(2.0))
        })
        .on_press(move || dispatch(generation, COMMAND, command))
        .child(
            text(action.title.clone())
                .text_color(color)
                .text_size(px(13.0)),
        )
}
