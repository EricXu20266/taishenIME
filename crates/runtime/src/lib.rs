//! 宿主运行时（S0.5-5 落地 classify.bin 推送、EditState 编解码与同步 classify 回退；
//! S1-4 落地多版本 `UserMemory`、异步 WAL、128 位增量哈希链与 SQLite `write_back`/`user_io`；
//! S1-6 落地完整 `SessionMap`、`taishen_step` 导出与 N12 语音回环校验）。

mod classify_builder;
pub mod event_recorder;
mod generated_classify_tables;
pub mod log_sink;
pub mod user_io;
pub mod user_memory;
pub mod wal;
pub mod write_back;

pub use classify_builder::{
    classify_windows_key_sync, compile_windows_classify_bin, decode_edit_state, encode_edit_state,
    encode_key_intent, windows_vk_to_logical_key,
};
pub use core_engine;
pub use core_engine::{
    ClassifyConfig, ClassifyKeyEvent, EmptyMemoryView, LogicalKey, MemoryView, classify_ref,
    edit_state_hash, genesis_memory_hash, step, step_key,
};
pub use event_recorder::{EventRecord, EventStreamRecorder, outcome_from_step};
pub use log_sink::{LogLevel, set_log_sink};
pub use protocol;
pub use user_memory::{
    CompositionEpochGuard, HOT_WINDOW_SECS, InitialExtractors, PinnedMemoryView, UserMemory,
    UserMemoryView, UserWordEntry, effective_user_decay, is_recent, is_user_active,
    memory_delta_to_op, sort_by_exact_then_freq_user,
};
pub use wal::{
    AsyncWalWriter, AutoPolicyKind, MemoryOp, WAL_HEADER_LEN, WAL_MAGIC, WAL_VERSION, WalEntry,
    WalReplayReport, advance_memory_hash, crc32_ieee, replay_wal, wal_path_for_db,
};

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// N12 网络出站唯一校验：仅允许本机回环地址（127.0.0.1 / ::1 / localhost），
/// 严格拒绝 userinfo (`@`)、反斜杠、控制字符与非法端口，防 SSRF 绕过。
pub fn is_loopback_url(url: &str) -> bool {
    let Some(scheme_end) = url.find("://") else {
        return false;
    };
    let scheme = &url[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let rest = &url[scheme_end + 3..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }

    if let Some(after) = authority.strip_prefix("[::1]") {
        return after.is_empty() || after.strip_prefix(':').is_some_and(is_valid_port);
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port
        && !is_valid_port(p)
    {
        return false;
    }
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

#[cfg(test)]
mod tests {
    use super::is_loopback_url;

    #[test]
    fn n12_loopback_only() {
        assert!(is_loopback_url("http://127.0.0.1:9080/inference"));
        assert!(is_loopback_url("https://127.0.0.1/inference"));
        assert!(is_loopback_url("http://[::1]:9080/inference"));
        assert!(is_loopback_url("http://[::1]/inference"));
        assert!(is_loopback_url("http://localhost:9080/inference"));
        assert!(is_loopback_url("HTTP://LOCALHOST:9080/inference"));
        assert!(is_loopback_url("http://127.0.0.1:9080?x=1"));

        // 非回环主机一律拒绝
        assert!(!is_loopback_url("http://192.168.1.10:9080/inference"));
        assert!(!is_loopback_url("https://api.openai.com/v1/audio"));
        assert!(!is_loopback_url("http://localhost.evil.com:9080/inference"));
        assert!(!is_loopback_url("ftp://127.0.0.1:21/file"));

        // userinfo / 端口 / 畸形 authority SSRF 绕过用例一律拒绝
        assert!(!is_loopback_url("http://127.0.0.1@evil.com/inference"));
        assert!(!is_loopback_url("http://127.0.0.1:80@evil.com/inference"));
        assert!(!is_loopback_url("http://localhost:9080@evil.com/inference"));
        assert!(!is_loopback_url("http://[::1]:80@evil.com/inference"));
        assert!(!is_loopback_url("http://127.0.0.1\\@evil.com/inference"));
        assert!(!is_loopback_url("http://127.0.0.1:/inference"));
        assert!(!is_loopback_url("http://127.0.0.1:0/inference"));
        assert!(!is_loopback_url("http://127.0.0.1:99999/inference"));
        assert!(!is_loopback_url("http://127.0.0.1:abc/inference"));
        assert!(!is_loopback_url("http://[::1]:9080:extra/inference"));
    }
}
