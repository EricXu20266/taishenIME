//! `taishen_step` 统一二进制 postcard 请求/响应协议（§4.1，S1-6）。
//!
//! 约束：
//! - 所有枚举变体顺序与字段顺序均属稳定线协议（与 `platform/windows/include/postcard_codec.h` 逐项对齐）；
//! - 严禁在本模块外再新增 `extern "C"` 导出函数（全仓 FFI 冻结为 4 个）。

use std::path::Path;

use core_engine::ClassifyConfig;
use protocol::{
    CapsMode, EditState, InputEvent, KeyVerdict, ModeBits, Mods, PunctState, SpecialMode,
};
use serde::{Deserialize, Serialize};

use crate::classify_builder;
use crate::host::{
    FUZZY_ALL_FLAGS, RuntimeHost, SessionSettings, SessionSnapshot, StepReply, build_id,
};
use crate::voice::VoiceError;

/// `RuntimeRequest::SetResourcePath` 资源类别码。
pub const RES_USER_DICT: u8 = 0;
pub const RES_DOMAIN_DICT: u8 = 1;
pub const RES_BIGRAM: u8 = 2;
pub const RES_CONTEXT_PRIOR: u8 = 3;
pub const RES_RADICAL: u8 = 4;
pub const RES_PHRASE: u8 = 5;
pub const RES_FOREGROUND_APP: u8 = 6;

/// `RuntimeRequest::SetOption` 选项键码。
pub const OPT_ASCII_MODE: u8 = 0;
pub const OPT_ASCII_PUNCT: u8 = 1;
pub const OPT_TRADITIONAL: u8 = 2;
pub const OPT_FULL_WIDTH: u8 = 3;
pub const OPT_FUZZY: u8 = 4;
pub const OPT_FUZZY_FLAGS: u8 = 5;
pub const OPT_CORRECTION: u8 = 6;
pub const OPT_MIX_MODE: u8 = 7;
pub const OPT_COMPLETION: u8 = 8;
pub const OPT_CONTEXT_ASSOC: u8 = 9;
pub const OPT_PHRASE_ENABLED: u8 = 10;
pub const OPT_EMOJI: u8 = 11;
pub const OPT_SHUANGPIN: u8 = 12;
pub const OPT_SHUANGPIN_SCHEME: u8 = 13;
pub const OPT_SHUANGPIN_FULL_PREEDIT: u8 = 14;
pub const OPT_SORT_MODE: u8 = 15;
pub const OPT_PAGE_SIZE: u8 = 16;
pub const OPT_SECURE: u8 = 17;

/// `RuntimeRequest::CandidateMemoryOp` 操作码。
pub const MEM_OP_PIN: u8 = 0;
pub const MEM_OP_UNPIN: u8 = 1;
pub const MEM_OP_DEMOTE: u8 = 2;
pub const MEM_OP_UNDEMOTE: u8 = 3;
pub const MEM_OP_PIN_SCOPED: u8 = 4;
pub const MEM_OP_UNPIN_SCOPED: u8 = 5;
pub const MEM_OP_DEMOTE_SCOPED: u8 = 6;
pub const MEM_OP_UNDEMOTE_SCOPED: u8 = 7;
pub const MEM_OP_DELETE_CANDIDATE: u8 = 8;
pub const MEM_OP_IS_PINNED: u8 = 9;
pub const MEM_OP_IS_DEMOTED: u8 = 10;
pub const MEM_OP_IS_PINNED_SCOPED: u8 = 11;
pub const MEM_OP_IS_DEMOTED_SCOPED: u8 = 12;

/// 与 `ClassifyConfig` 一一对应的线协议结构体（字段序固定）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifyConfigWire {
    pub key_toggle_ascii_ctrl_space: bool,
    pub key_toggle_ascii_shift: u8,
    pub key_toggle_fullwidth: u8,
    pub key_toggle_punct: u8,
    pub key_toggle_traditional: u8,
    pub page_comma_period: bool,
    pub page_minus_equal: bool,
    pub page_brackets: bool,
    pub page_numpad: bool,
    pub pair_punct: bool,
}

