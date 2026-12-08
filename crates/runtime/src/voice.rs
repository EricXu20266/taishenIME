//! 语音输入模块 — VAD 语音活动检测 + Whisper 本机回环 HTTP 转写（N12 硬约束）。
//!
//! N12 安全红线（`docs/ARCHITECTURE-OMNIPLATFORM.md` §9 / N12）：
//! - **唯一网络模块**：整个工作区仅本模块允许发起本地回环 TCP 连接；
//! - **双层回环校验**：
//!   1. URL 入口严格通过 [`crate::is_loopback_url`]（仅允许 `127.0.0.1` / `[::1]` / `localhost`，
//!      拒绝一切外部域名/IP、userinfo `@`、反斜杠、控制字符与非法端口）；
//!   2. DNS/地址解析后逐一校验 `SocketAddr::ip().is_loopback()`，阻断 `/etc/hosts` 劫持或 DNS Rebinding，
//!      未通过前绝不调用 `TcpStream::connect*`。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use crate::log_sink;

/// VAD 配置（默认值对齐泰深收敛参数）。
#[derive(Clone, Copy, Debug)]
pub struct VadConfig {
    pub sample_rate: u32,
    pub energy_threshold: f32,
    pub silence_timeout_sec: f32,
    pub min_speech_duration_sec: f32,
    pub max_speech_duration_sec: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16000,
            energy_threshold: 0.02,
            silence_timeout_sec: 1.8,
            min_speech_duration_sec: 0.8,
            max_speech_duration_sec: 15.0,
        }
    }
}

/// VAD 状态。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VadState {
    Silence,
    Speech,
    PendingTranscribe,
}

/// VAD 处理结果。
pub struct VadResult {
    pub state: VadState,
    pub should_transcribe: bool,
}

/// 语音活动检测器。
pub struct VoiceActivityDetector {
    config: VadConfig,
    state: VadState,
    silence_samples: usize,
    speech_samples: usize,
}

impl VoiceActivityDetector {
    pub fn new(config: VadConfig) -> Self {
        Self {
            config,
            state: VadState::Silence,
            silence_samples: 0,
            speech_samples: 0,
        }
    }

    pub fn process_frame(&mut self, frame: &[f32]) -> VadResult {
        if frame.is_empty() {
            return VadResult {
                state: self.state,
                should_transcribe: false,
            };
        }
        let rms = compute_rms(frame);
        let is_speech = rms > self.config.energy_threshold;
        let frame_len = frame.len();

        match self.state {
            VadState::Silence => {
                if is_speech {
                    self.state = VadState::Speech;
                    self.speech_samples = frame_len;
                    self.silence_samples = 0;
                }
            }
            VadState::Speech => {
                if is_speech {
                    self.speech_samples += frame_len;
                    self.silence_samples = 0;
                    let max_samples = (self.config.max_speech_duration_sec
                        * self.config.sample_rate as f32)
                        as usize;
                    if self.speech_samples >= max_samples {
                        self.state = VadState::Silence;
                        return VadResult {
                            state: VadState::PendingTranscribe,
                            should_transcribe: true,
                        };
                    }
                } else {
                    self.silence_samples += frame_len;
                    let silence_threshold =
                        (self.config.silence_timeout_sec * self.config.sample_rate as f32) as usize;
                    if self.silence_samples >= silence_threshold {
                        let min_samples = (self.config.min_speech_duration_sec
                            * self.config.sample_rate as f32)
                            as usize;
                        if self.speech_samples >= min_samples {
                            self.state = VadState::Silence;
                            return VadResult {
                                state: VadState::PendingTranscribe,
                                should_transcribe: true,
                            };
                        }
                        self.state = VadState::Silence;
                        self.speech_samples = 0;
                        self.silence_samples = 0;
                    }
                }
            }
            VadState::PendingTranscribe => {
                self.state = VadState::Silence;
                self.speech_samples = 0;
                self.silence_samples = 0;
            }
        }

        VadResult {
            state: self.state,
            should_transcribe: false,
        }
    }

    pub fn flush_remaining(&mut self) -> bool {
        let had_speech = self.state == VadState::Speech;
        let min_samples =
            (self.config.min_speech_duration_sec * self.config.sample_rate as f32) as usize;
        let enough = self.speech_samples >= min_samples;
        self.state = VadState::Silence;
        self.speech_samples = 0;
        self.silence_samples = 0;
        had_speech && enough
    }

