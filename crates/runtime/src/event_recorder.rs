//! S0-4 ③ / S3-3 事件流录制、静态加密落盘、30 天滚动与一键清除（架构 §3.11 / R28）。
//!
//! 约束：
//! - **N11 安全输入框硬边界**：当调用方传入 `secure = true` 或 `StepOutput.next_state.mode`
//!   含 `ModeBits::SECURE` 时，必须在 `record()` 最外层入口严格拒绝录制（零内存入队、零磁盘写入、
//!   同步清除候选展示计时态）；
//! - **静态加密**：按会话分块在会话结束 / 显式 `flush` / 进程退出时整块以 AES-256-GCM 密封落盘
//!   （32 字节主密钥由 `SecretKeyProvider` 经平台安全库 DPAPI/Keychain/Keystore 封装保管），
//!   密文文件头 `TSEV` v1 + 12B 随机 Nonce + 16B GCM 认证标签，AAD 绑定文件头防篡改；
//! - **30 天滚动与一键清除**：文件名嵌入 UTC 时间戳（`session-YYYY-MM-DDTHHMMSSZ.bin`），
//!   过期清理无需解密与访问密钥，时钟回拨时自动兜底文件 `mtime`；
//! - **N12 纯本地**：仅操作本地内存与本地文件，零网络能力。

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use protocol::{CandidateOpKind, InputEvent, KeyIntent, ModeBits, Outcome, StepOutput};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::lexicon_store::unix_now_secs;
use crate::secret::{SecretError, SecretKeyProvider};

/// 当前事件记录格式版本号（v2：新增 `selected_index` 与 `select_elapsed_ms`）。
pub const EVENT_RECORD_VERSION: u16 = 2;

/// EventLog 在 `SecretKeyProvider` 中使用的默认主密钥逻辑名。
pub const EVENT_LOG_KEY_NAME: &str = "event_log";

/// EventLog 默认滚动保留天数（与 `settings.toml::event_log_retention_days` 对齐）。
pub const DEFAULT_EVENT_LOG_RETENTION_DAYS: u16 = 30;

/// 加密会话块二进制魔数（`TSEV` = TaiShen EVentlog）。
pub const EVENT_CHUNK_MAGIC: [u8; 4] = *b"TSEV";

/// 加密会话块二进制封装格式版本。
pub const EVENT_CHUNK_FORMAT_VERSION: u16 = 1;

const HEADER_LEN: usize = 8; // 4B magic + 2B version + 2B flags
const NONCE_LEN: usize = 12; // AES-256-GCM 96-bit nonce
const GCM_TAG_LEN: usize = 16; // AES-256-GCM 128-bit authentication tag
const MIN_ENCRYPTED_CHUNK_LEN: usize = HEADER_LEN + NONCE_LEN + GCM_TAG_LEN;

/// 触发时钟回拨 `mtime` 兜底的未来时间戳宽容阈值（秒）。
const CLOCK_SKEW_TOLERANCE_SECS: i64 = 300;

static SESSION_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const fn legacy_event_record_version() -> u16 {
    1
}

/// 加密事件日志读写错误（绝不静默返回空 `Vec`）。
#[derive(Debug)]
pub enum EventLogError {
    /// 平台密钥加载/创建失败。
    Secret(SecretError),
    /// 本地文件系统 I/O 错误。
    Io(io::Error),
    /// AEAD 加解密或随机源失败（例如密钥不符、认证标签校验失败）。
    Crypto(String),
    /// 密文文件头/长度/魔数/标志位损坏。
    Corrupted(String),
    /// 不支持的二进制封装版本。
    UnsupportedVersion(u16),
    /// 解密后的明文非合法 UTF-8 或非法 JSONL。
    InvalidPayload(String),
}

impl fmt::Display for EventLogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Secret(e) => write!(f, "event log secret error: {e}"),
            Self::Io(e) => write!(f, "event log I/O error: {e}"),
            Self::Crypto(msg) => write!(f, "event log crypto error: {msg}"),
            Self::Corrupted(msg) => write!(f, "event log corrupted: {msg}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported event log chunk version: {v}"),
            Self::InvalidPayload(msg) => write!(f, "invalid event log payload: {msg}"),
        }
    }
}

impl std::error::Error for EventLogError {}

impl From<io::Error> for EventLogError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<SecretError> for EventLogError {
    fn from(e: SecretError) -> Self {
        Self::Secret(e)
    }
}

/// 单条录制的确定性事件流记录（JSONL 行单位，兼容 v1/v2）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    /// 记录格式版本（旧版 v1 缺省反序列化为 1；v2 显式写出 2，消除「未采集」与「非选择步」歧义）。
    #[serde(default = "legacy_event_record_version")]
    pub version: u16,
    pub seq: u64,
    pub state_before_hash: u64,
    pub event: InputEvent,
    pub outcome: Outcome,
    pub state_after_hash: u64,
    pub memory_epoch: u64,
    pub view_rev: u64,
    /// 用户在本次展示中最终选择了第几个候选（0-based，与 `GridSpec::digit_slots` 一致）；
    /// 未选择（继续打字/翻页/取消/非确认类 CandidateOp）为 `None`。
    #[serde(default)]
    pub selected_index: Option<u16>,
    /// 从本次候选展示到做出选择的时间（毫秒）；无选择时为 `None`。
    #[serde(default)]
    pub select_elapsed_ms: Option<u32>,
}

/// 从 `StepOutput` 提取权威差分裁判对象 `protocol::Outcome`（架构 §6.1）。
pub fn outcome_from_step(out: &StepOutput) -> Outcome {
    Outcome {
        composition: out.view.preedit.clone(),
        commit: out.host_tx.as_ref().and_then(|tx| tx.commit_text.clone()),
        candidates: out.view.items.clone(),
        grid: out.view.grid.clone(),
    }
}

/// 解析确认类输入事件选中的页内候选下标（0-based，与 `GridSpec::digit_slots` 及 `core::step` 严格一致）。
///
/// 口径对照：
/// - `InputEvent::CandidateOp { rev, index, op: CandidateOpKind::Click }`：`rev` 须等于上一帧 `view_rev`，
///   `index` 本身即 0-based 页内槽位；`Pin`/`Demote`/`Delete` 非选词确认操作，返回 `None`；
/// - `InputEvent::Key { intent: KeyIntent::SelectDigit(d) }`：`1..=9 -> 0..=8`，`0 -> 9`
///   （与 `crates/core/src/step.rs` `KeyIntent::SelectDigit` 映射一致）；
/// - `InputEvent::Key { intent: KeyIntent::Confirm | SelectEdgeLeft | SelectEdgeRight }`：槽位 `0`；
/// - 若上一帧无候选展示或槽位超出 `prev_digit_slots`，一律返回 `None`。
pub fn extract_selected_index(
    event: &InputEvent,
    prev_view_rev: u64,
    prev_digit_slots: &Range<usize>,
) -> Option<u16> {
    if prev_digit_slots.is_empty() {
        return None;
    }
    let slot: usize = match event {
        InputEvent::CandidateOp {
            rev,
            index,
            op: CandidateOpKind::Click,
        } => {
            if *rev != prev_view_rev {
                return None;
            }
            usize::from(*index)
        }
        InputEvent::Key {
            intent: KeyIntent::SelectDigit(d),
        } => {
            if *d == 0 {
                9
            } else {
                usize::from(d.saturating_sub(1))
            }
        }
        InputEvent::Key {
            intent: KeyIntent::Confirm | KeyIntent::SelectEdgeLeft | KeyIntent::SelectEdgeRight,
        } => 0,
        _ => return None,
    };
    if prev_digit_slots.contains(&slot) {
        u16::try_from(slot).ok()
    } else {
        None
    }
}