impl From<ClassifyConfigWire> for ClassifyConfig {
    fn from(w: ClassifyConfigWire) -> Self {
        Self {
            key_toggle_ascii_ctrl_space: w.key_toggle_ascii_ctrl_space,
            key_toggle_ascii_shift: w.key_toggle_ascii_shift != 0,
            key_toggle_fullwidth: w.key_toggle_fullwidth,
            key_toggle_punct: w.key_toggle_punct,
            key_toggle_traditional: w.key_toggle_traditional,
            page_comma_period: w.page_comma_period,
            page_minus_equal: w.page_minus_equal,
            page_brackets: w.page_brackets,
            page_numpad: w.page_numpad,
            pair_punct: w.pair_punct,
        }
    }
}

/// 宿主手动构造 `EditState` 字节流时使用的线协议快照（字段序固定，替代 `taishen_server_encode_edit_state`）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplicitEditStateWire {
    pub buffer_utf8: String,
    pub cursor: u8,
    pub mode_bits: u16,
    pub special: u8,
    pub semicolon_active: bool,
    pub in_compose: bool,
    pub page_len: u8,
    pub double_quote_open: bool,
    pub single_quote_open: bool,
    pub after_digit: bool,
    pub page_cursor: u16,
    pub memory_epoch: u64,
    pub view_rev: u64,
    pub last_ts_ms: u64,
}

impl ExplicitEditStateWire {
    pub fn to_edit_state(&self) -> EditState {
        let mut edit = EditState {
            cursor: self.cursor,
            mode: ModeBits(self.mode_bits),
            special: match self.special {
                1 => SpecialMode::Calculator,
                2 => SpecialMode::NumberUpper,
                3 => SpecialMode::Unicode,
                _ => SpecialMode::None,
            },
            semicolon_active: self.semicolon_active,
            in_compose: self.in_compose,
            page_len: self.page_len.min(10),
            punct: PunctState {
                double_quote_open: self.double_quote_open,
                single_quote_open: self.single_quote_open,
                after_digit: self.after_digit,
            },
            page_cursor: self.page_cursor,
            memory_epoch: self.memory_epoch,
            view_rev: self.view_rev,
            last_ts_ms: self.last_ts_ms,
            ..EditState::default()
        };
        for ch in self.buffer_utf8.chars() {
            if edit.buffer.push(ch).is_err() {
                break;
            }
        }
        let max_cursor = edit.buffer.len() as u8;
        if edit.cursor > max_cursor {
            edit.cursor = max_cursor;
        }
        edit
    }
}