    pub fn state(&self) -> VadState {
        self.state
    }
}

/// 计算帧 RMS 能量。
pub fn compute_rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for &s in frame {
        sum += (s as f64) * (s as f64);
    }
    (sum / frame.len() as f64).sqrt() as f32
}

/// 转写错误。
#[derive(Debug, PartialEq, Eq)]
pub enum VoiceError {
    /// N12 安全拦截：目标地址不是本机回环地址（127.0.0.1 / ::1 / localhost）。
    NonLoopbackBlocked(String),
    /// 网络错误（连接失败 / 请求失败 / 协议畸形）。
    Network(String),
    /// 服务端返回非 2xx HTTP 状态码。
    Http(u16, String),
    /// 超时。
    Timeout,
    /// 识别结果为空。
    Empty,
}

impl std::fmt::Display for VoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VoiceError::NonLoopbackBlocked(u) => write!(f, "N12 拒绝非本机回环地址: {u}"),
            VoiceError::Network(e) => write!(f, "网络错误: {e}"),
            VoiceError::Http(code, body) => write!(f, "HTTP {code}: {body}"),
            VoiceError::Timeout => write!(f, "转写超时"),
            VoiceError::Empty => write!(f, "识别结果为空"),
        }
    }
}

impl std::error::Error for VoiceError {}

/// 解析并强校验本机回环 `http://host[:port][/base]` 为 `(host_port, /base/inference)`。
///
/// N12 硬边界：仅允许 `http://` + 本机回环主机（`127.0.0.1` / `[::1]` / `localhost`）。
pub fn parse_inference_url(server_url: &str) -> Result<(String, String), VoiceError> {
    let trimmed = server_url.trim().trim_end_matches('/');
    if !crate::is_loopback_url(trimmed) {
        return Err(VoiceError::NonLoopbackBlocked(server_url.to_string()));
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("HTTP://"))
        .ok_or_else(|| {
            VoiceError::NonLoopbackBlocked(format!("仅支持本机 http:// URL: {server_url}"))
        })?;
    let (authority, base_path) = match rest.find('/') {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(VoiceError::NonLoopbackBlocked(server_url.to_string()));
    }
    let has_port = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.contains("]:")
    } else {
        authority.contains(':')
    };
    let host_port = if has_port {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    let req_path = if base_path.is_empty() {
        "/inference".to_string()
    } else {
        format!("{base_path}/inference")
    };
    Ok((host_port, req_path))
}

/// 解析目标地址并强制校验全部解析结果均属于本机回环 IP（防止 DNS/hosts 劫持绕过 N12）。
fn resolve_loopback_addr(host_port: &str, original_url: &str) -> Result<SocketAddr, VoiceError> {
    let addrs: Vec<SocketAddr> = host_port
        .to_socket_addrs()
        .map_err(|e| VoiceError::Network(e.to_string()))?
        .collect();
    if addrs.is_empty() {
        return Err(VoiceError::Network(format!("无法解析地址: {host_port}")));
    }
    if addrs.iter().any(|addr| !addr.ip().is_loopback()) {
        return Err(VoiceError::NonLoopbackBlocked(format!(
            "地址解析结果含非回环 IP: {original_url}"
        )));
    }
    Ok(addrs[0])
}

fn build_multipart_body(wav: &[u8], language: &str) -> (&'static str, Vec<u8>) {
    const BOUNDARY: &str = "----TaishenVoiceBoundary7f9a3c";
    let clean_lang: String = language
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect();
    let lang = if clean_lang.is_empty() {
        "zh"
    } else {
        clean_lang.as_str()
    };

    let mut body = Vec::with_capacity(wav.len() + 384);
    body.extend_from_slice(b"--");
    body.extend_from_slice(BOUNDARY.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(BOUNDARY.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n");
    body.extend_from_slice(lang.as_bytes());
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(BOUNDARY.as_bytes());
    body.extend_from_slice(b"--\r\n");
    (BOUNDARY, body)
}

fn map_io_err(err: std::io::Error) -> VoiceError {
    match err.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => VoiceError::Timeout,
        _ => VoiceError::Network(err.to_string()),
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn try_decode_chunked(buf: &[u8]) -> Result<Option<Vec<u8>>, VoiceError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let Some(rel_eol) = find_bytes(&buf[pos..], b"\r\n") else {
            return Ok(None);
        };
        let size_line = std::str::from_utf8(&buf[pos..pos + rel_eol])
            .map_err(|e| VoiceError::Network(format!("chunk 头编码错误: {e}")))?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|e| VoiceError::Network(format!("chunk 长度非法: {e}")))?;
        pos += rel_eol + 2;
        if chunk_len == 0 {
            if buf.len() < pos + 2 {
                return Ok(None);
            }
            return Ok(Some(out));
        }
        if buf.len() < pos + chunk_len + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&buf[pos..pos + chunk_len]);
        pos += chunk_len;
        if &buf[pos..pos + 2] != b"\r\n" {
            return Err(VoiceError::Network("chunk 缺少 CRLF 结尾".to_string()));
        }
        pos += 2;
    }
}