/// 返回平台默认的加密事件日志目录：
/// - Windows：`%LOCALAPPDATA%\TaishenIME\events`
/// - 非 Windows：`$XDG_DATA_HOME/taishen-ime/events` 或 `$HOME/.local/share/taishen-ime/events`
pub fn default_events_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|base| PathBuf::from(base).join("TaishenIME").join("events"))
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("taishen-ime").join("events"));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("taishen-ime")
                    .join("events")
            })
    }
}

// ─── 静态加密 / 解密原语（AES-256-GCM + TSEV v1 信封）───

fn make_chunk_header() -> [u8; HEADER_LEN] {
    let ver = EVENT_CHUNK_FORMAT_VERSION.to_le_bytes();
    [
        EVENT_CHUNK_MAGIC[0],
        EVENT_CHUNK_MAGIC[1],
        EVENT_CHUNK_MAGIC[2],
        EVENT_CHUNK_MAGIC[3],
        ver[0],
        ver[1],
        0,
        0,
    ]
}

/// 将单会话 JSONL 明文整块密封为 `TSEV` v1 AES-256-GCM 二进制密文块（固定开销 36 字节）。
pub fn seal_session_jsonl(jsonl: &str, key: &[u8; 32]) -> Result<Vec<u8>, EventLogError> {
    let header = make_chunk_header();
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut nonce_bytes)
        .map_err(|e| EventLogError::Crypto(format!("CSPRNG nonce failed: {e}")))?;

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: jsonl.as_bytes(),
                aad: &header,
            },
        )
        .map_err(|_| EventLogError::Crypto("AES-256-GCM encryption failed".to_string()))?;

    let mut out = Vec::with_capacity(HEADER_LEN + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// 解封 `TSEV` v1 AES-256-GCM 密文块为 JSONL 明文；任何损坏、篡改或密钥不符均返回明确错误。
pub fn unseal_session_jsonl(bytes: &[u8], key: &[u8; 32]) -> Result<String, EventLogError> {
    if bytes.len() < MIN_ENCRYPTED_CHUNK_LEN {
        return Err(EventLogError::Corrupted(format!(
            "encrypted session chunk too short: {} < {MIN_ENCRYPTED_CHUNK_LEN}",
            bytes.len()
        )));
    }
    if bytes[..4] != EVENT_CHUNK_MAGIC {
        return Err(EventLogError::Corrupted(
            "invalid event log chunk magic".to_string(),
        ));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != EVENT_CHUNK_FORMAT_VERSION {
        return Err(EventLogError::UnsupportedVersion(version));
    }
    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    if flags != 0 {
        return Err(EventLogError::Corrupted(format!(
            "unsupported event log chunk flags: {flags:#x}"
        )));
    }

    let header = &bytes[..HEADER_LEN];
    let nonce_bytes = &bytes[HEADER_LEN..HEADER_LEN + NONCE_LEN];
    let ciphertext = &bytes[HEADER_LEN + NONCE_LEN..];

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: header,
            },
        )
        .map_err(|_| {
            EventLogError::Crypto(
                "AES-256-GCM authentication failed (wrong key or tampered ciphertext)".to_string(),
            )
        })?;

    String::from_utf8(plaintext)
        .map_err(|e| EventLogError::InvalidPayload(format!("decrypted payload is not UTF-8: {e}")))
}

/// 将事件切片序列化为规范 JSONL 字符串（与 `EventStreamRecorder::to_jsonl_string` 完全一致）。
pub fn serialize_records_jsonl(records: &[EventRecord]) -> io::Result<String> {
    let mut out = String::new();
    for rec in records {
        let line = serde_json::to_string(rec).map_err(io::Error::other)?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

/// 将一批事件作为单个加密会话块原子写入 `dir/session-<UTC>.bin`。
pub fn write_encrypted_session(
    dir: &Path,
    records: &[EventRecord],
    key: &[u8; 32],
) -> Result<PathBuf, EventLogError> {
    write_encrypted_session_at(dir, records, key, unix_now_secs())
}

/// 使用显式 UTC 秒时间戳将加密会话块原子写入 `dir`（便于确定性测试与自定义分块）。
pub fn write_encrypted_session_at(
    dir: &Path,
    records: &[EventRecord],
    key: &[u8; 32],
    utc_secs: i64,
) -> Result<PathBuf, EventLogError> {
    let jsonl = serialize_records_jsonl(records)?;
    let sealed = seal_session_jsonl(&jsonl, key)?;

    fs::create_dir_all(dir)?;

    let seq = SESSION_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".session.tmp.{}.{seq}", std::process::id()));
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        if let Err(e) = f.write_all(&sealed).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp_path);
            return Err(EventLogError::Io(e));
        }
    }

    // 优先使用规范名 `session-YYYY-MM-DDTHHMMSSZ.bin`；同秒多次落盘时自动追加 `-01`/`-02` 防覆写。
    let mut last_err: Option<io::Error> = None;
    for attempt in 0u32..10_000 {
        let suffix = if attempt == 0 { None } else { Some(attempt) };
        let target = dir.join(session_filename_for_utc(utc_secs, suffix));
        match fs::hard_link(&tmp_path, &target) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp_path);
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                // 回退：文件系统不支持硬链接时使用 create_new 写入，同样避免覆盖已有会话块
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                {
                    Ok(mut f) => {
                        let res = f.write_all(&sealed).and_then(|()| f.sync_all());
                        let _ = fs::remove_file(&tmp_path);
                        res?;
                        return Ok(target);
                    }
                    Err(e2) if e2.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e2) => {
                        last_err = Some(e2);
                        let _ = e;
                        break;
                    }
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(EventLogError::Io(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted session filename collision suffixes",
        )
    })))
}

/// 读取并解密单个会话块文件（供 S3-4 回放与单测使用）；任何损坏或密钥不符均返回明确错误。
pub fn load_encrypted_session(
    path: &Path,
    key: &[u8; 32],
) -> Result<Vec<EventRecord>, EventLogError> {
    let raw = fs::read(path)?;
    let jsonl = unseal_session_jsonl(&raw, key)?;
    EventStreamRecorder::load_jsonl_str(&jsonl)
        .map_err(|e| EventLogError::InvalidPayload(format!("{}: {e}", path.display())))
}