/// 统一 `taishen_step` 请求信封（变体编号 0..=47 固定，与 C++ 侧严格对应）。
///
/// ⚠️ 判别值 = 变体出现顺序。中途插入或重排变体必须同步更新
/// `platform/windows/src/runtime_bridge.cpp` 的 `kReq*` 常量（由
/// `tools/check_structure.py` 的 S1-6 wire 契约门禁自动校验）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RuntimeRequest {
    // 0: 初始化词库（path=None 回退内置词库）
    InitDict {
        path: Option<String>,
        blocking: bool,
    },
    // 1: 停机落盘（flush WAL + checkpoint + 关闭连接）
    Shutdown,
    // 2: 查询词库状态与构建 ID
    DictStatus,
    // 3: 设置外部资源路径（kind 见 RES_* 常量）
    SetResourcePath {
        kind: u8,
        path: Option<String>,
    },
    // 4: 刷新用户词库与 WAL 写入队列
    FlushUserWrites {
        force: bool,
    },
    // 5: 创建独立会话
    CreateSession,
    // 6: 销毁指定会话
    DestroySession {
        session_id: u64,
    },
    // 7: 读取当前会话完整快照
    GetSnapshot {
        session_id: u64,
    },
    // 8: 读取当前会话配置
    GetSettings {
        session_id: u64,
    },
    // 9: 输入单字符（Unicode 标量值）
    ProcessKey {
        session_id: u64,
        ch: u32,
    },
    // 10: 直接步进完整 `protocol::InputEvent`
    StepEvent {
        session_id: u64,
        event: InputEvent,
    },
    // 11: 退格
    Backspace {
        session_id: u64,
    },
    // 12: 按音节退格（Ctrl+BackSpace）
    BackspaceSyllable {
        session_id: u64,
    },
    // 13: 移动光标（±1 音节 / ±2 字符 / ∓3 首尾）
    MoveCursor {
        session_id: u64,
        delta: i32,
    },
    // 14: 翻页（>0 下一页，<0 上一页）
    Page {
        session_id: u64,
        delta: i32,
    },
    // 15: 选中当前页候选（0-based）
    SelectCandidate {
        session_id: u64,
        page_index: u8,
    },
    // 16: 确认首选（Enter/Space）
    Confirm {
        session_id: u64,
    },
    // 17: 原始拼音上屏
    CommitRaw {
        session_id: u64,
    },
    // 18: 撤销上一段增量组词
    ComposeUndo {
        session_id: u64,
    },
    // 19: 重置当前组合
    Reset {
        session_id: u64,
    },
    // 20: 清空上下文滚动窗口
    ClearContext {
        session_id: u64,
    },
    // 21: 通知宿主已上屏标点（Unicode 标量值）
    NotifyPunctuation {
        session_id: u64,
        ch: u32,
    },
    // 22: 直接上屏词条并学习
    CommitWord {
        session_id: u64,
        pinyin: String,
        word: String,
    },
    // 23: 设置会话配置项（key 见 OPT_* 常量）
    SetOption {
        session_id: u64,
        key: u8,
        value: u32,
    },
    // 24: 候选置顶 / 降权 / 删词 / 状态查询（op 见 MEM_OP_* 常量）
    CandidateMemoryOp {
        session_id: u64,
        op: u8,
        pinyin: String,
        word: String,
        page_index: u8,
    },
    // 25: Q3.1 再转换（已上屏中文反查拼音与同音候选）
    Reconvert {
        text: String,
        max_count: u8,
    },
    // 26: 用户词库统计
    UserDictStats {
        explicit_db: Option<String>,
    },
    // 27: 导出用户词库 TSV
    ExportUserDict {
        explicit_db: Option<String>,
        out_path: String,
    },
    // 28: 导入用户词库 TSV
    ImportUserDict {
        explicit_db: Option<String>,
        in_path: String,
    },
    // 29: 清空用户词库
    ClearUserDict {
        explicit_db: Option<String>,
    },
    // 30: 启动语音会话（N12 强校验回环地址）
    VoiceStart {
        server_url: String,
        language: String,
    },
    // 31: 停止语音会话
    VoiceStop,
    // 32: 语音错误态恢复
    VoiceResume,
    // 33: 查询语音状态码（0=Idle 1=Listening 2=Transcribing 3=Error）
    VoiceState,
    // 34: 配置 VAD 参数
    VoiceSetVadConfig {
        threshold: f32,
        silence_sec: f32,
        min_speech_sec: f32,
    },
    // 35: 输入一帧 16kHz f32 PCM，返回 VAD 状态码（0/1/2）
    VoiceVadProcess {
        samples: Vec<f32>,
    },
    // 36: Flush 剩余语音段（0/1）
    VoiceFlush,
    // 37: 发送 WAV 字节至本机回环 whisper-server 转写（N12 强校验）
    VoiceTranscribe {
        wav: Vec<u8>,
    },
    // 38: 获取最近一次语音转写文本
    VoiceResult,
    // 39: 检测本机 whisper-server 可用性（0/1/2）
    DetectTaishen {
        taishen_bin: Option<String>,
        port: i32,
    },
    // 40: 编译 Windows ISA v1 `classify.bin`（TSCG）
    BuildClassifyGraph {
        cfg: ClassifyConfigWire,
    },
    // 41: 将指定会话当前 `EditState` 编码为 postcard 字节流
    EncodeEditState {
        session_id: u64,
    },
    // 42: 将显式传入的快照编码为权威 `EditState` postcard 字节流
    EncodeExplicitEditState {
        state: ExplicitEditStateWire,
    },
    // 43: 同步 IPC classify 回退求值（直接复用 `core_engine::classify_ref`）
    ClassifySync {
        cfg: ClassifyConfigWire,
        state_bytes: Vec<u8>,
        code: u32,
        mods: u16,
        caps: u8,
    },
    // 44: 以词定字（first=true 首字，false 末字）
    TakeChar {
        session_id: u64,
        first: bool,
    },
    // 45: 注入语音转写文本为当前会话唯一候选
    VoiceInjectResult {
        session_id: u64,
        text: String,
    },
    // 46: 跨页按全局索引取候选显示文本
    GetCandidateAt {
        session_id: u64,
        global_index: u32,
    },
    // 47: 组词模式当前待选音节提示串
    ComposeInfo {
        session_id: u64,
    },
}

