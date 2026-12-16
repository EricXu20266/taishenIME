//! 宿主运行时（`crates/runtime`，L4 Host）。
//!
//! - **S0.5-5**：`classify.bin` 编译器桥接、`EditState` postcard 编解码与同步 classify 回退；
//! - **S1-4**：多版本 `UserMemory`、异步 WAL、128 位增量哈希链与 SQLite `write_back` / `user_io`；
//! - **S1-6**：完整 `LexiconStore`、`RuntimeHost`（`SessionMap`）、`neural_lm`、`radical`、`tuning`、
//!   N12 严格回环语音模块 `voice` 以及全仓唯一服务端 C FFI 入口 `taishen_step`（§4.1）。

pub mod cache_io;
mod classify_builder;
pub mod event_recorder;
pub mod ffi;
mod generated_classify_tables;
pub mod host;
pub mod lexicon_store;
pub mod log_sink;
pub mod neural_lm;
pub mod radical;
pub mod secret;
pub mod speculative;
pub mod tuning;
pub mod user_io;
pub mod user_memory;
pub mod voice;
pub mod wal;
pub mod wire;
pub mod write_back;

pub use classify_builder::{
    classify_macos_key_sync, classify_windows_key_sync, compile_macos_classify_bin,
    compile_windows_classify_bin, decode_edit_state, encode_edit_state, encode_key_intent,
    macos_keycode_to_logical_key, windows_vk_to_logical_key,
};
pub use core_engine;
pub use core_engine::{
    CandidateDiag, ClassifyConfig, ClassifyKeyEvent, DecodeOptions, EmptyMemoryView, FreqOrigin,
    GuardMoves, LogicalKey, MemoryView, PageGuardTrace, ScoreTrace, StepMetadata, classify_ref,
    step,
};
pub use dict;
pub use event_recorder::{
    DEFAULT_EVENT_LOG_RETENTION_DAYS, EVENT_CHUNK_FORMAT_VERSION, EVENT_CHUNK_MAGIC,
    EVENT_LOG_KEY_NAME, EVENT_RECORD_VERSION, EventLogError, EventRecord, EventStreamRecorder,
    clear_all, default_events_dir, extract_selected_index, format_utc_timestamp,
    load_encrypted_session, outcome_from_step, parse_session_filename_utc, prune_older_than,
    prune_older_than_at, seal_session_jsonl, session_filename_for_utc, unseal_session_jsonl,
    write_encrypted_session, write_encrypted_session_at,
};
pub use ffi::{RuntimeHandle, taishen_step};
pub use generated_classify_tables::{PUNCT_PAIRS, PunctPairDef};
pub use host::{
    CandidateSnapshotItem, FUZZY_ALL_FLAGS, RuntimeConfig, RuntimeHost, RuntimeSession,
    SessionSettings, SessionSnapshot, StepReply, build_id, edit_state_hash, step_key,
};
pub use interp;
pub use lexicon_store::{
    AppDomainProfile, DEFAULT_USER_DICT_MAX_ENTRIES, LOAD_STATUS_ACCESS_DENIED,
    LOAD_STATUS_FILE_NOT_FOUND, LOAD_STATUS_LOAD_FAILED, LOAD_STATUS_LOADING, LOAD_STATUS_NO_PATH,
    LOAD_STATUS_READY, LexiconStore, build_index, input_matches_reading, pinyin_initial_extractors,
    unix_now_ms, unix_now_secs,
};
pub use log_sink::{LogLevel, set_log_sink};
pub use protocol;
#[cfg(any(test, feature = "test-secret"))]
pub use secret::FixedKeyProvider;
#[cfg(windows)]
pub use secret::WindowsDpapiKeyProvider;
pub use secret::{PlatformSecretProvider, SecretError, SecretKeyProvider, default_secrets_dir};
pub use speculative::{ConsumedOutcome, SpeculativeConfig, SpeculativeController, SpeculativeMiss};
pub use user_memory::{
    CompositionEpochGuard, HOT_WINDOW_SECS, InitialExtractors, PinnedMemoryView, UserMemory,
    UserMemoryView, UserWordEntry, effective_user_decay, is_recent, is_user_active,
    memory_delta_to_op, sort_by_exact_then_freq_user,
};
pub use voice::{
    VadConfig, VadResult, VadState, VoiceActivityDetector, VoiceError, VoiceMode, VoiceSession,
};
pub use wal::{
    AsyncWalWriter, AutoPolicyKind, MemoryOp, WAL_HEADER_LEN, WAL_MAGIC, WAL_VERSION, WalEntry,
    WalReplayReport, advance_memory_hash, crc32_ieee, replay_wal, wal_path_for_db,
};
pub use wire::{
    ClassifyConfigWire, ExplicitEditStateWire, RuntimeRequest, RuntimeResponse, handle_request,
};

/// 初始空用户记忆的 128 位内容哈希（委托 `EmptyMemoryView::content_hash128`，零重复定义）。
#[inline]
pub fn genesis_memory_hash() -> protocol::Hash128 {
    EmptyMemoryView.content_hash128()
}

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