// ─── 无外部依赖的 UTC 公历日期时间编解码（Howard Hinnant 精确整数算法）───

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m64 = u64::from(m);
    let doy = (153 * (if m64 > 2 { m64 - 3 } else { m64 + 9 }) + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// 将 Unix 秒时间戳格式化为文件名安全的 UTC 时间串：`YYYY-MM-DDTHHMMSSZ`。
pub fn format_utc_timestamp(ts_secs: i64) -> String {
    let days = ts_secs.div_euclid(86_400);
    let secs_of_day = ts_secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// 构造会话块文件名：`session-YYYY-MM-DDTHHMMSSZ.bin`（或带同秒防碰撞后缀 `session-...-01.bin`）。
pub fn session_filename_for_utc(ts_secs: i64, suffix: Option<u32>) -> String {
    let stamp = format_utc_timestamp(ts_secs);
    match suffix {
        None => format!("session-{stamp}.bin"),
        Some(n) => format!("session-{stamp}-{n:02}.bin"),
    }
}

/// 从会话文件名解析 UTC Unix 秒时间戳（不读取、不解密文件）。
///
/// 支持：
/// - `session-2026-12-09T101500Z.bin`
/// - `session-2026-12-09T101500Z-01.bin`（同秒防碰撞后缀）
/// - `session-2026-12-09.bin`（纯日期简写，按当日 `00:00:00Z` 计算）
pub fn parse_session_filename_utc(name: &str) -> Option<i64> {
    let body = name.strip_prefix("session-")?.strip_suffix(".bin")?;
    let bytes = body.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = body[0..4].parse().ok()?;
    let month: u32 = body[5..7].parse().ok()?;
    let day: u32 = body[8..10].parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }

    let (hour, minute, second) = if bytes.len() == 10 {
        (0u32, 0u32, 0u32)
    } else {
        if bytes.len() < 18 || bytes[10] != b'T' || bytes[17] != b'Z' {
            return None;
        }
        // 允许 Z 后紧跟结尾，或 `-<suffix>`
        if bytes.len() > 18 && bytes[18] != b'-' {
            return None;
        }
        let hour: u32 = body[11..13].parse().ok()?;
        let minute: u32 = body[13..15].parse().ok()?;
        let second: u32 = body[15..17].parse().ok()?;
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        (hour, minute, second)
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))
}

fn system_time_to_unix_secs(st: SystemTime) -> Option<i64> {
    match st.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok(),
        Err(e) => i64::try_from(e.duration().as_secs()).ok().map(|s| -s),
    }
}

// ─── 30 天滚动清理与一键清除（D4）───

/// 按文件名内嵌 UTC 日期删除 `dir` 中超出 `days` 天的会话块文件（无需解密、无需密钥）。
///
/// - 当 `days == 0` 时，视为零保留窗口，删除全部 `session-*.bin` 会话文件；
/// - 当文件名时间戳早于/等于 `now - days * 86400` 时删除；
/// - 当系统时钟回拨（文件名时间明显晚于当前时间 > 5 分钟）或文件名无法解析日期时，自动回退使用文件 `mtime`。
pub fn prune_older_than(dir: &Path, days: u16) -> io::Result<usize> {
    prune_older_than_at(dir, days, unix_now_secs())
}

/// 使用显式当前 UTC 秒时间戳执行滚动清理（供确定性单测调用）。
pub fn prune_older_than_at(dir: &Path, days: u16, now_secs: i64) -> io::Result<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let cutoff = now_secs.saturating_sub(i64::from(days) * 86_400);
    let mut removed = 0usize;

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.starts_with("session-") || !name.ends_with(".bin") {
            continue;
        }

        if days == 0 {
            fs::remove_file(&path)?;
            removed += 1;
            continue;
        }

        let parsed_ts = parse_session_filename_utc(name);
        let effective_ts = match parsed_ts {
            Some(ts) if ts <= now_secs.saturating_add(CLOCK_SKEW_TOLERANCE_SECS) => Some(ts),
            // 文件名时间明显领先于当前时钟（时钟回拨）或无法解析：回退到文件系统 mtime
            fallback => {
                let mtime_secs = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(system_time_to_unix_secs);
                match (fallback, mtime_secs) {
                    (None, m) => m,
                    (Some(_), Some(m))
                        if m <= now_secs.saturating_add(CLOCK_SKEW_TOLERANCE_SECS) =>
                    {
                        Some(m)
                    }
                    (Some(ts), _) => Some(ts),
                }
            }
        };

        if let Some(ts) = effective_ts
            && ts <= cutoff
        {
            fs::remove_file(&path)?;
            removed += 1;
        }
    }

    Ok(removed)
}

/// 一键清除：`events/` 目录下全部会话文件、索引与临时文件清空（目录本身保留为空；目录不存在返回 `Ok(0)`）。
pub fn clear_all(dir: &Path) -> io::Result<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
        removed += 1;
    }
    Ok(removed)
}

// ─── 事件流录制器（支持纯内存 / 开发期 JSONL / 生产按会话分块 AES-256-GCM 静态加密）───

struct EncryptedSink {
    dir: PathBuf,
    key: [u8; 32],
}

impl Drop for EncryptedSink {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

/// `(InputEvent, Outcome, selected_index, select_elapsed_ms)` 事件流录制器（S0-4 ③ / S3-3）。
pub struct EventStreamRecorder {
    enabled: bool,
    next_seq: u64,
    records: Vec<EventRecord>,
    writer: Option<BufWriter<File>>,
    encrypted_sink: Option<EncryptedSink>,
    candidates_shown_at: Option<Instant>,
    last_view_rev: u64,
    last_digit_slots: Range<usize>,
}

impl Default for EventStreamRecorder {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl Drop for EventStreamRecorder {
    fn drop(&mut self) {
        // 进程退出或会话对象销毁时，将剩余未刷盘的事件作为最后一个加密会话块落盘。
        if self.enabled && self.encrypted_sink.is_some() && !self.records.is_empty() {
            let _ = self.flush_encrypted_chunk();
        }
    }
}

impl EventStreamRecorder {
    /// 创建纯内存事件流录制器（便于测试、会话内缓冲与内存直出 JSONL）。
    pub fn in_memory() -> Self {
        Self {
            enabled: true,
            next_seq: 0,
            records: Vec::new(),
            writer: None,
            encrypted_sink: None,
            candidates_shown_at: None,
            last_view_rev: 0,
            last_digit_slots: 0..0,
        }
    }

    /// 打开（或追加创建）本地明文 JSONL 文件录制事件流（仅开发期差分验证/回放夹具使用）。
    pub fn open_jsonl(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            enabled: true,
            next_seq: 0,
            records: Vec::new(),
            writer: Some(BufWriter::new(file)),
            encrypted_sink: None,
            candidates_shown_at: None,
            last_view_rev: 0,
            last_digit_slots: 0..0,
        })
    }

    /// 创建按会话分块的 AES-256-GCM 静态加密录制器。
    ///
    /// - 当 `enabled == false` 时，立即清零传入密钥且**绝不创建目录、绝不写入任何文件**；
    /// - 当 `enabled == true` 时，按会话缓冲事件并在 `flush_encrypted_chunk` / `flush` / `Drop` 时整块加密落盘。
    pub fn open_encrypted_session(events_dir: PathBuf, mut key: [u8; 32], enabled: bool) -> Self {
        if !enabled {
            key.zeroize();
            return Self {
                enabled: false,
                next_seq: 0,
                records: Vec::new(),
                writer: None,
                encrypted_sink: None,
                candidates_shown_at: None,
                last_view_rev: 0,
                last_digit_slots: 0..0,
            };
        }
        Self {
            enabled: true,
            next_seq: 0,
            records: Vec::new(),
            writer: None,
            encrypted_sink: Some(EncryptedSink {
                dir: events_dir,
                key,
            }),
            candidates_shown_at: None,
            last_view_rev: 0,
            last_digit_slots: 0..0,
        }
    }