/// 统一 `taishen_step` 响应信封（变体编号 0..=14 固定，与 C++ 侧严格对应）。
///
/// ⚠️ 判别值 = 变体出现顺序。中途插入或重排变体必须同步更新
/// `platform/windows/src/runtime_bridge.cpp` 的 `kResp*` 常量（由
/// `tools/check_structure.py` 的 S1-6 wire 契约门禁自动校验）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeResponse {
    // 0: 成功无附加负载
    Ok,
    // 1: 错误（code: -12 表示 N12 非回环拦截，其他负值为常规错误）
    Error {
        code: i32,
        message: String,
    },
    // 2: 会话 ID
    SessionId(u64),
    // 3: 步进回复（含上屏文本与最新会话呈现快照）
    Step(StepReply),
    // 4: 会话呈现快照
    Snapshot(SessionSnapshot),
    // 5: 会话配置快照
    Settings(SessionSettings),
    // 6: 词库就绪与诊断信息
    DictStatus {
        ready: bool,
        load_status: i32,
        entry_count: u64,
        build_id: String,
    },
    // 7: 布尔标记 + 会话快照
    BoolAndSnapshot {
        flag: bool,
        snapshot: SessionSnapshot,
    },
    // 8: 再转换结果
    Reconvert {
        pinyin: String,
        candidates: Vec<String>,
    },
    // 9: 用户词库统计（词条数与上下文搭配对数）
    UserDictStats {
        entry_count: u64,
        context_count: u64,
    },
    // 10: 无符号计数
    Count(u64),
    // 11: 有符号整数状态码
    Int(i32),
    // 12: UTF-8 文本
    Text(String),
    // 13: 原始字节流（如 `classify.bin` / `EditState` postcard）
    Bytes(Vec<u8>),
    // 14: 同步 classify 回退结果（verdict: 0=Pass, 1=Eat, 2=EatAndStep）
    ClassifySync {
        verdict: u8,
        intent_bytes: Vec<u8>,
    },
}

fn map_voice_error(err: VoiceError) -> RuntimeResponse {
    let code = match err {
        VoiceError::NonLoopbackBlocked(_) => -12,
        VoiceError::Timeout => -3,
        VoiceError::Http(_, _) => -2,
        VoiceError::Empty => -4,
        VoiceError::Network(_) => -1,
    };
    RuntimeResponse::Error {
        code,
        message: err.to_string(),
    }
}

