use std::{ops::Range, sync::OnceLock};

use nsh_platform_macos::{
    objc2::{MainThreadOnly, msg_send},
    objc2_app_kit::{NSFont, NSFontAttributeName, NSFontWeightRegular},
    objc2_foundation::{NSDictionary, NSRect, NSSize, NSString},
};

use crate::{
    Surface,
    candidate_view::{CandidateLabels, CandidateMenu, CandidateStyle, Cell, Model, PageControls},
    interface_language, popup,
    preferences::{Id, taishen_preference_read},
    settings_model::saved_extras,
};

const PALETTE: [(&str, u32, u32); 10] = [
    ("background", 0xffffff, 0x202020),
    ("text", 0x1a1a1a, 0xf4f4f4),
    ("number", 0x686868, 0xb6b6b6),
    ("comment", 0x686868, 0xb6b6b6),
    ("border", 0xe5e5e5, 0x414141),
    ("selection", 0x0078d4, 0x006fbe),
    ("selectedText", 0xffffff, 0xffffff),
    ("selectedNumber", 0xffffff, 0xffffff),
    ("secondary", 0x686868, 0xb6b6b6),
    ("mark", 0xffffff, 0xffffff),
];

pub(crate) fn palette(dark: bool) -> impl Iterator<Item = (&'static str, u32)> {
    PALETTE
        .into_iter()
        .map(move |(key, light, night)| (key, if dark { night } else { light }))
}

fn labels() -> CandidateLabels {
    static LABELS: OnceLock<[CandidateLabels; interface_language::COUNT as usize]> =
        OnceLock::new();
    let labels = LABELS.get_or_init(|| {
        std::array::from_fn(|index| {
            let bundle = interface_language::bundle(index as i32);
            let text = |key| interface_language::text(&bundle, key);
            CandidateLabels {
                pin: text("candidate.pin"),
                unpin: text("candidate.unpin"),
                demote: text("candidate.demote"),
                restore: text("candidate.restore"),
                close: text("candidate.close"),
                previous_page: text("candidate.previousPage"),
                next_page: text("candidate.nextPage"),
                open_drawer: text("candidate.openDrawer"),
                close_drawer: text("candidate.closeDrawer"),
                close_actions: text("candidate.closeActions"),
            }
        })
    });
    labels[interface_language::taishen_locale_saved() as usize].clone()
}

#[derive(Default)]
pub(crate) struct Navigation {
    numbered: Option<Range<i32>>,
    rows: Vec<Range<i32>>,
}

impl Navigation {
    fn adjacent(&self, index: i32, delta: i32) -> Option<i32> {
        let row = self.rows.iter().position(|row| row.contains(&index))?;
        let destination = self.rows.get(row.checked_add_signed(delta as isize)?)?;
        Some((destination.start + index - self.rows[row].start).min(destination.end - 1))
    }