    /// 结合 `SecretKeyProvider` 创建静态加密会话录制器；`enabled == false` 时不触碰密钥库与目录。
    pub fn open_encrypted_session_with_provider(
        events_dir: PathBuf,
        provider: &dyn SecretKeyProvider,
        key_name: &str,
        enabled: bool,
    ) -> Result<Self, EventLogError> {
        if !enabled {
            return Ok(Self::open_encrypted_session(events_dir, [0u8; 32], false));
        }
        let key = provider.load_or_create(key_name)?;
        Ok(Self::open_encrypted_session(events_dir, key, true))
    }

    /// 返回当前录制器是否启用。
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn clear_selection_state(&mut self) {
        self.candidates_shown_at = None;
        self.last_digit_slots = 0..0;
    }

    /// 清除内存已缓冲的事件与候选计时状态（用于一键清除或会话重置）。
    pub fn clear_buffer(&mut self) {
        self.records.clear();
        self.clear_selection_state();
    }

    /// 录制单步 `(InputEvent, StepOutput)`；命中 N11 `secure` 硬边界或 `enabled == false` 时
    /// 严格拒绝录制并返回 `Ok(false)`（零内存入队、零磁盘写入）。
    pub fn record(
        &mut self,
        secure: bool,
        state_before_hash: u64,
        event: InputEvent,
        out: &StepOutput,
    ) -> io::Result<bool> {
        self.record_at(secure, state_before_hash, event, out, Instant::now())
    }

