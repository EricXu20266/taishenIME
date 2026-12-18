#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use serde::{Deserialize, Serialize};

pub mod decode_graph;
pub mod generated_protocol;
pub mod generated_ranking_weights;
pub mod generated_settings;

pub use decode_graph::*;
pub use generated_protocol::*;
pub use generated_ranking_weights::*;

/// 128 位内容哈希（Provenance 与图内容寻址）
pub type Hash128 = [u8; 16];

/// 1/1024 nat 的定点对数概率；排序空间唯一数值类型（N5）
pub type LogProb = i32;

/// 完整确定性决胜键：分数相同时依次比较 len 与 entry_id（全序 Ord，N5）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankKey {
    pub score: LogProb,
    pub len: u8,
    pub entry_id: u32,
}

impl Ord for RankKey {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        other
            .score
            .cmp(&self.score)
            .then_with(|| self.len.cmp(&other.len))
            .then_with(|| self.entry_id.cmp(&other.entry_id))
    }
}

impl PartialOrd for RankKey {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// 键盘布局标识（无平台键码词汇，N2）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum LayoutId {
    #[default]
    AnsiUs,
    IsoUk,
    Jis,
    TouchQwerty,
    TouchT9,
}

/// 进程/宿主会话标识（不透明句柄）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessId(pub u64);

/// 修饰键与小键盘位图（v1.4.1 K3：全部由事件参数显式传入）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mods(pub u16);

impl Mods {
    pub const NONE: Self = Self(0);
    pub const SHIFT: u16 = 1 << 0;
    pub const CTRL: u16 = 1 << 1;
    pub const ALT: u16 = 1 << 2;
    pub const SUPER: u16 = 1 << 3;
    pub const KEYPAD: u16 = 1 << 4;

    pub const fn contains(self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }
}

/// 大小写锁定状态
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CapsMode {
    #[default]
    Lower,
    ShiftUpper,
    CapsLock,
}

/// 核心按键语义意图（完整集合与 schema/keymaps + classify 对齐）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum KeyIntent {
    Char(char),
    Backspace,
    Delete,
    DeleteCandidate,
    MoveLeft,
    MoveRight,
    MoveHome,
    MoveEnd,
    PagePrev,
    PageNext,
    CandidatePrev,
    CandidateNext,
    SelectDigit(u8),
    SelectEdgeLeft,
    SelectEdgeRight,
    Confirm,
    ToggleAscii,
    ToggleTraditional,
    ToggleFullWidth,
    TogglePunct,
    CommitRaw,
    Cancel,
    VimEscape,
    /// 双字符标点或配对标点输出（来自 `punct_fst.toml` Mealy 转移，零堆分配）
    /// - 配对符号（如 `“”`/`（）`/`《》`/`【】`/`｛｝`）：`caret_delta = -1`
    /// - 双字符标点（如 `——`/`……`）：`caret_delta = 0`
    PunctPair {
        open: char,
        close: char,
        caret_delta: i8,
    },
    /// F4c 第二刀：Ctrl+Backspace 按拼音音节边界原子删除一个音节。
    BackspaceSyllable,
    /// F4c 第二刀：Shift+Tab / Ctrl+← 按拼音音节边界左移光标。
    MoveSyllableLeft,
    /// F4c 第二刀：Tab / Ctrl+→ 按拼音音节边界右移光标。
    MoveSyllableRight,
    /// 中文模式 Shift / CapsLock 字母直出（V0.5.10 / B-20 口径）：
    /// 提交当前候选/组词前缀（如有）后直接上屏字符，不进入拼音缓冲。
    CommitChar(char),
}

/// 吞键裁决
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyVerdict {
    Pass,
    Eat,
    EatAndStep,
}

/// 候选操作类型
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CandidateOpKind {
    Click,
    Pin,
    Demote,
    Delete,
}

/// 统一输入格（承载全拼/双拼/T9/本地语音）
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputLattice {
    pub arcs: Vec<LatticeArc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeArc {
    pub from: u16,
    pub to: u16,
    pub symbol: String,
    pub weight: LogProb,
}

/// 应用场景类别
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AppClass {
    #[default]
    Unknown,
    Terminal,
    Ide,
    Chat,
    Document,
    Browser,
    Game,
}

/// 输入框语义类型
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum FieldKind {
    #[default]
    Normal,
    Email,
    Url,
    Number,
    Search,
}

/// 上下文信号（含 N11 secure 隐私硬边界）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContextSignal {
    pub app_class: AppClass,
    pub field: FieldKind,
    pub code_zone: bool,
    pub secure: bool,
}

