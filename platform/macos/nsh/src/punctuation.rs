use std::ffi::{CStr, c_char};

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_punctuation(
    scalar: u32,
    normalize_shift: bool,
    ascii: bool,
    closing_double_quote: &mut bool,
    closing_single_quote: &mut bool,
) -> *const c_char {
    let Some(mut key) = char::from_u32(scalar) else {
        return std::ptr::null();
    };
    if normalize_shift {
        key = match key {
            ',' => '<',
            '.' => '>',
            '/' => '?',
            ';' => ':',
            '\'' => '"',
            '[' => '{',
            ']' => '}',
            '\\' => '|',
            '`' => '~',
            '-' => '_',
            '1' => '!',
            '4' => '$',
            '6' => '^',
            '9' => '(',
            '0' => ')',
            _ => key,
        };
    }

    let (narrow, wide): (&CStr, &CStr) = match key {
        ',' => (c",", c"，"),
        '.' => (c".", c"。"),
        '?' => (c"?", c"？"),
        '!' => (c"!", c"！"),
        ';' => (c";", c"；"),
        ':' => (c":", c"："),
        '(' => (c"(", c"（"),
        ')' => (c")", c"）"),
        '<' => (c"<", c"《"),
        '>' => (c">", c"》"),
        '[' => (c"[", c"【"),
        ']' => (c"]", c"】"),
        '{' => (c"{", c"｛"),
        '}' => (c"}", c"｝"),
        '\\' => (c"\\", c"、"),
        '`' => (c"`", c"·"),
        '_' => (c"_", c"——"),
        '^' => (c"^", c"……"),
        '$' => (c"$", c"¥"),
        '"' if !ascii => {
            *closing_double_quote = !*closing_double_quote;
            return if *closing_double_quote {
                c"“"
            } else {
                c"”"
            }
            .as_ptr();
        }
        '\'' if !ascii => {
            *closing_single_quote = !*closing_single_quote;
            return if *closing_single_quote {
                c"‘"
            } else {
                c"’"
            }
            .as_ptr();
        }
        '"' => (c"\"", c"\""),
        '\'' => (c"'", c"'"),
        _ => return std::ptr::null(),
    };
    if ascii { narrow } else { wide }.as_ptr()
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_punctuation_pair(scalar: u32) -> *const c_char {
    match char::from_u32(scalar) {
        Some('（') => c"）".as_ptr(),
        Some('《') => c"》".as_ptr(),
        Some('【') => c"】".as_ptr(),
        Some('｛') => c"｝".as_ptr(),
        Some('“') => c"”".as_ptr(),
        Some('‘') => c"’".as_ptr(),
        _ => std::ptr::null(),
    }
}