fn read_http_response(stream: &mut TcpStream) -> Result<(u16, Vec<u8>), VoiceError> {
    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        if let Some(pos) = find_bytes(&raw, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if raw.len() > 64 * 1024 {
            return Err(VoiceError::Network("HTTP 响应头过大".to_string()));
        }
        let n = stream.read(&mut tmp).map_err(map_io_err)?;
        if n == 0 {
            return Err(VoiceError::Network("HTTP 响应提前断开".to_string()));
        }
        raw.extend_from_slice(&tmp[..n]);
    }

    let head_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|e| VoiceError::Network(format!("HTTP 响应头编码错误: {e}")))?;
    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| VoiceError::Network(format!("HTTP 状态行非法: {status_line}")))?;

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().ok();
            } else if key.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    let mut body = raw[header_end + 4..].to_vec();
    if is_chunked {
        loop {
            if let Some(decoded) = try_decode_chunked(&body)? {
                return Ok((status_code, decoded));
            }
            let n = stream.read(&mut tmp).map_err(map_io_err)?;
            if n == 0 {
                return Err(VoiceError::Network("chunked 响应未完整即断开".to_string()));
            }
            body.extend_from_slice(&tmp[..n]);
        }
    } else if let Some(expected_len) = content_length {
        while body.len() < expected_len {
            let n = stream.read(&mut tmp).map_err(map_io_err)?;
            if n == 0 {
                return Err(VoiceError::Network(
                    "HTTP 响应体未达 Content-Length 即断开".to_string(),
                ));
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(expected_len);
    } else {
        loop {
            let n = stream.read(&mut tmp).map_err(map_io_err)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
    }

    Ok((status_code, body))
}

/// 转写 WAV 音频（严格仅允许本机回环 whisper-server，违反 N12 立即返回 `NonLoopbackBlocked`）。
pub fn transcribe(wav: &[u8], server_url: &str, language: &str) -> Result<String, VoiceError> {
    let (host_port, req_path) = parse_inference_url(server_url)?;
    let addr = resolve_loopback_addr(&host_port, server_url)?;
    let (boundary, body) = build_multipart_body(wav, language);

    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(map_io_err)?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));

    let header = format!(
        "POST {req_path} HTTP/1.1\r\n\
         Host: {host_port}\r\n\
         Content-Type: multipart/form-data; boundary={boundary}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).map_err(map_io_err)?;
    stream.write_all(&body).map_err(map_io_err)?;
    stream.flush().map_err(map_io_err)?;

    let (status_code, resp_body) = read_http_response(&mut stream)?;
    if !(200..300).contains(&status_code) {
        let err_text = String::from_utf8_lossy(&resp_body).into_owned();
        return Err(VoiceError::Http(status_code, err_text));
    }

    let parsed: serde_json::Value =
        serde_json::from_slice(&resp_body).map_err(|e| VoiceError::Network(e.to_string()))?;
    let text = parsed
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err(VoiceError::Empty);
    }
    Ok(text)
}

/// 检测本机 `whisper-server` 可用性（严格仅探测 `127.0.0.1:port`）。
/// 返回 `0=不可用 / 1=运行中可直连 / 2=可执行文件存在但未启动`。
pub fn detect_taishen(taishen_bin: Option<&Path>, port: i32) -> i32 {
    let exe_exists = taishen_bin
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|bin| bin.join("whisper-server.exe").exists());
    let port_ok = u16::try_from(port)
        .ok()
        .filter(|&p| p > 0)
        .is_some_and(tcp_probe_loopback);
    if port_ok {
        return 1;
    }
    if exe_exists {
        return 2;
    }
    0
}