/// 平台 → 语义的唯一输入事件通道（§3.1）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum InputEvent {
    Key {
        intent: KeyIntent,
    },
    Touch {
        x: u16,
        y: u16,
        layout: LayoutId,
    },
    PreeditTap {
        rev: u64,
        grapheme_index: u16,
    },
    CandidateOp {
        rev: u64,
        index: u16,
        op: CandidateOpKind,
    },
    LatticeInput(InputLattice),
    SurroundingSync {
        before: String,
        after: String,
    },
    ContextUpdate(ContextSignal),
    Focus {
        gained: bool,
        process: ProcessId,
    },
    Tick {
        at_ms: u64,
    },
    /// F6：跨页全局候选点击（`RuntimeHost::select_global_candidate` 纯事件转发）。
    /// core 按 `index` 在完整候选列表（跨页）中定位并选中，取代 runtime 私改 `page_cursor` 的旁路。
    GlobalCandidateSelect {
        rev: u64,
        index: u32,
    },
    /// F6：外部词条直接提交（`RuntimeHost::commit_word` 统一通道）。
    /// core 内部拒绝组合中调用（`buffer` 非空或 `in_compose`），
    /// 负责滚动上文/标点更新与学习增量（`MemoryDelta`）发射。
    CommitWord {
        pinyin: String,
        word: String,
    },
}

/// 光标矩形（只进渲染层，不进 step）
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CaretRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// 屏幕可用区域（只进渲染层，不进 step）
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScreenBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// 仅影响摆放的呈现事实（§3.2，不进入确定性计算）
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PresentationFact {
    pub caret: CaretRect,
    pub screen: ScreenBox,
    pub dpi_scale: f32,
    pub host_writes_preedit: bool,
}

/// 预编辑组合串
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preedit {
    pub text: String,
    pub caret_grapheme: u16,
}

/// 宿主原子编辑事务（§3.5，单位严格为字素簇）
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTransaction {
    pub delete_before_caret: u16,
    pub commit_text: Option<String>,
    pub preedit: Option<Preedit>,
    pub caret_delta: i16,
}

/// 长期记忆增量事件（§3.5，不直接写盘）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum MemoryDelta {
    LearnWord { word: String, weight: u16 },
    RecordDomainHit { domain: u8, word: String },
    LearnContextPair { prev: String, next: String },
    PinWord { word: String },
    DemoteWord { word: String },
    DeleteUserWord { word: String },
}

/// 渲染指令
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RenderCommand {
    UpdateCandidates(PresentationModel),
    HideCandidates,
}

/// 语义 → 外部世界的副作用通道（§3.5）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Effect {
    HostTx(HostTransaction),
    Render(RenderCommand),
    Memory(MemoryDelta),
    Schedule { at_ms: u64, event: InputEvent },
}

/// 候选项类型
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CandidateKind {
    #[default]
    Normal,
    Sentence,
    English,
    Phrase,
    Symbol,
    Emoji,
    Calculator,
}

/// 单个候选项
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateItem {
    pub text: String,
    pub comment: Option<String>,
    pub label: String,
    pub kind: CandidateKind,
}

/// 候选排列方向
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Orientation {
    #[default]
    Horizontal,
    Vertical,
}

/// 一维逻辑页网格规格（§3.6，不含像素与二维折行）
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridSpec {
    pub orientation: Orientation,
    pub expanded: bool,
    pub page_size: u8,
    pub page_index: u16,
    pub digit_slots: Range<usize>,
}

/// 状态角标
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Badges {
    pub ascii: bool,
    pub traditional: bool,
    pub full_width: bool,
    pub ascii_punct: bool,
}

/// 行内灰字预测（预留无框呈现形态）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineGhost {
    pub text: String,
    pub confidence: LogProb,
}

/// 呈现模型（§3.6）
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationModel {
    pub revision: u64,
    pub preedit: Option<Preedit>,
    pub items: Vec<CandidateItem>,
    pub highlight: usize,
    pub grid: GridSpec,
    pub badges: Badges,
    pub inline_prediction: Option<InlineGhost>,
}

/// 模式位集合（v1.4.1 K2：含 secure 位）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModeBits(pub u16);

impl ModeBits {
    pub const ASCII: u16 = 1 << 0;
    pub const ASCII_PUNCT: u16 = 1 << 1;
    pub const FULL_WIDTH: u16 = 1 << 2;
    pub const TRADITIONAL: u16 = 1 << 3;
    pub const VIM_APP: u16 = 1 << 4;
    pub const SECURE: u16 = 1 << 5;

    pub const fn contains(self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }

