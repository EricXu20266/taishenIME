use nsh_core::{
    AccessibilityRole,
    element::{AdaptiveColor, FontWeight},
    prelude::*,
};
use serde::{Deserialize, Serialize};

use crate::{
    Surface, dispatch,
    ffi::{engine_get_ascii_mode, engine_get_traditional},
    interface_language,
    preferences::{Id, taishen_preference_read},
    surface_colors::{ACCENT, BACKGROUND, BORDER, FOREGROUND, HOVER},
};

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
struct ToolbarModel {
    generation: u64,
    items: Vec<ToolbarItem>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct ToolbarItem {
    label: String,
    help: String,
    active: bool,
    icon: Option<String>,
}

pub(crate) fn taishen_ui_toolbar(surface: &Surface, generation: u64, voice_active: bool) -> usize {
    let locale = interface_language::bundle(interface_language::taishen_locale_saved());
    let text = |key| interface_language::text(&locale, key);
    let ascii = engine_get_ascii_mode() != 0;
    let traditional = engine_get_traditional() != 0;
    let shuangpin = taishen_preference_read(Id::Shuangpin as i32) == 1;
    let voice = taishen_preference_read(Id::Voice as i32) == 1;
    let item = |label: String, help: String, active, icon: Option<&str>| ToolbarItem {
        label,
        help,
        active,
        icon: icon.map(str::to_owned),
    };
    let mut items = vec![
        item(
            text(if ascii {
                "toolbar.ascii"
            } else {
                "toolbar.chinese"
            }),
            text(if ascii {
                "action.switchChinese"
            } else {
                "action.switchEnglish"
            }),
            !ascii,
            None,
        ),
        item(
            text(if traditional {
                "toolbar.traditional"
            } else {
                "toolbar.simplified"
            }),
            text("preference.Traditional"),
            traditional,
            None,
        ),
        item(
            if shuangpin {
                "双".into()
            } else {
                "全".into()
            },
            text(if shuangpin {
                "toolbar.doublePinyin"
            } else {
                "toolbar.fullPinyin"
            }),
            shuangpin,
            None,
        ),
    ];
    if voice {
        let label = text(if voice_active {
            "voice.stop"
        } else {
            "voice.start"
        });
        items.push(item(
            label.clone(),
            label,
            voice_active,
            Some(if voice_active { "mic.fill" } else { "mic" }),
        ));
    }
    for (key, icon) in [
        ("action.settings", "gearshape"),
        ("action.hideToolbar", "eye.slash"),
    ] {
        let label = text(key);
        items.push(item(label.clone(), label, false, Some(icon)));
    }
    let count = items.len();
    let model = ToolbarModel { generation, items };
    if serde_json::to_value(model)
        .is_ok_and(|json| surface.view.host().send("surface", json).is_ok())
    {
        count
    } else {
        0
    }
}

fn toolbar_icon(item: &ToolbarItem, color: AdaptiveColor) -> AnyElement {
    match item.icon.as_deref() {
        Some("mic" | "mic.fill") => view()
            .items_center()
            .child(
                view()
                    .w(px(6.0))
                    .h(px(9.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(color)
                    .when(item.active, |head| head.bg(color)),
            )
            .child(
                view()
                    .w(px(11.0))
                    .h(px(5.0))
                    .mt(px(-2.0))
                    .rounded_b(px(4.0))
                    .border_b(px(1.0))
                    .border_l(px(1.0))
                    .border_r(px(1.0))
                    .border_color(color),
            )
            .child(view().w(px(1.0)).h(px(2.0)).bg(color))
            .child(view().w(px(5.0)).h(px(1.0)).bg(color))
            .into_element(),
        Some("eye.slash") => view()
            .w(px(15.0))
            .h(px(15.0))
            .items_center()
            .justify_center()
            .child(
                view()
                    .w(px(14.0))
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(color)
                    .items_center()
                    .justify_center()
                    .child(view().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(color)),
            )
            .child(
                view()
                    .absolute()
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(color)
                    .rotate(Radians(-std::f32::consts::FRAC_PI_4)),
            )
            .into_element(),
        icon => {
            let label = if icon == Some("gearshape") {
                "⚙︎"
            } else {
                &item.label
            };
            text(label.to_owned())
                .text_size(px(14.0))
                .text_color(color)
                .into_element()
        }
    }
}

#[component]
pub(crate) fn Toolbar() -> impl IntoElement {
    let model = crate::surface_model::<ToolbarModel>();
    dynamic(move || {
        let model = model.get();
        let mut toolbar = view()
            .w_full()
            .h_full()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(BORDER)
            .bg(BACKGROUND);
        for (index, item) in model.items.iter().enumerate() {
            let generation = model.generation;
            let color = if item.active { ACCENT } else { FOREGROUND };
            toolbar = toolbar.child(
                view()
                    .w(px(28.0))
                    .h(px(28.0))
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .hover(|style| style.bg(HOVER))
                    .role(AccessibilityRole::Button)
                    .label(item.help.clone())
                    .tooltip(text(item.help.clone()))
                    .on_press(move || dispatch(generation, 9, index as i32))
                    .child(toolbar_icon(item, color)),
            );
        }
        toolbar
    })
}

#[derive(Clone, Default, Deserialize, PartialEq)]
struct ModeModel {
    ascii: bool,
}

#[component]
pub(crate) fn ModeIndicator() -> impl IntoElement {
    let model = crate::surface_model::<ModeModel>();
    dynamic(move || {
        view()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .border_1()
            .border_color(BORDER)
            .bg(BACKGROUND)
            .child(
                text(if model.get().ascii { "英" } else { "中" })
                    .text_size(px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(FOREGROUND),
            )
    })
}