fn tcp_probe_loopback(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    match TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ =
                stream.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
            let mut buf = [0u8; 128];
            stream.read(&mut buf).is_ok()
        }
        Err(_) => false,
    }
}

/// 语音模式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VoiceMode {
    Idle,
    Listening,
    Transcribing,
    Error,
}

impl VoiceMode {
    #[inline]
    pub fn as_i32(self) -> i32 {
        match self {
            VoiceMode::Idle => 0,
            VoiceMode::Listening => 1,
            VoiceMode::Transcribing => 2,
            VoiceMode::Error => 3,
        }
    }
}

/// 语音会话（由 `RuntimeHost` 持有）。
pub struct VoiceSession {
    mode: VoiceMode,
    server_url: String,
    language: String,
    vad_config: VadConfig,
    vad: VoiceActivityDetector,
    last_result: String,
}

impl Default for VoiceSession {
    fn default() -> Self {
        Self::new("", "zh")
    }
}

impl VoiceSession {
    pub fn new(server_url: &str, language: &str) -> Self {
        let vad_config = VadConfig::default();
        Self {
            mode: VoiceMode::Idle,
            server_url: server_url.to_string(),
            language: if language.is_empty() {
                "zh".to_string()
            } else {
                language.to_string()
            },
            vad_config,
            vad: VoiceActivityDetector::new(vad_config),
            last_result: String::new(),
        }
    }

    pub fn mode(&self) -> VoiceMode {
        self.mode
    }