    /// 供内部与测试传入指定单调时钟刻度的单步录制入口。
    pub(crate) fn record_at(
        &mut self,
        secure: bool,
        state_before_hash: u64,
        event: InputEvent,
        out: &StepOutput,
        now: Instant,
    ) -> io::Result<bool> {
        // N11 最高优先级硬边界：最外层入口即刻拦截，绝不进入序列化或写盘路径
        if secure || out.next_state.mode.contains(ModeBits::SECURE) {
            self.clear_selection_state();
            return Ok(false);
        }
        if !self.enabled {
            self.clear_selection_state();
            return Ok(false);
        }

        let selected_index =
            extract_selected_index(&event, self.last_view_rev, &self.last_digit_slots);
        let select_elapsed_ms = if selected_index.is_some() {
            self.candidates_shown_at.map(|shown| {
                now.saturating_duration_since(shown)
                    .as_millis()
                    .min(u128::from(u32::MAX)) as u32
            })
        } else {
            None
        };

        let rec = EventRecord {
            version: EVENT_RECORD_VERSION,
            seq: self.next_seq,
            state_before_hash,
            event,
            outcome: outcome_from_step(out),
            state_after_hash: out.state_hash,
            memory_epoch: out.next_state.memory_epoch,
            view_rev: out.next_state.view_rev,
            selected_index,
            select_elapsed_ms,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        if let Some(w) = &mut self.writer {
            let line = serde_json::to_string(&rec).map_err(io::Error::other)?;
            writeln!(w, "{line}")?;
        }
        self.records.push(rec);

        // 更新候选展示状态，供下一步选择事件计算 `selected_index` 与 `select_elapsed_ms`
        self.last_view_rev = out.next_state.view_rev;
        if !out.view.items.is_empty() && !out.view.grid.digit_slots.is_empty() {
            self.last_digit_slots = out.view.grid.digit_slots.clone();
            self.candidates_shown_at = Some(now);
        } else {
            self.clear_selection_state();
        }
        Ok(true)
    }

    /// 将当前会话缓冲的所有事件整块加密落盘为一个 `session-<UTC>.bin` 文件并清空缓冲。
    ///
    /// 若录制器关闭或当前无事件，返回 `Ok(None)` 且零磁盘/目录操作。
    pub fn flush_encrypted_chunk(&mut self) -> Result<Option<PathBuf>, EventLogError> {
        self.flush_encrypted_chunk_at(unix_now_secs())
    }

    /// 使用指定 UTC 秒时间戳将当前会话缓冲整块加密落盘（便于测试构造不同日期的会话块）。
    pub fn flush_encrypted_chunk_at(
        &mut self,
        utc_secs: i64,
    ) -> Result<Option<PathBuf>, EventLogError> {
        if !self.enabled || self.records.is_empty() {
            return Ok(None);
        }
        let Some(ref sink) = self.encrypted_sink else {
            return Ok(None);
        };
        let path = write_encrypted_session_at(&sink.dir, &self.records, &sink.key, utc_secs)?;
        self.records.clear();
        Ok(Some(path))
    }

    /// 刷新底层输出（JSONL 模式刷新文件缓冲；加密会话模式将缓冲事件整块加密落盘）。
    pub fn flush(&mut self) -> io::Result<()> {
        if let Some(w) = &mut self.writer {
            w.flush()?;
        }
        if self.encrypted_sink.is_some() {
            self.flush_encrypted_chunk()
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        Ok(())
    }

    /// 读取当前内存缓冲中的事件切片。
    pub fn records(&self) -> &[EventRecord] {
        &self.records
    }

    /// 取出当前已缓冲的全部事件（供宿主层统一加密落盘）。
    pub(crate) fn take_records(&mut self) -> Vec<EventRecord> {
        std::mem::take(&mut self.records)
    }

    /// 将当前已录制事件导出为 JSONL 字符串（v2 格式，每行包含 `"version":2`）。
    pub fn to_jsonl_string(&self) -> io::Result<String> {
        serialize_records_jsonl(&self.records)
    }

    /// 从 JSONL 字符串解析事件流记录（兼容 v1 旧文件与 v2 新格式，跳过空行与 `#` 注释行）。
    pub fn load_jsonl_str(text: &str) -> io::Result<Vec<EventRecord>> {
        let mut out = Vec::new();
        for (idx, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let rec: EventRecord = serde_json::from_str(trimmed).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("event stream line {}: {e}", idx + 1),
                )
            })?;
            out.push(rec);
        }
        Ok(out)
    }

    /// 从本地明文 JSONL 文件加载事件流记录。
    pub fn load_jsonl_file(path: &Path) -> io::Result<Vec<EventRecord>> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut out = Vec::new();
        for (idx, line) in reader.lines().enumerate() {
            let line = line?;
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let rec: EventRecord = serde_json::from_str(trimmed).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}:{}: {e}", path.display(), idx + 1),
                )
            })?;
            out.push(rec);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_state_hash;
    use crate::secret::FixedKeyProvider;
    use core_engine::{EmptyMemoryView, step};
    use dict::{EmptyLexicon, LexiconEntry, LexiconSnapshot, PolyphoneEntry, SuffixLexiconEntry};
    use protocol::{ContextSignal, EditState, Hash128, KeyIntent};
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn temp_events_dir(tag: &str) -> PathBuf {
        let seq = SESSION_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "taishen_event_log_test_{tag}_{}_{seq}",
            std::process::id()
        ))
    }

    struct MiniLexicon {
        full: BTreeMap<String, Vec<(String, u32)>>,
    }

    impl MiniLexicon {
        fn sample() -> Self {
            let mut full = BTreeMap::new();
            full.insert(
                "ni".to_string(),
                vec![
                    ("你".to_string(), 9000),
                    ("泥".to_string(), 4000),
                    ("拟".to_string(), 3000),
                ],
            );
            full.insert(
                "nihao".to_string(),
                vec![
                    ("你好".to_string(), 10_000),
                    ("拟好".to_string(), 2000),
                    ("泥号".to_string(), 1000),
                ],
            );
            full.insert(
                "mima".to_string(),
                vec![("密码".to_string(), 8000), ("迷茫".to_string(), 3000)],
            );
            Self { full }
        }
    }

    impl LexiconSnapshot for MiniLexicon {
        fn entry_count(&self) -> usize {
            self.full.values().map(Vec::len).sum()
        }

        fn content_hash128(&self) -> Hash128 {
            [0xAB; 16]
        }

        fn lookup_prefix(&self, prefix: &str, out: &mut Vec<LexiconEntry>) {
            for (py, list) in &self.full {
                if py.starts_with(prefix) {
                    for (w, f) in list {
                        out.push(LexiconEntry {
                            word: w.clone(),
                            freq: *f,
                            pinyin_len: py.len(),
                        });
                    }
                }
            }
        }

        fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
            if let Some(list) = self.full.get(pinyin) {
                for (w, f) in list {
                    out.push(LexiconEntry {
                        word: w.clone(),
                        freq: *f,
                        pinyin_len: pinyin.len(),
                    });
                }
            }
        }

        fn lookup_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_suffix(&self, _suffix: &str, _out: &mut Vec<SuffixLexiconEntry>) {}
        fn lookup_trad(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}

        fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
            self.full
                .get(pinyin)?
                .iter()
                .find(|(w, _)| w == word)
                .map(|(_, f)| *f)
        }

        fn is_common_word(&self, _word: &str) -> bool {
            false
        }
        fn common_rank(&self, _word: &str) -> Option<u32> {
            None
        }
        fn common_rank_for_pinyin(
            &self,
            _pinyin: &str,
            _is_complete: bool,
            _word: &str,
        ) -> Option<u32> {
            None
        }
        fn lookup_common_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_common_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_common_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_common_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
        fn word_domain(&self, _word: &str) -> Option<usize> {
            None
        }
        fn domain_name(&self, _id: usize) -> Option<&str> {
            None
        }
        fn domain_count(&self) -> usize {
            0
        }
        fn lookup_domain_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_domain_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_domain_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
        fn lookup_domain_exact_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
        fn bigram_available(&self) -> bool {
            false
        }
        fn bigram_score(&self, _prev: &str, _next: &str) -> u32 {
            0
        }
        fn has_polyphone_misread(&self) -> bool {
            false
        }
        fn lookup_polyphone_misread(&self, _key: &str, _limit: usize) -> Vec<PolyphoneEntry> {
            Vec::new()
        }
        fn is_primary_reading(&self, _k: &str, _c: bool, _w: &str, _f: u32) -> bool {
            true
        }
        fn word_hints(&self, _k: &str, _c: bool, _w: &str, _f: u32) -> (bool, Option<u32>) {
            (true, None)
        }
        fn canonical_pinyin_for_word(&self, _word: &str) -> Option<String> {
            None
        }
        fn for_each_full_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
        fn for_each_bigram_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
    }

    fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
        !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn event_recorder_jsonl_roundtrip_and_n11_secure_suppression() {
        let dir =
            std::env::temp_dir().join(format!("taishen_event_rec_test_{}", std::process::id()));
        let path = dir.join("stream.jsonl");
        let _ = fs::remove_file(&path);

        let mut rec = EventStreamRecorder::open_jsonl(&path).expect("open jsonl");
        let mut st = EditState::default();

        // 正常事件：记录成功（v2 格式）
        let ev1 = InputEvent::Key {
            intent: KeyIntent::Char('n'),
        };
        let h0 = edit_state_hash(&st);
        let out1 = step(&EmptyLexicon, &EmptyMemoryView, &st, ev1.clone());
        assert!(rec.record(false, h0, ev1, &out1).expect("record normal"));
        st = out1.next_state;

        // N11：切入 secure=true 必须拒绝录制（即使调用方传 secure=false，也由 next_state.mode 拦截）
        let ev_sec = InputEvent::ContextUpdate(ContextSignal {
            secure: true,
            ..ContextSignal::default()
        });
        let h1 = edit_state_hash(&st);
        let out_sec = step(&EmptyLexicon, &EmptyMemoryView, &st, ev_sec.clone());
        assert!(
            !rec.record(false, h1, ev_sec, &out_sec)
                .expect("suppress secure")
        );
        st = out_sec.next_state;

        // secure 态下后续按键一律拒绝录制
        let ev_secret_key = InputEvent::Key {
            intent: KeyIntent::Char('p'),
        };
        let out_k = step(&EmptyLexicon, &EmptyMemoryView, &st, ev_secret_key.clone());
        assert!(
            !rec.record(true, edit_state_hash(&st), ev_secret_key, &out_k)
                .expect("suppress secret key")
        );

        rec.flush().expect("flush");
        assert_eq!(rec.records().len(), 1);
        assert_eq!(rec.records()[0].version, EVENT_RECORD_VERSION);
        assert_eq!(rec.records()[0].selected_index, None);
        assert_eq!(rec.records()[0].select_elapsed_ms, None);

        let loaded = EventStreamRecorder::load_jsonl_file(&path).expect("load jsonl");
        assert_eq!(loaded, rec.records());
        let text = rec.to_jsonl_string().expect("jsonl string");
        assert!(text.contains("\"version\":2"));
        assert_eq!(
            EventStreamRecorder::load_jsonl_str(&text).expect("parse str"),
            loaded
        );
        assert!(!text.contains("\"p\""));

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn legacy_v1_jsonl_without_selection_fields_remains_readable() {
        let mut st = EditState::default();
        let ev = InputEvent::Key {
            intent: KeyIntent::Char('a'),
        };
        let out = step(&EmptyLexicon, &EmptyMemoryView, &st, ev.clone());
        let before = edit_state_hash(&st);
        st = out.next_state.clone();

        // 构造不含 version / selected_index / select_elapsed_ms 的旧版 v1 JSONL 行
        let v1_json = serde_json::json!({
            "seq": 0,
            "state_before_hash": before,
            "event": ev,
            "outcome": outcome_from_step(&out),
            "state_after_hash": out.state_hash,
            "memory_epoch": st.memory_epoch,
            "view_rev": st.view_rev,
        });
        let line = serde_json::to_string(&v1_json).expect("serialize v1");
        let parsed = EventStreamRecorder::load_jsonl_str(&line).expect("parse v1 jsonl");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].version, 1);
        assert_eq!(parsed[0].selected_index, None);
        assert_eq!(parsed[0].select_elapsed_ms, None);
    }

    #[test]
    fn encrypted_session_roundtrip_captures_selected_index_and_elapsed_ms() {
        let dir = temp_events_dir("roundtrip");
        let _ = fs::remove_dir_all(&dir);
        let provider = FixedKeyProvider::deterministic_for_test();
        let key = provider.load_or_create(EVENT_LOG_KEY_NAME).expect("key");

        let lex = MiniLexicon::sample();
        let mut rec = EventStreamRecorder::open_encrypted_session_with_provider(
            dir.clone(),
            &provider,
            EVENT_LOG_KEY_NAME,
            true,
        )
        .expect("open encrypted session");

        let mut st = EditState::default();
        let t0 = Instant::now();

        let mut last_candidates = Vec::new();
        // 输入 "nihao" 展示候选（至少含 MiniLexicon 的 3 个词条）
        for (i, ch) in "nihao".chars().enumerate() {
            let ev = InputEvent::Key {
                intent: KeyIntent::Char(ch),
            };
            let h = edit_state_hash(&st);
            let out = step(&lex, &EmptyMemoryView, &st, ev.clone());
            assert!(
                rec.record_at(
                    false,
                    h,
                    ev,
                    &out,
                    t0 + Duration::from_millis(i as u64 * 20)
                )
                .expect("record char")
            );
            last_candidates = out.view.items.clone();
            st = out.next_state;
        }
        assert!(
            st.page_len >= 3,
            "expected >= 3 candidates, got {}",
            st.page_len
        );
        let expected_slot1_text = last_candidates[1].text.clone();
        let displayed_rev = st.view_rev;

        // 1) 非确认操作 CandidateOpKind::Pin 不应记为 selected_index
        let pin_ev = InputEvent::CandidateOp {
            rev: displayed_rev,
            index: 1,
            op: CandidateOpKind::Pin,
        };
        let pin_out = step(&lex, &EmptyMemoryView, &st, pin_ev.clone());
        rec.record_at(
            false,
            edit_state_hash(&st),
            pin_ev,
            &pin_out,
            t0 + Duration::from_millis(120),
        )
        .expect("record pin");
        st = pin_out.next_state;
        assert_eq!(rec.records().last().unwrap().selected_index, None);
        assert_eq!(rec.records().last().unwrap().select_elapsed_ms, None);

        // 2) 175ms 后通过 CandidateOpKind::Click 选择第 2 个候选（0-based index=1）
        let click_ev = InputEvent::CandidateOp {
            rev: st.view_rev,
            index: 1,
            op: CandidateOpKind::Click,
        };
        let click_out = step(&lex, &EmptyMemoryView, &st, click_ev.clone());
        rec.record_at(
            false,
            edit_state_hash(&st),
            click_ev,
            &click_out,
            t0 + Duration::from_millis(295),
        )
        .expect("record click");
        st = click_out.next_state;
        let click_rec = rec.records().last().unwrap();
        assert_eq!(click_rec.selected_index, Some(1));
        assert_eq!(click_rec.select_elapsed_ms, Some(175));
        assert_eq!(
            click_rec.outcome.commit.as_deref(),
            Some(expected_slot1_text.as_str())
        );

        // 3) 再输入 "ni" 并用数字键 '2'（SelectDigit(2) -> 0-based slot 1）选择
        let mut ni_candidates = Vec::new();
        for (i, ch) in "ni".chars().enumerate() {
            let ev = InputEvent::Key {
                intent: KeyIntent::Char(ch),
            };
            let h = edit_state_hash(&st);
            let out = step(&lex, &EmptyMemoryView, &st, ev.clone());
            rec.record_at(
                false,
                h,
                ev,
                &out,
                t0 + Duration::from_millis(400 + i as u64 * 15),
            )
            .expect("record ni");
            ni_candidates = out.view.items.clone();
            st = out.next_state;
        }
        let expected_ni_slot1 = ni_candidates[1].text.clone();
        let digit_ev = InputEvent::Key {
            intent: KeyIntent::SelectDigit(2),
        };
        let digit_out = step(&lex, &EmptyMemoryView, &st, digit_ev.clone());
        rec.record_at(
            false,
            edit_state_hash(&st),
            digit_ev,
            &digit_out,
            t0 + Duration::from_millis(505),
        )
        .expect("record digit select");
        let digit_rec = rec.records().last().unwrap();
        assert_eq!(digit_rec.selected_index, Some(1));
        assert_eq!(digit_rec.select_elapsed_ms, Some(90));
        assert_eq!(
            digit_rec.outcome.commit.as_deref(),
            Some(expected_ni_slot1.as_str())
        );

        let expected_records = rec.records().to_vec();
        let expected_jsonl = rec.to_jsonl_string().expect("jsonl");

        let chunk_path = rec
            .flush_encrypted_chunk_at(1_796_811_300) // 2026-12-09T10:15:00Z
            .expect("flush encrypted chunk")
            .expect("chunk file path");
        assert!(
            chunk_path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("session-2026-12-09T101500Z")
        );
        assert!(rec.records().is_empty(), "records cleared after flush");

        // 密文文件里绝不能出现任何明文（中文候选、上屏文本、拼音串、JSON 字段名）
        let raw_cipher = fs::read(&chunk_path).expect("read encrypted chunk");
        assert_eq!(&raw_cipher[..4], &EVENT_CHUNK_MAGIC);
        for forbidden in [
            "你好".as_bytes(),
            "拟好".as_bytes(),
            "nihao".as_bytes(),
            "selected_index".as_bytes(),
        ] {
            assert!(
                !contains_subslice(&raw_cipher, forbidden),
                "ciphertext leaked plaintext pattern: {:?}",
                String::from_utf8_lossy(forbidden)
            );
        }

        // 解密回环与原始 JSONL 与结构逐字段相等
        let unsealed = unseal_session_jsonl(&raw_cipher, &key).expect("unseal");
        assert_eq!(unsealed, expected_jsonl);
        let loaded = load_encrypted_session(&chunk_path, &key).expect("load encrypted");
        assert_eq!(loaded, expected_records);

        // 反证 3：使用错误密钥解密必须返回明确错误，不许静默返回空 Vec
        let mut wrong_key = key;
        wrong_key[0] ^= 0x01;
        let err = load_encrypted_session(&chunk_path, &wrong_key).unwrap_err();
        assert!(
            matches!(err, EventLogError::Crypto(_)),
            "wrong key must return EventLogError::Crypto, got {err:?}"
        );

        // 篡改单比特密文同样必须返回错误
        let mut tampered = raw_cipher;
        let last = tampered.len() - 1;
        tampered[last] ^= 0x80;
        let bad_path = dir.join("tampered.bin");
        fs::write(&bad_path, &tampered).expect("write tampered");
        let err2 = load_encrypted_session(&bad_path, &key).unwrap_err();
        assert!(matches!(err2, EventLogError::Crypto(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn n11_property_random_secure_and_normal_sequences_have_zero_plaintext_in_ciphertext() {
        let dir = temp_events_dir("n11_prop");
        let _ = fs::remove_dir_all(&dir);
        let provider = FixedKeyProvider::deterministic_for_test();
        let key = provider.load_or_create(EVENT_LOG_KEY_NAME).expect("key");
        let lex = MiniLexicon::sample();

        let mut rec = EventStreamRecorder::open_encrypted_session_with_provider(
            dir.clone(),
            &provider,
            EVENT_LOG_KEY_NAME,
            true,
        )
        .expect("open encrypted session");

        // 确定性 LCG 伪随机生成器，模拟 32 轮随机切换 secure=true/false 与输入/选词序列
        let mut rng: u64 = 0x5EED_CAFE_2026_1209;
        let next_u64 = |s: &mut u64| -> u64 {
            *s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *s
        };

        let mut st = EditState::default();
        let mut expected_normal_commits: Vec<String> = Vec::new();
        let secret_tokens = ["SuperSecret99", "mima", "密码", "zxcvbnm"];

        for round in 0..32u64 {
            let enter_secure = (next_u64(&mut rng) & 1) == 0 || round % 3 == 0;
            let ctx_ev = InputEvent::ContextUpdate(ContextSignal {
                secure: enter_secure,
                ..ContextSignal::default()
            });
            let h = edit_state_hash(&st);
            let out = step(&lex, &EmptyMemoryView, &st, ctx_ev.clone());
            let recorded = rec.record(enter_secure, h, ctx_ev, &out).expect("ctx");
            assert_eq!(recorded, !enter_secure);
            st = out.next_state;

            if enter_secure {
                // 在安全态下输入敏感拼音与密码文本
                for ch in "mimaSuperSecret99zxcvbnm".chars() {
                    let ev = InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    };
                    let h2 = edit_state_hash(&st);
                    let out2 = step(&lex, &EmptyMemoryView, &st, ev.clone());
                    // 故意传 secure=false 验证 next_state.mode 含 SECURE 也能拦截
                    assert!(!rec.record(false, h2, ev, &out2).expect("secure suppress"));
                    st = out2.next_state;
                }
            } else {
                // 正常态下输入 "nihao" 并随机选第 0 或第 1 个候选
                for ch in "nihao".chars() {
                    let ev = InputEvent::Key {
                        intent: KeyIntent::Char(ch),
                    };
                    let h2 = edit_state_hash(&st);
                    let out2 = step(&lex, &EmptyMemoryView, &st, ev.clone());
                    assert!(rec.record(false, h2, ev, &out2).expect("normal char"));
                    st = out2.next_state;
                }
                let pick = (next_u64(&mut rng) % 2) as u16;
                let ev = InputEvent::CandidateOp {
                    rev: st.view_rev,
                    index: pick,
                    op: CandidateOpKind::Click,
                };
                let h2 = edit_state_hash(&st);
                let out2 = step(&lex, &EmptyMemoryView, &st, ev.clone());
                if let Some(c) = out2.host_tx.as_ref().and_then(|tx| tx.commit_text.clone()) {
                    expected_normal_commits.push(c);
                }
                assert!(rec.record(false, h2, ev, &out2).expect("normal pick"));
                st = out2.next_state;
            }
        }

        assert!(
            !expected_normal_commits.is_empty(),
            "test must record normal commits to meaningfully check ciphertext"
        );
        let chunk_path = rec
            .flush_encrypted_chunk()
            .expect("flush")
            .expect("chunk written");

        // 门禁断言 1：密文文件原始二进制中搜索全部敏感串与正常中文/拼音/上屏文本均必须 0 命中
        let raw_cipher = fs::read(&chunk_path).expect("read cipher");
        let mut needles: Vec<&[u8]> = vec![
            "你好".as_bytes(),
            "拟好".as_bytes(),
            "nihao".as_bytes(),
            "CandidateOp".as_bytes(),
        ];
        for tok in secret_tokens {
            needles.push(tok.as_bytes());
        }
        for commit in &expected_normal_commits {
            needles.push(commit.as_bytes());
        }
        for needle in needles {
            assert!(
                !contains_subslice(&raw_cipher, needle),
                "N11/encryption violation: found plaintext {:?} inside encrypted chunk",
                String::from_utf8_lossy(needle)
            );
        }

        // 门禁断言 2：解密后的明文 JSONL 中，任何 secure=true 期间的敏感词也必须 0 命中
        let decrypted_jsonl = unseal_session_jsonl(&raw_cipher, &key).expect("unseal");
        for tok in secret_tokens {
            assert!(
                !decrypted_jsonl.contains(tok),
                "N11 violation: secure token {tok:?} leaked into decrypted EventLog"
            );
        }
        let loaded = load_encrypted_session(&chunk_path, &key).expect("load");
        assert!(
            loaded
                .iter()
                .all(|r| !matches!(r.event, InputEvent::ContextUpdate(c) if c.secure)),
            "no secure ContextUpdate may exist in EventLog"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn event_log_disabled_performs_zero_writes_and_never_creates_dir() {
        let dir = temp_events_dir("disabled_zero_write");
        let _ = fs::remove_dir_all(&dir);
        assert!(!dir.exists());

        let provider = FixedKeyProvider::deterministic_for_test();
        let mut rec = EventStreamRecorder::open_encrypted_session_with_provider(
            dir.clone(),
            &provider,
            EVENT_LOG_KEY_NAME,
            false,
        )
        .expect("open disabled");
        assert!(!rec.is_enabled());

        let st = EditState::default();
        let ev = InputEvent::Key {
            intent: KeyIntent::Char('a'),
        };
        let out = step(&EmptyLexicon, &EmptyMemoryView, &st, ev.clone());
        assert!(!rec.record(false, edit_state_hash(&st), ev, &out).unwrap());
        assert!(rec.records().is_empty());
        assert_eq!(rec.flush_encrypted_chunk().unwrap(), None);
        rec.flush().unwrap();
        drop(rec);

        // 红线断言：关闭 event_log_enabled 后目录必须不存在（零写入）
        assert!(
            !dir.exists(),
            "disabled event log must never create directory or write files"
        );
    }

    #[test]
    fn utc_filename_roundtrip_and_30_day_rolling_prune_and_clear_all() {
        // 校验 UTC 日期格式与反解析（含闰年与 2026-12-09 示例）
        let ts_sample = days_from_civil(2026, 12, 9) * 86_400 + 10 * 3600 + 15 * 60;
        assert_eq!(format_utc_timestamp(ts_sample), "2026-12-09T101500Z");
        assert_eq!(
            parse_session_filename_utc("session-2026-12-09T101500Z.bin"),
            Some(ts_sample)
        );
        assert_eq!(
            parse_session_filename_utc("session-2026-12-09T101500Z-03.bin"),
            Some(ts_sample)
        );
        let ts_leap = days_from_civil(2024, 2, 29) * 86_400;
        assert_eq!(format_utc_timestamp(ts_leap), "2024-02-29T000000Z");
        assert_eq!(
            parse_session_filename_utc("session-2025-02-29T000000Z.bin"),
            None
        );

        // D5 #3：构造 31 个不同日期文件（今天 0 天前 .. 30 天前）
        let dir = temp_events_dir("prune_31");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        let now = ts_sample;
        for age_days in 0..31i64 {
            let file_ts = now - age_days * 86_400;
            let name = session_filename_for_utc(file_ts, None);
            // 故意写占位字节，证明 prune_older_than 不读取也不解密文件
            fs::write(dir.join(name), b"opaque-encrypted-bytes").expect("write dummy");
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 31);

        // prune_older_than(30) 后只剩 30 天内（age 0..=29 共 30 个文件）
        let removed_30 = prune_older_than_at(&dir, 30, now).expect("prune 30");
        assert_eq!(removed_30, 1);
        let remaining: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(remaining.len(), 30);
        let oldest_name = session_filename_for_utc(now - 30 * 86_400, None);
        assert!(
            !remaining.contains(&oldest_name),
            "30-day-old file must be pruned"
        );

        // 反证 2：把天数改成 0 → 清理后目录应为空
        let removed_0 = prune_older_than_at(&dir, 0, now).expect("prune 0");
        assert_eq!(removed_0, 30);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // D5 #4：一键清除 clear_all 清空全部会话文件与索引文件
        fs::write(dir.join("session-2026-12-09T101500Z.bin"), b"a").unwrap();
        fs::write(dir.join("index.json"), b"{}").unwrap();
        let cleared = clear_all(&dir).expect("clear_all");
        assert_eq!(cleared, 2);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_falls_back_to_mtime_on_clock_rollback() {
        let dir = temp_events_dir("clock_rollback");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        // 文件名被写为未来时间（例如系统时钟随后被回拨了 10 天），但真实 mtime 是当前时刻
        let actual_now = unix_now_secs();
        let future_name = session_filename_for_utc(actual_now + 10 * 86_400, None);
        fs::write(dir.join(&future_name), b"x").expect("write");

        // 以「当前时间 + 35 天」作为 now 执行 30 天清理：filename 比 now+35d 小 25 天本来会被保留，
        // 但在时钟回拨场景（filename 晚于 now > 5 分钟）会回退到 mtime；
        // 测试相反方向：now = actual_now - 35d 时，filename 领先 now 45 天 → 触发 mtime 回退；
        // 若 mtime 在 35 天前，以 actual_now + 35d 测：把 filename 设为 actual_now + 100d（领先 now 65 天），
        // 此时 mtime = actual_now（比 now=actual_now+35d 早 35 天 > 30 天）→ 应被清理！
        let far_future_name = session_filename_for_utc(actual_now + 100 * 86_400, None);
        fs::write(dir.join(&far_future_name), b"y").expect("write");
        let _ = fs::remove_file(dir.join(&future_name));

        let simulated_now = actual_now + 35 * 86_400;
        let removed = prune_older_than_at(&dir, 30, simulated_now).expect("prune rollback");
        assert_eq!(
            removed, 1,
            "future-dated file after clock rollback should fall back to mtime and be pruned"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_wall_clock_select_elapsed_ms_is_measured() {
        let lex = MiniLexicon::sample();
        let mut rec = EventStreamRecorder::in_memory();
        let mut st = EditState::default();

        for ch in "ni".chars() {
            let ev = InputEvent::Key {
                intent: KeyIntent::Char(ch),
            };
            let h = edit_state_hash(&st);
            let out = step(&lex, &EmptyMemoryView, &st, ev.clone());
            rec.record(false, h, ev, &out).expect("char");
            st = out.next_state;
        }
        std::thread::sleep(Duration::from_millis(15));
        let ev = InputEvent::Key {
            intent: KeyIntent::Confirm,
        };
        let h = edit_state_hash(&st);
        let out = step(&lex, &EmptyMemoryView, &st, ev.clone());
        rec.record(false, h, ev, &out).expect("confirm");

        let last = rec.records().last().unwrap();
        assert_eq!(last.selected_index, Some(0));
        let elapsed = last.select_elapsed_ms.expect("elapsed recorded");
        assert!(
            elapsed >= 10,
            "expected select_elapsed_ms >= 10ms after 15ms sleep, got {elapsed}"
        );
    }

    #[test]
    fn drop_flushes_encrypted_session_and_same_second_collisions_never_overwrite() {
        let dir = temp_events_dir("drop_and_collision");
        let _ = fs::remove_dir_all(&dir);
        let provider = FixedKeyProvider::deterministic_for_test();
        let key = provider.load_or_create(EVENT_LOG_KEY_NAME).unwrap();

        let st = EditState::default();
        let ev1 = InputEvent::Key {
            intent: KeyIntent::Char('a'),
        };
        let out1 = step(&EmptyLexicon, &EmptyMemoryView, &st, ev1.clone());
        let ev2 = InputEvent::Key {
            intent: KeyIntent::Char('b'),
        };
        let out2 = step(&EmptyLexicon, &EmptyMemoryView, &st, ev2.clone());

        // 同秒两次显式刷盘：生成 session-...bin 与 session-...-01.bin，互不覆盖
        let ts = days_from_civil(2026, 12, 9) * 86_400 + 10 * 3600 + 15 * 60;
        let mut r1 = EventStreamRecorder::open_encrypted_session(dir.clone(), key, true);
        r1.record(false, edit_state_hash(&st), ev1.clone(), &out1)
            .unwrap();
        let p1 = r1.flush_encrypted_chunk_at(ts).unwrap().unwrap();

        let mut r2 = EventStreamRecorder::open_encrypted_session(dir.clone(), key, true);
        r2.record(false, edit_state_hash(&st), ev2, &out2).unwrap();
        let p2 = r2.flush_encrypted_chunk_at(ts).unwrap().unwrap();
        assert_ne!(p1, p2);
        assert_eq!(load_encrypted_session(&p1, &key).unwrap().len(), 1);
        assert_eq!(load_encrypted_session(&p2, &key).unwrap().len(), 1);

        // Drop 自动落盘（不手动调 flush）
        {
            let mut r_drop = EventStreamRecorder::open_encrypted_session(dir.clone(), key, true);
            r_drop
                .record(false, edit_state_hash(&st), ev1, &out1)
                .unwrap();
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_dpapi_end_to_end_with_encrypted_event_session() {
        use crate::secret::PlatformSecretProvider;

        let base = temp_events_dir("dpapi_e2e");
        let _ = fs::remove_dir_all(&base);
        let secrets_dir = base.join("secrets");
        let events_dir = base.join("events");

        let provider = PlatformSecretProvider::with_dir(secrets_dir);
        let mut rec = EventStreamRecorder::open_encrypted_session_with_provider(
            events_dir.clone(),
            &provider,
            EVENT_LOG_KEY_NAME,
            true,
        )
        .expect("open with Windows DPAPI");

        let lex = MiniLexicon::sample();
        let mut st = EditState::default();
        for ch in "nihao".chars() {
            let ev = InputEvent::Key {
                intent: KeyIntent::Char(ch),
            };
            let h = edit_state_hash(&st);
            let out = step(&lex, &EmptyMemoryView, &st, ev.clone());
            rec.record(false, h, ev, &out).unwrap();
            st = out.next_state;
        }
        let path = rec.flush_encrypted_chunk().unwrap().unwrap();

        // 通过 DPAPI 重新加载密钥并解密回环
        let key_reloaded = provider.load_or_create(EVENT_LOG_KEY_NAME).unwrap();
        let loaded = load_encrypted_session(&path, &key_reloaded).unwrap();
        assert_eq!(loaded.len(), 5);

        let _ = fs::remove_dir_all(&base);
    }
}
