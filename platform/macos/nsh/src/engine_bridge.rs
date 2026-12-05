use std::{
    ffi::{CStr, CString, c_char},
    ptr,
};

use crate::ffi::{
    engine_compose_prefix, engine_compose_remaining, engine_get_candidate, engine_get_current_page,
    engine_get_page_size, engine_get_preedit_str, engine_get_total_candidate_count,
    engine_in_compose, engine_page, engine_select_candidate, engine_set_candidate_count,
};

pub(crate) fn engine_text(read: extern "C" fn(*mut c_char, i32) -> i32) -> String {
    let capacity = read(ptr::null_mut(), 0);
    if capacity <= 1 {
        return String::new();
    }
    let mut buffer = vec![0u8; capacity as usize];
    if read(buffer.as_mut_ptr().cast(), capacity) <= 0 {
        return String::new();
    }
    CStr::from_bytes_until_nul(&buffer)
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(crate) fn preedit() -> String {
    if engine_in_compose() != 0 {
        engine_text(engine_compose_prefix) + &engine_text(engine_compose_remaining)
    } else {
        engine_text(engine_get_preedit_str)
    }
}

pub(crate) fn candidates() -> Vec<String> {
    let mut items = Vec::new();
    let total = engine_get_total_candidate_count();
    let page_size = engine_get_page_size();
    if total <= 0 || page_size <= 0 || engine_get_current_page() != 0 {
        return items;
    }
    if total > page_size {
        engine_set_candidate_count(total);
    }
    let mut buffer = Vec::<c_char>::new();
    for index in 0..total {
        let capacity = engine_get_candidate(index, ptr::null_mut(), 0);
        if capacity <= 0 {
            items.push(String::new());
            continue;
        }
        buffer.resize(capacity as usize, 0);
        let written = engine_get_candidate(index, buffer.as_mut_ptr(), capacity);
        if written > 0 && written <= capacity {
            let text = unsafe { CStr::from_ptr(buffer.as_ptr()) };
            items.push(text.to_string_lossy().into_owned());
        } else {
            items.push(String::new());
        }
    }
    if total > page_size {
        engine_set_candidate_count(page_size);
    }
    items
}

pub(crate) fn select(index: i32) -> Option<CString> {
    let page_size = engine_get_page_size();
    if page_size <= 0 || index < 0 || index >= engine_get_total_candidate_count() {
        return None;
    }
    let target_page = index / page_size;
    let delta = target_page - engine_get_current_page();
    if delta != 0 {
        engine_page(delta);
    }
    if engine_get_current_page() != target_page {
        return None;
    }
    let page_index = index % page_size;
    let candidate_capacity = engine_select_candidate(page_index, ptr::null_mut(), 0);
    if candidate_capacity <= 1 {
        return None;
    }
    let capacity = if engine_in_compose() != 0 {
        let prefix_capacity = engine_compose_prefix(ptr::null_mut(), 0);
        if prefix_capacity < 1 {
            return None;
        }
        candidate_capacity.checked_add(prefix_capacity - 1)?
    } else {
        candidate_capacity
    };
    let mut buffer = vec![0; capacity as usize];
    let written = engine_select_candidate(page_index, buffer.as_mut_ptr(), capacity);
    if written > 1 && written <= capacity {
        Some(unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_owned())
    } else {
        None
    }
}