    pub fn server_url(&self) -> &str {
        &self.server_url
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn last_result(&self) -> &str {
        &self.last_result
    }

    pub fn set_last_result(&mut self, text: String) {
        self.last_result = text;
    }

    /// 配置目标 URL 与语言并开始录音。非空 URL 必须通过 N12 本机回环校验。
    pub fn start_with(&mut self, server_url: &str, language: &str) -> Result<(), VoiceError> {
        let trimmed = server_url.trim();
        if !trimmed.is_empty() {
            let _ = parse_inference_url(trimmed)?;
            self.server_url = trimmed.to_string();
        }
        if !language.trim().is_empty() {
            self.language = language.trim().to_string();
        }
        self.mode = VoiceMode::Listening;
        self.vad = VoiceActivityDetector::new(self.vad_config);
        self.last_result.clear();
        log_sink::info(&format!(
            "voice start url={} lang={}",
            self.server_url, self.language
        ));
        Ok(())
    }

    pub fn set_vad_config(&mut self, threshold: f32, silence_sec: f32, min_speech_sec: f32) {
        self.vad_config = VadConfig {
            sample_rate: 16000,
            energy_threshold: threshold,
            silence_timeout_sec: silence_sec,
            min_speech_duration_sec: min_speech_sec,
            max_speech_duration_sec: 15.0,
        };
        self.vad = VoiceActivityDetector::new(self.vad_config);
        log_sink::info(&format!(
            "voice vad config: threshold={threshold} silence={silence_sec} min={min_speech_sec}"
        ));
    }

    pub fn resume(&mut self) {
        if self.mode == VoiceMode::Error {
            self.mode = VoiceMode::Listening;
            self.vad = VoiceActivityDetector::new(self.vad_config);
            log_sink::info("voice resume (error -> listening)");
        }
    }

    pub fn stop(&mut self) {
        self.mode = VoiceMode::Idle;
        self.vad = VoiceActivityDetector::new(self.vad_config);
        log_sink::info("voice stop");
    }

    pub fn process_frame(&mut self, samples: &[f32]) -> i32 {
        if self.mode != VoiceMode::Listening {
            return 0;
        }
        let result = self.vad.process_frame(samples);
        if result.should_transcribe {
            self.mode = VoiceMode::Transcribing;
            return 2;
        }
        match result.state {
            VadState::Silence => 0,
            VadState::Speech => 1,
            VadState::PendingTranscribe => 2,
        }
    }

    pub fn on_transcribe_done(&mut self) {
        if self.mode == VoiceMode::Transcribing {
            self.mode = VoiceMode::Listening;
        }
    }

    pub fn on_transcribe_error(&mut self) {
        self.mode = VoiceMode::Error;
    }

    pub fn flush_remaining_segment(&mut self) -> bool {
        let had = self.vad.flush_remaining();
        if had {
            log_sink::info("voice flush: remaining segment");
        }
        had
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn config() -> VadConfig {
        VadConfig::default()
    }

    fn tone_frame(amp: f32, len: usize) -> Vec<f32> {
        vec![amp; len]
    }

    #[test]
    fn rms_and_vad_lifecycle() {
        assert_eq!(compute_rms(&vec![0.0; 512]), 0.0);
        assert!((compute_rms(&[1.0, -1.0]) - 1.0).abs() < 1e-6);

        let mut vad = VoiceActivityDetector::new(config());
        let speech_frames = (1.0 * 16000.0 / 512.0) as usize;
        for _ in 0..speech_frames {
            vad.process_frame(&tone_frame(0.1, 512));
        }
        assert_eq!(vad.state(), VadState::Speech);
        let silence_frames = (config().silence_timeout_sec * 16000.0 / 512.0).ceil() as usize + 2;
        let mut triggered = false;
        for _ in 0..silence_frames {
            if vad.process_frame(&tone_frame(0.001, 512)).should_transcribe {
                triggered = true;
                break;
            }
        }
        assert!(triggered);
        assert_eq!(vad.state(), VadState::Silence);
    }

    #[test]
    fn n12_rejects_all_non_loopback_urls_before_network() {
        let forbidden = [
            "http://192.168.1.10:9080",
            "http://10.0.0.1:9080",
            "http://8.8.8.8:80",
            "http://api.openai.com/v1/audio",
            "https://127.0.0.1:9080",
            "http://localhost.evil.com:9080",
            "http://127.0.0.1@evil.com:9080",
            "http://127.0.0.1:80@evil.com",
            "http://localhost:9080@evil.com",
            "http://[::1]:80@evil.com",
            "http://127.0.0.1\\@evil.com",
            "http://127.0.0.1:0",
            "http://127.0.0.1:99999",
            "ftp://127.0.0.1:21",
            "http://0.0.0.0:9080",
            "http://[::]:9080",
        ];
        for url in forbidden {
            assert!(
                matches!(
                    parse_inference_url(url),
                    Err(VoiceError::NonLoopbackBlocked(_))
                ),
                "parse_inference_url 必须按 N12 拒绝 {url}"
            );
            assert!(
                matches!(
                    transcribe(b"RIFF", url, "zh"),
                    Err(VoiceError::NonLoopbackBlocked(_))
                ),
                "transcribe 必须按 N12 拒绝 {url}"
            );
            let mut session = VoiceSession::default();
            assert!(
                matches!(
                    session.start_with(url, "zh"),
                    Err(VoiceError::NonLoopbackBlocked(_))
                ),
                "VoiceSession::start_with 必须按 N12 拒绝 {url}"
            );
            assert_eq!(session.mode(), VoiceMode::Idle);
        }
    }

    fn read_full_http_request(stream: &mut TcpStream) -> Vec<u8> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut raw = Vec::with_capacity(4096);
        let mut buf = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = find_bytes(&raw, b"\r\n\r\n") {
                break pos;
            }
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => return raw,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
            }
        };
        let mut content_length: usize = 0;
        if let Ok(head_str) = std::str::from_utf8(&raw[..header_end]) {
            for line in head_str.split("\r\n").skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                    && let Ok(len) = v.trim().parse::<usize>()
                {
                    content_length = len;
                    break;
                }
            }
        }
        let total = header_end + 4 + content_length;
        while raw.len() < total {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
            }
        }
        raw
    }

    #[test]
    fn transcribe_loopback_mock_server_and_chunked() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_full_http_request(&mut stream);
            let req_text = String::from_utf8_lossy(&req);
            assert!(req_text.starts_with("POST /inference HTTP/1.1\r\n"));
            let payload = "{\"text\":\"回环转写成功\"}".as_bytes();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                payload.len(),
                std::str::from_utf8(payload).unwrap()
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let url = format!("http://127.0.0.1:{port}");
        let text = transcribe(b"RIFFmock", &url, "zh").expect("loopback ok");
        assert_eq!(text, "回环转写成功");
        server.join().unwrap();
    }
}