    pub fn set(&mut self, flag: u16, on: bool) {
        if on {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }
}

/// 特殊输入模式（v1.4.1 K2）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpecialMode {
    #[default]
    None,
    Calculator,
    NumberUpper,
    Unicode,
}

/// 标点 Mealy 机子状态（引号奇偶 + 尾随数字）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PunctState {
    pub double_quote_open: bool,
    pub single_quote_open: bool,
    pub after_digit: bool,
}

/// 组词已冻结前缀文本总容量（UTF-8 字节）。候选选中文本按用户所选原样保存，
/// 不再从缓冲切片重解析 top1——上限覆盖整段 128 字符拼音对应的中文文本。
pub const COMPOSE_TEXT_CAPACITY: usize = 512;

/// 会话级极薄瞬时态（§3.10，N4 强约束 ≤ 2KB）
///
/// α 完备性清单真源见 `docs/modules/classify/ALPHA.md`；`symbol_prefix`
/// 为 FIX-PLAN-OMNIPLATFORM §零 新增 α 字段，`#[serde(skip)]` 不进 postcard 线格式
/// （线格式由 `platform/windows/include/interp_host.h::EncodeEditStatePostcard` 手写镜像，
/// 加线字段会破坏旧 DLL(v5) → 新 server 的 ClassifySync 解码，违反「旧 DLL 混跑不破」）。
/// 由 `buffer` 派生，消费侧从 buffer 派生而非读线值。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditState {
    pub buffer: heapless::Vec<char, BUFFER_CAPACITY>,
    pub cursor: u8,
    pub compose_stack: heapless::Vec<u8, COMPOSE_STACK_CAPACITY>,
    /// 已冻结组词段按用户选中候选原样保存的文本（按 compose_stack 顺序拼接）。
    /// `#[serde(skip)]`：不进 14 字段 postcard 线格式（ClassifySync/interp 共用同一
    /// `EditState` 序列化，加字段会让 C++ 手写编码失配 → 全体 classify 退化 Pass），
    /// 也不进 `edit_state_hash`（serde(skip) 字段进哈希会破坏 SpecFrame 自洽）。
    #[serde(skip)]
    pub compose_text: heapless::String<COMPOSE_TEXT_CAPACITY>,
    /// 每个已冻结组词段的文本字符数，与 compose_stack 一一对应（用于回溯/裁剪）。
    #[serde(skip)]
    pub compose_text_lens: heapless::Vec<u8, COMPOSE_STACK_CAPACITY>,
    pub mode: ModeBits,
    pub special: SpecialMode,
    pub semicolon_active: bool,
    pub in_compose: bool,
    pub page_len: u8,
    pub punct: PunctState,
    pub rolling_cjk: heapless::Vec<char, ROLLING_CJK_CAPACITY>,
    pub page_cursor: u16,
    pub memory_epoch: u64,
    pub view_rev: u64,
    pub last_ts_ms: u64,
    /// 符号前缀态：`buffer` 首字符为 `v`（F1 数字选词规则 20 收窄判据）。
    /// 派生字段，不进线格式；`core::step` 在 buffer 更新后维护，classify/图 VAR 从 buffer 派生。
    #[serde(skip)]
    pub symbol_prefix: bool,
    /// F6 语音候选态：`buffer` 暂存 `InputEvent::LatticeInput` 展开的语音文本，
    /// `lattice_active == true` 时候选来源为文本本身（`Source::Voice`）而非拼音解码。
    /// 派生字段，不进线格式（14 字段 postcard 线格式不变）也不进 `edit_state_hash`
    /// （serde(skip) 字段进哈希会破坏 SpecFrame 序列化自洽）；由 `core::step` 确定性维护。
    /// 语音文本本身在 `buffer` 中，已被 `edit_state_hash`/EventLog 回放覆盖。
    #[serde(skip)]
    pub lattice_active: bool,
    /// TD-5 特殊模式前缀态：`buffer` 为单字符 `R`/`U`/`c`（大小写敏感），是进入
    /// NumberUpper/Unicode/Calculator 特殊模式的「桥梁」。`buffer.len()==1` 且首字符
    /// 为 R/U/c 时 `detect_special_mode` 仍返回 None（len<=1），数字键被 classify 误判
    /// Pass/SelectDigit 形成死锁；本字段让规则 22 把数字吞成字符，入缓冲后
    /// `detect_special_mode` 正常激活。派生字段，不进线格式（14 字段 postcard 不变）
    /// 也不进 `edit_state_hash`；`core::step` 维护存储字段，classify/interp/图 VAR 0x21
    /// 均从 buffer 独立派生（不读此存储字段，保 ClassifySync 解码态权威）。
    #[serde(skip)]
    pub special_prefix: bool,
}