    pub(crate) fn numbered(&self, digit: i32) -> i32 {
        let Some(range) = &self.numbered else {
            return -2;
        };
        let index = range.start + if digit == 0 { 9 } else { digit - 1 };
        if range.contains(&index) { index } else { -1 }
    }
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Cursor {
    pub(crate) highlighted: i32,
    pub(crate) expanded: bool,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_candidate_page(
    cursor: &mut Cursor,
    count: i32,
    page_size: i32,
    delta: i32,
) -> bool {
    if page_size <= 0 {
        return false;
    }
    let target =
        (i64::from(cursor.highlighted / page_size) + i64::from(delta)) * i64::from(page_size);
    if !(0..i64::from(count)).contains(&target) {
        return false;
    }
    cursor.highlighted = target as i32;
    true
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_candidate_move(
    surface: &Surface,
    cursor: &mut Cursor,
    count: i32,
    page_size: i32,
    vertical: bool,
    direction: i32,
) -> bool {
    if count <= 0 || page_size <= 0 {
        return false;
    }
    let adjacent = |delta| surface.candidates.adjacent(cursor.highlighted, delta);
    if vertical {
        return match direction {
            -2 | 2 => {
                let delta = direction / 2;
                if let Some(index) = adjacent(delta) {
                    cursor.highlighted = index;
                    true
                } else {
                    taishen_candidate_page(cursor, count, page_size, delta)
                }
            }
            -1 | 1 => taishen_candidate_page(cursor, count, page_size, direction),
            _ => false,
        };
    }
    match direction {
        2 if cursor.expanded => cursor.highlighted = adjacent(1).unwrap_or(cursor.highlighted),
        2 => cursor.expanded = true,
        -2 if cursor.expanded => {
            if let Some(index) = adjacent(-1) {
                cursor.highlighted = index;
            } else {
                cursor.expanded = false;
            }
        }
        -2 => {}
        -1 => {
            let first = if cursor.expanded {
                0
            } else {
                cursor.highlighted / page_size * page_size
            };
            cursor.highlighted = first.max(cursor.highlighted - 1);
        }
        1 => {
            let page_end = (cursor.highlighted / page_size + 1).saturating_mul(page_size);
            if !cursor.expanded && cursor.highlighted == page_end.min(count) - 1 {
                cursor.expanded = true;
            }
            cursor.highlighted = (count - 1).min(cursor.highlighted + 1);
        }
        _ => return false,
    }
    true
}

pub(crate) struct Input {
    generation: u64,
    preedit: String,
    candidates: Vec<String>,
    page_size: usize,
    highlighted: usize,
    expanded: bool,
    vertical: bool,
    screen_width: f32,
    screen_height: f32,
    number_format: String,
    menu: Option<CandidateMenu>,
    dark: bool,
    style: CandidateStyle,
    labels: CandidateLabels,
}

impl Input {
    pub(crate) fn new(
        generation: u64,
        preedit: String,
        candidates: Vec<String>,
        page_size: usize,
        cursor: &Cursor,
        menu: Option<CandidateMenu>,
    ) -> Self {
        Self {
            generation,
            preedit,
            candidates,
            page_size,
            highlighted: cursor.highlighted as usize,
            expanded: cursor.expanded,
            menu,
            vertical: false,
            screen_width: 0.0,
            screen_height: 0.0,
            number_format: String::new(),
            dark: false,
            style: Default::default(),
            labels: Default::default(),
        }
    }
}

#[derive(Default)]
#[repr(C)]
struct Size {
    width: f64,
    height: f64,
}

fn layout(input: Input, measure: impl Fn(i32, &str) -> f32) -> (Size, Navigation, Model) {
    let count = input.candidates.len();
    let page = input.highlighted / input.page_size;
    let total_pages = count.div_ceil(input.page_size);
    let start = page * input.page_size;
    let end = (start + input.page_size).min(count);
    let expanded = input.expanded && !input.vertical;
    let indices = if expanded { 0..count } else { start..end };
    let max_width = (input.screen_width - 12.0).min(if expanded { 520.0 } else { 760.0 });
    let style = input.style;
    let controls = PageControls {
        page_label: if total_pages > 1 {
            format!("{}/{total_pages}", page + 1)
        } else {
            String::new()
        },
        page_label_width: measure(2, &format!("{total_pages}/{total_pages}")).ceil() + 4.0,
        button_width: 22.0,
        shows_drawer: !input.vertical && (total_pages > 1 || expanded),
        gap: style.spacing.max(4.0),
    };
    let paging_width = if controls.page_label.is_empty() {
        0.0
    } else {
        2.0 * controls.button_width + controls.page_label_width
    };
    let controls_width = paging_width
        + if controls.shows_drawer {
            controls.button_width
        } else {
            0.0
        };
    let label = |number: usize| {
        let circled = char::from_u32(0x245f + number as u32).unwrap();
        let digit = if number == 10 { 0 } else { number };
        input
            .number_format
            .replace("%d", &digit.to_string())
            .replace('①', &circled.to_string())
    };
    let label_width = (1..=20)
        .map(|number| measure(1, &label(number)))
        .fold(0.0, f32::max);
    let desired_widths: Vec<_> = indices
        .clone()
        .map(|index| (measure(0, &input.candidates[index]) + label_width).ceil() + 24.0)
        .collect();
    let candidate_width = if input.vertical {
        desired_widths.iter().copied().fold(0.0, f32::max)
    } else {
        desired_widths.iter().sum::<f32>() + indices.len().saturating_sub(1) as f32 * style.spacing
    };
    let padding = (style.padding + 1.0) * 2.0;
    let control_gap = if controls_width > 0.0 {
        controls.gap
    } else {
        0.0
    };
    let inline_width = candidate_width + controls_width + control_gap;
    let footer =
        controls_width > 0.0 && (input.vertical || expanded || inline_width + padding > max_width);
    let desired = if footer {
        candidate_width.max(controls_width)
    } else {
        inline_width
    };
    let width =
        max_width.min((desired + padding).max(if input.menu.is_some() { 208.0 } else { 148.0 }));
    let row_width = width
        - padding
        - if footer {
            0.0
        } else {
            controls_width + control_gap
        };

    let mut rows = Vec::new();
    let mut navigation = Navigation::default();
    let mut row: Vec<Cell> = Vec::new();
    let mut used = 0.0;
    for (index, desired_width) in indices.clone().zip(desired_widths) {
        let cell_width = if input.vertical {
            row_width
        } else {
            row_width.min(desired_width)
        };
        if let Some(first) = row.first()
            && (input.vertical || row.len() == 10 || used + style.spacing + cell_width > row_width)
        {
            navigation.rows.push(first.index..index as i32);
            rows.push(std::mem::take(&mut row));
            used = 0.0;
        }
        let base = if expanded {
            row.first().map_or(index, |first| first.index as usize)
        } else {
            start
        };
        if !row.is_empty() {
            used += style.spacing;
        }
        used += cell_width;
        row.push(Cell {
            index: index as i32,
            text: input.candidates[index].clone(),
            number: label(index - base + 1),
            width: cell_width,
            selected: index == input.highlighted,
        });
    }
    if let Some(first) = row.first() {
        navigation.rows.push(first.index..indices.end as i32);
        rows.push(row);
    }
    let highlighted = input.highlighted as i32;
    let active_row = navigation
        .rows
        .iter()
        .position(|row| row.contains(&highlighted));
    navigation.numbered = if expanded {
        active_row.map(|row| navigation.rows[row].clone())
    } else {
        Some(start as i32..end.min(start + 10) as i32)
    };
    let max_rows = if expanded {
        6
    } else {
        ((input.screen_height - 100.0 - padding) / (style.row_height + style.spacing)).max(1.0)
            as usize
    };
    if let Some(active) = active_row
        && rows.len() > max_rows
    {
        let first = (active + 1)
            .saturating_sub(max_rows)
            .min(rows.len() - max_rows);
        rows = rows.drain(first..first + max_rows).collect();
    }
    let height = padding
        + if input.preedit.is_empty() { 0.0 } else { 23.0 }
        + rows.len() as f32 * style.row_height
        + if input.vertical {
            rows.len().saturating_sub(1) as f32 * style.spacing
        } else {
            0.0
        }
        + if footer && !rows.is_empty() {
            25.0
        } else {
            0.0
        }
        + if input.menu.is_some() { 28.0 } else { 0.0 };
    let size = Size {
        width: width as f64,
        height: height as f64,
    };
    let model = Model {
        generation: input.generation,
        preedit: input.preedit,
        rows,
        page: page as i32 + 1,
        total_pages: total_pages as i32,
        expanded,
        vertical: input.vertical,
        page_footer: footer,
        controls,
        menu: input.menu,
        labels: input.labels,
        style,
    };
    (size, navigation, model)
}

pub(crate) fn show(surface: &mut Surface, mut input: Input, caret: NSRect) -> bool {
    let popup = surface.popup.as_ref().expect("candidate popup");
    let Some(bounds) = popup::screen_bounds(popup.mtm(), caret) else {
        popup.hide();
        return false;
    };
    if input.page_size == 0 || input.highlighted >= input.candidates.len().max(1) {
        popup.hide();
        return false;
    }
    let extras = saved_extras();
    let value = |id: Id| taishen_preference_read(id as i32);
    let font_size = value(Id::FontSize) as f32;
    input.screen_width = bounds.size.width as f32;
    input.screen_height = bounds.size.height as f32;
    input.dark = popup.candidate_dark();
    input.vertical = value(Id::Vertical) == 1;
    input.number_format = extras
        .label
        .clone()
        .unwrap_or_else(|| ["%d.", "①", "%d"][value(Id::LabelFormat) as usize].into());
    input.style = CandidateStyle {
        font: extras.font.clone(),
        font_size,
        row_height: (font_size + 12.0).max(28.0),
        corner: value(Id::Corner) as f32,
        highlight_corner: value(Id::HighlightCorner) as f32,
        padding: value(Id::Padding) as f32,
        spacing: value(Id::Spacing) as f32,
        colors: palette(input.dark)
            .map(|(key, color)| (key.into(), color))
            .chain(
                extras
                    .colors
                    .iter()
                    .map(|(key, color)| (key.clone(), *color)),
            )
            .collect(),
    };
    input.labels = labels();
    let generation = input.generation;
    let point_size = f64::from(font_size);
    let primary = extras
        .font
        .as_deref()
        .and_then(|name| NSFont::fontWithName_size(&NSString::from_str(name), point_size))
        .unwrap_or_else(|| NSFont::systemFontOfSize(point_size));
    let fonts = [
        primary,
        NSFont::systemFontOfSize((point_size - 5.0).max(11.0)),
        NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular }),
    ]
    .map(|font| NSDictionary::from_slices(&[unsafe { NSFontAttributeName }], &[&*font]));
    let (size, navigation, model) = layout(input, |font, text| {
        let text = NSString::from_str(text);
        let size: NSSize = unsafe { msg_send![&*text, sizeWithAttributes: &*fonts[font as usize]] };
        size.width as f32
    });
    let Ok(model) = serde_json::to_value(model) else {
        popup.hide();
        return false;
    };
    if surface.view.host().send("surface", model).is_err() {
        popup.hide();
        return false;
    }
    surface.candidates = navigation;
    popup.show_candidate(
        NSSize::new(size.width, size.height),
        caret,
        bounds,
        (surface.callback, surface.context, generation),
    );
    true
}