/// 分发单条 `RuntimeRequest` 并返回 `RuntimeResponse`（零 FFI 样板，可直接用于单测与进程内调用）。
pub fn handle_request(host: &RuntimeHost, req: RuntimeRequest) -> RuntimeResponse {
    match req {
        RuntimeRequest::InitDict { path, blocking } => {
            let p = path.as_deref().filter(|s| !s.is_empty()).map(Path::new);
            if blocking {
                host.store().init_blocking(p);
            } else {
                host.store().init_async(p);
            }
            RuntimeResponse::Ok
        }
        RuntimeRequest::Shutdown => {
            host.store().shutdown();
            RuntimeResponse::Ok
        }
        RuntimeRequest::DictStatus => RuntimeResponse::DictStatus {
            ready: host.store().is_ready(),
            load_status: host.store().load_status(),
            entry_count: host.store().dict_entry_count() as u64,
            build_id: build_id().to_string(),
        },
        RuntimeRequest::SetResourcePath { kind, path } => {
            let p_opt = path.as_deref().filter(|s| !s.is_empty()).map(Path::new);
            match kind {
                RES_USER_DICT => {
                    host.store().set_user_dict_path(p_opt);
                    RuntimeResponse::Count(0)
                }
                RES_DOMAIN_DICT => {
                    host.store().set_domain_dict_path(p_opt);
                    RuntimeResponse::Count(0)
                }
                RES_BIGRAM => {
                    let count = p_opt
                        .map(|p| host.store().set_bigram_path(p, 1, usize::MAX))
                        .unwrap_or(0);
                    RuntimeResponse::Count(count as u64)
                }
                RES_CONTEXT_PRIOR => {
                    let count = host.store().set_context_prior_path(p_opt);
                    RuntimeResponse::Count(count as u64)
                }
                RES_RADICAL => {
                    host.store().set_radical_path(p_opt);
                    RuntimeResponse::Count(0)
                }
                RES_PHRASE => match p_opt {
                    Some(p) => match host.load_phrases_from_file(p) {
                        Ok(n) => RuntimeResponse::Count(n as u64),
                        Err(e) => RuntimeResponse::Error {
                            code: -1,
                            message: e,
                        },
                    },
                    None => RuntimeResponse::Count(0),
                },
                RES_FOREGROUND_APP => {
                    let app = path.as_deref().unwrap_or("");
                    let changed = host.store().set_foreground_app(app);
                    RuntimeResponse::Count(u64::from(changed))
                }
                _ => RuntimeResponse::Error {
                    code: -2,
                    message: format!("未知资源类型 kind={kind}"),
                },
            }
        }
        RuntimeRequest::FlushUserWrites { force } => {
            host.store().flush_user_writes(force);
            RuntimeResponse::Ok
        }
        RuntimeRequest::CreateSession => RuntimeResponse::SessionId(host.create_session()),
        RuntimeRequest::DestroySession { session_id } => {
            host.destroy_session(session_id);
            RuntimeResponse::Ok
        }
        RuntimeRequest::GetSnapshot { session_id } => {
            RuntimeResponse::Snapshot(host.session_snapshot(session_id))
        }
        RuntimeRequest::GetSettings { session_id } => {
            RuntimeResponse::Settings(host.session_settings(session_id))
        }
        RuntimeRequest::ProcessKey { session_id, ch } => match char::from_u32(ch) {
            Some(c) => RuntimeResponse::Step(host.process_key(session_id, c)),
            None => RuntimeResponse::Error {
                code: -1,
                message: format!("非法 Unicode 字符码位: {ch}"),
            },
        },
        RuntimeRequest::StepEvent { session_id, event } => {
            RuntimeResponse::Step(host.step_event(session_id, event))
        }
        RuntimeRequest::Backspace { session_id } => {
            RuntimeResponse::Step(host.backspace(session_id))
        }
        RuntimeRequest::BackspaceSyllable { session_id } => {
            RuntimeResponse::Step(host.backspace_syllable(session_id))
        }
        RuntimeRequest::MoveCursor { session_id, delta } => {
            RuntimeResponse::Step(host.move_cursor(session_id, delta))
        }
        RuntimeRequest::Page { session_id, delta } => {
            RuntimeResponse::Step(host.page(session_id, delta))
        }
        RuntimeRequest::SelectCandidate {
            session_id,
            page_index,
        } => RuntimeResponse::Step(host.select_candidate(session_id, page_index)),
        RuntimeRequest::Confirm { session_id } => RuntimeResponse::Step(host.confirm(session_id)),
        RuntimeRequest::CommitRaw { session_id } => {
            RuntimeResponse::Step(host.commit_raw(session_id))
        }
        RuntimeRequest::ComposeUndo { session_id } => {
            RuntimeResponse::Step(host.compose_undo(session_id))
        }
        RuntimeRequest::Reset { session_id } => RuntimeResponse::Step(host.reset(session_id)),
        RuntimeRequest::ClearContext { session_id } => {
            RuntimeResponse::Snapshot(host.clear_context(session_id))
        }
        RuntimeRequest::NotifyPunctuation { session_id, ch } => match char::from_u32(ch) {
            Some(c) => RuntimeResponse::Snapshot(host.notify_punctuation(session_id, c)),
            None => RuntimeResponse::Error {
                code: -1,
                message: format!("非法标点码位: {ch}"),
            },
        },
        RuntimeRequest::CommitWord {
            session_id,
            pinyin,
            word,
        } => RuntimeResponse::Snapshot(host.commit_word(session_id, &pinyin, &word)),
        RuntimeRequest::SetOption {
            session_id,
            key,
            value,
        } => {
            let b = value != 0;
            let snap = host.apply_session_config(session_id, |state, opts, def| match key {
                OPT_ASCII_MODE => state.mode.set(ModeBits::ASCII, b),
                OPT_ASCII_PUNCT => state.mode.set(ModeBits::ASCII_PUNCT, b),
                OPT_TRADITIONAL => state.mode.set(ModeBits::TRADITIONAL, b),
                OPT_FULL_WIDTH => state.mode.set(ModeBits::FULL_WIDTH, b),
                OPT_FUZZY => {
                    let flags = if b { FUZZY_ALL_FLAGS } else { 0 };
                    opts.fuzzy_flags = flags;
                    def.fuzzy_enabled = b;
                    def.fuzzy_flags = flags;
                }
                OPT_FUZZY_FLAGS => {
                    let flags = value & FUZZY_ALL_FLAGS;
                    opts.fuzzy_flags = flags;
                    def.fuzzy_enabled = flags != 0;
                    def.fuzzy_flags = flags;
                }
                OPT_CORRECTION => {
                    opts.correction_enabled = b;
                    def.correction_enabled = b;
                }
                OPT_MIX_MODE => {
                    opts.mix_mode_enabled = b;
                    def.mix_mode_enabled = b;
                }
                OPT_COMPLETION => {
                    opts.completion_enabled = b;
                    def.completion_enabled = b;
                }
                OPT_CONTEXT_ASSOC => {
                    opts.context_enabled = b;
                    def.context_assoc_enabled = b;
                }
                OPT_PHRASE_ENABLED => {
                    opts.phrase_enabled = b;
                    def.phrase_enabled = b;
                }
                OPT_EMOJI => {
                    opts.emoji_enabled = b;
                    def.emoji_enabled = b;
                }
                OPT_SHUANGPIN => {
                    opts.shuangpin_mode = b;
                    def.shuangpin_mode = b;
                }
                OPT_SHUANGPIN_SCHEME => {
                    let s = value.min(u32::from(u8::MAX)) as u8;
                    opts.shuangpin_scheme = s;
                    def.shuangpin_scheme = s;
                }
                OPT_SHUANGPIN_FULL_PREEDIT => {
                    opts.shuangpin_full_preedit = b;
                    def.shuangpin_full_preedit = b;
                }
                OPT_SORT_MODE => {
                    let m = value.min(2) as u8;
                    opts.sort_mode = m;
                    def.sort_mode = m;
                }
                OPT_PAGE_SIZE => {
                    let ps = value.clamp(1, 9) as u8;
                    opts.page_size = ps;
                    def.page_size = ps;
                }
                OPT_SECURE => state.mode.set(ModeBits::SECURE, b),
                _ => {}
            });
            RuntimeResponse::Snapshot(snap)
        }
        RuntimeRequest::CandidateMemoryOp {
            session_id,
            op,
            pinyin,
            word,
            page_index,
        } => {
            let (flag, snapshot) = match op {
                MEM_OP_PIN => host.pin_word(session_id, &word),
                MEM_OP_UNPIN => host.unpin_word(session_id, &word),
                MEM_OP_DEMOTE => host.demote_word(session_id, &word),
                MEM_OP_UNDEMOTE => host.undemote_word(session_id, &word),
                MEM_OP_PIN_SCOPED => host.pin_word_scoped(session_id, &pinyin, &word),
                MEM_OP_UNPIN_SCOPED => host.unpin_word_scoped(session_id, &pinyin, &word),
                MEM_OP_DEMOTE_SCOPED => host.demote_word_scoped(session_id, &pinyin, &word),
                MEM_OP_UNDEMOTE_SCOPED => host.undemote_word_scoped(session_id, &pinyin, &word),
                MEM_OP_DELETE_CANDIDATE => host.delete_candidate(session_id, page_index),
                MEM_OP_IS_PINNED => (host.is_pinned(&word), host.session_snapshot(session_id)),
                MEM_OP_IS_DEMOTED => (host.is_demoted(&word), host.session_snapshot(session_id)),
                MEM_OP_IS_PINNED_SCOPED => (
                    host.is_pinned_scoped(session_id, &pinyin, &word),
                    host.session_snapshot(session_id),
                ),
                MEM_OP_IS_DEMOTED_SCOPED => (
                    host.is_demoted_scoped(session_id, &pinyin, &word),
                    host.session_snapshot(session_id),
                ),
                _ => {
                    return RuntimeResponse::Error {
                        code: -2,
                        message: format!("未知候选记忆操作 op={op}"),
                    };
                }
            };
            RuntimeResponse::BoolAndSnapshot { flag, snapshot }
        }
        RuntimeRequest::Reconvert { text, max_count } => {
            let (pinyin, candidates) = host.reconvert(&text, usize::from(max_count));
            RuntimeResponse::Reconvert { pinyin, candidates }
        }
        RuntimeRequest::UserDictStats { explicit_db } => {
            let p = explicit_db
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(Path::new);
            match host.store().user_dict_stats(p) {
                Ok((entries, pairs)) => RuntimeResponse::UserDictStats {
                    entry_count: entries as u64,
                    context_count: pairs as u64,
                },
                Err(e) => RuntimeResponse::Error {
                    code: -1,
                    message: e,
                },
            }
        }
        RuntimeRequest::ExportUserDict {
            explicit_db,
            out_path,
        } => {
            let p = explicit_db
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(Path::new);
            match host.store().export_user_dict(p, Path::new(&out_path)) {
                Ok(n) => RuntimeResponse::Count(n as u64),
                Err(e) => RuntimeResponse::Error {
                    code: -1,
                    message: e,
                },
            }
        }
        RuntimeRequest::ImportUserDict {
            explicit_db,
            in_path,
        } => {
            let p = explicit_db
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(Path::new);
            match host.store().import_user_dict(p, Path::new(&in_path)) {
                Ok(n) => RuntimeResponse::Count(n as u64),
                Err(e) => RuntimeResponse::Error {
                    code: -1,
                    message: e,
                },
            }
        }
        RuntimeRequest::ClearUserDict { explicit_db } => {
            let p = explicit_db
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(Path::new);
            match host.store().clear_user_dict(p) {
                Ok(()) => RuntimeResponse::Ok,
                Err(e) => RuntimeResponse::Error {
                    code: -1,
                    message: e,
                },
            }
        }
        RuntimeRequest::VoiceStart {
            server_url,
            language,
        } => match host.voice_start(&server_url, &language) {
            Ok(()) => RuntimeResponse::Ok,
            Err(e) => map_voice_error(e),
        },
        RuntimeRequest::VoiceStop => {
            host.voice_stop();
            RuntimeResponse::Ok
        }
        RuntimeRequest::VoiceResume => {
            host.voice_resume();
            RuntimeResponse::Ok
        }
        RuntimeRequest::VoiceState => RuntimeResponse::Int(host.voice_state().as_i32()),
        RuntimeRequest::VoiceSetVadConfig {
            threshold,
            silence_sec,
            min_speech_sec,
        } => {
            let valid = threshold.is_finite()
                && silence_sec.is_finite()
                && min_speech_sec.is_finite()
                && (0.001..=0.5).contains(&threshold)
                && (0.2..=10.0).contains(&silence_sec)
                && (0.1..=5.0).contains(&min_speech_sec);
            if !valid {
                return RuntimeResponse::Error {
                    code: -2,
                    message: format!(
                        "VAD 参数越界: threshold={threshold}, silence_sec={silence_sec}, min_speech_sec={min_speech_sec}"
                    ),
                };
            }
            host.voice_set_vad_config(threshold, silence_sec, min_speech_sec);
            RuntimeResponse::Ok
        }
        RuntimeRequest::VoiceVadProcess { samples } => {
            RuntimeResponse::Int(host.voice_vad_process(&samples))
        }
        RuntimeRequest::VoiceFlush => RuntimeResponse::Int(i32::from(host.voice_flush())),
        RuntimeRequest::VoiceTranscribe { wav } => match host.voice_transcribe(&wav) {
            Ok(text) => RuntimeResponse::Text(text),
            Err(e) => map_voice_error(e),
        },
        RuntimeRequest::VoiceResult => RuntimeResponse::Text(host.voice_result()),
        RuntimeRequest::DetectTaishen { taishen_bin, port } => {
            let p = taishen_bin
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(Path::new);
            RuntimeResponse::Int(host.detect_taishen(p, port))
        }
        RuntimeRequest::BuildClassifyGraph { cfg } => {
            let rust_cfg = ClassifyConfig::from(cfg);
            match classify_builder::compile_windows_classify_bin(&rust_cfg) {
                Ok(bytes) => RuntimeResponse::Bytes(bytes),
                Err(e) => RuntimeResponse::Error {
                    code: -2,
                    message: e,
                },
            }
        }
        RuntimeRequest::EncodeEditState { session_id } => {
            let state = host.session_edit_state(session_id);
            match classify_builder::encode_edit_state(&state) {
                Ok(bytes) => RuntimeResponse::Bytes(bytes),
                Err(e) => RuntimeResponse::Error {
                    code: -2,
                    message: e,
                },
            }
        }
        RuntimeRequest::EncodeExplicitEditState { state } => {
            let edit = state.to_edit_state();
            match classify_builder::encode_edit_state(&edit) {
                Ok(bytes) => RuntimeResponse::Bytes(bytes),
                Err(e) => RuntimeResponse::Error {
                    code: -2,
                    message: e,
                },
            }
        }
        RuntimeRequest::ClassifySync {
            cfg,
            state_bytes,
            code,
            mods,
            caps,
        } => {
            let caps_mode = match caps {
                0 => CapsMode::Lower,
                1 => CapsMode::ShiftUpper,
                2 => CapsMode::CapsLock,
                _ => {
                    return RuntimeResponse::ClassifySync {
                        verdict: 0,
                        intent_bytes: Vec::new(),
                    };
                }
            };
            let Ok(state) = classify_builder::decode_edit_state(&state_bytes) else {
                return RuntimeResponse::ClassifySync {
                    verdict: 0,
                    intent_bytes: Vec::new(),
                };
            };
            let rust_cfg = ClassifyConfig::from(cfg);
            let (verdict, intent) = classify_builder::classify_windows_key_sync(
                &rust_cfg,
                &state,
                code,
                Mods(mods),
                caps_mode,
            );
            let intent_bytes = intent
                .and_then(|i| classify_builder::encode_key_intent(&i).ok())
                .unwrap_or_default();
            let verdict_u8 = match verdict {
                KeyVerdict::Pass => 0,
                KeyVerdict::Eat => 1,
                KeyVerdict::EatAndStep => 2,
            };
            RuntimeResponse::ClassifySync {
                verdict: verdict_u8,
                intent_bytes,
            }
        }
        RuntimeRequest::TakeChar { session_id, first } => {
            RuntimeResponse::Step(host.take_char(session_id, first))
        }
        RuntimeRequest::VoiceInjectResult { session_id, text } => {
            let (flag, snapshot) = host.inject_voice_result(session_id, &text);
            RuntimeResponse::BoolAndSnapshot { flag, snapshot }
        }
        RuntimeRequest::GetCandidateAt {
            session_id,
            global_index,
        } => RuntimeResponse::Text(
            host.candidate_at(session_id, global_index as usize)
                .unwrap_or_default(),
        ),
        RuntimeRequest::ComposeInfo { session_id } => {
            RuntimeResponse::Text(host.compose_info(session_id))
        }
    }
}