impl EditState {
    /// 确定性状态哈希的字段喂入序唯一真源（域分离 SHA-256，消费侧截前 8 字节为 u64）。
    ///
    /// Why: 历史上 `edit_state_hash` 存在 core::step 与 runtime::host 两份副本，二者漂移会令
    /// `StepOutput::state_hash` 与 runtime 权威哈希逐字节不一致（C3 任务单消除的双副本漂移源）。
    /// 本方法统一维护域标签 `b"taishen.edit_state.v1"` 与全部字段喂入序，两处调用点仅为
    /// 4 行薄封装；对照单测锁死两侧输出逐字节一致。
    /// 注意：`serde(skip)` 字段（`symbol_prefix`）不进哈希——进哈希会破坏 `SpecFrame`
    /// 序列化自洽（序列化丢字段后 `next_hash` ≠ `hash(解码态)`，BUG-2026-12-13 实测）。
    pub fn feed_hash(&self, mut feed: impl FnMut(&[u8])) {
        feed(b"taishen.edit_state.v1");
        feed(&(self.buffer.len() as u32).to_le_bytes());
        for &ch in &self.buffer {
            feed(&(ch as u32).to_le_bytes());
        }
        feed(&[self.cursor]);
        feed(&(self.compose_stack.len() as u32).to_le_bytes());
        feed(&self.compose_stack);
        feed(&self.mode.0.to_le_bytes());
        let special_byte = match self.special {
            SpecialMode::None => 0u8,
            SpecialMode::Calculator => 1u8,
            SpecialMode::NumberUpper => 2u8,
            SpecialMode::Unicode => 3u8,
        };
        feed(&[
            special_byte,
            u8::from(self.semicolon_active),
            u8::from(self.in_compose),
            self.page_len,
            u8::from(self.punct.double_quote_open),
            u8::from(self.punct.single_quote_open),
            u8::from(self.punct.after_digit),
        ]);
        feed(&(self.rolling_cjk.len() as u32).to_le_bytes());
        for &ch in &self.rolling_cjk {
            feed(&(ch as u32).to_le_bytes());
        }
        feed(&self.page_cursor.to_le_bytes());
        feed(&self.memory_epoch.to_le_bytes());
        feed(&self.view_rev.to_le_bytes());
        feed(&self.last_ts_ms.to_le_bytes());
    }
}

// N4 编译期硬断言：EditState 内存大小严格 <= EDIT_STATE_MAX_BYTES (2048 字节)
const _: () = assert!(core::mem::size_of::<EditState>() <= EDIT_STATE_MAX_BYTES);

/// 溯源哈希组（§3.8，N6 逐位复现锚点）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub lexicon: Hash128,
    pub memory: Hash128,
    pub classify_graph: Hash128,
    pub decode: Hash128,
    pub models: Hash128,
    pub config: Hash128,
}

/// 投机帧（§3.8，非递归、不含 memory delta 与渲染模型）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecFrame {
    pub base_hash: u64,
    pub epoch: u32,
    pub intent: KeyIntent,
    pub verdict: KeyVerdict,
    pub host_tx: Option<HostTransaction>,
    pub next_state: EditState,
    pub next_hash: u64,
}

/// 单步输出（§3.8）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepOutput {
    pub host_tx: Option<HostTransaction>,
    pub view: PresentationModel,
    pub memory: Vec<MemoryDelta>,
    pub next_state: EditState,
    pub state_hash: u64,
    pub epoch: u32,
    pub provenance: Provenance,
    pub speculative: Vec<SpecFrame>,
}

/// 候选窗归属方式
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CandidateWindowOwnership {
    #[default]
    SelfDrawn,
    HostDrawn,
    Optional,
}

/// 组合串样式能力掩码
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CompositionStyleMask(pub u8);

/// 平台能力位（§3.9，替代平台 if 分支）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Capabilities {
    pub incremental_candidates: bool,
    pub composition_style: CompositionStyleMask,
    pub caret_rect: bool,
    pub uia: bool,
    pub mode_badge: bool,
    pub candidate_window: CandidateWindowOwnership,
    pub layout: LayoutId,
    pub touch_input: bool,
    pub surrounding_text: bool,
    pub runtime_in_process: bool,
    pub interp_isa: u16,
}

/// 一致性验证断言对象（§6.1）
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub composition: Option<Preedit>,
    pub commit: Option<String>,
    pub candidates: Vec<CandidateItem>,
    pub grid: GridSpec,
}
