use nsh_core::{
    AccessibilityRole,
    element::{AdaptiveColor, View},
    prelude::*,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::{
    dispatch,
    surface_colors::{ACCENT, BACKGROUND, BORDER, FOREGROUND, HOVER, MUTED},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cell {
    pub index: i32,
    pub text: String,
    pub number: String,
    pub width: f32,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Model {
    pub generation: u64,
    #[serde(default)]
    pub preedit: String,
    #[serde(default)]
    pub rows: Vec<Vec<Cell>>,
    #[serde(default)]
    pub page: i32,
    pub total_pages: i32,
    #[serde(default)]
    pub expanded: bool,
    #[serde(default)]
    pub vertical: bool,
    pub page_footer: bool,
    pub controls: PageControls,
    #[serde(default)]
    pub menu: Option<CandidateMenu>,
    pub labels: CandidateLabels,
    pub style: CandidateStyle,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageControls {
    pub page_label: String,
    pub page_label_width: f32,
    pub button_width: f32,
    pub shows_drawer: bool,
    pub gap: f32,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateStyle {
    pub font: Option<String>,
    pub font_size: f32,
    pub row_height: f32,
    pub corner: f32,
    pub highlight_corner: f32,
    pub padding: f32,
    pub spacing: f32,
    pub colors: HashMap<String, u32>,
}

impl CandidateStyle {
    fn color(&self, role: &str, default: AdaptiveColor) -> AdaptiveColor {
        self.colors
            .get(role)
            .map_or(default, |color| rgb(*color).into())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateLabels {
    pub pin: String,
    pub unpin: String,
    pub demote: String,
    pub restore: String,
    pub close: String,
    pub previous_page: String,
    pub next_page: String,
    pub open_drawer: String,
    pub close_drawer: String,
    pub close_actions: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateMenu {
    pub(crate) index: i32,
    pub(crate) pinned: bool,
    pub(crate) demoted: bool,
}

#[component]
pub(crate) fn CandidateUi() -> impl IntoElement {
    let model = crate::surface_model::<Model>();
    dynamic(move || candidate_card(&model.get()))
}

fn candidate_card(model: &Model) -> View {
    let appearance = &model.style;
    let controls = || page_controls(model);
    let mut card = view()
        .w_full()
        .h_full()
        .rounded(px(appearance.corner))
        .border_1()
        .border_color(appearance.color("border", BORDER))
        .bg(appearance.color("background", BACKGROUND))
        .p(px(appearance.padding));
    if !model.preedit.is_empty() {
        card = card.child(
            text(model.preedit.clone())
                .h(px(23.0))
                .px(px(6.0))
                .text_size(px(13.0))
                .text_color(appearance.color("comment", MUTED))
                .truncate(),
        );
    }
    for (row_index, row) in model.rows.iter().enumerate() {
        let mut strip = view()
            .h(px(appearance.row_height))
            .gap(px(appearance.spacing))
            .when(model.vertical && row_index > 0, |strip| {
                strip.mt(px(appearance.spacing))
            })
            .flex_row()
            .items_center();
        for cell in row {
            let index = cell.index;
            let generation = model.generation;
            let color = if cell.selected {
                appearance.color("selectedText", rgb(0xffffff).into())
            } else {
                appearance.color("text", FOREGROUND)
            };
            let mut item = view()
                .w(px(cell.width))
                .h(px(appearance.row_height - 2.0))
                .flex_shrink(0.0)
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(7.0))
                .rounded(px(appearance.highlight_corner))
                .role(AccessibilityRole::Button)
                .label(format!("{} {}", cell.number, cell.text))
                .on_press(move || dispatch(generation, 0, index))
                .on_context_menu(move |_: &nsh_core::ContextMenuEvent| {
                    dispatch(generation, 3, index);
                });
            item = if cell.selected {
                item.bg(appearance.color("selection", ACCENT))
            } else {
                item.hover(|style| style.bg(HOVER))
            };
            if cell.selected {
                item = item.child(
                    view()
                        .w(px(2.0))
                        .h(px(appearance.font_size))
                        .rounded(px(1.0))
                        .bg(appearance.color("mark", rgb(0xffffff).into())),
                );
            }
            if !cell.number.is_empty() {
                item = item.child(
                    text(cell.number.clone())
                        .flex_shrink(0.0)
                        .text_size(px((appearance.font_size - 5.0).max(11.0)))
                        .text_color(if cell.selected {
                            appearance.color("selectedNumber", color)
                        } else {
                            appearance.color("number", MUTED)
                        }),
                );
            }
            let mut word = text(cell.text.clone())
                .text_size(px(appearance.font_size))
                .text_color(color)
                .truncate();
            if let Some(font) = &appearance.font {
                word = word.font_family(font.clone());
            }
            strip = strip.child(item.child(word));
        }
        if row_index == 0
            && !model.page_footer
            && (!model.controls.page_label.is_empty() || model.controls.shows_drawer)
        {
            strip = view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(model.controls.gap))
                .child(strip)
                .child(controls());
        }
        card = card.child(strip);
    }
    if model.page_footer && !model.rows.is_empty() {
        card = card.child(view().w_full().flex_row().justify_end().child(controls()));
    }
    if let Some(menu) = &model.menu {
        let labels = &model.labels;
        let pin = if menu.pinned {
            &labels.unpin
        } else {
            &labels.pin
        };
        let demote = if menu.demoted {
            &labels.restore
        } else {
            &labels.demote
        };
        card = card.child(
            view()
                .h(px(28.0))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(text_control(pin, pin, 66.0, true, model, (4, menu.index)))
                .child(text_control(
                    demote,
                    demote,
                    66.0,
                    true,
                    model,
                    (5, menu.index),
                ))
                .child(text_control(
                    &labels.close,
                    &labels.close_actions,
                    50.0,
                    true,
                    model,
                    (3, -1),
                )),
        );
    }
    card
}

fn page_controls(model: &Model) -> View {
    let controls = &model.controls;
    let mut row = view()
        .h(px(25.0))
        .flex_shrink(0.0)
        .flex_row()
        .items_center();
    if !controls.page_label.is_empty() {
        row = row
            .child(text_control(
                "‹",
                &model.labels.previous_page,
                controls.button_width,
                model.page > 1,
                model,
                (1, -1),
            ))
            .child(
                view()
                    .w(px(controls.page_label_width))
                    .flex_shrink(0.0)
                    .items_center()
                    .child(
                        text(controls.page_label.clone())
                            .text_size(px(11.0))
                            .text_color(model.style.color("secondary", MUTED)),
                    ),
            )
            .child(text_control(
                "›",
                &model.labels.next_page,
                controls.button_width,
                model.page < model.total_pages,
                model,
                (1, 1),
            ));
    }
    if controls.shows_drawer {
        let label = if model.expanded {
            &model.labels.close_drawer
        } else {
            &model.labels.open_drawer
        };
        let color = model.style.color("text", FOREGROUND);
        let mut icon = view()
            .w(px(14.0))
            .h(px(12.0))
            .p(px(2.0))
            .gap(px(1.0))
            .rounded(px(2.0))
            .border_1()
            .border_color(color)
            .when(model.expanded, |icon| icon.bg(HOVER));
        for _ in 0..3 {
            icon = icon.child(view().w_full().h(px(1.0)).flex_shrink(0.0).bg(color));
        }
        row = row.child(control(label, controls.button_width, true, model, (2, 0)).child(icon));
    }
    row
}

fn text_control(
    title: &str,
    label: &str,
    width: f32,
    enabled: bool,
    model: &Model,
    action: (i32, i32),
) -> View {
    control(label, width, enabled, model, action).child(
        text(title.to_owned())
            .text_size(px(13.0))
            .text_color(if enabled {
                model.style.color("text", FOREGROUND)
            } else {
                model.style.color("secondary", MUTED)
            }),
    )
}

fn control(
    label: &str,
    width: f32,
    enabled: bool,
    model: &Model,
    (kind, value): (i32, i32),
) -> View {
    let generation = model.generation;
    let control = view()
        .w(px(width))
        .h(px(24.0))
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(px(5.0));
    if enabled {
        control
            .role(AccessibilityRole::Button)
            .label(label.to_owned())
            .hover(|style| style.bg(HOVER))
            .on_press(move || dispatch(generation, kind, value))
    } else {
        control
    }
}
