//! macOS 进程内运行时桥接（S1-6：直接调用 `runtime::RuntimeHost::global()`，零 C FFI）。

use std::ffi::CString;

use runtime::{RuntimeHost, protocol::ModeBits};

use crate::preferences::{Id, taishen_preference_read};

#[inline]
pub(crate) fn host() -> &'static RuntimeHost {
    RuntimeHost::global()
}

pub(crate) fn composing() -> bool {
    !host().session_snapshot(0).pinyin.is_empty()
}

pub(crate) fn in_compose() -> bool {
    host().session_snapshot(0).in_compose
}

pub(crate) fn compose_prefix() -> String {
    host().session_snapshot(0).compose_prefix
}

pub(crate) fn ascii_mode() -> bool {
    host().session_settings(0).ascii_mode
}

pub(crate) fn set_ascii_mode(enabled: bool) {
    host().apply_session_config(0, |state, _, _| {
        state.mode.set(ModeBits::ASCII, enabled);
    });
}

pub(crate) fn traditional() -> bool {
    host().session_settings(0).traditional
}

pub(crate) fn ascii_punct() -> bool {
    host().session_settings(0).ascii_punct
}

pub(crate) fn page_size() -> i32 {
    taishen_preference_read(Id::CandidateCount as i32).clamp(1, 20)
}

pub(crate) fn preedit() -> String {
    let snap = host().session_snapshot(0);
    if snap.in_compose {
        format!("{}{}", snap.compose_prefix, snap.compose_remaining)
    } else {
        snap.preedit
    }
}

pub(crate) fn candidates() -> Vec<String> {
    let all = host().session_all_candidates(0);
    if !all.is_empty() {
        all.into_iter().map(|c| c.text).collect()
    } else {
        host()
            .session_snapshot(0)
            .page_candidates
            .into_iter()
            .map(|c| c.text)
            .collect()
    }
}

pub(crate) fn select(index: i32) -> Option<CString> {
    let idx = usize::try_from(index).ok()?;
    let reply = host().select_global_candidate(0, idx);
    if let Some(text) = reply.committed_text.filter(|s| !s.is_empty()) {
        CString::new(text).ok()
    } else if reply.snapshot.in_compose {
        CString::new(reply.snapshot.compose_prefix).ok()
    } else {
        None
    }
}
