//! macOS 进程内运行时桥接（S1-6：直接调用 `runtime::RuntimeHost::global()`，零 C FFI）。

use runtime::{RuntimeHost, protocol::ModeBits};

#[inline]
pub(crate) fn host() -> &'static RuntimeHost {
    RuntimeHost::global()
}

pub(crate) fn composing() -> bool {
    !host().session_snapshot(0).pinyin.is_empty()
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

/// 候选页大小唯一真源 = 运行时会话 `page_size`（F1/F3 九槽语义，钳制 1..=9）。
pub(crate) fn page_size() -> i32 {
    i32::from(host().session_settings(0).page_size.clamp(1, 9))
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
