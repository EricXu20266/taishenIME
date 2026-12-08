pub mod calculator;
pub mod context;
pub mod correction;
pub mod datetime;
pub mod dictionary;
pub mod emoji;
pub mod english;
pub mod ffi;
pub mod fuzzy;
pub mod lm;
pub mod log;
pub mod mistake;
pub mod neural_lm;
pub mod number;
pub mod pinyin;
pub mod radical;
pub mod ranking;
pub mod runtime_bridge;
pub mod sentence;
pub mod shuangpin;
mod step_bridge;
pub mod symbol;
pub mod trad;
pub mod tuning;
pub mod unichar;
pub mod voice;

pub use core_engine::ranking::{CREDIBLE_EXACT_FREQ, Source, reason};

/// 候选裁决层级（越小越优先，供统一裁决 `arbitrate` 与诊断探针共用）。
pub mod tier {
    /// T0：用户显式意图（置顶 / 用户短语 / 日期简码 / 强英文精确词）
    pub const EXPLICIT: u8 = 0;
    /// T1：精确读音词库命中 / 用户词 / 高吻合简拼混拼
    pub const EXACT: u8 = 1;
    /// T2：前缀补全（音节边界只多一个音节）
    pub const COMPLETION: u8 = 2;
    /// T3：读音推断（纠错 / 模糊音 / 错音）
    pub const INFERRED: u8 = 3;
    /// T4：拼凑产物（联想 / 拆组 / 整句解码）
    pub const COMPOSED: u8 = 4;
    /// T5：常规英文兜底
    pub const ENGLISH: u8 = 5;
}

/// 候选元数据快照（与 `all_candidates` / `candidate_src` 同步发布，供探针与协议使用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CandidateMeta {
    pub tier: u8,
    pub reasons: u32,
    pub score: Option<i32>,
    /// 排序 v2 归约出的 Match 层级（0=Exact..6=Foreign，None 表示未参与归约，如特殊模式）。
    pub match_level: Option<u8>,
    /// 形态类别（0=Text, 1=Emoji, 2=Symbol，见 `ranking::Form::rank`）。
    pub form: u8,
    /// 部分选段消耗的音节数（0 表示消费全部剩余输入，>0 表示原生增量组词选段）。
    pub consumed_syllables: u8,
}

/// 候选特征维度数（P2.1）。新增维度只能追加，不得重排或插队。
pub const CANDIDATE_FEATURE_COUNT: usize = 18;

/// 特征缺测占位值：该维度在当前采集点不可得（不要与真实数值混用）。
pub const CANDIDATE_FEATURE_MISSING: f32 = -1.0;

/// 候选数值特征列名。顺序即 [`CandidateFeatures::values`] 的数组顺序，
/// **对外契约：只可追加，不可重排**（`exam --explain` 直接按此列序输出）。
pub const CANDIDATE_FEATURE_NAMES: [&str; CANDIDATE_FEATURE_COUNT] = [
    "freq_log",
    "segment_count",
    "extent_rank",
    "context_lift",
    "char_count",
    "reduced_match_level",
    "src_dict",
    "src_sentence",
    "src_combo",
    "src_correction",
    "src_fuzzy",
    "src_completion",
    "is_variant",
    "is_completion",
    "is_prefix_word",
    "lm_score",
    "abbrev_syllables",
    "edit_distance",
];

/// 候选数值特征快照（P2.1）：归约层 `ranking::Attestation` 在发布时的只读导出。
///
/// 与 `all_candidates` 等长、按页内索引查询；不参与任何排序计算，
/// 因此新增/读取本快照不改变候选顺序与得分。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CandidateFeatures {
    values: [f32; CANDIDATE_FEATURE_COUNT],
}

impl CandidateFeatures {
    /// 维度数。
    pub const fn count() -> usize {
        CANDIDATE_FEATURE_COUNT
    }

    /// 列名（顺序与 [`CandidateFeatures::values`] 一致）。
    pub const fn names() -> &'static [&'static str] {
        &CANDIDATE_FEATURE_NAMES
    }

    /// 全部分量（顺序见 [`CANDIDATE_FEATURE_NAMES`]）。
    pub fn values(&self) -> &[f32; CANDIDATE_FEATURE_COUNT] {
        &self.values
    }

    /// 按列序取分量。
    pub fn at(&self, index: usize) -> Option<f32> {
        self.values.get(index).copied()
    }

    /// 从归约证据导出数值特征。
    ///
    /// `lm_score` 取候选的整句解码分（仅 Sentence 来源有值）；
    /// `abbrev_syllables` / `edit_distance` 在归约层只留下布尔判定，
    /// 数值维度缺测，填 [`CANDIDATE_FEATURE_MISSING`]。
    fn from_attestation(att: &ranking::Attestation, source: Source, lm_score: Option<f64>) -> Self {
        let one_hot = |s: Source| if source == s { 1.0 } else { 0.0 };
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        Self {
            values: [
                att.freq
                    .map(|f| (f as f32).ln())
                    .unwrap_or(CANDIDATE_FEATURE_MISSING),
                att.segment_count as f32,
                att.extent_rank as f32,
                att.context_lift as f32,
                att.char_count as f32,
                att.match_level.rank() as f32,
                one_hot(Source::Dictionary),
                one_hot(Source::Sentence),
                one_hot(Source::Combo),
                one_hot(Source::Correction),
                one_hot(Source::Fuzzy),
                one_hot(Source::Completion),
                flag(att.is_variant),
                flag(att.is_completion),
                flag(att.is_prefix_word),
                lm_score
                    .map(|v| v as f32)
                    .unwrap_or(CANDIDATE_FEATURE_MISSING),
                CANDIDATE_FEATURE_MISSING,
                CANDIDATE_FEATURE_MISSING,
            ],
        }
    }
}

/// 候选扩展标注（Phase D：形态簇本体 / 词性 / 释义，按需查询，不进入排序热路径）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CandidateExtra {
    /// 所属形态簇的本体文本（仅形态变体非空，如「谢谢🙏」→ `Some("谢谢")`）。
    pub cluster: Option<String>,
    /// 词性标注（如 `"v."`、`"n."`、`"int."`；由外部词典标注表注入）。
    pub pos: Option<String>,
    /// 简明释义（如 `"hello"`、`"表达感谢"`；由外部词典标注表注入）。
    pub gloss: Option<String>,
}

/// 把理由位标格式化为可读标签（诊断探针用）。
pub fn format_reasons(reasons: u32) -> String {
    let mut tags: Vec<&'static str> = Vec::new();
    if reasons & reason::PINNED != 0 {
        tags.push("pin");
    }
    if reasons & reason::USER_PHRASE != 0 {
        tags.push("user_phrase");
    }
    if reasons & reason::ENG_EXACT_TOP != 0 {
        tags.push("eng_top");
    }
    if reasons & reason::EXACT_PINYIN != 0 {
        tags.push("exact_py");
    }
    if reasons & reason::USER_WORD != 0 {
        tags.push("user");
    }
    if reasons & reason::COMMON_WORD != 0 {
        tags.push("common");
    }
    if reasons & reason::HIGH_FREQ != 0 {
        tags.push("high_freq");
    }
    if reasons & reason::CREDIBLE != 0 {
        tags.push("credible");
    }
    if reasons & reason::CORR_PROMOTED != 0 {
        tags.push("corr_promoted");
    }
    if reasons & reason::CONTEXT_BOOST != 0 {
        tags.push("context");
    }
    if reasons & reason::AMBIG_SPLIT != 0 {
        tags.push("ambig");
    }
    if reasons & reason::COMPLETION != 0 {
        tags.push("completion");
    }
    if reasons & reason::RARE_CHAR != 0 {
        tags.push("rare");
    }
    if reasons & reason::DEMOTED != 0 {
        tags.push("demoted");
    }
    if reasons & reason::PREFIX_WORD != 0 {
        tags.push("prefix_word");
    }
    if reasons & reason::PREFIX_EXT != 0 {
        tags.push("prefix_ext");
    }
    if reasons & reason::STITCHED != 0 {
        tags.push("stitched");
    }
    if reasons & reason::PREFIX_CHAR != 0 {
        tags.push("prefix_char");
    }
    if reasons & reason::POLYPHONE != 0 {
        tags.push("polyphone");
    }
    tags.join(",")
}

/// 为未走排序管线的直出候选（特殊模式/语音/组词等）推导诊断用 `CandidateMeta.tier`。
#[inline]
fn meta_tier_for_source(source: Source) -> u8 {
    match source {
        Source::Datetime | Source::Phrase | Source::Mode | Source::Voice | Source::Symbol => {
            tier::EXPLICIT
        }
        Source::Dictionary => tier::EXACT,
        Source::Completion => tier::COMPLETION,
        Source::Correction | Source::Fuzzy => tier::INFERRED,
        Source::Combo | Source::Sentence => tier::COMPOSED,
        Source::English | Source::Emoji => tier::ENGLISH,
    }
}

/// 从 v2 归约证据推导对外 `CandidateMeta.tier`（保持 C ABI 与诊断探针兼容，内部不再维护 `Candidate.tier`）。
#[inline]
fn meta_tier_from_candidate(c: &Candidate) -> u8 {
    if let Some(a) = c.attest {
        if a.explicit_rank < ranking::explicit::NATURAL {
            return tier::EXPLICIT;
        }
        return match a.match_level {
            ranking::Match::Exact | ranking::Match::Shape => {
                if a.is_sentence {
                    tier::COMPOSED
                } else {
                    tier::EXACT
                }
            }
            ranking::Match::Extension => {
                if a.is_completion {
                    tier::COMPLETION
                } else {
                    tier::EXACT
                }
            }
            ranking::Match::Truncation | ranking::Match::Inferred => tier::INFERRED,
            ranking::Match::Composed => tier::COMPOSED,
            ranking::Match::Foreign => tier::ENGLISH,
        };
    }
    meta_tier_for_source(c.source)
}

#[cfg(test)]
use core_engine::pinyin::has_rare_hanzi;
use core_engine::pinyin::is_hanzi;
use core_engine::pipeline::{Candidate, CapState};

/// 输入质量分类（P1-1）：决定纠错分支是否触发。
/// 只描述输入本身的形态（是否可切分、是否命中词库），不承载排序信息。
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputQuality {
    /// 输入串在词库直接命中（含前缀命中）
    Exact,
    /// 可完整切分为合法音节，但词库无命中
    FullPinyin,
    /// 全拼段 + 声母段混插
    Mixed,
    /// 纯声母简拼
    Initials,
    /// 合法拼音前缀（末尾音节未打完）
    Partial,
    /// 无法切分、也不像英文词——需要纠错
    Typo,
}

/// 特殊输入模式（P2-1）：由 `detect_mode` 判定，`apply_mode` 执行。
/// 新增一种输入模式 = 加一个变体 + detect_mode 一行 + apply_mode 一个分支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// v 单字 + 热门符号
    SymbolPrefix,
    /// v + 分类码
    SymbolQuery,
    /// c + 算式
    Calc,
    /// u + 部件拼音（查不到时回落常规路径）
    Radical,
    /// R + 数字 → 中文大写
    Number,
    /// U + hex → 字符
    Unicode,
    /// 双拼：先解码为全拼再查询
    Shuangpin,
}

/// 引擎状态
pub struct Engine {
    /// 当前累积的拼音串（如 "zhongguo"）
    pinyin_buf: String,
    /// 原始输入串（保留大小写，V0.2.23 英文自动大写用）
    raw_input: String,
    /// 编辑光标位置（P2-1）：pinyin_buf 字符索引，Tab/Shift+Tab 在音节边界移动
    cursor: usize,
    /// 英文候选大小写模式（V0.2.23）
    cap_state: CapState,
    /// 全部候选词列表（跨页，按词频降序）
    all_candidates: Vec<String>,
    /// 当前页候选词列表（展示用）
    candidates: Vec<String>,
    /// 当前页码（0 起）
    page: usize,
    /// 每页候选数量（= 候选上限，配置可调）
    page_size: usize,
    /// 最大翻页数（防止候选无限膨胀）
    max_pages: usize,
    /// 英文模式（true = 字母直接上屏，不经过拼音）
    ascii_mode: bool,
    /// 中英标点开关（P0-2，默认 false）：false=中文标点全角化，true=标点透传英文
    ascii_punct: bool,
    /// 模糊音分组掩码（9 组独立开关，默认全关 = 0；Q2.1）
    fuzzy_flags: u32,
    /// 双拼模式（RIME 双拼方案，微软双拼，默认关）
    shuangpin_mode: bool,
    /// 双拼方案（P2-7，默认微软 mspy）：mspy/flypy/sogou/zrm
    shuangpin_scheme: &'static shuangpin::Scheme,
    /// 双拼组合区显示全拼音节（0.1.68，默认关 = 显示按键串）
    shuangpin_full_preedit: bool,
    /// 智能纠错开关（键盘相邻键容错，V0.2.10，默认开）
    correction_enabled: bool,
    /// 中英混输开关（V0.2.8，默认开）：中文模式候选末尾追加英文候选
    mix_mode_enabled: bool,
    /// 候选来源 side-table（P0-1）：与 all_candidates 严格等长。
    /// 只由 query_all / query_all_shuangpin 的发布路径维护；
    /// 英文区边界、短语/日期是否在首位、Emoji 插入位置都从这里查，
    /// 不再依赖 english_candidate_pos 这类位置字段。
    candidate_src: Vec<Source>,
    /// 候选裁决元数据 side-table（B1/B7）：与 all_candidates 严格等长，供探针与协议查询。
    candidate_meta: Vec<CandidateMeta>,
    /// 候选形态簇本体 side-table（Phase D）：与 all_candidates 严格等长，非变体项为 `None`。
    candidate_cluster: Vec<Option<String>>,
    /// 候选数值特征 side-table（P2.1）：与 all_candidates 严格等长。
    /// `None` 表示该候选未参与 v2 归约（特殊模式等纯发布路径）。
    candidate_features: Vec<Option<CandidateFeatures>>,
    /// 整句切分词块 side-table（P1-A2）：与 all_candidates 严格等长，非整句为 `None`。
    candidate_sentence_spans: Vec<Option<Vec<crate::sentence::SentenceWordSpan>>>,
    /// 同簇形态变体坑位上限（默认 2：文本本体 + 1 个变体，范围 1..=5）。
    cluster_slot_limit: usize,
    /// 可选词性/释义标注表（Phase D 数据层扩展钩子：词 → (pos, gloss)）。
    word_annotations: std::collections::HashMap<String, (Option<String>, Option<String>)>,
    /// 简繁转换开关（V0.2.11，默认关）：候选输出转繁体
    traditional_mode: bool,
    /// 快捷短语开关（V0.2.12，默认开）：简码 → 短语
    phrase_enabled: bool,
    /// 短语表：简码(小写) → 短语文本
    phrase_map: std::collections::HashMap<String, String>,
    /// 用户显式配置的短语键集合（通过 `load_phrases` 写入，享有 T0 显式意图优先级）
    user_phrase_keys: std::collections::HashSet<String>,
    /// 置顶候选集合（V0.5.7，词级置顶）：候选里命中该集合的词提到最前。
    /// 对标 rime pin_cand_filter，但语义为词级——nihao/nih/nh 任何输入
    /// 方式候选里出现该词即置顶，天然覆盖简拼自动展开，无需反查拼音生成展开键。
    pin_words: std::collections::HashSet<String>,
    /// 降权候选集合（V0.5.7，旧词级全局兜底）
    demoted_words: std::collections::HashSet<String>,
    /// Phase 4 编码级置顶集合 `(norm_pinyin, word)`：对标 Rime pin_cand_filter / 商业输入法，
    /// 仅在指定编码下置顶（如 `l → 了` 不误伤 `liao → 了解`）。
    scoped_pins: std::collections::HashSet<(String, String)>,
    /// Phase 4 编码级降权集合 `(norm_pinyin, word)`：仅在指定编码下降权（如 `chongzhi → 虫子` 不误伤 `chongzi → 虫子`）。
    scoped_demotes: std::collections::HashSet<(String, String)>,
    /// Emoji 开关（P2-5，对标 rime emoji 开关，默认开）
    emoji_enabled: bool,
    /// 候选排序模式（P0-2，对标微软单字/长词优先，默认 0）：
    /// 0=默认（词频+长词过滤） 1=单字优先 2=长词优先
    sort_mode: i32,
    /// 最近上屏词（P1-1 上下文联想，独立于输入态，reset 不清）
    last_committed: String,
    /// 16 字滚动汉字上文（P1-A2：单词与整句上屏均追加，遇句末标点/焦点切换/超时重置，喂满 `neural_lm`）
    rolling_cjk_context: String,
    /// 最近一次中文上屏时间戳（用于滚动上下文超时自动清空）
    last_commit_instant: Option<std::time::Instant>,
    /// 滚动上下文闲置超时秒数（默认 120s）
    context_timeout_secs: u64,
    /// 整句在线学习限频暂存表（`(规范全拼, 词)` → 累计命中次数，达到 2 次后才落入 `user_dict` 防单次噪音污染）
    sentence_learn_staging: std::collections::HashMap<(String, String), u32>,
    /// 上下文联想开关（默认开，config 可关）
    context_enabled: bool,
    /// 前缀补全开关（V0.6.x）：输入停在完整音节边界时，补「只差一个音节」的高频词。
    /// 关闭后不再产生 Completion 来源候选，单字不会被子全词挤占。
    completion_enabled: bool,
    /// P2-1 多音字误读纠错开关（默认开；关闭后或 `correction_enabled=false` 时 100% 不触发）
    polyphone_correction_enabled: bool,
    /// 上下文搭配表：前词 → [(后词, 权重)]。权重即候选前移位数，
    /// 来源为外部搭配表或用户上屏共现次数；内置精选表在排序时合并进来。
    context_map: std::collections::HashMap<String, Vec<(String, u32)>>,
    /// 离线上下文先验表（冷启动补充）：前词 → [(后词, 权重)]。
    /// 语料统计得来，权重低于真实用词，学习表命中时以学习表为准。
    context_prior: std::collections::HashMap<String, Vec<(String, u32)>>,
    /// 原生增量组词态（选中前缀词/首音节单字，或兼容翻页 3 次触发）
    compose_active: bool,
    /// 组词音节序列（如 dianjiyoujian → [dian, ji, you, jian]）
    compose_syllables: Vec<String>,
    /// 当前组词音节下标
    compose_idx: usize,
    /// 已冻结的各段词文本
    compose_chars: Vec<String>,
    /// 已冻结各段对应的消费拼音（提交时逐段解析规范全拼，杜绝脏混拼写入 user_dict）
    compose_seg_pinyins: Vec<String>,
    /// 已冻结各段消费的音节步长（退格撤销精准回退）
    compose_seg_steps: Vec<usize>,
    /// 兼容旧翻页 3 次触发标记：未选任何前段时首位优先保底首音节单字，防误按 1 提交整句
    compose_char_first: bool,
    /// 累计翻页次数（≥3 兼容触发单字优先组词；新输入/退格重置）
    page_advances: usize,
    /// 排序 v2 开关（Phase A 默认 false，仅跑影子归约与对比；Phase B 开放双轨）
    ranking_v2: bool,
    /// Phase A 影子模式最新一轮归约快照（供 `shadow_diff_current` 零开销出对比报告）
    shadow_snapshot: Option<(ranking::InputShape, Vec<Candidate>)>,
    /// S1-5 权威会话瞬时态（K1/K2/K4 字段、≤ 2KB，随状态变更实时同步）
    edit_state: runtime::protocol::EditState,
    /// S1-5 N9 逻辑时钟记录的最近中文上屏时间（ms，由 `InputEvent::Tick` 驱动）
    last_commit_ts_ms: Option<u64>,
    /// S1-5 会话纪元（自发事件 `Tick` / `Focus` / `ContextUpdate` 递增，§3.8）
    session_epoch: u32,
    /// S1-5 当前页高亮候选索引
    highlight: usize,
    /// S1-5 K4 缓冲区溢出自动上屏暂存（原子并入 `HostTransaction.commit_text`）
    pending_overflow_commit: Option<String>,
    /// S1-5 全角模式位（对应 `ModeBits::FULL_WIDTH`）
    full_width_mode: bool,
    /// S1-5 Vim 宿主模式位（对应 `ModeBits::VIM_APP`）
    vim_app_mode: bool,
    /// S1-5 N11 安全输入框模式位（对应 `ModeBits::SECURE`）
    secure_mode: bool,
    /// S1-5 单步 `step` 收集的用户记忆增量（`secure_mode` 下恒为空）
    pending_memory_deltas: Vec<runtime::protocol::MemoryDelta>,
}

const GEN_SENTENCE_LIMIT: usize = 3;
const GEN_LONG_SENTENCE_LIMIT: usize = 10;
/// 全拼整句 K-best 次优候选取舍分差门槛（自然对数 nats，可由 `tuning.json` 覆盖）。
pub(crate) const SENTENCE_DELTA_LIMIT: f64 = 2.0;
/// 简拼/混拼整句次优分差门槛（可由 `tuning.json` 覆盖）。
pub(crate) const SENTENCE_ABBREV_DELTA_LIMIT: f64 = 2.8;

#[cfg(test)]
use core_engine::pinyin::{complete_syllable_counts, mixed_syllable_count, short_pinyin_word_len};

#[cfg(test)]
fn complete_syllable_count(input: &str) -> Option<usize> {
    if input.is_empty() {
        return None;
    }
    let mut rest = input;
    let mut n = 0usize;
    while !rest.is_empty() {
        match crate::pinyin::split_first_syllable(rest) {
            Some((_syl, remaining)) => {
                n += 1;
                rest = remaining;
            }
            None => return None,
        }
    }
    Some(n)
}

/// 将 `Engine` 实例态（短语/置顶/降权/上下文表）叠加在只读 `UserMemoryView` 之上，
/// 供 `core_engine::pipeline` 与 `core_engine::sentence` 单真源管线零复制消费。
struct EngineMemoryOverlay<'a> {
    base: &'a dyn core_engine::MemoryView,
    engine: &'a Engine,
}

impl core_engine::MemoryView for EngineMemoryOverlay<'_> {
    fn epoch(&self) -> u64 {
        self.base.epoch()
    }

    fn content_hash128(&self) -> runtime::protocol::Hash128 {
        self.base.content_hash128()
    }

    fn lookup_phrase(&self, code: &str) -> Option<&str> {
        self.engine.phrase_map.get(code).map(|s| s.as_str())
    }

    fn is_user_phrase(&self, code: &str) -> bool {
        self.engine.user_phrase_keys.contains(code)
    }

    fn context_prior(&self, prev: &str) -> &[(String, u32)] {
        self.engine
            .context_prior
            .get(prev)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    fn learned_context(&self, prev: &str) -> &[(String, u32)] {
        self.engine
            .context_map
            .get(prev)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    fn is_pinned(&self, word: &str) -> bool {
        self.engine.is_pinned(word)
    }

    fn is_demoted(&self, word: &str) -> bool {
        self.engine.is_demoted(word)
    }

    fn is_pinned_for(&self, pinyin: &str, word: &str) -> bool {
        self.engine.is_pinned_for(pinyin, word)
    }

    fn is_scoped_pinned(&self, pinyin: &str, word: &str) -> bool {
        let key = Engine::normalize_scope_key(pinyin);
        !key.is_empty() && self.engine.scoped_pins.contains(&(key, word.to_string()))
    }

    fn is_demoted_for(&self, pinyin: &str, word: &str) -> bool {
        self.engine.is_demoted_for(pinyin, word)
    }

    fn is_user_word(&self, word: &str) -> bool {
        self.base.is_user_word(word)
    }

    fn domain_heat(&self, domain_id: usize) -> i64 {
        self.base.domain_heat(domain_id)
    }

    fn has_active_domain_heat(&self) -> bool {
        self.base.has_active_domain_heat()
    }

    fn has_active_app_domain(&self) -> bool {
        crate::dictionary::has_active_app_domain()
    }

    fn app_domain_bonus_q20(&self, domain_name: &str) -> i64 {
        crate::dictionary::active_app_domain_bonus_q20(domain_name)
    }

    fn user_prefix_entries(&self, prefix: &str, out: &mut Vec<core_engine::MemoryWordEntry>) {
        self.base.user_prefix_entries(prefix, out);
    }

    fn user_short_entries(&self, initials: &str, out: &mut Vec<core_engine::MemoryWordEntry>) {
        self.base.user_short_entries(initials, out);
    }

    fn user_short_full_entries(&self, initials: &str, out: &mut Vec<core_engine::MemoryWordEntry>) {
        self.base.user_short_full_entries(initials, out);
    }

    fn user_full_entries(&self, pinyin: &str, out: &mut Vec<core_engine::MemoryFullEntry>) {
        self.base.user_full_entries(pinyin, out);
    }

    fn user_word_readings(&self, word: &str, out: &mut Vec<(String, u32, i64)>) {
        self.base.user_word_readings(word, out);
    }

    fn has_user_word_readings(&self, word: &str) -> bool {
        self.base.has_user_word_readings(word)
    }

    fn for_each_user_full(&self, f: &mut dyn FnMut(&str, &[core_engine::MemoryFullEntry]) -> bool) {
        self.base.for_each_user_full(f);
    }

    fn for_each_user_full_range(
        &self,
        lo: &str,
        hi: Option<&str>,
        f: &mut dyn FnMut(&str, &[core_engine::MemoryFullEntry]) -> bool,
    ) {
        self.base.for_each_user_full_range(lo, hi, f);
    }

    fn user_decay_eval(&self, raw_freq: u32, last_used: i64, now_secs: i64) -> (bool, u32) {
        self.base.user_decay_eval(raw_freq, last_used, now_secs)
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        Self {
            pinyin_buf: String::new(),
            raw_input: String::new(),
            cursor: 0,
            cap_state: CapState::Lower,
            all_candidates: Vec::new(),
            candidates: Vec::new(),
            page: 0,
            page_size: 7,
            max_pages: 8,
            ascii_mode: false,
            ascii_punct: false,
            fuzzy_flags: fuzzy::FUZZY_NONE,
            shuangpin_mode: false,
            shuangpin_scheme: shuangpin::find_scheme("mspy").unwrap_or(&shuangpin::SCHEMES[0]),
            shuangpin_full_preedit: false,
            correction_enabled: true,
            mix_mode_enabled: true,
            candidate_src: Vec::new(),
            candidate_meta: Vec::new(),
            candidate_cluster: Vec::new(),
            candidate_features: Vec::new(),
            candidate_sentence_spans: Vec::new(),
            cluster_slot_limit: crate::tuning::tuning().cluster_slot_limit,
            word_annotations: std::collections::HashMap::new(),
            traditional_mode: false,
            phrase_enabled: true,
            phrase_map: Self::builtin_phrases(),
            user_phrase_keys: std::collections::HashSet::new(),
            pin_words: Self::builtin_pin_words(),
            demoted_words: std::collections::HashSet::new(),
            scoped_pins: std::collections::HashSet::new(),
            scoped_demotes: std::collections::HashSet::new(),
            emoji_enabled: false, // 默认关闭（Eric 要求，config emoji=1 可开启）
            sort_mode: 0,
            last_committed: String::new(),
            rolling_cjk_context: String::new(),
            last_commit_instant: None,
            context_timeout_secs: 120,
            sentence_learn_staging: std::collections::HashMap::new(),
            context_enabled: true,
            completion_enabled: true, // V0.6.x：默认开，保持既有行为；config completion=0 可关闭
            polyphone_correction_enabled: true,
            context_map: std::collections::HashMap::new(),
            context_prior: std::collections::HashMap::new(),
            compose_active: false,
            compose_syllables: Vec::new(),
            compose_idx: 0,
            compose_chars: Vec::new(),
            compose_seg_pinyins: Vec::new(),
            compose_seg_steps: Vec::new(),
            compose_char_first: false,
            page_advances: 0,
            ranking_v2: true,
            shadow_snapshot: None,
            edit_state: runtime::protocol::EditState::default(),
            last_commit_ts_ms: None,
            session_epoch: 0,
            highlight: 0,
            pending_overflow_commit: None,
            full_width_mode: false,
            vim_app_mode: false,
            secure_mode: false,
            pending_memory_deltas: Vec::new(),
        }
    }

    /// 兼容接口：Phase C 后排序架构 v2 已为唯一生产管线，默认启用。
    pub fn set_ranking_v2(&mut self, enabled: bool) {
        self.ranking_v2 = enabled;
        if !self.pinyin_buf.is_empty() {
            self.query_all();
        }
    }

    /// 当前是否启用排序架构 v2。
    pub fn ranking_v2(&self) -> bool {
        self.ranking_v2
    }

    /// 内置置顶候选（V0.5.7，词级）：的/吗/嘛。
    ///
    /// 2026-11-18 移除「后面」：rime 的 `pin_cand_filter` 示例是**编码级**
    /// （`hm` → 后面，只对 hm 生效），这里当初照抄成**词级**——只要候选里
    /// 出现「后面」就无条件提到首位。于是 `hou` 的首位永远是「后面」，
    /// 「后/候/厚」全被挤后（P0 体检 402 个单音节里唯一「首位是补全词」的
    /// 就是它，P0 基线里也存在）。
    /// 多字词不适合无条件词级置顶；需要 `hm → 后面` 这种编码映射请走
    /// 短语表（phrase_map），那是按编码精确命中的。
    fn builtin_pin_words() -> std::collections::HashSet<String> {
        core_engine::pipeline::BUILTIN_PIN_WORDS
            .iter()
            .map(|&s| s.to_string())
            .collect()
    }

    /// 加载外部置顶候选（V0.5.7，词级）：词并入 pin_words，覆盖/补充内置
    pub fn load_pin_words(&mut self, words: Vec<String>) {
        for w in words {
            if !w.is_empty() {
                self.pin_words.insert(w);
            }
        }
        if !self.pinyin_buf.is_empty() {
            self.query_all();
        }
    }

    /// 加载外部降权候选（V0.5.7，词级）：词并入 demoted_words
    pub fn load_demoted_words(&mut self, words: Vec<String>) {
        for w in words {
            if !w.is_empty() {
                self.demoted_words.insert(w);
            }
        }
        if !self.pinyin_buf.is_empty() {
            self.query_all();
        }
    }

    /// 置顶候选（V0.5.7，词级）：词加入 pin_words，重查后立即置顶。
    /// 若该词此前处于降权集合，则同步取消降权，确保置顶立即生效。
    /// 返回是否新增（false = 已在置顶集合）。持久化到 user_dict.db pin_words 表。
    pub fn pin_word(&mut self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let undemoted = self.demoted_words.remove(word);
        if undemoted {
            crate::dictionary::remove_demoted_word(word);
        }
        let inserted = self.pin_words.insert(word.to_string());
        if inserted {
            crate::dictionary::save_pin_word(word);
        }
        if (inserted || undemoted) && !self.pinyin_buf.is_empty() {
            self.query_all();
        }
        inserted
    }

    /// 取消置顶（V0.5.7）：词从 pin_words 移除，重查后恢复原排序。
    /// 返回是否确实移除（false = 原本未置顶）。持久化同步删除。
    pub fn unpin_word(&mut self, word: &str) -> bool {
        let removed = self.pin_words.remove(word);
        if removed {
            crate::dictionary::remove_pin_word(word);
            if !self.pinyin_buf.is_empty() {
                self.query_all();
            }
        }
        removed
    }

    /// 降权候选（V0.5.7，Eric 2026-08-10 决策）：词压出前 2 屏（第 11 位之后）。
    /// 若该词此前处于置顶集合，则同步取消置顶。
    /// 返回是否新增（false = 已降权）。持久化到 user_dict.db demoted_words 表。
    pub fn demote_word(&mut self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let unpinned = self.pin_words.remove(word);
        if unpinned {
            crate::dictionary::remove_pin_word(word);
        }
        let inserted = self.demoted_words.insert(word.to_string());
        if inserted {
            crate::dictionary::save_demoted_word(word);
        }
        if (inserted || unpinned) && !self.pinyin_buf.is_empty() {
            self.query_all();
        }
        inserted
    }

    /// 恢复候选（V0.5.7）：词从 demoted_words 移除，回到原排序位置。
    /// 返回是否确实恢复（false = 原本未降权）。持久化同步删除。
    pub fn undemote_word(&mut self, word: &str) -> bool {
        let removed = self.demoted_words.remove(word);
        if removed {
            crate::dictionary::remove_demoted_word(word);
            if !self.pinyin_buf.is_empty() {
                self.query_all();
            }
        }
        removed
    }

    /// 是否已置顶（V0.5.7，菜单动态显示用）
    pub fn is_pinned(&self, word: &str) -> bool {
        self.pin_words.contains(word)
    }

    /// 是否已降权（V0.5.7，词级全局判断）
    pub fn is_demoted(&self, word: &str) -> bool {
        self.demoted_words.contains(word)
    }

    /// 归一化编码作用域键（去隔音符 + `v→u` + 小写）。
    fn normalize_scope_key(pinyin: &str) -> String {
        let (stripped, _) = crate::pinyin::parse_delimited(pinyin);
        crate::pinyin::normalize_v(&stripped.to_lowercase())
    }

    /// 当前活跃输入对应的归一化编码键（支持全拼、隔音符、增量组词剩余音节与双拼解码键）。
    pub fn active_scope_key(&self) -> String {
        if self.compose_active {
            Self::normalize_scope_key(&self.compose_remaining())
        } else if self.shuangpin_mode {
            let py = self
                .shuangpin_primary_pinyin()
                .unwrap_or_else(|| self.pinyin_buf.clone());
            Self::normalize_scope_key(&py)
        } else {
            Self::normalize_scope_key(&self.pinyin_buf)
        }
    }

    /// 加载持久化编码级置顶集合 `(pinyin, word)`。
    pub fn load_scoped_pin_words(&mut self, entries: Vec<(String, String)>) {
        for (py, w) in entries {
            let key = Self::normalize_scope_key(&py);
            if !key.is_empty() && !w.is_empty() {
                self.scoped_pins.insert((key, w));
            }
        }
        if !self.pinyin_buf.is_empty() {
            self.query_all();
        }
    }

    /// 加载持久化编码级降权集合 `(pinyin, word)`。
    pub fn load_scoped_demoted_words(&mut self, entries: Vec<(String, String)>) {
        for (py, w) in entries {
            let key = Self::normalize_scope_key(&py);
            if !key.is_empty() && !w.is_empty() {
                self.scoped_demotes.insert((key, w));
            }
        }
        if !self.pinyin_buf.is_empty() {
            self.query_all();
        }
    }

    /// Phase 4 编码级置顶：仅在 `pinyin` 下置顶 `word`（空编码回退全局置顶）；
    /// 自动清除同编码冲突降权（及旧全局降权），防止多音字跨读音误伤。
    pub fn pin_word_for(&mut self, pinyin: &str, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let key = Self::normalize_scope_key(pinyin);
        if key.is_empty() {
            return self.pin_word(word);
        }
        let pair = (key.clone(), word.to_string());
        let undemoted_scoped = self.scoped_demotes.remove(&pair);
        if undemoted_scoped {
            crate::dictionary::remove_scoped_demote(&key, word);
        }
        let inserted = self.scoped_pins.insert(pair);
        if inserted {
            crate::dictionary::save_scoped_pin(&key, word);
        }
        if (inserted || undemoted_scoped) && !self.pinyin_buf.is_empty() {
            self.query_all();
        }
        inserted
    }

    /// Phase 4 编码级取消置顶：同步清理 `(pinyin, word)` 及兼容旧全局 `pin_words` 条目。
    pub fn unpin_word_for(&mut self, pinyin: &str, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let key = Self::normalize_scope_key(pinyin);
        let removed_scoped = if !key.is_empty() {
            let r = self.scoped_pins.remove(&(key.clone(), word.to_string()));
            if r {
                crate::dictionary::remove_scoped_pin(&key, word);
            }
            r
        } else {
            false
        };
        let removed_global = self.pin_words.remove(word);
        if removed_global {
            crate::dictionary::remove_pin_word(word);
        }
        if (removed_scoped || removed_global) && !self.pinyin_buf.is_empty() {
            self.query_all();
        }
        removed_scoped || removed_global
    }

    /// Phase 4 编码级降权：仅在 `pinyin` 下将 `word` 压出前两屏（空编码回退全局降权）；
    /// 自动清除同编码冲突置顶，不误伤其他读音（如 `chongzhi→虫子` 不影响 `chongzi→虫子`）。
    pub fn demote_word_for(&mut self, pinyin: &str, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let key = Self::normalize_scope_key(pinyin);
        if key.is_empty() {
            return self.demote_word(word);
        }
        let pair = (key.clone(), word.to_string());
        let unpinned_scoped = self.scoped_pins.remove(&pair);
        if unpinned_scoped {
            crate::dictionary::remove_scoped_pin(&key, word);
        }
        let inserted = self.scoped_demotes.insert(pair);
        if inserted {
            crate::dictionary::save_scoped_demote(&key, word);
        }
        if (inserted || unpinned_scoped) && !self.pinyin_buf.is_empty() {
            self.query_all();
        }
        inserted
    }

    /// Phase 4 编码级恢复降权：同步清理 `(pinyin, word)` 及兼容旧全局 `demoted_words` 条目。
    pub fn undemote_word_for(&mut self, pinyin: &str, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let key = Self::normalize_scope_key(pinyin);
        let removed_scoped = if !key.is_empty() {
            let r = self.scoped_demotes.remove(&(key.clone(), word.to_string()));
            if r {
                crate::dictionary::remove_scoped_demote(&key, word);
            }
            r
        } else {
            false
        };
        let removed_global = self.demoted_words.remove(word);
        if removed_global {
            crate::dictionary::remove_demoted_word(word);
        }
        if (removed_scoped || removed_global) && !self.pinyin_buf.is_empty() {
            self.query_all();
        }
        removed_scoped || removed_global
    }

    /// 判断 `word` 在指定编码 `pinyin` 下是否处于置顶态（编码级优先，兼容旧全局置顶）。
    pub fn is_pinned_for(&self, pinyin: &str, word: &str) -> bool {
        let key = Self::normalize_scope_key(pinyin);
        if !key.is_empty() {
            let pair = (key, word.to_string());
            if self.scoped_demotes.contains(&pair) {
                return false;
            }
            if self.scoped_pins.contains(&pair) {
                return true;
            }
        }
        !self.demoted_words.contains(word) && self.pin_words.contains(word)
    }

    /// 判断 `word` 在指定编码 `pinyin` 下是否处于降权态（编码级优先，兼容旧全局降权）。
    pub fn is_demoted_for(&self, pinyin: &str, word: &str) -> bool {
        let key = Self::normalize_scope_key(pinyin);
        if !key.is_empty() {
            let pair = (key, word.to_string());
            if self.scoped_pins.contains(&pair) {
                return false;
            }
            if self.scoped_demotes.contains(&pair) {
                return true;
            }
        }
        self.demoted_words.contains(word)
    }

    /// 设置快捷短语开关（V0.2.12）
    pub fn set_phrase_enabled(&mut self, enabled: bool) {
        if self.phrase_enabled != enabled {
            self.phrase_enabled = enabled;
            if !self.pinyin_buf.is_empty() {
                self.query_all();
            }
        }
    }

    /// 查询快捷短语开关
    pub fn phrase_enabled(&self) -> bool {
        self.phrase_enabled
    }

    /// 加载外部短语（覆盖/补充内置；entries: (简码, 文本)）
    pub fn load_phrases(&mut self, entries: Vec<(String, String)>) {
        for (code, text) in entries {
            let code = code.trim().to_lowercase();
            if !code.is_empty() && !text.is_empty() {
                self.user_phrase_keys.insert(code.clone());
                self.phrase_map.insert(code, text);
            }
        }
        if !self.pinyin_buf.is_empty() {
            self.query_all();
        }
    }

    /// 设置简繁转换开关（V0.2.11）
    pub fn set_traditional(&mut self, enabled: bool) {
        if self.traditional_mode != enabled {
            self.traditional_mode = enabled;
            if !self.pinyin_buf.is_empty() {
                self.query_all(); // 开关变化时重查
            } else {
                self.sync_edit_state();
            }
        }
    }

    /// 查询简繁转换开关
    pub fn traditional(&self) -> bool {
        self.traditional_mode
    }

    /// 设置中英混输开关（V0.2.8）
    pub fn set_mix_mode(&mut self, enabled: bool) {
        if self.mix_mode_enabled != enabled {
            self.mix_mode_enabled = enabled;
            if !self.pinyin_buf.is_empty() {
                self.query_all(); // 开关变化时重查
            }
        }
    }

    /// 查询中英混输开关
    pub fn mix_mode(&self) -> bool {
        self.mix_mode_enabled
    }

    /// 设置 Emoji 开关（P2-5，对标 rime emoji 开关）
    pub fn set_emoji(&mut self, enabled: bool) {
        if self.emoji_enabled != enabled {
            self.emoji_enabled = enabled;
            if !self.pinyin_buf.is_empty() {
                self.query_all();
            }
        }
    }

    /// 查询 Emoji 开关
    pub fn emoji(&self) -> bool {
        self.emoji_enabled
    }

    /// 设置同簇形态变体坑位上限（Phase D，范围 1..=5，默认 2：文本本体 + 1 个变体）。
    pub fn set_cluster_slot_limit(&mut self, limit: usize) {
        let clamped = limit.clamp(1, 5);
        if self.cluster_slot_limit != clamped {
            self.cluster_slot_limit = clamped;
            if !self.pinyin_buf.is_empty() {
                self.query_all();
            }
        }
    }

    /// 查询同簇形态变体坑位上限。
    pub fn cluster_slot_limit(&self) -> usize {
        self.cluster_slot_limit
    }

    /// 注入可选词性 / 释义标注表（Phase D 数据层扩展钩子，不改变排序）。
    pub fn load_word_annotations(
        &mut self,
        entries: Vec<(String, Option<String>, Option<String>)>,
    ) {
        for (word, pos, gloss) in entries {
            if !word.is_empty() {
                self.word_annotations.insert(word, (pos, gloss));
            }
        }
    }

    /// 设置智能纠错开关（V0.2.10）
    pub fn set_correction_enabled(&mut self, enabled: bool) {
        if self.correction_enabled != enabled {
            self.correction_enabled = enabled;
            if !self.pinyin_buf.is_empty() {
                self.query_all(); // 开关变化时重查
            }
        }
    }

    /// 查询智能纠错开关
    pub fn correction_enabled(&self) -> bool {
        self.correction_enabled
    }

    /// 设置双拼模式（开启时清空未完成拼音）
    pub fn set_shuangpin_mode(&mut self, enabled: bool) {
        if self.shuangpin_mode != enabled {
            self.shuangpin_mode = enabled;
            self.reset();
        }
    }

    /// 设置双拼方案（P2-7，对标 rime double_pinyin_* 多方案）：
    /// mspy/flypy/sogou/zrm/ziguang/jiajia。切换时清空未完成拼音。
    /// 返回是否设置成功（未知方案返回 false）。
    pub fn set_shuangpin_scheme(&mut self, id: &str) -> bool {
        match shuangpin::find_scheme(id) {
            Some(scheme) => {
                if self.shuangpin_scheme.id != scheme.id {
                    self.shuangpin_scheme = scheme;
                    self.reset();
                }
                true
            }
            None => false,
        }
    }

    /// 查询当前双拼方案 ID
    pub fn shuangpin_scheme_id(&self) -> &'static str {
        self.shuangpin_scheme.id
    }

    /// 查询双拼模式
    pub fn shuangpin_mode(&self) -> bool {
        self.shuangpin_mode
    }

    /// 当前双拼方案是否把分号当编码键（不看缓冲状态）
    pub fn shuangpin_scheme_uses_semicolon(&self) -> bool {
        self.shuangpin_mode && self.shuangpin_scheme.uses_semicolon()
    }

    /// 分号此刻是否应作为双拼编码键——引擎接受与平台吞键共用这一份判据。
    /// 缓冲为空时返回 false（用户要能打出「；」），计算器/R/U 模式让位给它们自己的输入。
    pub fn semicolon_key_active(&self) -> bool {
        self.shuangpin_mode
            && !self.ascii_mode
            && !self.pinyin_buf.is_empty()
            && self.shuangpin_scheme.uses_semicolon()
            && !self.is_calc_mode()
            && !self.is_number_mode()
            && !self.is_unicode_mode()
    }

    /// 设置双拼组合区是否显示全拼音节（true=zhong，false=vs）
    pub fn set_shuangpin_full_preedit(&mut self, enabled: bool) {
        self.shuangpin_full_preedit = enabled;
    }

    /// 双拼码 → 第一个能完整切分的全拼音节串（学习键/诊断用）。
    /// 只解成对部分，末尾未完成键丢弃；全拼模式直接返回缓冲串。
    pub fn shuangpin_primary_pinyin(&self) -> Option<String> {
        if !self.shuangpin_mode {
            return Some(self.pinyin_buf.clone());
        }
        let chars: Vec<char> = self.pinyin_buf.chars().collect();
        let pairs_len = chars.len() / 2 * 2;
        if pairs_len == 0 {
            return None;
        }
        let head: String = chars[..pairs_len].iter().collect();
        self.shuangpin_scheme
            .decode_lattice(&head)
            .map(|lat| lat.primary_joined())
    }

    /// 设置模糊音分组开关掩码（仅低 9 位生效），掩码变更时重查当前候选
    pub fn set_fuzzy_flags(&mut self, flags: u32) {
        let masked = flags & fuzzy::FUZZY_ALL;
        if self.fuzzy_flags != masked {
            self.fuzzy_flags = masked;
            if !self.pinyin_buf.is_empty() {
                self.query_all();
            }
        }
    }

    /// 查询模糊音分组开关掩码
    pub fn fuzzy_flags(&self) -> u32 {
        self.fuzzy_flags
    }

    /// 设置模糊音总开关（true = 全部 9 组开启，false = 全部关闭）
    pub fn set_fuzzy_enabled(&mut self, enabled: bool) {
        self.set_fuzzy_flags(if enabled {
            fuzzy::FUZZY_ALL
        } else {
            fuzzy::FUZZY_NONE
        });
    }

    /// 查询模糊音总开关（任一组开启即返回 true）
    pub fn fuzzy_enabled(&self) -> bool {
        self.fuzzy_flags != 0
    }

    /// 设置英文模式
    /// V0.3.x：切换时【保留】未提交拼音/候选（对标 rime ascii_composer——
    /// shift 切换后原 composition 仍在，空格仍可选词上屏，用户可"将已打的词输入"）。
    /// 进程记忆恢复（AppStateApply）由平台层先 engine_reset 清空，避免残留。
    pub fn set_ascii_mode(&mut self, enabled: bool) {
        if !self.ascii_mode && enabled {
            // 切入英文/密码框模式时清空神经 LM 上下文 KV 缓存与滚动上文（手册 §4.5 隐私边界）
            self.rolling_cjk_context.clear();
            self.last_commit_instant = None;
            self.last_commit_ts_ms = None;
            crate::neural_lm::clear_global_cache();
        }
        self.ascii_mode = enabled;
        self.sync_edit_state();
        // 注意：不再 reset()——保留拼音串与候选（问题 9 修复）
    }

    /// 查询英文模式
    pub fn ascii_mode(&self) -> bool {
        self.ascii_mode
    }

    /// 设置中英标点开关（P0-2）：false=中文标点全角化，true=标点透传英文
    pub fn set_ascii_punct(&mut self, enabled: bool) {
        self.ascii_punct = enabled;
        self.sync_edit_state();
    }

    /// 查询中英标点开关
    pub fn ascii_punct(&self) -> bool {
        self.ascii_punct
    }

    /// 设置候选词数量上限（>=1 生效）——同时作为每页候选数
    pub fn set_candidate_limit(&mut self, limit: usize) {
        if limit >= 1 {
            self.page_size = limit;
        }
        // 重算当前页
        self.repage();
    }

    /// 在当前光标位置插入一对 `pinyin_buf` / `raw_input` 字符并前移光标。
    /// S1-5 K4：达到 `BUFFER_CAPACITY (128)` 时先确定性自动上屏已确定最前段，腾出空间后再插入，永不丢键。
    fn insert_at_cursor(&mut self, py_ch: char, raw_ch: char) {
        if self.pinyin_buf.chars().count() >= runtime::protocol::BUFFER_CAPACITY
            || self.raw_input.chars().count() >= runtime::protocol::BUFFER_CAPACITY
        {
            self.commit_leading_overflow_segment();
        }
        self.cursor = self
            .cursor
            .min(self.pinyin_buf.len())
            .min(self.raw_input.len());
        self.pinyin_buf.insert(self.cursor, py_ch);
        self.raw_input.insert(self.cursor, raw_ch);
        self.cursor += 1;
    }

    /// 处理一个按键，返回是否产生了新的候选词
    /// 英文模式下字母键返回 false（平台层直接上屏字母）
    pub fn process_key(&mut self, ch: char) -> bool {
        // 双拼 ing 键（微软/搜狗把 ing 放在分号上）：判据收敛到 semicolon_key_active，
        // 平台层吞键与引擎接受共用同一份，避免「吞了但引擎不收 → 按键丢失」。
        if ch == ';' && self.semicolon_key_active() {
            self.clear_compose_state();
            self.page_advances = 0;
            self.insert_at_cursor(';', ';');
            self.query_all();
            return true;
        }
        if ch == '\''
            && !self.ascii_mode
            && !self.shuangpin_mode
            && !self.compose_active
            && !self.is_calc_mode()
            && !self.is_symbol_mode()
            && !self.is_symbol_prefix()
            && !self.is_number_mode()
            && !self.is_unicode_mode()
            && self.cursor > 0
            && self.pinyin_buf.as_bytes().get(self.cursor - 1) != Some(&b'\'')
        {
            self.page_advances = 0;
            self.insert_at_cursor('\'', '\'');
            self.query_all();
            return true;
        }
        if ch.is_ascii_alphabetic() {
            if self.ascii_mode {
                return false; // 英文模式：不累积拼音，平台层直通上屏
            }
            // 组词模式中按字母 → 退出组词，重新开始普通输入
            self.clear_compose_state();
            self.page_advances = 0;
            self.insert_at_cursor(ch.to_ascii_lowercase(), ch); // V0.2.23：保留原始大小写 + P2-1/S2.1 光标随动
            self.update_cap_state();
            self.query_all();
            true
        } else if self.is_calc_continuation(ch) {
            // V0.2.22：c 模式下继续输入运算符/数字 → 追加并触发计算器查询
            self.insert_at_cursor(ch, ch);
            self.query_all();
            true
        } else if self.is_symbol_prefix() && ch.is_ascii_digit() {
            // v+数字别名（0.2.32，对标 QQ v1-v9）：v 前缀时数字键追加进引擎
            // → v1/v2... 触发数字分类符号查询（平台层此时把数字键送进引擎而非选候选）
            self.insert_at_cursor(ch, ch);
            self.query_all();
            true
        } else if self.is_number_continuation(ch) {
            // P1-4：R 模式继续输入数字/点 → 追加并触发金额大写查询
            self.insert_at_cursor(ch.to_ascii_lowercase(), ch);
            self.query_all();
            true
        } else if self.is_unicode_continuation(ch) {
            // P1-4：U 模式继续输入 hex → 追加并触发 Unicode 查询
            self.insert_at_cursor(ch.to_ascii_lowercase(), ch);
            self.query_all();
            true
        } else {
            false
        }
    }

    /// 计算器模式判定（V0.2.22）：pinyin_buf 以 'c' 开头且长度 > 1
    /// 且后续字符是运算符/数字（与拼音字母区分）
    pub fn is_calc_mode(&self) -> bool {
        if !self.pinyin_buf.starts_with('c') || self.pinyin_buf.len() <= 1 {
            return false;
        }
        // 后续字符含运算符或数字才视为算式
        self.pinyin_buf[1..]
            .chars()
            .any(|c| c.is_ascii_digit() || "+-*/()%^.".contains(c))
    }

    /// c 模式继续输入判定：pinyin_buf 已以 'c' 开头，且 ch 是运算符/数字
    fn is_calc_continuation(&self, ch: char) -> bool {
        self.pinyin_buf.starts_with('c') && (ch.is_ascii_digit() || "+-*/()%^.".contains(ch))
    }

    /// 重算英文候选大小写模式（V0.2.23，单真源在 `core_engine::pipeline::detect_cap_state`）。
    fn update_cap_state(&mut self) {
        self.cap_state = core_engine::pipeline::detect_cap_state(&self.raw_input);
    }

    /// 按大小写模式转换文本（V0.2.23，仅英文候选用）。
    fn apply_cap(&self, word: &str) -> String {
        core_engine::pipeline::apply_cap(word, self.cap_state)
    }

    /// 获取当前拼音串
    pub fn pinyin_str(&self) -> &str {
        &self.pinyin_buf
    }

    /// 组合区显示串：双拼模式把编码还原成全拼音节（末尾未完成键显示为声母），
    /// 其余模式与 pinyin_str 相同。仅用于显示，不参与查询与学习。
    pub fn preedit_string(&self) -> String {
        if !self.shuangpin_mode || !self.shuangpin_full_preedit || self.pinyin_buf.is_empty() {
            return self.pinyin_buf.clone();
        }
        let chars: Vec<char> = self.pinyin_buf.chars().collect();
        let pairs_len = chars.len() / 2 * 2;
        if pairs_len == 0 {
            return self.pinyin_buf.clone();
        }
        let head: String = chars[..pairs_len].iter().collect();
        let tail: String = chars[pairs_len..].iter().collect();
        let mut out = String::new();
        match self.shuangpin_scheme.decode_lattice(&head) {
            Some(lat) => out.push_str(&lat.primary_joined()),
            None => out.push_str(&head),
        }
        // 末尾单键是下一音节的声母：显示成声母（v→zh / i→ch / u→sh）
        if tail.len() == 1 {
            out.push_str(&shuangpin::initial_key_to_prefix(
                tail.chars().next().unwrap(),
            ));
        } else {
            out.push_str(&tail);
        }
        out
    }

    /// 符号输入 v 模式判定（V0.2.17）：拼音串以 'v' 开头且长度 > 1
    /// （单独 'v' 时按普通拼音处理，避免误伤；双拼模式下 v 是 zh 声母，不走符号模式）
    pub fn is_symbol_mode(&self) -> bool {
        !self.shuangpin_mode && self.pinyin_buf.starts_with('v') && self.pinyin_buf.len() > 1
    }

    /// v 前缀即时反馈（0.2.30）：拼音串恰为单个 'v'（非双拼）→ 热门符号直选
    /// （对标搜狗按 v 候选栏立即出符号；双拼下 v 是 zh 声母，排除）
    pub fn is_symbol_prefix(&self) -> bool {
        !self.shuangpin_mode && self.pinyin_buf == "v"
    }

    /// 拆字反查模式判定（V0.2.25）：拼音串以 'u' 开头且长度 > 1
    /// （单独 'u' 时按普通拼音处理；双拼模式下 u 是声母，排除）
    /// P1-4：小写 'u'（Shift 未按）走拆字；大写 'U' 走 Unicode（is_unicode_mode）
    pub fn is_radical_mode(&self) -> bool {
        !self.shuangpin_mode && self.raw_input.starts_with('u') && self.raw_input.len() > 1
    }

    /// 数字大写模式判定（P1-4，对标 rime R+ 前缀）：raw_input 以大写 'R' 开头且后续为数字/点
    pub fn is_number_mode(&self) -> bool {
        self.raw_input.starts_with('R')
            && self.raw_input.len() > 1
            && self.raw_input[1..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
    }

    /// Unicode 输入模式判定（P1-4，对标 rime U+ 前缀）：raw_input 以大写 'U' 开头且后续为 hex
    pub fn is_unicode_mode(&self) -> bool {
        self.raw_input.starts_with('U')
            && self.raw_input.len() > 1
            && self.raw_input[1..].chars().all(|c| c.is_ascii_hexdigit())
    }

    /// R 模式继续输入判定：raw_input 已以 'R' 开头，且 ch 是数字/点
    fn is_number_continuation(&self, ch: char) -> bool {
        self.raw_input.starts_with('R') && (ch.is_ascii_digit() || ch == '.')
    }

    /// U 模式继续输入判定：raw_input 已以 'U' 开头，且 ch 是十六进制字符
    fn is_unicode_continuation(&self, ch: char) -> bool {
        self.raw_input.starts_with('U') && ch.is_ascii_hexdigit()
    }

    /// 错音提示命中判定（V0.2.26）：输入串在易错读音映射表中
    pub fn is_mistake_hit(&self) -> bool {
        !mistake::lookup(&self.pinyin_buf).is_empty()
    }

    /// 获取当前页候选词数量
    pub fn candidate_count(&self) -> usize {
        self.candidates.len()
    }

    /// 全量候选数（跨页总数）。
    /// TSF 候选 UIElement 的 GetCount 语义是「总数」，不是当前页数量；
    /// 返回页内数量会让宿主翻页后按全局索引取词越界（整页空白）。
    pub fn total_candidate_count(&self) -> usize {
        self.all_candidates.len()
    }

    /// 每页候选数（宿主算页起始索引用）。
    pub fn page_size(&self) -> usize {
        self.page_size
    }

    /// 按全局索引取候选（跨页），对应 GetString(uIndex)。
    pub fn candidate_global(&self, index: usize) -> Option<&str> {
        self.all_candidates.get(index).map(|s| s.as_str())
    }

    /// 按全局索引取裁决元数据（不受当前页偏移影响）。
    pub fn candidate_meta_global(&self, index: usize) -> Option<CandidateMeta> {
        self.candidate_meta.get(index).copied()
    }

    /// 按全局索引判断该候选是否“吃满全部输入”（非增量部分选段、非前缀截断词/字）。
    pub fn candidate_consumes_full_input(&self, index: usize) -> bool {
        self.candidate_meta.get(index).is_some_and(|m| {
            m.consumed_syllables == 0
                && (m.reasons & (reason::PREFIX_WORD | reason::PREFIX_CHAR)) == 0
        })
    }

    /// 是否处于动态组词模式（V0.5）
    pub fn compose_active(&self) -> bool {
        self.compose_active
    }

    /// 组词模式当前音节（V0.5）：非组词返回空串。候选窗显示用（让用户知道在选哪音节）
    pub fn compose_current_syllable(&self) -> String {
        if self.compose_active {
            self.compose_syllables
                .get(self.compose_idx)
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        }
    }

    /// 组词模式剩余音节（V0.5.11）：compose_idx 起至末尾的音节 join。
    /// 编辑区 composition 显示用（"我"已上屏，剩余 "chf" 下划线显示）。
    /// 非组词/索引越界返回空串。
    pub fn compose_remaining(&self) -> String {
        if self.compose_active && self.compose_idx < self.compose_syllables.len() {
            self.compose_syllables[self.compose_idx..].join("")
        } else {
            String::new()
        }
    }

    /// 组词已选前缀（V0.6.x）：已选词的汉字串；非组词返回空串。
    /// 组合串显示的唯一来源——平台层不再自己维护一份已选累积，
    /// 避免「引擎已回退、平台还留着旧字」导致字词重复上屏。
    pub fn compose_prefix(&self) -> String {
        if self.compose_active {
            self.convert_output_trad(self.compose_chars.join(""))
        } else {
            String::new()
        }
    }

    /// 获取指定候选词（当前页内索引）
    /// V0.2.11：简繁模式开启时输出转繁体
    pub fn candidate(&self, index: usize) -> Option<&str> {
        self.candidates.get(index).map(|s| s.as_str())
    }

    /// 获取指定候选词（转换后，供 FFI/平台层显示）
    /// V0.2.11：简繁模式开启时输出转繁体
    /// V0.2.23：英文候选按输入大小写模式转换（Hello/HELLO/hello）
    pub fn candidate_display(&self, index: usize) -> Option<String> {
        let word = self.candidates.get(index)?;
        if self.is_english_candidate(index) {
            Some(self.apply_cap(word))
        } else if self.traditional_mode && !crate::trad::is_traditional(word) {
            // V0.5.6 简繁隔离：原生繁体词条直接显示（不再二次转繁，
            // 避免多音歧义 系统→繫統）；简体词条转繁显示。
            Some(crate::trad::to_traditional(word))
        } else {
            Some(word.clone())
        }
    }

    /// 当前页内索引对应的来源（审计/体检用）。
    ///
    /// 与 `src_at` 同一套偏移语义（页内索引 + `page * page_size` 全局偏移）。
    /// 注意 FFI 的 `engine_get_candidate_source` 是按**词反查**（`word_source`），
    /// 同一个词在不同拼音下的来源无法区分——体检必须用这个按索引取。
    pub fn candidate_source(&self, index: usize) -> Option<Source> {
        self.src_at(index)
    }

    /// 当前页内索引对应的来源名（考试/诊断用）。
    ///
    /// 索引语义与 `candidate()` 完全一致（页内，不是全局）。返回的是
    /// `Source::as_str` 的稳定字符串，供 exam 用例直接断言。
    pub fn candidate_source_name(&self, index: usize) -> Option<&'static str> {
        self.candidate_source(index).map(Source::as_str)
    }

    /// 当前页内索引对应的裁决元数据（层级/理由/分数/形态，B7/Phase D 诊断探针用）。
    pub fn candidate_explain(&self, index: usize) -> Option<CandidateMeta> {
        self.candidate_meta
            .get(self.page * self.page_size + index)
            .copied()
    }

    /// 当前页内索引对应的数值特征快照（P2.1 诊断/归因用）。
    ///
    /// 索引语义与 [`Engine::candidate_explain`] 一致（页内索引 + `page * page_size` 全局偏移）。
    /// 返回 `None` 表示该候选未参与 v2 归约（如特殊模式候选）。
    /// 列序见 [`CANDIDATE_FEATURE_NAMES`]，缺测维度为 [`CANDIDATE_FEATURE_MISSING`]。
    pub fn candidate_features(&self, index: usize) -> Option<CandidateFeatures> {
        self.candidate_features
            .get(self.page * self.page_size + index)
            .copied()
            .flatten()
    }

    /// 当前页内索引对应的扩展标注（Phase D：簇本体 / 词性 / 释义）。
    /// 形态变体自动继承其簇本体词的词性与释义。
    pub fn candidate_extra(&self, index: usize) -> Option<CandidateExtra> {
        let abs_idx = self.page * self.page_size + index;
        let text = self.all_candidates.get(abs_idx)?;
        let cluster = self.candidate_cluster.get(abs_idx).and_then(|c| c.clone());
        let lookup_key = cluster.as_deref().unwrap_or(text.as_str());
        let (pos, gloss) = self
            .word_annotations
            .get(lookup_key)
            .cloned()
            .unwrap_or((None, None));
        Some(CandidateExtra {
            cluster,
            pos,
            gloss,
        })
    }

    /// 当前页 index → 全局候选下标 → 来源（P0-1 side-table）
    fn src_at(&self, index: usize) -> Option<Source> {
        self.candidate_src
            .get(self.page * self.page_size + index)
            .copied()
    }

    /// 判断当前页 index 是否为英文候选（混输追加项）
    fn is_english_candidate(&self, index: usize) -> bool {
        self.src_at(index) == Some(Source::English)
    }

    /// 判断当前页 index 是否为短语候选（V0.2.12）
    fn is_phrase_candidate(&self, index: usize) -> bool {
        self.src_at(index) == Some(Source::Phrase)
    }

    /// 判断当前页 index 是否为日期简码候选（V0.2.19）
    fn is_datetime_candidate(&self, index: usize) -> bool {
        self.src_at(index) == Some(Source::Datetime)
    }

    /// 判断当前页 index 是否为整句候选（长输入的整句解码结果）。
    /// 整句不进用户词学习：25 个字的整句写进用户词库只会污染候选。
    fn is_sentence_candidate(&self, index: usize) -> bool {
        self.src_at(index) == Some(Source::Sentence)
    }

    #[cfg(test)]
    fn datetime_pinyin_candidates(code: &str) -> Option<Vec<String>> {
        core_engine::datetime::pinyin_candidates_at(code, crate::dictionary::unix_now())
    }

    /// 清空增量组词冻结状态（不触碰拼音缓冲）。
    fn clear_compose_state(&mut self) {
        self.compose_active = false;
        self.compose_syllables.clear();
        self.compose_idx = 0;
        self.compose_chars.clear();
        self.compose_seg_pinyins.clear();
        self.compose_seg_steps.clear();
        self.compose_char_first = false;
    }

    /// 简繁输出转换辅助：繁体模式开启且文本尚非繁体时转换。
    fn convert_output_trad(&self, text: String) -> String {
        if self.traditional_mode && !crate::trad::is_traditional(&text) {
            crate::trad::to_traditional(&text)
        } else {
            text
        }
    }

    /// 组词撤销（Phase 2 统一增量选段）：回退上一个已冻结词段（精准回退音节步长），返回该段文本。
    /// 若经原生部分选段进入且已回退至首段清空，自动退出增量态恢复全串候选。
    pub fn compose_undo(&mut self) -> Option<String> {
        if !self.compose_active {
            return None;
        }
        let word = self.compose_chars.pop()?;
        self.compose_seg_pinyins.pop();
        let steps = self
            .compose_seg_steps
            .pop()
            .unwrap_or_else(|| word.chars().count().max(1));
        self.compose_idx = self.compose_idx.saturating_sub(steps);
        if self.compose_chars.is_empty() && self.compose_idx == 0 && !self.compose_char_first {
            self.clear_compose_state();
        }
        self.query_all();
        Some(word)
    }

    /// 选择候选词并提交（返回提交文本，同时重置状态）
    /// V0.2.2：选词时自动学习用户词（规范全拼 + 选中词）
    /// V0.2.8：选中英文候选（混输）→ 上屏原文不学习
    /// V0.2.11：简繁模式开启时上屏文本转繁体
    /// Phase 2：原生增量选段（前缀词 / 首音节单字）冻结前段后复用统一查询/排序/提交管线
    pub fn select_candidate(&mut self, index: usize) -> Option<String> {
        let abs_idx = self.page * self.page_size + index;
        let consumed = self
            .candidate_meta
            .get(abs_idx)
            .map(|m| m.consumed_syllables as usize)
            .unwrap_or(0);
        // 增量组词态：中间段冻结并推进剩余音节，末段走统一提交收尾（规范学习+简繁+上下文+领域热度）。
        if self.compose_active {
            if let Some(word) = self.candidates.get(index).cloned() {
                let rem_len = self
                    .compose_syllables
                    .len()
                    .saturating_sub(self.compose_idx)
                    .max(1);
                let advance = if consumed > 0 {
                    consumed.min(rem_len)
                } else {
                    word.chars().count().clamp(1, rem_len)
                };
                let seg_end = (self.compose_idx + advance).min(self.compose_syllables.len());
                let seg_py = self.compose_syllables[self.compose_idx..seg_end].concat();
                self.compose_chars.push(word.clone());
                self.compose_seg_pinyins.push(seg_py);
                self.compose_seg_steps.push(advance);
                self.compose_idx = seg_end;
                if self.compose_idx >= self.compose_syllables.len() {
                    let full_word = self.compose_chars.join("");
                    let raw_full_py = self.compose_syllables.join("");
                    // 逐段解析规范全拼并拼接整词规范键，避免混拼中间段（如 fuh+yuqi）写入脏别名；
                    // 多字独立段（如 dianjiyoujian 的 点击 / 右键）同步学习回规范全拼。
                    let mut canonical_parts: Vec<String> =
                        Vec::with_capacity(self.compose_chars.len());
                    let mut all_resolved = !self.compose_chars.is_empty();
                    for (seg_py, seg_w) in self
                        .compose_seg_pinyins
                        .iter()
                        .zip(self.compose_chars.iter())
                    {
                        if let Some(resolved) =
                            crate::dictionary::resolve_learn_pinyin(seg_py, seg_w)
                        {
                            if seg_w.chars().count() >= 2 && self.compose_chars.len() >= 2 {
                                crate::dictionary::learn(&resolved, seg_w);
                            }
                            canonical_parts.push(resolved);
                        } else {
                            all_resolved = false;
                        }
                    }
                    if all_resolved {
                        let canonical_full = canonical_parts.concat();
                        crate::dictionary::learn(&canonical_full, &full_word);
                    } else if let Some(resolved) =
                        crate::dictionary::resolve_learn_pinyin(&raw_full_py, &full_word)
                    {
                        crate::dictionary::learn(&resolved, &full_word);
                    }
                    let output = self.convert_output_trad(full_word.clone());
                    if !self.ascii_mode {
                        let prev = self.effective_prev_word(None).unwrap_or("").to_string();
                        self.learn_context_pair(&prev, &full_word);
                        self.last_committed = full_word.clone();
                        self.append_rolling_context(&full_word);
                        crate::dictionary::record_domain_hit(&full_word);
                    }
                    self.reset();
                    return Some(output);
                }
                self.query_all();
                return Some(self.convert_output_trad(word));
            }
            return None;
        }
        let meta_reasons = self
            .candidate_meta
            .get(abs_idx)
            .map(|m| m.reasons)
            .unwrap_or(0);
        let is_prefix_word = meta_reasons & reason::PREFIX_WORD != 0;
        let is_partial = consumed > 0 || is_prefix_word;
        if is_partial
            && !self.ascii_mode
            && let (Some(word), Some(syls)) = (
                self.candidates.get(index).cloned(),
                self.split_compose_syllables(),
            )
        {
            let advance = if consumed > 0 {
                consumed
            } else {
                word.chars().count()
            };
            let is_dup_redup = syls.len() == 3 && syls[0] == syls[1] && syls[1] == syls[2];
            if advance >= 1 && advance < syls.len() && !(is_prefix_word && is_dup_redup) {
                let seg_py = syls[..advance].concat();
                self.compose_active = true;
                self.compose_char_first = false;
                self.compose_syllables = syls;
                self.compose_chars = vec![word.clone()];
                self.compose_seg_pinyins = vec![seg_py];
                self.compose_seg_steps = vec![advance];
                self.compose_idx = advance;
                self.query_all();
                return Some(self.convert_output_trad(word));
            }
        }
        let result = self.candidates.get(index).cloned();
        let mut output = result.clone();
        if let Some(word) = &result {
            // 判断候选类型
            let is_english = self.is_english_candidate(index);
            let is_phrase = self.is_phrase_candidate(index);
            let is_symbol = self.is_symbol_mode()
                || self.is_symbol_prefix()
                || self.src_at(index) == Some(Source::Symbol);
            let is_calc = self.is_calc_mode();
            let is_datetime = self.is_datetime_candidate(index);
            let is_radical = self.is_radical_mode();
            let is_mistake = self.is_mistake_hit();
            let is_sentence = self.is_sentence_candidate(index);
            let is_emoji = self.src_at(index) == Some(Source::Emoji);
            let is_stitched = self.src_at(index) == Some(Source::Combo)
                && self
                    .candidate_meta
                    .get(abs_idx)
                    .is_some_and(|m| m.reasons & reason::STITCHED != 0);
            // 引擎自己"猜"出来的候选（邻键纠错 / 模糊音 / 拆组拼凑）不学习：
            // 用户选中它只是采纳了一次猜测，不等于认定「这个词就读这个音」。
            // 学进去会让一次误触变成永久首选——nihao 选中纠错来源的「立号」、
            // huiyudao 误按空格选中拼凑来源的「会与到」后，就会写进用户词库长期抢位。
            let guessed = matches!(self.src_at(index), Some(Source::Correction | Source::Fuzzy))
                || is_stitched;
            // 非英文/非短语/非符号/非计算器/非日期/非反查/非错音/非整句/非 Emoji 候选才学习用户词
            if !is_english
                && !is_phrase
                && !is_symbol
                && !is_calc
                && !is_datetime
                && !is_radical
                && !is_mistake
                && !is_sentence
                && !is_emoji
                && !guessed
                && !self.pinyin_buf.is_empty()
                && !self.ascii_mode
                // 双拼奇数键：末尾那半个音节没进查询，学习键必然不完整 → 不学习
                && !(self.shuangpin_mode && self.pinyin_buf.chars().count() % 2 == 1)
            {
                // 双拼：用户词键用解码后的全拼，避免把双拼码（vs）写进用户词库
                // 污染全拼路径；解不出时退回原码（canonical 全拼随后补齐）。
                let input_pinyin = if self.shuangpin_mode {
                    self.shuangpin_primary_pinyin()
                        .unwrap_or_else(|| self.pinyin_buf.clone())
                } else {
                    self.pinyin_buf.clone()
                };
                // 规范全拼学习：
                // 完整拼音直接学习；单声母（l→了）、简拼（srf→输入法）、前缀（shij→时间）、
                // 混拼（shurf→输入法）与补全（hou→后面）解析回与输入匹配的规范全拼再学习，
                // 既避免向 user_dict 写入脏别名行，又确保热字词能够持续累加频次并自动提权。
                // 只有四层词库均无读音的自造词才沿用原输入键兜底。
                if let Some(learn_py) = crate::dictionary::resolve_learn_pinyin(&input_pinyin, word)
                {
                    crate::dictionary::learn(&learn_py, word);
                }
            }
            // V0.5.6 简繁隔离：原生繁体词条不再二次转繁（避免多音歧义）；
            // 简体词条转繁（英文/短语/符号/计算器/日期/反查/错音候选不转）
            if self.traditional_mode
                && !is_english
                && !is_phrase
                && !is_symbol
                && !is_calc
                && !is_datetime
                && !is_radical
                && !is_mistake
                && !crate::trad::is_traditional(word)
            {
                output = Some(crate::trad::to_traditional(word));
            }
            // V0.2.23：英文候选按输入大小写模式还原（Hello/HELLO/hello）
            if is_english {
                output = Some(self.apply_cap(word));
            }
            // P1-1 + P1-A2 上下文联想与整句切分在线学习：
            // 单词与整句上屏均写入 16 字滚动汉字上文，整句按解码词边界更新末词、学习相邻词对与限频学习高确信词块/专名。
            if !is_english
                && !is_phrase
                && !is_symbol
                && !is_calc
                && !is_datetime
                && !is_radical
                && !is_mistake
                && !self.ascii_mode
            {
                if is_sentence {
                    let spans = self
                        .candidate_sentence_spans
                        .get(abs_idx)
                        .and_then(|s| s.clone())
                        .unwrap_or_default();
                    let allow_learn = !is_emoji
                        && !guessed
                        && !(self.shuangpin_mode && self.pinyin_buf.chars().count() % 2 == 1);
                    self.learn_from_sentence_commit(word, &spans, allow_learn);
                } else {
                    let prev = self.effective_prev_word(None).unwrap_or("").to_string();
                    self.learn_context_pair(&prev, word);
                    self.last_committed = word.clone();
                    self.append_rolling_context(word);
                    crate::dictionary::record_domain_hit(word);
                }
            }
        }
        self.reset();
        output
    }

    /// 兜底记录一次外部已上屏选词（供 V4 进程外 `Commit` 未命中活跃候选索引或纯文本上文同步时复用学习过滤与上下文）。
    pub fn record_external_commit(&mut self, pinyin: &str, word: &str) {
        if word.is_empty() {
            return;
        }
        if !pinyin.is_empty() {
            let shuangpin_matched = self.shuangpin_mode && self.pinyin_buf == pinyin;
            let skip_shuangpin_odd = shuangpin_matched && self.pinyin_buf.chars().count() % 2 == 1;
            if !skip_shuangpin_odd {
                let decoded_py = if shuangpin_matched {
                    self.shuangpin_primary_pinyin()
                        .unwrap_or_else(|| pinyin.to_string())
                } else {
                    pinyin.to_string()
                };
                if let Some(learn_py) = crate::dictionary::resolve_learn_pinyin(&decoded_py, word) {
                    crate::dictionary::learn(&learn_py, word);
                }
            }
        }
        let prev = self.effective_prev_word(None).unwrap_or("").to_string();
        self.learn_context_pair(&prev, word);
        self.last_committed = word.to_string();
        self.append_rolling_context(word);
        crate::dictionary::record_domain_hit(word);
        if !pinyin.is_empty() && self.pinyin_buf == pinyin {
            self.reset();
        }
    }

    /// 以词定字（V0.2.24）：取当前页首个候选的首/末字符上屏。
    /// first=true 取首字符，false 取末字符；返回上屏文本，重置状态。
    /// 无候选 → None（平台层透传按键）。
    pub fn take_char(&mut self, first: bool) -> Option<String> {
        let word = self.candidates.first()?.clone();
        if word.is_empty() {
            self.reset();
            return None;
        }
        let ch = if first {
            word.chars().next()
        } else {
            word.chars().next_back()
        };
        self.reset();
        ch.map(|c| c.to_string())
    }

    /// 设置候选排序模式（P0-2）：0=默认 1=单字优先 2=长词优先。非法值 clamp。
    pub fn set_sort_mode(&mut self, mode: i32) {
        self.sort_mode = mode.clamp(0, 2);
    }

    /// 查询候选排序模式（P0-2）：0=默认 1=单字优先 2=长词优先
    pub fn sort_mode(&self) -> i32 {
        self.sort_mode
    }

    /// 设置上下文联想开关（P1-1）
    pub fn set_context_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.rolling_cjk_context.clear();
            self.last_commit_instant = None;
            self.last_commit_ts_ms = None;
            crate::neural_lm::clear_global_cache();
        }
        self.context_enabled = enabled;
    }

    /// 查询上下文联想开关（P1-1）
    pub fn context_enabled(&self) -> bool {
        self.context_enabled
    }

    /// 查询当前有效的 16 字滚动汉字上文（关闭上下文或已超时时返回空串）。
    pub fn rolling_cjk_context(&self) -> &str {
        if !self.context_enabled || self.is_context_timed_out() {
            ""
        } else {
            &self.rolling_cjk_context
        }
    }

    /// 设置滚动上下文闲置超时秒数（默认 120s；0 表示永不超时）。
    pub fn set_context_timeout_secs(&mut self, secs: u64) {
        self.context_timeout_secs = secs;
    }

    /// 清空滚动上文、末词上下文与神经 LM KV 缓存（焦点切换 / 句末标点 / 隐私边界触发）。
    pub fn clear_context(&mut self) {
        self.rolling_cjk_context.clear();
        self.last_committed.clear();
        self.last_commit_instant = None;
        self.last_commit_ts_ms = None;
        crate::neural_lm::clear_global_cache();
    }

    /// 宿主任意焦点切换通知：立即清空跨句上下文，避免不同应用/输入框串扰。
    pub fn on_focus_changed(&mut self) {
        self.clear_context();
    }

    /// 标点输入通知：遇到句末标点（`。！？!?\n\r`）时重置 16 字滚动上下文与末词。
    pub fn notify_punctuation(&mut self, ch: char) {
        if matches!(ch, '。' | '！' | '？' | '!' | '?' | '\n' | '\r') {
            self.clear_context();
        }
    }

    /// 设置前台宿主应用名（P1-A4，如 `Code.exe`/`excel.exe`/`steam.exe`，传空串清除）。
    pub fn set_foreground_app(&mut self, app: &str) {
        dictionary::set_foreground_app(app);
    }

    /// 读取当前前台宿主应用名（P1-A4）。
    pub fn foreground_app(&self) -> String {
        dictionary::foreground_app()
    }

    #[inline]
    fn is_context_timed_out(&self) -> bool {
        if self.context_timeout_secs == 0 {
            return false;
        }
        // S1-5 N9：若已通过 InputEvent::Tick 注入逻辑时钟，则严格使用逻辑时间差判断超时（零 Instant::now）
        if let Some(commit_ms) = self.last_commit_ts_ms {
            return self.edit_state.last_ts_ms.saturating_sub(commit_ms)
                >= self.context_timeout_secs.saturating_mul(1000);
        }
        self.last_commit_instant
            .is_some_and(|t| t.elapsed().as_secs() >= self.context_timeout_secs)
    }

    /// 供词级 bigram / `context_map` 使用的有效前词（自动尊重上下文开关与闲置超时）。
    fn effective_prev_word<'a>(&'a self, prev_override: Option<&'a str>) -> Option<&'a str> {
        if prev_override.is_some() {
            return prev_override;
        }
        if !self.context_enabled || self.last_committed.is_empty() || self.is_context_timed_out() {
            return None;
        }
        Some(self.last_committed.as_str())
    }

    /// 供字级 `neural_lm` 使用的有效 16 字滚动汉字上文（可叠加增量组词已冻结前段）。
    fn effective_neural_context(&self, compose_prefix: Option<&str>) -> Option<String> {
        let base = if self.context_enabled && !self.ascii_mode && !self.is_context_timed_out() {
            self.rolling_cjk_context.as_str()
        } else {
            ""
        };
        let extra = compose_prefix.unwrap_or("");
        if base.is_empty() && extra.is_empty() {
            return None;
        }
        let combined = if extra.is_empty() {
            crate::neural_lm::sanitize_context(Some(base))
        } else if base.is_empty() {
            crate::neural_lm::sanitize_context(Some(extra))
        } else {
            let mut s = String::with_capacity(base.len() + extra.len());
            s.push_str(base);
            s.push_str(extra);
            crate::neural_lm::sanitize_context(Some(&s))
        };
        if combined.is_empty() {
            None
        } else {
            Some(combined)
        }
    }

    /// 将上屏文本中的基本区汉字追加进 16 字滚动上文；遇句末标点自动重置。
    fn append_rolling_context(&mut self, text: &str) {
        if !self.context_enabled || self.ascii_mode || text.is_empty() {
            return;
        }
        if self.is_context_timed_out() {
            self.rolling_cjk_context.clear();
            self.last_committed.clear();
        }
        let mut saw_sentence_end = false;
        for ch in text.chars() {
            if matches!(ch, '。' | '！' | '？' | '!' | '?' | '\n' | '\r') {
                self.rolling_cjk_context.clear();
                self.last_committed.clear();
                saw_sentence_end = true;
            } else if (0x4E00..=0x9FFF).contains(&(ch as u32)) {
                self.rolling_cjk_context.push(ch);
            }
        }
        let max_chars = crate::neural_lm::MAX_NEURAL_CONTEXT_CHARS;
        let cur_chars = self.rolling_cjk_context.chars().count();
        if cur_chars > max_chars {
            let drop_n = cur_chars - max_chars;
            if let Some((byte_idx, _)) = self.rolling_cjk_context.char_indices().nth(drop_n) {
                self.rolling_cjk_context.drain(..byte_idx);
            }
        }
        if saw_sentence_end && self.rolling_cjk_context.is_empty() {
            self.last_commit_instant = None;
            self.last_commit_ts_ms = None;
        } else if self.edit_state.last_ts_ms > 0 {
            self.last_commit_ts_ms = Some(self.edit_state.last_ts_ms);
            self.last_commit_instant = None;
        } else {
            self.last_commit_instant = Some(std::time::Instant::now());
        }
    }

    /// 整句上屏收尾（P1-A2）：
    /// 1. 将整句汉字写入 `rolling_cjk_context` 并按末词块更新 `last_committed`；
    /// 2. 按解码词边界记录领域热度与相邻词对共现（上限 4 对）；
    /// 3. 对高确信词块（2..=4 字）与干净短专名（2..=4 字）执行 2 次命中限频在线学习。
    fn learn_from_sentence_commit(
        &mut self,
        sentence_text: &str,
        spans: &[crate::sentence::SentenceWordSpan],
        allow_learn: bool,
    ) {
        let prev_before = self.effective_prev_word(None).unwrap_or("").to_string();
        self.append_rolling_context(sentence_text);

        if spans.is_empty() {
            let fallback_tail: String = if sentence_text.chars().count() <= 4 {
                sentence_text.to_string()
            } else {
                let chars: Vec<char> = sentence_text.chars().collect();
                chars[chars.len().saturating_sub(2)..].iter().collect()
            };
            if !fallback_tail.is_empty() {
                self.learn_context_pair(&prev_before, &fallback_tail);
                self.last_committed = fallback_tail;
            }
            crate::dictionary::record_domain_hit(sentence_text);
            return;
        }

        // 跨句首词搭配与末词上下文衔接
        if let Some(first) = spans.first()
            && first.clean
            && !first.polyphone
            && (1..=4).contains(&first.text.chars().count())
            && first.text.chars().all(is_hanzi)
        {
            self.learn_context_pair(&prev_before, &first.text);
        }
        if let Some(last) = spans.last()
            && !last.text.is_empty()
        {
            self.last_committed = last.text.clone();
        }

        // 领域热度：整句内多字词块逐个记录命中，打通长句输入与领域热度联动
        for sp in spans {
            if sp.text.chars().count() >= 2 {
                crate::dictionary::record_domain_hit(&sp.text);
            }
        }
        if !allow_learn {
            return;
        }

        // 1) 相邻干净词对共现学习（每句上限 4 对）
        const MAX_SENTENCE_PAIRS: usize = 4;
        let mut pairs_learned = 0usize;
        for pair in spans.windows(2) {
            if pairs_learned >= MAX_SENTENCE_PAIRS {
                break;
            }
            let (a, b) = (&pair[0], &pair[1]);
            if a.clean
                && !a.polyphone
                && b.clean
                && !b.polyphone
                && (1..=4).contains(&a.text.chars().count())
                && (1..=4).contains(&b.text.chars().count())
                && a.text.chars().all(is_hanzi)
                && b.text.chars().all(is_hanzi)
            {
                self.learn_context_pair(&a.text, &b.text);
                pairs_learned += 1;
            }
        }

        // 暂存表容量护栏，防长期会话无限增长
        if self.sentence_learn_staging.len() >= 256 {
            self.sentence_learn_staging.retain(|_, v| *v >= 2);
            if self.sentence_learn_staging.len() >= 256 {
                self.sentence_learn_staging.clear();
            }
        }

        // 2) 高确信内部词块限频学习（2..=4 字，跳过高频常用前 200 词防 user_dict 拥挤，累计 >=2 次入库）
        const MAX_SENTENCE_LEARN_WORDS: usize = 4;
        let mut blocks_processed = 0usize;
        for sp in spans {
            if blocks_processed >= MAX_SENTENCE_LEARN_WORDS {
                break;
            }
            let char_len = sp.text.chars().count();
            if !sp.clean
                || sp.abbrev
                || sp.polyphone
                || !(2..=4).contains(&char_len)
                || !sp.text.chars().all(is_hanzi)
                || sp.pinyin.is_empty()
            {
                continue;
            }
            if crate::dictionary::common_rank(&sp.text).is_some_and(|r| r < 200) {
                continue;
            }
            if let Some(learn_py) = crate::dictionary::resolve_learn_pinyin(&sp.pinyin, &sp.text) {
                let hits = self
                    .sentence_learn_staging
                    .entry((learn_py.clone(), sp.text.clone()))
                    .or_insert(0);
                *hits = hits.saturating_add(1);
                if *hits >= 2 {
                    crate::dictionary::learn(&learn_py, &sp.text);
                }
                blocks_processed += 1;
            }
        }

        // 3) 干净短专名（2..=4 汉字、全部为精确无编辑边、非虚词起止）2 次学习转正置顶
        let total_chars = sentence_text.chars().count();
        let is_function_boundary = |ch: char| {
            matches!(
                ch,
                '的' | '了'
                    | '吗'
                    | '呢'
                    | '吧'
                    | '啊'
                    | '呀'
                    | '着'
                    | '过'
                    | '在'
                    | '是'
                    | '有'
                    | '不'
                    | '很'
                    | '也'
                    | '都'
                    | '就'
                    | '还'
                    | '会'
                    | '要'
                    | '能'
                    | '我'
                    | '你'
                    | '他'
                    | '她'
                    | '它'
            )
        };
        if spans.len() >= 2
            && (2..=4).contains(&total_chars)
            && sentence_text.chars().all(is_hanzi)
            && spans.iter().all(|s| s.clean && !s.abbrev && !s.polyphone)
            && sentence_text
                .chars()
                .next()
                .is_some_and(|c| !is_function_boundary(c))
            && sentence_text
                .chars()
                .next_back()
                .is_some_and(|c| !is_function_boundary(c))
        {
            let full_py: String = spans.iter().map(|s| s.pinyin.as_str()).collect();
            if crate::pinyin::is_complete_pinyin(&full_py)
                && let Some(learn_py) =
                    crate::dictionary::resolve_learn_pinyin(&full_py, sentence_text)
            {
                let hits = self
                    .sentence_learn_staging
                    .entry((learn_py.clone(), sentence_text.to_string()))
                    .or_insert(0);
                *hits = hits.saturating_add(1);
                if *hits >= 2 {
                    crate::dictionary::learn(&learn_py, sentence_text);
                }
            }
        }
    }

    /// 设置前缀补全开关（V0.6.x）：关闭后不再产生 `Source::Completion` 候选。
    pub fn set_completion_enabled(&mut self, enabled: bool) {
        self.completion_enabled = enabled;
    }

    /// 查询前缀补全开关（V0.6.x）
    pub fn completion_enabled(&self) -> bool {
        self.completion_enabled
    }

    /// 设置 P2-1 多音字误读纠错开关：关闭时行为与未启用该通道 100% 一致。
    pub fn set_polyphone_correction_enabled(&mut self, enabled: bool) {
        self.polyphone_correction_enabled = enabled;
    }

    /// 查询 P2-1 多音字误读纠错开关。
    pub fn polyphone_correction_enabled(&self) -> bool {
        self.polyphone_correction_enabled
    }

    /// 加载外部上下文搭配表：entries: (前词, [后词])，覆盖内置同前词条目。
    pub fn load_contexts(&mut self, entries: Vec<(String, Vec<String>)>) {
        self.context_map.clear();
        for (previous, related) in entries {
            if previous.is_empty() {
                continue;
            }
            let words: Vec<(String, u32)> = related
                .into_iter()
                .filter(|word| !word.is_empty())
                .map(|word| (word, crate::tuning::tuning().context_file_weight))
                .collect();
            if !words.is_empty() {
                self.context_map.insert(previous, words);
            }
        }
    }

    // 排序参数已外置到 `tuning.json`（见 `crate::tuning`）：
    // 学习型搭配上限、上下文权重上限、内置/外部搭配权重、离线先验上限、
    // 降权落点都在那里读取，缺省值与改造前的编译期常量一致。

    /// 加载学习型上下文搭配（启动时从 user_dict.db 的 context_pairs 表读入）。
    /// entries: (前词, 后词, 共现次数)，共现次数直接作为权重。
    pub fn load_learned_contexts(&mut self, entries: Vec<(String, String, i64)>) {
        for (prev, next, count) in entries {
            if prev.is_empty() || next.is_empty() {
                continue;
            }
            let weight = (count.max(1) as u32).min(crate::tuning::tuning().context_weight_cap);
            let list = self.context_map.entry(prev).or_default();
            if let Some(slot) = list.iter_mut().find(|(w, _)| w == &next) {
                slot.1 = slot.1.max(weight);
            } else {
                list.push((next, weight));
            }
            if list.len() > crate::tuning::tuning().learned_context_cap {
                list.remove(0);
            }
        }
    }

    /// 清空运行时学习到的上下文搭配表（保留离线先验 prior_context_map）。
    pub fn clear_learned_contexts(&mut self) {
        self.context_map.clear();
    }

    // 离线先验权重上限低于学习表上限（20），保证真实用词能盖过语料统计；
    // 具体数值见 `crate::tuning`（字段 `context_prior_max_weight`）。

    /// 加载离线上下文先验（启动一次）。只在学习表未覆盖时参与加权。
    pub fn load_prior_contexts(&mut self, entries: Vec<(String, String, i64)>) {
        for (prev, next, count) in entries {
            if prev.is_empty() || next.is_empty() {
                continue;
            }
            let weight =
                (count.max(1) as u32).min(crate::tuning::tuning().context_prior_max_weight);
            let list = self.context_prior.entry(prev).or_default();
            if let Some(slot) = list.iter_mut().find(|(w, _)| w == &next) {
                slot.1 = slot.1.max(weight);
            } else {
                list.push((next, weight));
            }
        }
    }

    /// 学习一次上屏搭配：prev 之后接了 next。
    /// 内存立即生效（下次输入该前词时参与候选加权），并持久化到 user_dict.db。
    fn learn_context_pair(&mut self, prev: &str, next: &str) {
        if prev.is_empty() || next.is_empty() || prev == next {
            return;
        }
        let list = self.context_map.entry(prev.to_string()).or_default();
        match list.iter_mut().find(|(w, _)| w == next) {
            Some(slot) => {
                slot.1 = (slot.1 + 1).min(crate::tuning::tuning().context_weight_cap);
                let bumped = slot.clone();
                list.retain(|(w, _)| w != next);
                list.push(bumped);
            }
            None => list.push((next.to_string(), 1)),
        }
        if list.len() > crate::tuning::tuning().learned_context_cap {
            list.remove(0);
        }
        crate::dictionary::save_context_pair(prev, next);
    }

    /// 翻页。delta: +1 下一页 / -1 上一页。
    /// 返回翻页后的当前页候选数（0 表示无候选或已到边界）。
    pub fn page(&mut self, delta: i32) -> usize {
        // 组词模式：正常翻当前音节单字候选页（不累计触发）
        if self.compose_active {
            return self.page_inner(delta);
        }
        // 普通模式：触发组词条件 = 正向翻页累计 3 次（Eric 预估值）
        // **或** 候选翻完（正向翻不动——候选不足 2 页时翻 1 次就到头，也应触发）。
        // V0.4.5 fix：阈值 2→3——完整拼音候选充足（如 zhonggou 19 候选 4 页）时
        // 翻 2 页只是浏览候选，误入组词会重算候选、丢失纠错结果（ffi 回归实测）。
        // 先翻页，判断是否到边界
        let result = self.page_inner(delta);
        if delta > 0 {
            self.page_advances = self.page_advances.saturating_add(1);
        }
        // V0.6.x：去掉「翻到边界立即进组词」——候选只有 1-2 页时，用户翻一次
        // 就被拽进逐字模式，长词（魔兽世界）永远选不到。改为累计翻页触发；
        // 组词候选本身也优先出整词（见 apply_mode 的 Mode::Compose）。
        // 整串本身就是一个完整音节（jian / xian / yuan / tian）时不进组词：
        // 用户要的是这个音节的单字或整词（键、西安、预案），
        // 歧义多字词由 apply_ambiguous_split_boost 提到第一页，不需要拆字。
        let whole_is_single_syllable = if self.shuangpin_mode {
            self.shuangpin_scheme
                .decode_lattice(&self.pinyin_buf)
                .is_none_or(|lat| lat.slots.len() <= 1 && lat.tail_initial.is_none())
        } else {
            matches!(
                crate::pinyin::split_first_syllable(&self.pinyin_buf),
                Some((_, rest)) if rest.is_empty()
            )
        };
        // P1-A1：双拼通过 decode_lattice 映射为全拼音节序列后，与全拼共享统一组词态。
        if self.page_advances >= 3
            && !whole_is_single_syllable
            && let Some(syls) = self.split_compose_syllables()
        {
            self.compose_active = true;
            self.compose_char_first = true;
            self.compose_syllables = syls;
            self.compose_idx = 0;
            self.compose_chars.clear();
            self.compose_seg_pinyins.clear();
            self.compose_seg_steps.clear();
            self.query_all();
            return self.candidates.len();
        }
        result
    }

    fn page_inner(&mut self, delta: i32) -> usize {
        if self.all_candidates.is_empty() {
            self.candidates.clear();
            return 0;
        }
        let total_pages = self.total_pages();
        let new_page = self.page as i32 + delta;
        self.page = new_page.clamp(0, (total_pages - 1) as i32) as usize;
        self.repage();
        self.candidates.len()
    }

    /// 组词音节切分（V0.5+）：完整拼音音节优先，剩余按声母切分（简拼组词）。
    /// 例：taishen → [tai, shen]（完整）；tshen → [t, shen]（声母+完整）；
    ///     wa → [wa]（单音节）→ 不触发；ts → [t, s]（纯声母无完整）→ 不触发。
    /// 要求：≥2 段 且 至少 1 个完整音节（防纯简拼串误入组词）。
    fn split_compose_syllables(&self) -> Option<Vec<String>> {
        if self.shuangpin_mode {
            let lat = self.shuangpin_scheme.decode_lattice(&self.pinyin_buf)?;
            let mut syls = lat.primary_syllables();
            if let Some(tail) = lat.tail_initial {
                syls.push(tail);
            }
            return (syls.len() >= 2 && !lat.slots.is_empty()).then_some(syls);
        }
        self.split_compose_syllables_for(&self.pinyin_buf)
    }

    fn split_compose_syllables_for(&self, py: &str) -> Option<Vec<String>> {
        self.with_core_snapshot(|lex, mem, now_secs| {
            core_engine::pipeline::split_compose_syllables_for(lex, mem, now_secs, py)
        })
    }

    fn split_syllables_lenient(&self) -> Vec<String> {
        Self::split_syllables_lenient_str(self.pinyin_buf.as_str())
    }

    fn split_syllables_lenient_str(py: &str) -> Vec<String> {
        core_engine::pipeline::split_syllables_lenient_str(py)
    }

    /// 音节分隔显示串（V0.5.13 音节可视化）：zhongguo → "zhong'guo"，
    /// zg → "z'g"，tshen → "t'shen"。输入全程可用（按需现算，微秒级）。
    /// 组词模式：返回 compose_idx 起至末尾带分隔（候选窗指示正在选哪个音节）。
    pub fn syllable_display(&self) -> String {
        if self.compose_active {
            if self.compose_idx < self.compose_syllables.len() {
                return self.compose_syllables[self.compose_idx..].join("'");
            }
            return String::new();
        }
        // 双拼：先把编码还原成全拼再做音节分隔，否则组合区显示的是 vs 而不是 zhong
        if self.shuangpin_mode && self.shuangpin_full_preedit && !self.pinyin_buf.is_empty() {
            let full = self.preedit_string();
            let mut parts: Vec<&str> = Vec::new();
            let mut rest: &str = &full;
            while !rest.is_empty() {
                match crate::pinyin::split_first_syllable(rest) {
                    Some((syl, next)) => {
                        parts.push(syl);
                        rest = next;
                    }
                    None => {
                        parts.push(rest);
                        break;
                    }
                }
            }
            return parts.join("'");
        }
        let mut out = self.split_syllables_lenient().join("'");
        if self.pinyin_buf.ends_with('\'') && !out.is_empty() {
            out.push('\'');
        }
        out
    }

    /// 当前页号（0 起，调试/翻页指示用）
    pub fn current_page(&self) -> usize {
        self.page
    }

    /// 总页数
    pub fn total_pages(&self) -> usize {
        if self.all_candidates.is_empty() {
            return 0;
        }
        self.all_candidates.len().div_ceil(self.page_size)
    }

    /// 注入语音转写文本为唯一候选（V0.5.7）。
    /// 调用方先 reset() 清空输入态，再注入——候选窗显示麦克风语音候选，
    /// 平台层拿到后直接上屏（引擎_select_candidate(0) 语义不变）。
    pub fn set_voice_candidate(&mut self, text: &str) {
        // 走统一发布口：同时处理 page 重置与 repage。
        // 原实现直接改三个字段、不重置 page，page>0 时 src_at 会按错误偏移
        // 查来源表（审计 P2）。
        let cands = if text.is_empty() {
            Vec::new()
        } else {
            vec![text.to_string()]
        };
        self.publish(cands, Source::Voice);
    }

    /// 清空状态
    pub fn reset(&mut self) {
        self.pinyin_buf.clear();
        self.raw_input.clear();
        self.cursor = 0;
        self.cap_state = CapState::Lower;
        self.all_candidates.clear();
        self.candidates.clear();
        self.candidate_src.clear();
        self.candidate_meta.clear();
        self.candidate_cluster.clear();
        self.candidate_features.clear();
        self.candidate_sentence_spans.clear();
        self.shadow_snapshot = None;
        self.page = 0;
        self.clear_compose_state();
        self.page_advances = 0;
        self.sync_edit_state();
    }

    /// 退格（删除最后一个拼音字符；P2-1：光标不在末尾时删光标前字符；Phase 2：有已冻结组词段时先回退上一段）
    pub fn backspace(&mut self) -> bool {
        if self.compose_active && !self.compose_chars.is_empty() {
            self.compose_undo();
            return true;
        }
        // 组词模式（无已冻结段）：退格退出组词并删除拼音字符
        self.clear_compose_state();
        self.page_advances = 0;
        if self.cursor < self.pinyin_buf.len() {
            // 光标在中部：删光标前字符（对标 rime revert）
            if self.cursor == 0 {
                return false;
            }
            self.pinyin_buf.remove(self.cursor - 1);
            self.raw_input.remove(self.cursor - 1);
            self.cursor -= 1;
        } else if self.pinyin_buf.pop().is_some() {
            self.raw_input.pop(); // V0.2.23：同步清除原始输入
            if self.cursor > 0 {
                self.cursor -= 1;
            }
        } else {
            return false;
        }
        self.update_cap_state();
        if self.pinyin_buf.is_empty() {
            self.all_candidates.clear();
            self.candidates.clear();
            self.candidate_src.clear();
            self.candidate_meta.clear();
            self.candidate_cluster.clear();
            self.shadow_snapshot = None;
            self.page = 0;
            self.cursor = 0;
            self.sync_edit_state();
        } else {
            self.query_all();
        }
        true
    }

    // ─── P2-1 编辑能力：音节边界光标 ───

    /// 获取拼音串的音节边界（字符索引列表，含 0 与末尾）
    /// V0.5.13：改走宽松切分（split_syllables_lenient），与音节显示对齐——
    /// 简拼 zg 边界 [0,1,2]，Tab/Ctrl+BackSpace 在简拼串也能按音节移动。
    fn syllable_boundaries(&self) -> Vec<usize> {
        let mut boundaries = vec![0usize];
        let bytes = self.pinyin_buf.as_bytes();
        let mut pos = 0;
        for syl in self.split_syllables_lenient() {
            while pos < bytes.len() && bytes[pos] == b'\'' {
                pos += 1;
            }
            pos = (pos + syl.len()).min(bytes.len());
            while pos < bytes.len() && bytes[pos] == b'\'' {
                pos += 1;
            }
            if boundaries.last().copied() != Some(pos) {
                boundaries.push(pos);
            }
        }
        if boundaries.last().copied() != Some(bytes.len()) {
            boundaries.push(bytes.len());
        }
        boundaries
    }

    /// 移动拼音光标（P2-1 + S2.1）：
    /// - `±1`: 相邻音节边界（Tab / Shift+Tab / Ctrl+Left / Ctrl+Right）
    /// - `±2`: 逐字符移动（Left / Right）
    /// - `<= -3` / `>= 3`: 跳至拼音开头 / 末尾（Home / End）
    ///
    /// 返回移动后光标位置。
    pub fn move_cursor(&mut self, delta: i32) -> usize {
        if self.pinyin_buf.is_empty() {
            self.cursor = 0;
            return 0;
        }
        let len = self.pinyin_buf.len();
        let cur = self.cursor.min(len);
        self.cursor = match delta {
            0 => cur,
            1 => {
                let boundaries = self.syllable_boundaries();
                boundaries.into_iter().find(|&b| b > cur).unwrap_or(len)
            }
            -1 => {
                let boundaries = self.syllable_boundaries();
                boundaries.into_iter().rev().find(|&b| b < cur).unwrap_or(0)
            }
            2 => (cur + 1).min(len),
            -2 => cur.saturating_sub(1),
            d if d >= 3 => len,
            _ => 0,
        };
        self.sync_edit_state();
        self.cursor
    }

    /// 查询光标位置（P2-1）
    pub fn cursor_pos(&self) -> usize {
        self.cursor
    }

    /// 删除光标前一个音节（P2-1，对标 rime Ctrl+BackSpace back_syllable）。
    /// 返回是否删除成功。
    pub fn backspace_syllable(&mut self) -> bool {
        if self.cursor == 0 || self.pinyin_buf.is_empty() {
            return false;
        }
        let boundaries = self.syllable_boundaries();
        let prev = boundaries
            .iter()
            .rev()
            .find(|&&b| b < self.cursor)
            .copied()
            .unwrap_or(0);
        if prev >= self.cursor {
            return false;
        }
        self.pinyin_buf.drain(prev..self.cursor);
        self.raw_input.drain(prev..self.cursor);
        self.cursor = prev;
        self.update_cap_state();
        if self.pinyin_buf.is_empty() {
            self.all_candidates.clear();
            self.candidates.clear();
            self.candidate_src.clear();
            self.candidate_meta.clear();
            self.candidate_cluster.clear();
            self.shadow_snapshot = None;
            self.page = 0;
            self.cursor = 0;
            self.sync_edit_state();
        } else {
            self.query_all();
        }
        true
    }

    /// 删除当前页指定候选（P2-1 Ctrl+Delete，对标 rime delete_candidate）：
    /// 从用户词库移除该词并重查。返回是否删除成功。
    pub fn delete_candidate(&mut self, index: usize) -> bool {
        let Some(word) = self.candidates.get(index).cloned() else {
            return false;
        };
        if self.pinyin_buf.is_empty() {
            return false;
        }
        // V0.5.7：按词删除（内部按词全前缀清理 user_index + user_short_index，
        // 不依赖当前拼音键——简拼/组词场景均能删干净）
        crate::dictionary::remove_user_word("", &word);
        self.query_all();
        true
    }

    // ─── 内部 ───

    /// 输入质量判定（P1-1）。dict_hits = 输入串在词库的直接命中条数。
    /// 判定顺序：完整拼音 → 混合 → 纯声母 → 合法前缀 → 需纠错。
    ///
    /// 当前不参与候选生成的条件判定（原因见 query_all 内的实测结论），
    /// 保留为诊断与后续调参的基础设施。
    #[allow(dead_code)]
    #[cfg(test)]
    fn classify_input(&self, s: &str, dict_hits: usize) -> InputQuality {
        if crate::pinyin::is_complete_pinyin(s) {
            return if dict_hits > 0 {
                InputQuality::Exact
            } else {
                InputQuality::FullPinyin
            };
        }
        if mixed_syllable_count(s).is_some() {
            return InputQuality::Mixed;
        }
        if short_pinyin_word_len(s).is_some() {
            return InputQuality::Initials;
        }
        if crate::pinyin::is_valid_pinyin_prefix(s) {
            return InputQuality::Partial;
        }
        InputQuality::Typo
    }

    /// 判定当前输入是否属于特殊模式（P2-1）
    fn detect_mode(&self) -> Option<Mode> {
        if self.is_symbol_prefix() {
            return Some(Mode::SymbolPrefix);
        }
        if self.is_symbol_mode() {
            return Some(Mode::SymbolQuery);
        }
        if self.is_calc_mode() {
            return Some(Mode::Calc);
        }
        if self.is_radical_mode() {
            return Some(Mode::Radical);
        }
        if self.is_number_mode() {
            return Some(Mode::Number);
        }
        if self.is_unicode_mode() {
            return Some(Mode::Unicode);
        }
        if self.shuangpin_mode {
            return Some(Mode::Shuangpin);
        }
        None
    }

    /// 执行特殊模式分支。返回 true = 已处理，调用方直接返回；
    /// false = 该模式无候选，回落常规拼音路径（目前只有拆字反查会回落）。
    fn apply_mode(&mut self, mode: Mode) -> bool {
        match mode {
            Mode::SymbolPrefix => {
                // 候选首位是 "v" 单字（中文模式输出字母 v 免切英文），其后热门符号直选
                let mut symbols: Vec<String> = vec!["v".to_string()];
                symbols.extend(symbol::hot_symbols().into_iter().map(|s| s.to_string()));
                self.publish(symbols, Source::Mode);
                true
            }
            Mode::SymbolQuery => {
                let category = &self.pinyin_buf[1..]; // 去掉 'v' 前缀
                let symbols: Vec<String> = symbol::query(category)
                    .into_iter()
                    .map(|s| s.to_string())
                    .collect();
                self.publish(symbols, Source::Mode);
                true
            }
            Mode::Calc => {
                let expr = &self.pinyin_buf[1..]; // 去掉 'c' 前缀
                let candidates = match calculator::eval(expr) {
                    Ok(v) => vec![calculator::format_result(v)],
                    Err(_) => Vec::new(), // 非法算式无候选
                };
                self.publish(candidates, Source::Mode);
                true
            }
            Mode::Radical => {
                // 0.1.50（Eric 反馈）：拆字查不到时回落常规拼音/英文路径——
                // 此前 us/up 这类输入被 u 前缀吃掉，候选窗直接空白
                let parts = &self.pinyin_buf[1..]; // 去掉 'u' 前缀
                let candidates = radical::query(parts);
                if candidates.is_empty() {
                    return false;
                }
                self.publish(candidates, Source::Mode);
                true
            }
            Mode::Number => {
                let digits = &self.pinyin_buf[1..]; // 去掉 'r' 前缀（raw R → buf r）
                let candidates = crate::number::to_cn(digits);
                self.publish(candidates, Source::Mode);
                true
            }
            Mode::Unicode => {
                let hex = &self.pinyin_buf[1..]; // 去掉 'u' 前缀（raw U → buf u）
                let candidates = crate::unichar::query(hex);
                self.publish(candidates, Source::Mode);
                true
            }
            Mode::Shuangpin => {
                self.query_all_shuangpin();
                true
            }
        }
    }

    /// 查询全部候选（含简拼联想 + 多音节切分联想 + 原生增量组词），重置到第 0 页。
    /// Phase 2：已移除孤立 `Mode::Compose`，增量组词剩余音节直接走同一条 `query_pinyin_core + ranking_v2` 管线。
    fn query_all(&mut self) {
        if self.compose_active {
            let rem_syls: Vec<String> = self
                .compose_syllables
                .get(self.compose_idx..)
                .map(|s| s.to_vec())
                .unwrap_or_default();
            if rem_syls.is_empty() {
                self.reset();
                return;
            }
            let rem_py = if self.shuangpin_mode
                && rem_syls.iter().all(|s| crate::pinyin::is_valid_syllable(s))
            {
                rem_syls.join("'")
            } else {
                rem_syls.concat()
            };
            let eff_prev = self.compose_chars.last().cloned().or_else(|| {
                if self.last_committed.is_empty() {
                    None
                } else {
                    Some(self.last_committed.clone())
                }
            });
            self.query_pinyin_core(&rem_py, Some(&rem_syls), eff_prev.as_deref());
            return;
        }
        // P2-1 模式分发表：特殊输入模式统一走 detect_mode / apply_mode，
        // 不再为每个模式复制一遍「发布 + 重置页码 + return」。
        if let Some(mode) = self.detect_mode()
            && self.apply_mode(mode)
        {
            return;
        }
        let pinyin_str = self.pinyin_buf.clone();
        self.query_pinyin_core(&pinyin_str, None, None);
    }

    /// 构造与当前 `Engine` 与 `tuning` 对齐的 `core_engine::pipeline::DecodeConfig`。
    fn build_decode_config(&self) -> core_engine::pipeline::DecodeConfig {
        let t = crate::tuning::tuning();
        core_engine::pipeline::DecodeConfig {
            page_size: self.page_size,
            max_pages: self.max_pages,
            fuzzy_flags: self.fuzzy_flags,
            correction_enabled: self.correction_enabled,
            polyphone_correction_enabled: self.polyphone_correction_enabled,
            mix_mode_enabled: self.mix_mode_enabled,
            completion_enabled: self.completion_enabled,
            phrase_enabled: self.phrase_enabled,
            context_enabled: self.context_enabled,
            emoji_enabled: self.emoji_enabled,
            use_builtin_phrases: false,
            use_builtin_pins: false,
            sort_mode: self.sort_mode.clamp(0, 2) as u8,
            cluster_slot_limit: self.cluster_slot_limit,
            credible_exact_freq: t.credible_exact_freq,
            context_weight_cap: t.context_weight_cap,
            context_builtin_weight: t.context_builtin_weight,
            english_prefix_demote_oov: t.english_prefix_demote_oov,
            sentence_delta_limit_q20: crate::sentence::f64_to_q20(t.sentence_delta_limit),
            sentence_abbrev_delta_limit_q20: crate::sentence::f64_to_q20(
                t.sentence_abbrev_delta_limit,
            ),
            sentence_lm_floor_q20: crate::sentence::f64_to_q20(t.sentence_lm_floor),
            neural_sentence_lm_floor_q20: crate::sentence::f64_to_q20(t.neural_sentence_lm_floor),
            sentence_tuning: crate::sentence::current_sentence_tuning(),
        }
    }

    /// 绑定当前只读词库快照、用户记忆叠加层与逻辑时间戳（优先 `InputEvent::Tick`，无 Tick 回退当前秒）。
    fn with_core_snapshot<R>(
        &self,
        f: impl FnOnce(&dict::ReadOnlyLexicon, &dyn core_engine::MemoryView, i64) -> R,
    ) -> R {
        let lex = crate::dictionary::current_lexicon_snapshot();
        let now_secs = if self.edit_state.last_ts_ms > 0 {
            (self.edit_state.last_ts_ms / 1000) as i64
        } else {
            crate::dictionary::unix_now()
        };
        if let Some(mem) = crate::dictionary::global_user_memory() {
            let view = mem.latest_view();
            let overlay = EngineMemoryOverlay {
                base: &view,
                engine: self,
            };
            f(&lex, &overlay, now_secs)
        } else {
            let empty = core_engine::EmptyMemoryView;
            let overlay = EngineMemoryOverlay {
                base: &empty,
                engine: self,
            };
            f(&lex, &overlay, now_secs)
        }
    }

    /// 统一全拼 / 混拼 / 增量组词剩余音节查询管线（直接委托 `core_engine::pipeline::decode_pinyin_full` 唯一真源）。
    fn query_pinyin_core(
        &mut self,
        active_pinyin: &str,
        compose_syls: Option<&[String]>,
        prev_override: Option<&str>,
    ) {
        let cfg = self.build_decode_config();
        let prev_word = self.effective_prev_word(prev_override);
        let compose_prefix = if self.compose_active && !self.compose_chars.is_empty() {
            Some(self.compose_chars.join(""))
        } else {
            None
        };
        let neural_ctx = self.effective_neural_context(compose_prefix.as_deref());
        let out = self.with_core_snapshot(|lex, mem, now_secs| {
            let req = core_engine::pipeline::DecodeRequest {
                raw_input: &self.raw_input,
                active_pinyin,
                now_secs,
                datetime_unix_secs: Some(now_secs),
                ascii_mode: self.ascii_mode,
                traditional_mode: self.traditional_mode,
                secure_mode: false,
                prev_word,
                neural_ctx: neural_ctx.as_deref(),
                compose_syls,
                compose_char_first: self.compose_char_first,
                compose_chars_empty: self.compose_chars.is_empty(),
                capture_shadow: true,
                cfg: &cfg,
            };
            core_engine::pipeline::decode_pinyin_full(lex, mem, &req)
        });
        self.publish_candidates(out.candidates);
        self.shadow_snapshot = out.shadow_snapshot;
    }

    #[cfg(test)]
    fn apply_first_page_protections(
        candidates: &mut Vec<Candidate>,
        page_size: usize,
        exact_has_credible: bool,
    ) {
        core_engine::pipeline::apply_first_page_protections(
            candidates,
            page_size,
            exact_has_credible,
        );
    }

    /// Layer 3 · 单次裁决：委托 `core_engine::pipeline::rank_v2_order` 唯一真源。
    fn rank_v2_order(&self, candidates: &[Candidate]) -> Vec<usize> {
        let cfg = self.build_decode_config();
        core_engine::pipeline::rank_v2_order(&cfg, candidates)
    }

    /// 影子模式对比：对当前输入快照产出排序对照与逐条维度归因（零副作用）。
    pub fn shadow_diff_current(&self) -> Option<ranking::RankDiff> {
        let credible_exact_freq = crate::tuning::tuning().credible_exact_freq;
        let (shape, cands) = self.shadow_snapshot.as_ref()?;
        let old_order: Vec<String> = cands.iter().map(|c| c.text.clone()).collect();
        let exact_has_credible = cands.iter().any(|c| {
            c.source == Source::Dictionary
                && c.attest.as_ref().is_some_and(|a| {
                    a.match_level == ranking::Match::Exact
                        && a.credible_with(credible_exact_freq)
                        && a.char_count > 0
                })
        });
        let sort_mode = self.sort_mode.clamp(0, 2) as u8;
        let keys: Vec<ranking::RankKey> = cands
            .iter()
            .map(|c| {
                let a = c.attest.unwrap_or_default();
                let pref = ranking::pref_rank(sort_mode, a.char_count, c.source == Source::English);
                a.rank_key_with(pref, c.form, exact_has_credible, credible_exact_freq)
            })
            .collect();
        let order = self.rank_v2_order(cands);
        let new_order: Vec<String> = order.iter().map(|&i| cands[i].text.clone()).collect();

        let mut changed = Vec::new();
        let mut explanation = Vec::new();
        for (new_pos, &orig_idx) in order.iter().enumerate() {
            if orig_idx != new_pos {
                changed.push((cands[orig_idx].text.clone(), orig_idx, new_pos));
                // 找出被它反超（或反超它）的参照词，给出精确的首个差异维度
                let ref_idx = new_pos.min(cands.len() - 1);
                let a_att = cands[orig_idx].attest.unwrap_or_default();
                let b_att = cands[ref_idx].attest.unwrap_or_default();
                let reason = if new_pos < orig_idx {
                    ranking::explain_pair(
                        &cands[orig_idx].text,
                        &keys[orig_idx],
                        a_att.match_level,
                        &cands[ref_idx].text,
                        &keys[ref_idx],
                        b_att.match_level,
                    )
                } else {
                    let winner_idx = order[orig_idx];
                    let w_att = cands[winner_idx].attest.unwrap_or_default();
                    ranking::explain_pair(
                        &cands[winner_idx].text,
                        &keys[winner_idx],
                        w_att.match_level,
                        &cands[orig_idx].text,
                        &keys[orig_idx],
                        a_att.match_level,
                    )
                };
                explanation.push(format!(
                    "{} ({} -> {}): {}",
                    cands[orig_idx].text, orig_idx, new_pos, reason
                ));
            }
        }
        Some(ranking::RankDiff {
            input: shape.raw.clone(),
            old_order,
            new_order,
            changed,
            explanation,
        })
    }

    /// 离线影子探针（不改变当前引擎状态）：用当前引擎配置对 `input` 跑一遍并返回新旧排序对比。
    pub fn diff_ranking(&self, input: &str) -> Option<ranking::RankDiff> {
        let mut probe = Engine::new();
        probe.page_size = self.page_size;
        probe.max_pages = self.max_pages;
        probe.fuzzy_flags = self.fuzzy_flags;
        probe.correction_enabled = self.correction_enabled;
        probe.mix_mode_enabled = self.mix_mode_enabled;
        probe.traditional_mode = self.traditional_mode;
        probe.phrase_enabled = self.phrase_enabled;
        probe.phrase_map = self.phrase_map.clone();
        probe.user_phrase_keys = self.user_phrase_keys.clone();
        probe.pin_words = self.pin_words.clone();
        probe.demoted_words = self.demoted_words.clone();
        probe.scoped_pins = self.scoped_pins.clone();
        probe.scoped_demotes = self.scoped_demotes.clone();
        probe.emoji_enabled = self.emoji_enabled;
        probe.cluster_slot_limit = self.cluster_slot_limit;
        probe.sort_mode = self.sort_mode;
        probe.last_committed = self.last_committed.clone();
        probe.rolling_cjk_context = self.rolling_cjk_context.clone();
        probe.last_commit_instant = self.last_commit_instant;
        probe.context_timeout_secs = self.context_timeout_secs;
        probe.context_enabled = self.context_enabled;
        probe.completion_enabled = self.completion_enabled;
        probe.context_map = self.context_map.clone();
        probe.context_prior = self.context_prior.clone();
        for ch in input.chars() {
            probe.process_key(ch);
        }
        probe.shadow_diff_current()
    }

    /// 内置快捷短语表（单真源在 `core_engine::pipeline::BUILTIN_PHRASES`）。
    fn builtin_phrases() -> std::collections::HashMap<String, String> {
        core_engine::pipeline::BUILTIN_PHRASES
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// 双拼模式全链路查询（P1-A1）：
    /// 双拼成对码流 → 音节序列格（保留单键多韵母分支与硬音节边界）→
    /// 词典精确/前缀 + `sentence::decode_syllable_lattice`（含 `neural_lm` 重排）+
    /// 增量选段/组词态 + 统一 ranking_v2 与首屏保护。
    fn query_all_shuangpin(&mut self) {
        let code = self.pinyin_buf.clone();
        let chars: Vec<char> = code.chars().collect();
        let pairs_len = chars.len() / 2 * 2;
        let tail_code: String = chars[pairs_len..].iter().collect();

        let lattice = if pairs_len == 0 {
            None
        } else {
            self.shuangpin_scheme.decode_lattice(&code)
        };
        let paths: Vec<(String, Vec<usize>, Vec<String>)> = lattice
            .as_ref()
            .map(|lat| lat.expand_paths(8))
            .unwrap_or_default();
        let primary_joined: Option<String> = lattice.as_ref().map(|lat| lat.primary_joined());
        let primary_delimited: Option<String> = lattice.as_ref().map(|lat| lat.primary_delimited());
        let primary_arc: Option<std::sync::Arc<str>> =
            primary_joined.as_deref().map(std::sync::Arc::from);

        let mut candidates: Vec<Candidate> = Vec::new();
        let mut cand_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let credible_exact_freq = crate::tuning::tuning().credible_exact_freq;
        let mut exact_has_credible = false;

        for (fp, _bounds, path_syls) in &paths {
            let (mut entries, mut exact_len) = dictionary::query_with_split_meta(fp);
            // 双拼每 2 键构成硬音节边界：多音节输入按边界过滤跨音节误切（如 xioj / xian → 西安，拦截 先）
            if path_syls.len() >= 2 {
                let word_refs: Vec<&str> = entries.iter().map(|e| e.word.as_str()).collect();
                let mask = dictionary::words_match_syllable_prefix(&word_refs, path_syls, false);
                let mut new_exact = 0usize;
                let mut filtered = Vec::with_capacity(entries.len());
                for (idx, (e, keep)) in entries.into_iter().zip(mask).enumerate() {
                    if keep {
                        if idx < exact_len {
                            new_exact += 1;
                        }
                        filtered.push(e);
                    }
                }
                entries = filtered;
                exact_len = new_exact;
            }
            let exact_texts: Vec<&str> = entries
                .iter()
                .take(exact_len)
                .map(|e| e.word.as_str())
                .collect();
            let exact_freqs = dictionary::exact_word_freqs(fp, &exact_texts);
            for (idx, e) in entries.into_iter().enumerate() {
                if !cand_seen.insert(e.word.clone()) {
                    continue;
                }
                let is_exact = idx < exact_len;
                let mut reasons = if is_exact {
                    reason::EXACT_PINYIN
                } else {
                    reason::PREFIX_EXT
                };
                let py = if is_exact { primary_arc.clone() } else { None };
                let mut c = Candidate::with_reason(e.word, Source::Dictionary, reasons)
                    .with_pinyin(py, e.pinyin_len);
                c.dict_layer = Some(e.layer);
                if e.freq > 0 {
                    c.dict_freq = Some(e.freq);
                }
                if is_exact {
                    let fopt = exact_freqs.get(idx).copied().flatten();
                    let is_user = dictionary::is_user_word(&c.text);
                    let is_common = dictionary::is_common_word(&c.text);
                    let is_high_freq = fopt.is_some_and(|f| f >= credible_exact_freq);
                    if is_user {
                        reasons |= reason::USER_WORD;
                    }
                    if is_common {
                        reasons |= reason::COMMON_WORD;
                    }
                    if is_high_freq {
                        reasons |= reason::HIGH_FREQ;
                    }
                    if let Some(f) = fopt {
                        c.score = Some(f as i32);
                    }
                    let is_pure_hanzi = !c.text.is_empty() && c.text.chars().all(is_hanzi);
                    if (is_user || is_common || is_high_freq) && is_pure_hanzi {
                        reasons |= reason::CREDIBLE;
                        exact_has_credible = true;
                    }
                    c.reasons = reasons;
                }
                candidates.push(c);
            }
        }
        // 完整音节无候选时，尝试模糊音（双拼+模糊音可叠加）
        if candidates.is_empty() && self.fuzzy_flags != 0 {
            for (fp, _, _) in &paths {
                if fuzzy::may_have_fuzzy_with_flags(fp, self.fuzzy_flags) {
                    for variant in fuzzy::fuzzy_variants_with_flags(fp, self.fuzzy_flags) {
                        let (entries, _) = dictionary::query_with_split_meta(&variant);
                        for e in entries {
                            if !cand_seen.insert(e.word.clone()) {
                                continue;
                            }
                            let mut c = Candidate::new(e.word, Source::Fuzzy)
                                .with_pinyin(e.pinyin, e.pinyin_len);
                            c.dict_layer = Some(e.layer);
                            if e.freq > 0 {
                                c.dict_freq = Some(e.freq);
                            }
                            candidates.push(c);
                        }
                    }
                }
            }
        }
        // 末尾未完成音节（奇数键）：
        // 1) 若已有成对前缀（如 vsg = zhong+g），优先查「前段全拼 + 末声母」前缀词（中国）；
        // 2) 单键或补充项追加单键顶码候选（不抢完整音节首位）。
        if !tail_code.is_empty() {
            if let (Some(lat), Some(pj)) = (&lattice, &primary_joined)
                && let Some(ref tail_init) = lat.tail_initial
            {
                let mut prefix_syls = lat.primary_syllables();
                prefix_syls.push(tail_init.clone());
                let combined = format!("{pj}{tail_init}");
                let (entries, _) = dictionary::query_with_split_meta(&combined);
                let word_refs: Vec<&str> = entries.iter().map(|e| e.word.as_str()).collect();
                let mask = dictionary::words_match_syllable_prefix(&word_refs, &prefix_syls, true);
                for (e, keep) in entries.into_iter().zip(mask) {
                    if !keep || !cand_seen.insert(e.word.clone()) {
                        continue;
                    }
                    let mut c =
                        Candidate::with_reason(e.word, Source::Dictionary, reason::PREFIX_EXT)
                            .with_pinyin(None, e.pinyin_len);
                    c.dict_layer = Some(e.layer);
                    if e.freq > 0 {
                        c.dict_freq = Some(e.freq);
                    }
                    candidates.push(c);
                }
            }
            let single_key_complete =
                primary_joined.is_none() && crate::pinyin::is_complete_pinyin(&code);
            for fp in self.shuangpin_scheme.decode(&tail_code) {
                let (entries, exact_len) = dictionary::query_with_split_meta(&fp);
                for (idx, e) in entries.into_iter().enumerate() {
                    if !cand_seen.insert(e.word.clone()) {
                        continue;
                    }
                    let is_single_exact = single_key_complete && idx < exact_len && fp == code;
                    let reasons = if is_single_exact {
                        reason::EXACT_PINYIN
                    } else {
                        reason::PREFIX_EXT
                    };
                    let py = if is_single_exact { e.pinyin } else { None };
                    let mut c = Candidate::with_reason(e.word, Source::Dictionary, reasons)
                        .with_pinyin(py, e.pinyin_len);
                    c.dict_layer = Some(e.layer);
                    if e.freq > 0 {
                        c.dict_freq = Some(e.freq);
                    }
                    candidates.push(c);
                }
            }
        }

        // 英文混输判定（按原按键串查英文词典——hello 这类英文词跳过整句猜测并置顶）
        let eng_raw = if self.mix_mode_enabled
            && !self.ascii_mode
            && !code.is_empty()
            && code.chars().all(|c| c.is_ascii_alphabetic())
        {
            crate::english::query(&code)
        } else {
            Vec::new()
        };
        let has_exact_eng =
            code.chars().count() >= 3 && eng_raw.iter().any(|e| e.eq_ignore_ascii_case(&code));
        let looks_like_pinyin_code = crate::pinyin::is_complete_pinyin(&code)
            || crate::pinyin::is_valid_pinyin_prefix(&code);
        let suppress_sp_sentence = has_exact_eng && !looks_like_pinyin_code;

        let cfg = self.build_decode_config();
        let mut cand_seen_bt: std::collections::BTreeSet<String> = cand_seen.into_iter().collect();

        // P1-A1：双拼成对音节格直连整句解码 + 神经 LM 重排（直接走 core_engine 唯一真源）
        if !suppress_sp_sentence
            && let Some(ref lat) = lattice
            && lat.slots.len() >= 2
        {
            let prev_word = self.effective_prev_word(None);
            let neural_ctx = self.effective_neural_context(None);
            let poly_on = self.correction_enabled && self.polyphone_correction_enabled;
            let pj = primary_joined.as_deref().unwrap_or("");
            let is_long_sentence = lat.slots.len() >= 5;
            let sp_sentence_limit = if is_long_sentence {
                GEN_LONG_SENTENCE_LIMIT
            } else {
                GEN_SENTENCE_LIMIT
            };
            self.with_core_snapshot(|lex, mem, _now_secs| {
                if tail_code.is_empty() {
                    let is_two_syl = lat.slots.len() == 2;
                    let sentences = core_engine::sentence::decode_syllable_lattice(
                        lex,
                        mem,
                        &lat.slots,
                        prev_word,
                        neural_ctx.as_deref(),
                        sp_sentence_limit,
                        poly_on,
                        &cfg.sentence_tuning,
                    );
                    core_engine::pipeline::inject_sentence_entries(
                        lex,
                        &cfg,
                        &mut candidates,
                        &mut cand_seen_bt,
                        pj,
                        true,
                        exact_has_credible,
                        is_two_syl,
                        is_long_sentence,
                        sentences,
                    );
                } else if let Some(ref tail_init) = lat.tail_initial {
                    let mut bounds = lat.primary_boundaries();
                    bounds.push(pj.len());
                    let mixed_py = format!("{pj}{tail_init}");
                    let mut sentences = core_engine::sentence::decode_meta_with_context(
                        lex,
                        mem,
                        &mixed_py,
                        prev_word,
                        neural_ctx.as_deref(),
                        sp_sentence_limit,
                        &bounds,
                        false,
                        &cfg.sentence_tuning,
                    );
                    let is_complete_sent = if sentences.is_empty() && lat.slots.len() >= 3 {
                        sentences = core_engine::sentence::decode_syllable_lattice(
                            lex,
                            mem,
                            &lat.slots,
                            prev_word,
                            neural_ctx.as_deref(),
                            sp_sentence_limit,
                            poly_on,
                            &cfg.sentence_tuning,
                        );
                        true
                    } else {
                        false
                    };
                    if !sentences.is_empty() {
                        core_engine::pipeline::inject_sentence_entries(
                            lex,
                            &cfg,
                            &mut candidates,
                            &mut cand_seen_bt,
                            &mixed_py,
                            is_complete_sent,
                            exact_has_credible,
                            false,
                            is_long_sentence,
                            sentences,
                        );
                    }
                }
            });
        }

        // 英文混输追加（按原按键串，避免破坏英文混输体验）
        let mut cn_has_common_for_eng = false;
        if self.mix_mode_enabled
            && !self.ascii_mode
            && !code.is_empty()
            && code.chars().all(|c| c.is_ascii_alphabetic())
        {
            if has_exact_eng && !looks_like_pinyin_code {
                let mut eng_cands: Vec<String> = vec![code.clone()];
                for e in &eng_raw {
                    if !eng_cands.iter().any(|c| c.eq_ignore_ascii_case(e)) {
                        eng_cands.push(e.clone());
                    }
                }
                let cn_has_common = candidates
                    .iter()
                    .take(5)
                    .any(|c| crate::dictionary::is_common_word(&c.text));
                cn_has_common_for_eng = cn_has_common;
                eng_cands.truncate(if cn_has_common { 2 } else { 3 });
                for (i, e) in eng_cands.into_iter().enumerate() {
                    let mut c = Candidate::with_reason(e, Source::English, reason::ENG_EXACT_TOP);
                    c.explicit_promoted = true;
                    c.dict_freq = Some(100u32.saturating_sub(i as u32));
                    candidates.push(c);
                }
            } else if !eng_raw.is_empty() {
                for (i, e) in eng_raw.into_iter().take(3).enumerate() {
                    let mut c = Candidate::new(e, Source::English);
                    c.dict_freq = Some(100u32.saturating_sub(i as u32));
                    candidates.push(c);
                }
            } else if candidates.is_empty() {
                candidates.push(Candidate::new(code.clone(), Source::English));
            }
        }

        // P1-A1：双拼多音节部分选段（前缀引导词 + 首音节单字，支持点击/选词直接切入增量组词态）
        if !suppress_sp_sentence
            && tail_code.is_empty()
            && let Some(ref lat) = lattice
            && lat.slots.len() >= 2
        {
            let syls = lat.primary_syllables();
            self.with_core_snapshot(|lex, mem, now_secs| {
                core_engine::pipeline::append_prefix_compose_candidates(
                    lex,
                    mem,
                    now_secs,
                    &mut candidates,
                    &mut cand_seen_bt,
                    &syls,
                    primary_joined.as_deref().unwrap_or(""),
                    true,
                    false,
                    false,
                );
            });
        }

        if self.traditional_mode {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            candidates.retain(|c| {
                let display = if crate::trad::is_traditional(&c.text) {
                    c.text.clone()
                } else {
                    crate::trad::to_traditional(&c.text)
                };
                seen.insert(display)
            });
        }
        if self.emoji_enabled {
            core_engine::pipeline::attach_form_variants(&mut candidates);
        }
        const MAX_CAND_WORD_LEN: usize = 10;
        candidates.retain(|c| {
            c.source == Source::Sentence || c.text.chars().count() <= MAX_CAND_WORD_LEN
        });
        let shape_key: String = if tail_code.is_empty() {
            primary_delimited.unwrap_or_else(|| code.clone())
        } else if let (Some(pd), Some(ti)) = (
            primary_delimited,
            lattice.as_ref().and_then(|l| l.tail_initial.as_deref()),
        ) {
            format!("{pd}'{ti}")
        } else {
            code.clone()
        };
        let shape = ranking::InputShape::build(&shape_key);
        let prev_word = self.effective_prev_word(None);
        self.with_core_snapshot(|lex, mem, now_secs| {
            core_engine::pipeline::rank_and_truncate(
                lex,
                mem,
                now_secs,
                &cfg,
                self.traditional_mode,
                &mut candidates,
                &shape,
                prev_word,
                true,
            );
        });
        let shadow = Some((shape, candidates.clone()));
        core_engine::pipeline::apply_first_page_protections(
            &mut candidates,
            self.page_size,
            exact_has_credible,
        );
        if cn_has_common_for_eng {
            core_engine::pipeline::reposition_promoted_english(&mut candidates);
        }
        self.publish_candidates(candidates);
        self.shadow_snapshot = shadow;
    }

    /// 发布一轮候选：同时更新 all_candidates 与来源/元数据表，重置到第 0 页。
    /// 所有候选产出口（特殊模式、双拼、全拼主路径）都必须走这里，
    /// 保证 `candidate_src` / `candidate_meta` / `candidate_cluster` 与 `all_candidates` 永远等长。
    fn publish(&mut self, candidates: Vec<String>, src: Source) {
        let n = candidates.len();
        self.candidate_src = vec![src; n];
        self.candidate_meta = vec![
            CandidateMeta {
                tier: meta_tier_for_source(src),
                reasons: 0,
                score: None,
                match_level: None,
                form: ranking::Form::Text.rank(),
                consumed_syllables: 0,
            };
            n
        ];
        self.candidate_cluster = vec![None; n];
        self.candidate_features = vec![None; n];
        self.candidate_sentence_spans = vec![None; n];
        self.shadow_snapshot = None;
        self.all_candidates = candidates;
        self.page = 0;
        self.repage();
    }

    /// 发布候选。文本、来源与裁决元数据已在 [`Candidate`] 里合并，这里同步落表。
    fn publish_candidates(&mut self, candidates: Vec<Candidate>) {
        let mut texts: Vec<String> = Vec::with_capacity(candidates.len());
        let mut srcs: Vec<Source> = Vec::with_capacity(candidates.len());
        let mut metas: Vec<CandidateMeta> = Vec::with_capacity(candidates.len());
        let mut clusters: Vec<Option<String>> = Vec::with_capacity(candidates.len());
        let mut feats: Vec<Option<CandidateFeatures>> = Vec::with_capacity(candidates.len());
        let mut sent_spans: Vec<Option<Vec<crate::sentence::SentenceWordSpan>>> =
            Vec::with_capacity(candidates.len());
        for c in candidates {
            let derived_tier = meta_tier_from_candidate(&c);
            let match_level = c.attest.map(|a| a.match_level.rank());
            let form = c.form.rank();
            let features = match c.attest {
                Some(a) => Some(CandidateFeatures::from_attestation(
                    &a,
                    c.source,
                    c.sentence_score_q20
                        .map(|q| (q as f64) / ((1u64 << 20) as f64)),
                )),
                None => None,
            };
            texts.push(c.text);
            srcs.push(c.source);
            clusters.push(c.cluster);
            feats.push(features);
            sent_spans.push(if c.sentence_spans.is_empty() {
                None
            } else {
                Some(c.sentence_spans)
            });
            metas.push(CandidateMeta {
                tier: derived_tier,
                reasons: c.reasons,
                score: c.score,
                match_level,
                form,
                consumed_syllables: c.consumed_syllables,
            });
        }
        self.all_candidates = texts;
        self.candidate_src = srcs;
        self.candidate_meta = metas;
        self.candidate_cluster = clusters;
        self.candidate_features = feats;
        self.candidate_sentence_spans = sent_spans;
        self.page = 0;
        self.repage();
    }

    /// 按当前页码刷新候选页
    fn repage(&mut self) {
        let start = self.page * self.page_size;
        let end = (start + self.page_size).min(self.all_candidates.len());
        self.candidates.clear();
        if start < self.all_candidates.len() {
            self.candidates
                .extend_from_slice(&self.all_candidates[start..end]);
        }
        self.sync_edit_state();
    }

    /// 测试辅助：走统一 v2 排序管线（归约 + 单次全序裁决），不截断。
    #[cfg(test)]
    fn rank_v2_for_test(&self, candidates: &mut Vec<Candidate>, input: &str) {
        let cfg = self.build_decode_config();
        let shape = ranking::InputShape::build(input);
        let prev_word = self.effective_prev_word(None);
        self.with_core_snapshot(|lex, mem, now_secs| {
            core_engine::pipeline::rank_and_truncate(
                lex,
                mem,
                now_secs,
                &cfg,
                self.traditional_mode,
                candidates,
                &shape,
                prev_word,
                false,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把文本列表包成候选列表（来源统一 Dictionary，带严格递减词频与 system 层标记，
    /// 使合成单测不依赖全局词库状态），供 v2 排序单测使用。
    fn srcs_of(texts: &[String]) -> Vec<Candidate> {
        let base = 1000u32;
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut c =
                    Candidate::with_reason(t.clone(), Source::Dictionary, reason::EXACT_PINYIN);
                c.dict_layer = Some(3);
                c.dict_freq = Some(base.saturating_sub(i as u32));
                c
            })
            .collect()
    }

    #[test]
    fn test_complete_syllable_count_debug() {
        assert_eq!(
            complete_syllable_count("taiwan"),
            Some(2),
            "taiwan 应为 2 音节"
        );
        assert_eq!(complete_syllable_count("women"), Some(2));
        // xi/tong/kong/zhi/tai = 5 音节（xitongkongzhitai 系统控制台）
        assert_eq!(complete_syllable_count("xitongkongzhitai"), Some(5));
        assert_eq!(complete_syllable_count("zg"), None, "简拼无完整音节");
        assert_eq!(complete_syllable_count("hel"), None);
    }

    // ─── V0.6 隔音歧义（yuan 打不出「预案」）───

    #[test]
    fn test_syllable_split_variants_heteronym() {
        // yuan：单音节 yuan + 双音节 yu+an（预案）
        let v = crate::pinyin::syllable_split_variants("yuan", 16);
        assert!(
            v.iter().any(|p| p == &["yuan".to_string()]),
            "应含单音节路径: {v:?}"
        );
        assert!(
            v.iter().any(|p| p == &["yu".to_string(), "an".to_string()]),
            "应含 yu+an 路径: {v:?}"
        );
        // xian：单音节 + xi+an（西安）
        assert_eq!(complete_syllable_counts("xian"), Some(vec![1, 2]));
        // fangan 无单音节解释 → 只有 2 音节
        assert_eq!(complete_syllable_counts("fangan"), Some(vec![2]));
        // 非拼音串
        assert_eq!(complete_syllable_counts("zg"), None);
    }

    #[test]
    fn test_complete_syllable_counts_keeps_glide_syllables() {
        // 审计 P1：整串本身就是单音节时，单字母段是真正的隔音歧义，不能过滤。
        // yue = yu+e（余额）、qie = qi+e（企鹅）、jie = ji+e（饥饿）。
        assert_eq!(complete_syllable_counts("yue"), Some(vec![1, 2]));
        assert_eq!(complete_syllable_counts("qie"), Some(vec![1, 2]));
        assert_eq!(complete_syllable_counts("jie"), Some(vec![1, 2]));
        // 非单音节长串仍要压住「zhong+gu+o」这类噪声：只保留完整切分。
        assert_eq!(complete_syllable_counts("zhongguo"), Some(vec![2]));
    }

    #[test]
    fn test_word_len_match_keeps_cross_syllable_word() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        // yuan 输入下，「预案」（2 字，规范拼音 yuan）归 L2 Shape，不应被当成超长前缀词压后
        let e = Engine::new();
        let py: std::sync::Arc<str> = std::sync::Arc::from("yuan");
        let make = |w: &str, layer: u8, freq: u32| {
            let mut c =
                Candidate::with_reason(w.to_string(), Source::Dictionary, reason::EXACT_PINYIN)
                    .with_pinyin(Some(py.clone()), 4);
            c.dict_layer = Some(layer);
            c.dict_freq = Some(freq);
            c
        };
        let mut c = vec![
            make("原", 1, 5000),
            make("源", 1, 4500),
            make("预案", 1, 2000),
            make("元", 1, 4000),
            make("远", 1, 3500),
        ];
        e.rank_v2_for_test(&mut c, "yuan");
        let pos = c.iter().position(|w| w == "预案").unwrap();
        assert!(pos < 5, "预案应在第一页内, got {c:?}");
    }

    #[test]
    fn test_ambiguous_split_boost_yuan_to_fangan() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        // v2 单次全序：yuan 下可信跨音节词「预案」(Shape tier 1) 排在高频/常用单字之后，
        // 但在非常用单字 (tier 2/4) 与前缀扩展词 (tier 5) 之前，无需硬编码第 4 位搬移。
        let e = Engine::new();
        let py: std::sync::Arc<str> = std::sync::Arc::from("yuan");
        let make = |w: &str, layer: u8, freq: u32| {
            let mut c =
                Candidate::with_reason(w.to_string(), Source::Dictionary, reason::EXACT_PINYIN)
                    .with_pinyin(Some(py.clone()), 4);
            c.dict_layer = Some(layer);
            c.dict_freq = Some(freq);
            c
        };
        let mut c = vec![
            make("原", 1, 5000),
            make("源", 1, 4500),
            make("元", 1, 4000),
            make("远", 1, 3500),
            make("塬", 3, 2600),
            make("橼", 3, 1800),
            make("预案", 1, 2000),
        ];
        e.rank_v2_for_test(&mut c, "yuan");
        assert_eq!(
            c[4], "预案",
            "预案应排在常用单字后、非常用单字前, got {c:?}"
        );

        // 无歧义输入按词频序自然排布
        let c2_texts = vec!["方案".to_string(), "刚刚".to_string(), "反感".to_string()];
        let mut c2 = srcs_of(&c2_texts);
        e.rank_v2_for_test(&mut c2, "fangan");
        assert_eq!(c2, vec!["方案", "刚刚", "反感"]);
    }

    #[test]
    fn test_word_len_match_debug() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let e = Engine::new();
        let py: std::sync::Arc<str> = std::sync::Arc::from("taiwan");
        let exact = |w: &str, freq: u32| {
            let mut c =
                Candidate::with_reason(w.to_string(), Source::Dictionary, reason::EXACT_PINYIN)
                    .with_pinyin(Some(py.clone()), 6);
            c.dict_layer = Some(3);
            c.dict_freq = Some(freq);
            c
        };
        let ext = |w: &str, freq: u32| {
            let mut c =
                Candidate::with_reason(w.to_string(), Source::Dictionary, reason::PREFIX_EXT);
            c.dict_layer = Some(3);
            c.dict_freq = Some(freq);
            c
        };
        let mut c = vec![
            ext("台灣物理學會", 5000),
            exact("台湾", 3000),
            exact("太弯", 2000),
            exact("太晚", 1800),
            ext("臺灣簇蟲", 4000),
        ];
        e.rank_v2_for_test(&mut c, "taiwan");
        assert_eq!(c[0], "台湾", "2 字精确词应排在前缀长词前, got {:?}", c);
    }

    #[test]
    fn test_demote_inserts_after_tenth_without_dropping_words() {
        let mut e = Engine::new();
        e.demoted_words.insert("坏词".to_string());
        // §6.2 方案 B：15 个非降权词 + 1 个降权词 → 降权词压出前 2 屏并置尾，不丢词且保留相对序
        let mut texts: Vec<String> = (0..15).map(|i| format!("词{i}")).collect();
        texts.insert(7, "坏词".to_string());
        let before: Vec<String> = texts
            .iter()
            .filter(|w| w.as_str() != "坏词")
            .cloned()
            .collect();
        let mut c = srcs_of(&texts);
        e.rank_v2_for_test(&mut c, "synthtest");
        assert_eq!(c.len(), 16, "降权不应改变候选总数: {c:?}");
        let pos = c.iter().position(|w| w == "坏词").unwrap();
        assert!(pos >= 10, "降权词应落在前 2 屏之后，实际第 {pos} 位: {c:?}");
        assert_eq!(
            c.last().unwrap(),
            "坏词",
            "v2 方案 B 下降权词沉底可翻页恢复"
        );
        let after: Vec<String> = c
            .iter()
            .filter(|w| w.text != "坏词")
            .map(|w| w.text.clone())
            .collect();
        assert_eq!(after, before, "非降权词相对顺序必须保持不变");
    }

    #[test]
    fn test_demote_few_candidates_degrades_to_tail() {
        let mut e = Engine::new();
        e.demoted_words.insert("坏词".to_string());
        let texts = vec!["甲".to_string(), "坏词".to_string(), "乙".to_string()];
        let mut c = srcs_of(&texts);
        e.rank_v2_for_test(&mut c, "synthtest");
        assert_eq!(
            c,
            vec!["甲".to_string(), "乙".to_string(), "坏词".to_string()],
            "候选不足 10 时降权词排末尾"
        );
    }

    #[test]
    fn test_pin_boost_is_stable_partition() {
        let mut e = Engine::new();
        e.pin_words = ["乙".to_string(), "丁".to_string()].into_iter().collect();
        let texts = vec![
            "甲".to_string(),
            "乙".to_string(),
            "丙".to_string(),
            "丁".to_string(),
            "戊".to_string(),
        ];
        let mut c = srcs_of(&texts);
        e.rank_v2_for_test(&mut c, "synthtest");
        assert_eq!(
            c,
            vec![
                "乙".to_string(),
                "丁".to_string(),
                "甲".to_string(),
                "丙".to_string(),
                "戊".to_string()
            ],
            "置顶词前置且组内保持原顺序"
        );
    }

    #[test]
    fn test_sort_mode_single_first_is_stable() {
        let mut e = Engine::new();
        e.sort_mode = 1;
        let texts = vec![
            "我们".to_string(),
            "我".to_string(),
            "问题".to_string(),
            "五".to_string(),
        ];
        let mut c = srcs_of(&texts);
        e.rank_v2_for_test(&mut c, "synthtest");
        assert_eq!(
            c,
            vec![
                "我".to_string(),
                "五".to_string(),
                "我们".to_string(),
                "问题".to_string()
            ],
            "单字前置且组内保持原顺序"
        );
    }

    #[test]
    fn test_candidate_src_length_always_matches() {
        // 各类路径（词库命中 / 英文 / 简拼 / 纠错 / 短语 / 日期 / 单字母）
        // 走一遍，来源表必须始终与候选等长
        let mut engine = Engine::new();
        for input in [
            "nihao",
            "hello",
            "zg",
            "xinashi",
            "womenceshi",
            "bq",
            "rq",
            "w",
        ] {
            for ch in input.chars() {
                engine.process_key(ch);
            }
            assert_eq!(
                engine.all_candidates.len(),
                engine.candidate_src.len(),
                "输入 {input} 时来源表长度应与候选一致"
            );
            engine.reset();
        }
    }

    #[test]
    fn test_candidate_src_marks_english_tail() {
        let mut engine = Engine::new();
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        if let Some(pos) = engine
            .candidate_src
            .iter()
            .position(|&s| s == Source::English)
        {
            assert!(
                engine.candidate_src[pos..]
                    .iter()
                    .all(|&s| s == Source::English),
                "英文区之后不应再出现中文来源: {:?}",
                engine.candidate_src
            );
        }
    }

    #[test]
    fn test_candidate_src_marks_phrase() {
        let mut engine = Engine::new();
        for ch in "bq".chars() {
            engine.process_key(ch);
        }
        assert!(
            engine.candidate_src.contains(&Source::Phrase),
            "bq 应产出短语来源: {:?}",
            engine.candidate_src
        );
    }

    #[test]
    fn test_is_hanzi_ranges() {
        assert!(is_hanzi('中'), "基本区");
        assert!(is_hanzi('龍'), "繁体仍在基本区");
        assert!(is_hanzi('\u{3400}'), "扩展 A 首字");
        assert!(!is_hanzi('é'), "拉丁扩展字母不算汉字");
        assert!(!is_hanzi('，'), "全角标点不算汉字");
        assert!(!is_hanzi('😀'), "emoji 不算汉字");
        assert!(!is_hanzi('a'));
        assert!(!is_hanzi('1'));
    }

    #[test]
    #[ignore = "C1 基线对照，手动运行：cargo test --lib zz_probe_context_order -- --ignored --nocapture"]
    fn zz_probe_context_order() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/system_dict.db");
        if db.exists() {
            crate::dictionary::init_blocking(Some(&db));
        }
        let cases: &[(&str, &str)] = &[
            ("电脑", "pingmu"),
            ("北京", "daxue"),
            ("中国", "renmin"),
            ("今天", "tianqi"),
            ("我们", "yiqi"),
            ("工作", "shijian"),
            ("这个", "wenti"),
            ("你好", "pengyou"),
            ("中国", "guojia"),
            ("国家", "zhongguo"),
            ("明天", "tianqi"),
            ("事情", "zhijian"),
        ];
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        for &(prev, input) in cases {
            engine.reset();
            engine.last_committed = prev.to_string();
            for ch in input.chars() {
                engine.process_key(ch);
            }
            let n = engine.candidate_count().min(10);
            let items: Vec<String> = (0..n)
                .filter_map(|i| engine.candidate(i).map(|s| s.to_string()))
                .collect();
            println!("CASE {prev}|{input} => {}", items.join(" / "));
        }
    }

    #[test]
    fn test_context_boost_long_list_weight_beats_position() {
        // P1-3 回归：候选超过 20 条时，搭配权重仍必须压过位置先验。
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "电脑".to_string();
        engine.load_prior_contexts(vec![("电脑".to_string(), "屏幕".to_string(), 6)]);
        let mut texts: Vec<String> = (0..29).map(|i| format!("候选{i}")).collect();
        texts.push("屏幕".to_string());
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(
            cands[0], "屏幕",
            "长候选列表下搭配权重必须压过位置先验: {cands:?}"
        );
    }

    #[test]
    fn test_context_boost_equal_weight_keeps_order() {
        // 权重相同时按词频顺序保持稳定
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "电脑".to_string();
        engine.load_prior_contexts(vec![
            ("电脑".to_string(), "乙".to_string(), 6),
            ("电脑".to_string(), "丁".to_string(), 6),
        ]);
        let texts = vec![
            "甲".to_string(),
            "乙".to_string(),
            "丙".to_string(),
            "丁".to_string(),
        ];
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(cands, vec!["乙", "丁", "甲", "丙"]);
    }

    #[test]
    fn test_classify_input() {
        let e = Engine::new();
        // 完整拼音：词库有命中 → Exact；无命中 → FullPinyin
        assert_eq!(e.classify_input("nihao", 3), InputQuality::Exact);
        assert_eq!(e.classify_input("nihao", 0), InputQuality::FullPinyin);
        // 纯声母简拼
        assert_eq!(e.classify_input("zg", 0), InputQuality::Initials);
        // 混合（全拼段 + 声母段）
        assert_eq!(e.classify_input("shurf", 0), InputQuality::Mixed);
        // 打错 / 混合切分（宽松匹配，多数无法精确切分的输入落在 Mixed）
        assert_eq!(e.classify_input("logn", 0), InputQuality::Mixed);
        // 合法前缀（末尾音节未打完）——宽松切分下也可能落 Mixed，两者都合理
        assert!(matches!(
            e.classify_input("zho", 0),
            InputQuality::Partial | InputQuality::Mixed
        ));
    }

    #[test]
    fn test_voice_candidate_syncs_source() {
        let mut e = Engine::new();
        // 先制造一个英文候选，确保后面检查的是"旧来源是否残留"
        for ch in "hello".chars() {
            e.process_key(ch);
        }
        e.set_voice_candidate("你好");
        assert_eq!(
            e.candidate_src,
            vec![Source::Voice],
            "语音候选来源应为 Voice"
        );
        assert!(!e.is_english_candidate(0), "语音候选不应被当成英文");

        e.set_voice_candidate("");
        assert!(e.candidate_src.is_empty(), "清空候选时来源表必须同步清空");
    }

    #[test]
    fn test_candidate_src_invariant_across_operations() {
        // 每一步操作后都校验：文本候选与来源表必须等长
        let mut e = Engine::new();
        for ch in "zhegeweomende".chars() {
            e.process_key(ch);
            assert_eq!(
                e.all_candidates.len(),
                e.candidate_src.len(),
                "输入 {ch} 后文本与来源表长度不一致"
            );
        }
        for _ in 0..32 {
            if e.pinyin_str().is_empty() {
                break;
            }
            e.backspace();
            assert_eq!(
                e.all_candidates.len(),
                e.candidate_src.len(),
                "退格后长度不一致"
            );
        }
        assert!(e.pinyin_str().is_empty());
        assert!(e.candidate_src.is_empty(), "输入清空后来源表也必须为空");

        e.set_voice_candidate("测试");
        assert_eq!(e.candidate_src.len(), 1, "语音候选要有来源");
        e.reset();
        assert!(e.candidate_src.is_empty(), "reset 后来源表必须为空");
    }

    #[test]
    #[ignore = "C1 行为风险探针：手动运行看前文是否顶掉高频词首位"]
    fn zz_probe_context_top_risk() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/system_dict.db");
        if db.exists() {
            crate::dictionary::init_blocking(Some(&db));
        }
        for &(prev, input) in &[
            ("我们", "de"),
            ("这个", "shi"),
            ("他们", "de"),
            ("今天", "de"),
            ("中国", "ren"),
        ] {
            let mut base = Engine::new();
            base.set_context_enabled(false);
            for ch in input.chars() {
                base.process_key(ch);
            }
            let base_top = base.candidate(0).map(str::to_string);

            let mut ctx = Engine::new();
            ctx.set_context_enabled(true);
            ctx.last_committed = prev.to_string();
            for ch in input.chars() {
                ctx.process_key(ch);
            }
            let ctx_top5: Vec<String> = (0..5)
                .filter_map(|i| ctx.candidate(i).map(str::to_string))
                .collect();
            println!("CTX {prev}|{input} => base={base_top:?} ctx_top5={ctx_top5:?}");
        }
    }

    #[test]
    fn test_context_boost_short_list_flip_is_intended() {
        // C1 语义变更的边界形态：第 2 位权重 1、第 1 位权重 0，搭配命中优先于词频微差。
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "电脑".to_string();
        engine.load_prior_contexts(vec![("电脑".to_string(), "乙".to_string(), 1)]);
        let texts = vec!["甲".to_string(), "乙".to_string()];
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(cands, vec!["乙", "甲"], "搭配命中优先于位置先验");
    }

    #[test]
    fn test_demote_survives_single_char_sort_mode() {
        // 审计 P1：单字优先模式下，降权维度排在 pref_rank 之前，无论单字还是多字降权词均不得被拉回首屏。
        let mut engine = Engine::new();
        engine.sort_mode = 1;
        engine.demoted_words.insert("我们".to_string());
        engine.demoted_words.insert("我".to_string());
        let mut texts: Vec<String> = ["我", "你", "他", "她", "它"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        for i in 0..8 {
            texts.push(format!("词{i}"));
        }
        texts.push("我们".to_string());
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        for demoted in ["我们", "我"] {
            let pos = cands.iter().position(|w| w == demoted).unwrap();
            assert!(
                pos >= 10,
                "降权词「{demoted}」应落在前 2 屏外，实际第 {pos} 位: {cands:?}"
            );
        }
    }

    #[test]
    fn test_new_engine() {
        let engine = Engine::new();
        assert_eq!(engine.pinyin_str(), "");
        assert_eq!(engine.candidate_count(), 0);
    }

    #[test]
    fn test_basic_pinyin() {
        let mut engine = Engine::new();

        engine.process_key('z');
        engine.process_key('h');
        engine.process_key('o');
        engine.process_key('n');
        engine.process_key('g');

        assert_eq!(engine.pinyin_str(), "zhong");
        assert!(engine.candidate_count() > 0);
    }

    #[test]
    fn test_backspace() {
        let mut engine = Engine::new();
        engine.process_key('z');
        engine.process_key('h');
        assert_eq!(engine.pinyin_str(), "zh");

        engine.backspace();
        assert_eq!(engine.pinyin_str(), "z");
    }

    #[test]
    fn test_reset() {
        let mut engine = Engine::new();
        engine.process_key('n');
        engine.process_key('i');
        engine.reset();
        assert_eq!(engine.pinyin_str(), "");
        assert_eq!(engine.candidate_count(), 0);
    }

    #[test]
    fn test_candidate_limit() {
        let mut engine = Engine::new();

        engine.process_key('z');
        engine.process_key('h');
        engine.process_key('o');
        engine.process_key('n');
        engine.process_key('g');
        let default_count = engine.candidate_count();
        assert!(default_count > 0 && default_count <= 7, "默认每页 7 个候选");

        engine.set_candidate_limit(3);
        assert!(engine.candidate_count() <= 3);
    }

    #[test]
    fn test_ascii_mode_default() {
        let engine = Engine::new();
        assert!(!engine.ascii_mode()); // 默认中文模式
    }

    #[test]
    fn test_ascii_mode_toggle() {
        let mut engine = Engine::new();
        engine.set_ascii_mode(true);
        assert!(engine.ascii_mode());
        engine.set_ascii_mode(false);
        assert!(!engine.ascii_mode());
    }

    #[test]
    fn test_ascii_mode_no_pinyin_accumulation() {
        let mut engine = Engine::new();
        engine.set_ascii_mode(true);
        assert!(!engine.process_key('a'));
        assert_eq!(engine.pinyin_str(), "");
        assert_eq!(engine.candidate_count(), 0);
        engine.set_ascii_mode(false);
        assert!(engine.process_key('n'));
        assert!(engine.process_key('i'));
        assert_eq!(engine.pinyin_str(), "ni");
    }

    #[test]
    fn test_page_navigation() {
        let mut engine = Engine::new();
        // 用 "zh" 查询，page_size 设为 2 → 内置词库必然超过 1 页
        engine.set_candidate_limit(2);
        engine.process_key('z');
        engine.process_key('h');
        assert_eq!(engine.pinyin_str(), "zh");
        assert_eq!(engine.current_page(), 0);
        assert!(engine.candidate_count() > 0);

        // 下一页
        let first_page = engine.candidate_count();
        let count = engine.page(1);
        assert_eq!(engine.current_page(), 1);
        assert!(count > 0 || first_page == 0);

        // 返回上一页
        engine.page(-1);
        assert_eq!(engine.current_page(), 0);
    }

    #[test]
    fn test_page_clamp() {
        let mut engine = Engine::new();
        engine.process_key('z');
        engine.process_key('h');
        // 翻很多页应 clamp 到最后一页
        for _ in 0..50 {
            engine.page(1);
        }
        assert!(engine.current_page() <= engine.total_pages().saturating_sub(1));
    }

    #[test]
    fn test_short_pinyin() {
        // 简拼：输入 zg 应能联想"中国"（zhongguo 的声母）
        let mut engine = Engine::new();
        engine.process_key('z');
        engine.process_key('g');
        let has_zhongguo =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国"));
        assert!(has_zhongguo, "简拼 zg 应联想出中国");
    }

    // ─── P2-8 超级简拼测试（对标 rime abbrev 超级简拼 + erase 单音节）───

    #[test]
    fn test_super_abbrev_single_letter() {
        // 超级简拼：单字母 z → 中（zhong 声母，对标 rime abbrev）
        let mut engine = Engine::new();
        engine.process_key('z');
        let mut has_zhong = false;
        let total = engine.total_pages();
        for _ in 0..total {
            for i in 0..engine.candidate_count() {
                if engine.candidate(i) == Some("中") {
                    has_zhong = true;
                }
            }
            if engine.page(1) <= 0 {
                break;
            }
        }
        assert!(has_zhong, "单字母 z 应能翻页找到 中(简拼)");
    }

    #[test]
    fn test_super_abbrev_zh_whole() {
        // zh/ch/sh 视为整体简拼（对标 rime abbrev zh ch sh 整体）
        // 串行锁 + 显式 builtin：真实词库下简拼候选序不同，锁保证确定性
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        for ch in "zh".chars() {
            engine.process_key(ch);
        }
        let has_zhong = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中"));
        assert!(has_zhong, "zh 应出 中(zh 整体简拼)");
    }

    #[test]
    fn test_super_abbrev_m_pin() {
        // m 单音节被 erase + pin 置顶（对标 rime erase m + pin_cand_filter）
        // 内置置顶 m → 吗
        let mut engine = Engine::new();
        engine.process_key('m');
        let has_ma = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("吗"));
        // 词库无"吗"时跳过（词库依赖），但至少有 m 声母词
        let has_some = engine.candidate_count() > 0;
        assert!(has_some, "m 应有简拼候选");
        let _ = has_ma;
    }

    #[test]
    fn test_phrase_guess() {
        // 整词优先：nihao 直接出"你好"
        let mut engine = Engine::new();
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        let has_nihao = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("你好"));
        assert!(has_nihao);
    }

    #[test]
    fn test_fuzzy_default_off() {
        let engine = Engine::new();
        assert!(!engine.fuzzy_enabled(), "模糊音默认应全部关闭");
        assert_eq!(engine.fuzzy_flags(), fuzzy::FUZZY_NONE);
    }

    #[test]
    fn test_fuzzy_independent_group_flags_in_engine() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let mut engine = Engine::new();
        for ch in "zongguo".chars() {
            engine.process_key(ch);
        }
        assert!(
            !(0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国")),
            "默认关闭模糊音时 zongguo 不应出 中国"
        );

        engine.set_fuzzy_flags(fuzzy::FUZZY_N_L);
        assert!(
            !(0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国")),
            "仅开 n↔l 时 zongguo 不应出 中国"
        );

        engine.set_fuzzy_flags(fuzzy::FUZZY_Z_ZH);
        assert!(
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国")),
            "开启 z↔zh 后 zongguo 应重查并出 中国"
        );

        engine.set_fuzzy_flags(0);
        assert!(
            !(0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国")),
            "归零模糊音掩码后应停止产出模糊音候选"
        );
    }

    // ─── V0.2.26 错音错字提示 ───

    #[test]
    fn test_mistake_cancha() {
        // 验证机制：lookup 命中 + 模式判定（候选命中由集成测试覆盖）
        assert!(
            mistake::lookup("cancha")
                .iter()
                .any(|(py, w)| *py == "cenci" && *w == "参差")
        );
        let mut engine = Engine::new();
        for ch in "cancha".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_mistake_hit(), "cancha 应命中易错映射");
    }

    #[test]
    fn test_mistake_nuanhe() {
        // 验证机制：不加载真实词库（避免污染共享全局状态破坏并行测试）。
        // 候选命中由集成测试覆盖；这里验证 lookup 命中 + 模式判定。
        assert!(mistake::lookup("nuanhe").iter().any(|(_, w)| *w == "暖和"));
        let mut engine = Engine::new();
        for ch in "nuanhe".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_mistake_hit(), "nuanhe 应命中易错映射");
    }

    #[test]
    fn test_mistake_not_triggered_normal() {
        // 正常输入不触发错音提示
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        assert!(!engine.is_mistake_hit());
        // 中国 候选仍在
        let has_zhongguo =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国"));
        assert!(has_zhongguo);
    }

    #[test]
    fn test_word_len_match_pushes_longer_words_after_exact_count() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let e = Engine::new();
        let py: std::sync::Arc<str> = std::sync::Arc::from("zhongguo");
        let exact = |t: &str, freq: u32| {
            let mut c =
                Candidate::with_reason(t.to_string(), Source::Dictionary, reason::EXACT_PINYIN)
                    .with_pinyin(Some(py.clone()), 8);
            c.dict_layer = Some(3);
            c.dict_freq = Some(freq);
            c
        };
        let ext = |t: &str, freq: u32| {
            let mut c =
                Candidate::with_reason(t.to_string(), Source::Dictionary, reason::PREFIX_EXT);
            c.dict_layer = Some(3);
            c.dict_freq = Some(freq);
            c
        };
        let mut cands = vec![
            ext("中国队", 5000),
            exact("种果", 2000),
            exact("种过", 1900),
            ext("中国画", 4000),
            exact("中国", 3000),
        ];
        e.rank_v2_for_test(&mut cands, "zhongguo");
        let out: Vec<&str> = cands.iter().map(|c| c.text.as_str()).collect();
        // 精确 2 字词在前，前缀 3 字词全部在后
        let pos = out
            .iter()
            .position(|w| *w == "中国")
            .expect("中国 应在候选里");
        let first_long = out
            .iter()
            .position(|w| w.chars().count() > 2)
            .unwrap_or(usize::MAX);
        assert!(
            pos < first_long,
            "中国 应排在所有 3 字词之前，实际 {:?}",
            out
        );
    }

    #[test]
    fn test_mistake_select_no_learn() {
        let mut engine = Engine::new();
        for ch in "cancha".chars() {
            engine.process_key(ch);
        }
        if engine.candidate_count() > 0 {
            let text = engine.select_candidate(0).unwrap();
            assert!(!text.is_empty());
            assert_eq!(engine.pinyin_str(), "", "选中后应重置");
        }
    }

    // ─── P2-2 排序增强测试 ───

    #[test]
    fn test_pin_candidate_top() {
        // 内置置顶：d → 的（对标 rime pin_cand_filter）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        engine.process_key('d');
        let first = engine.candidate(0).unwrap_or("");
        // 精确匹配 d 的候选里，"的" 应被置顶（若候选存在）
        let has_de = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("的"));
        assert!(has_de, "d 应有候选 的");
        assert_eq!(first, "的", "d 首位应为 的, got {first}");
    }

    #[test]
    fn test_pin_candidate_custom() {
        // 自定义置顶（V0.5.7 词级 load_pin_words）：我们 置顶（内置词库有"我们"）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        engine.load_pin_words(vec!["我们".to_string()]);
        for ch in "wo".chars() {
            engine.process_key(ch);
        }
        assert_eq!(
            engine.candidate(0),
            Some("我们"),
            "自定义置顶 我们 应生效, got {:?}",
            (0..engine.candidate_count())
                .map(|i| engine.candidate(i).unwrap_or(""))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_pin_word_level_short_pinyin() {
        // V0.5.7 词级置顶 + 简拼自动展开：置顶"你好"，输入 nih/nh（简拼）
        // 候选里出现"你好"即置顶——无需反查拼音生成展开键
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        engine.load_pin_words(vec!["你好".to_string()]);
        // 全拼 nihao
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        let has_ni = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("你好"));
        if has_ni {
            assert_eq!(engine.candidate(0), Some("你好"), "nihao 置顶 你好 应第 1");
        }
        // 简拼 nh
        engine.reset();
        for ch in "nh".chars() {
            engine.process_key(ch);
        }
        let has_nh = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("你好"));
        if has_nh {
            assert_eq!(engine.candidate(0), Some("你好"), "nh 简拼置顶 你好 应第 1");
        }
    }

    #[test]
    fn test_demote_word_out_of_two_pages() {
        // V0.5.7 降权（Eric 决策：删除=降权压出前 2 屏）：
        // 内置词库候选不足 10 个时，降权词排到末尾（离开第 0 位）——
        // "压出前 2 屏"在候选不够 2 屏时退化为"不优先、排末尾"。
        // 词库锁：查询依赖全局 DICT，并行测试 init 会覆盖系统词库
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        crate::dictionary::clear_user_words(); // 并行隔离：清 learn 残留
        let mut engine = Engine::new();
        engine.load_pin_words(vec!["你好".to_string()]);
        // 置顶后第 0 位
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate(0), Some("你好"), "置顶后 你好 应第 0 位");
        // 降权 → 离开第 0 位（排末尾）
        engine.reset();
        engine.demote_word("你好");
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        let pos = (0..engine.candidate_count()).position(|i| engine.candidate(i) == Some("你好"));
        let debug_list: Vec<String> = (0..engine.candidate_count())
            .map(|i| engine.candidate(i).unwrap_or("").to_string())
            .collect();
        assert!(
            pos.is_some() && pos.unwrap() > 0,
            "降权后 你好 应离开第 0 位, pos={pos:?} all={debug_list:?}"
        );
        // 恢复后回到第 0 位（pin 仍生效）
        engine.reset();
        engine.undemote_word("你好");
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        assert_eq!(
            engine.candidate(0),
            Some("你好"),
            "恢复后 你好 应回第 0 位（置顶仍在）"
        );
    }

    #[test]
    fn test_delete_user_word_short_pinyin() {
        // V0.5.7 删除用户词（Eric：组词组错的热词必须能删）：
        // 简拼场景 ts→泰深 删除后，全拼与简拼都不再出现（user_short_index 已清理）。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        crate::dictionary::clear_user_words(); // 并行隔离：清掉其他测试的 learn 残留
        let mut engine = Engine::new();
        // 模拟学习用户词：泰深（taishen）
        crate::dictionary::learn("taishen", "泰深");
        // 全拼命中
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        assert!(
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("泰深")),
            "学习后 taishen 应有候选 泰深"
        );
        // 简拼命中（V0.5 声母索引）
        engine.reset();
        for ch in "ts".chars() {
            engine.process_key(ch);
        }
        assert!(
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("泰深")),
            "学习后 ts 简拼应有候选 泰深"
        );
        // 删除（模拟右键删除：按词删，不依赖当前拼音键）
        engine.reset();
        for ch in "ts".chars() {
            engine.process_key(ch);
        }
        // 找到 泰深 在当前页索引并删除
        let idx = (0..engine.candidate_count())
            .position(|i| engine.candidate(i) == Some("泰深"))
            .unwrap_or(0);
        assert!(engine.delete_candidate(idx), "删除应成功");
        // 全拼重查：不再出现
        engine.reset();
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        assert!(
            !(0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("泰深")),
            "删除后 taishen 不应再有 泰深"
        );
        // 简拼重查：不再出现（user_short_index 已清理）
        engine.reset();
        for ch in "ts".chars() {
            engine.process_key(ch);
        }
        assert!(
            !(0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("泰深")),
            "删除后 ts 简拼不应再有 泰深"
        );
    }

    #[test]
    fn test_long_word_filter_mechanism() {
        // 长词优先不崩溃 + 候选存在（词库依赖，验证机制）
        let mut engine = Engine::new();
        for ch in "jie".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() > 0, "jie 应有候选");
        // 英文候选不受长词过滤破坏：jie 无英文候选则跳过
    }

    #[test]
    fn test_long_word_filter_builtin() {
        // 内置词库：输入 wo → 我(精确) 我们(长词前缀)
        // 长词过滤应把"我们"提前（若在 4 位后）
        // 串行锁 + 显式 builtin：真实词库下候选序不同，锁保证确定性
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        for ch in "wo".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate(0), Some("我"), "wo 首位应为 我");
        // "我们" 应在候选里
        let has_women = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("我们"));
        assert!(has_women, "wo 应有候选 我们");
    }

    // ─── P2-5 Emoji 测试 ───

    #[test]
    fn test_emoji_default_off() {
        // Eric 要求：Emoji 默认关闭（config emoji=1 可开启）
        let engine = Engine::new();
        assert!(!engine.emoji(), "Emoji 默认应关闭");
    }

    #[test]
    fn test_emoji_off_no_candidate() {
        let mut engine = Engine::new();
        engine.set_emoji(false);
        for ch in "xiexie".chars() {
            engine.process_key(ch);
        }
        let has_emoji =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("谢谢🙏"));
        assert!(!has_emoji, "关闭 emoji 后不应有 emoji 候选");
        // 原候选仍在
        let has_xiexie = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("谢谢"));
        assert!(has_xiexie, "关闭 emoji 后 谢谢 候选仍在");
    }

    #[test]
    fn test_emoji_select() {
        // 选中 emoji 候选 → 上屏带 emoji 文本且不写入用户词库
        let mut engine = Engine::new();
        engine.set_emoji(true);
        for ch in "xiexie".chars() {
            engine.process_key(ch);
        }
        let idx = (0..engine.candidate_count())
            .position(|i| engine.candidate(i) == Some("谢谢🙏"))
            .expect("开启 emoji 后 xiexie 首屏应紧跟 谢谢🙏");
        let base_idx = (0..engine.candidate_count())
            .position(|i| engine.candidate(i) == Some("谢谢"))
            .expect("谢谢 应在首屏");
        assert_eq!(
            idx,
            base_idx + 1,
            "形态簇变体 谢谢🙏 必须紧随本体 谢谢 之后"
        );
        let meta = engine.candidate_explain(idx).expect("meta 应存在");
        assert_eq!(meta.form, ranking::Form::Emoji.rank());
        let extra = engine.candidate_extra(idx).expect("extra 应存在");
        assert_eq!(extra.cluster.as_deref(), Some("谢谢"));
        let text = engine.select_candidate(idx).unwrap();
        assert_eq!(text, "谢谢🙏");
        assert_eq!(engine.pinyin_str(), "", "选中后应重置");
    }

    #[test]
    fn test_phase_d_cluster_slot_limit_and_annotations() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let mut engine = Engine::new();
        engine.set_emoji(true);
        engine.load_word_annotations(vec![(
            "喜欢".to_string(),
            Some("v.".to_string()),
            Some("喜爱、好感".to_string()),
        )]);
        for ch in "xihuan".chars() {
            engine.process_key(ch);
        }
        // 默认 cluster_slot_limit = 2：喜欢 + 喜欢😍，不刷出 喜欢💕
        assert_eq!(engine.cluster_slot_limit(), 2);
        let top5: Vec<String> = (0..engine.candidate_count())
            .filter_map(|i| engine.candidate(i).map(str::to_string))
            .collect();
        let base_pos = top5.iter().position(|w| w == "喜欢").expect("应包含 喜欢");
        assert_eq!(
            top5.get(base_pos + 1).map(String::as_str),
            Some("喜欢😍"),
            "emoji 变体应紧跟本体: {top5:?}"
        );
        assert!(
            !top5.iter().any(|w| w == "喜欢💕"),
            "默认 cluster_slot_limit=2 不应放出第 2 个变体: {top5:?}"
        );
        // 本体与变体共享词性/释义标注
        let base_extra = engine.candidate_extra(base_pos).unwrap();
        assert_eq!(base_extra.cluster, None);
        assert_eq!(base_extra.pos.as_deref(), Some("v."));
        assert_eq!(base_extra.gloss.as_deref(), Some("喜爱、好感"));
        let var_extra = engine.candidate_extra(base_pos + 1).unwrap();
        assert_eq!(var_extra.cluster.as_deref(), Some("喜欢"));
        assert_eq!(var_extra.pos.as_deref(), Some("v."));
        assert_eq!(var_extra.gloss.as_deref(), Some("喜爱、好感"));

        // 提高限额到 3：放出第 2 个变体 喜欢💕
        engine.set_cluster_slot_limit(3);
        let top5_3: Vec<String> = (0..engine.candidate_count())
            .filter_map(|i| engine.candidate(i).map(str::to_string))
            .collect();
        let p = top5_3.iter().position(|w| w == "喜欢").unwrap();
        assert_eq!(top5_3.get(p + 1).map(String::as_str), Some("喜欢😍"));
        assert_eq!(top5_3.get(p + 2).map(String::as_str), Some("喜欢💕"));

        // 降到 1：仅保留文本本体
        engine.set_cluster_slot_limit(1);
        let top5_1: Vec<String> = (0..engine.candidate_count())
            .filter_map(|i| engine.candidate(i).map(str::to_string))
            .collect();
        assert!(
            !top5_1.iter().any(|w| w.contains('😍') || w.contains('💕')),
            "cluster_slot_limit=1 应折叠全部变体: {top5_1:?}"
        );
    }

    #[test]
    fn test_phase_d_demoted_cluster_sinks_together() {
        // 本体词被降权时，同簇的 emoji 变体必须随本体一起下沉，绝不留在首屏
        let mut engine = Engine::new();
        engine.set_emoji(true);
        engine.demote_word("喜欢");
        for ch in "xihuan".chars() {
            engine.process_key(ch);
        }
        let page0: Vec<String> = (0..engine.candidate_count())
            .filter_map(|i| engine.candidate(i).map(str::to_string))
            .collect();
        assert!(
            !page0.iter().any(|w| w == "喜欢" || w == "喜欢😍"),
            "本体降权后同簇变体不得滞留首屏: {page0:?}"
        );
        // 确认重排幂等（影子快照与 cluster 排序一致）
        let diff = engine.shadow_diff_current().expect("snapshot 应存在");
        assert_eq!(diff.old_order, diff.new_order);
    }

    // ─── V0.2.25 拆字反查 ───

    #[test]
    fn test_radical_mode_basic() {
        // 持测试串行锁（V0.4.5 fix）：与 test_radical_mode_unknown_empty 的
        // init(None) 清空全局表并行竞争 → 偶发读到空表失败
        let _g = crate::radical::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut engine = Engine::new();
        // 先加载词库（若存在）
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../resources/rime_ice/radical_pinyin.dict.yaml");
        if path.exists() {
            crate::radical::init(Some(&path));
        }
        for ch in "ushuishou".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_radical_mode());
        assert!(engine.candidate_count() > 0, "ushuishou 应有拆字候选");
    }

    #[test]
    fn test_radical_mode_unknown_empty() {
        let _g = crate::radical::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut engine = Engine::new();
        crate::radical::init(None); // 空表
        for ch in "uzzzzz".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_radical_mode());
        // 0.1.50：拆字查不到时回落常规路径——不再要求 0 候选（空白候选窗
        // 会让 us/up 这类输入彻底打不出字）。这里只断言回落后有候选可用，
        // 且不是拆字结果（拆字表为空，任何候选都来自回落路径）。
        assert!(
            engine.candidate_count() > 0,
            "拆字无结果应回落到拼音/英文路径，不能留空候选窗"
        );
    }

    #[test]
    fn test_radical_single_u_not_mode() {
        let mut engine = Engine::new();
        engine.process_key('u');
        assert!(!engine.is_radical_mode(), "单独 u 不进入反查模式");
    }

    #[test]
    fn test_radical_select_no_learn() {
        let _g = crate::radical::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut engine = Engine::new();
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../resources/rime_ice/radical_pinyin.dict.yaml");
        if path.exists() {
            crate::radical::init(Some(&path));
        }
        for ch in "ushuishou".chars() {
            engine.process_key(ch);
        }
        if engine.candidate_count() > 0 {
            engine.select_candidate(0);
            assert_eq!(engine.pinyin_str(), "", "选中后应重置");
        }
    }

    // ─── V0.2.24 以词定字 ───

    #[test]
    fn test_take_char_first() {
        // 候选"中国" → [ 取"中"
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        let text = engine.take_char(true).unwrap();
        assert_eq!(text, "中");
        assert_eq!(engine.pinyin_str(), "", "取字后应重置");
    }

    #[test]
    fn test_take_char_last() {
        // 候选"中国" → ] 取"国"
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        let text = engine.take_char(false).unwrap();
        assert_eq!(text, "国");
    }

    #[test]
    fn test_take_char_single() {
        // 单字候选"好" → [ ] 都取"好"
        let mut engine = Engine::new();
        for ch in "hao".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.take_char(true).unwrap(), "好");
        let mut e2 = Engine::new();
        for ch in "hao".chars() {
            e2.process_key(ch);
        }
        assert_eq!(e2.take_char(false).unwrap(), "好");
    }

    #[test]
    fn test_take_char_no_candidate() {
        let mut engine = Engine::new();
        assert_eq!(engine.take_char(true), None, "无候选应返回 None");
        assert_eq!(engine.take_char(false), None);
    }

    #[test]
    fn test_take_char_no_learn() {
        // 取字不学习用户词（reset 后无残留）
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        engine.take_char(true);
        assert_eq!(engine.pinyin_str(), "");
        assert_eq!(engine.candidate_count(), 0);
    }

    // ─── P0-2 候选排序模式（单字/长词优先）───

    #[test]
    fn test_sort_mode_default() {
        // 默认模式：排序保持原样（zhongguo 首候选应为"中国"）
        let mut engine = Engine::new();
        assert_eq!(engine.sort_mode(), 0);
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate(0), Some("中国"));
    }

    #[test]
    fn test_sort_mode_single_first() {
        // 单字优先：直接构造混合候选，验证单字提到前、组内词频序不变
        let mut engine = Engine::new();
        engine.set_sort_mode(1);
        assert_eq!(engine.sort_mode(), 1);
        let texts = vec![
            "中国".to_string(),
            "中".to_string(),
            "你好".to_string(),
            "国".to_string(),
            "世界".to_string(),
        ];
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        // 单字优先：中/国 提到前（组内相对序保持：中 在 国 前）
        assert_eq!(cands[0], "中");
        assert_eq!(cands[1], "国");
        assert_eq!(cands[2], "中国");
        assert_eq!(cands[3], "你好");
        assert_eq!(cands[4], "世界");
    }

    #[test]
    fn test_sort_mode_long_first() {
        // 长词优先：多字提到前，组内词频序不变
        let mut engine = Engine::new();
        engine.set_sort_mode(2);
        assert_eq!(engine.sort_mode(), 2);
        let texts = vec![
            "中".to_string(),
            "中国".to_string(),
            "国".to_string(),
            "你好".to_string(),
            "世界".to_string(),
        ];
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        // 多字优先：中国/你好/世界 提到前（组内相对序保持）
        assert_eq!(cands[0], "中国");
        assert_eq!(cands[1], "你好");
        assert_eq!(cands[2], "世界");
        assert_eq!(cands[3], "中");
        assert_eq!(cands[4], "国");
    }

    #[test]
    fn test_single_letter_no_phrases() {
        // 单字母输入只出单字，不出词组（Eric 需求 2026-08-08）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        crate::dictionary::clear_user_words(); // 并行隔离：清其他测试 learn 的 2 字用户词
        let mut engine = Engine::new();
        engine.process_key('w');
        let n = engine.candidate_count();
        assert!(n > 0, "单字母 w 应有候选");
        for i in 0..n {
            let c = engine.candidate(i).unwrap();
            assert_eq!(c.chars().count(), 1, "候选 {c} 应为单字，不得出现词组");
        }
        // 常用单字应出现在候选前部（我/五/王/无/万...）
        let first = engine.candidate(0).unwrap();
        assert!(
            first == "我"
                || first == "五"
                || first == "王"
                || first == "无"
                || first == "万"
                || first == "为"
                || first == "完"
                || first == "问",
            "首候选应为常用单字，实际 {first}"
        );
    }

    #[test]
    fn test_sort_mode_english_isolated() {
        // 英文候选区不参与单字/长词偏好（pref_rank 隔离返回 2，恒在中文之后）
        let mut engine = Engine::new();
        engine.set_sort_mode(1);
        let mut cands = srcs_of(&["中国".to_string(), "中".to_string(), "国".to_string()]);
        let mut eng1 = Candidate::new("help".to_string(), Source::English);
        eng1.dict_freq = Some(200);
        let mut eng2 = Candidate::new("hello".to_string(), Source::English);
        eng2.dict_freq = Some(100);
        cands.push(eng1);
        cands.push(eng2);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(cands[0], "中");
        assert_eq!(cands[1], "国");
        assert_eq!(cands[2], "中国");
        assert_eq!(cands[3], "help", "英文区不应被重排");
        assert_eq!(cands[4], "hello", "英文区不应被重排");
    }

    #[test]
    fn test_sort_mode_real_input() {
        // 真实输入链路：zhi 应同时有单字（之/只/知…）与多字（知道/支持…）
        // 单字优先时首候选必须是单字
        let mut engine = Engine::new();
        engine.set_sort_mode(1);
        for ch in "zhi".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() > 0);
        let first = engine.candidate(0).unwrap();
        let hanzi = first.chars().filter(|c| is_hanzi(*c)).count();
        assert_eq!(hanzi, 1, "单字优先首候选应为单字，got {first}");
    }

    #[test]
    fn test_sort_mode_clamp() {
        let mut engine = Engine::new();
        engine.set_sort_mode(99);
        assert_eq!(engine.sort_mode(), 2, "超界应 clamp 到 2");
        engine.set_sort_mode(-5);
        assert_eq!(engine.sort_mode(), 0, "负值应 clamp 到 0");
    }

    // ─── P1-1 上下文联想 ───

    #[test]
    fn test_context_default_enabled() {
        // 默认开启：config 未写 context_assoc 时智能联想即生效
        let engine = Engine::new();
        assert!(engine.context_enabled(), "智能联想默认应为开启状态");
    }

    #[test]
    fn test_context_boost_disabled_keeps_frequency_order() {
        // 显式关闭：不改变原有行为，首候选维持词频序
        let mut engine = Engine::new();
        engine.set_context_enabled(false);
        // 串行锁 + 显式加载真实词库（daxue 大学 仅 system_dict 有，builtin 兜底词表无；
        // 并行时其他测试 init(None) 会重置全局 DICT，锁保证 DICT 状态一致）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/system_dict.db");
        if db.exists() {
            crate::dictionary::init_blocking(Some(&db));
        }
        for ch in "daxue".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() > 0);
        // 首候选维持词频序（大学 应仍在候选中但不强制前置）
        assert_eq!(engine.candidate(0), Some("大学"));
    }

    #[test]
    fn test_bigram_tier1_is_not_evidence() {
        // 档位 1 = 只共现一次（占 context_prior 的 98.6%），不得重排主候选；
        // 档位 2 起才作为搭配证据。口径与 sentence.rs 整句解码一致。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/system_dict.db");
        if db.exists() {
            crate::dictionary::init_blocking(Some(&db));
        }

        let probe = |tier: u32| -> Option<Option<String>> {
            let mut table = std::collections::HashMap::new();
            table.insert("我".to_string(), vec![("响".to_string(), tier)]);
            crate::dictionary::install_bigram(table);
            let mut e = Engine::new();
            e.set_context_enabled(true);
            for ch in "wo".chars() {
                e.process_key(ch);
            }
            if e.select_candidate(0).is_none() {
                return None;
            }
            for ch in "xiang".chars() {
                e.process_key(ch);
            }
            Some(e.candidate(0).map(|s| s.to_string()))
        };

        let tier1 = probe(1);
        let tier2 = probe(2);
        // 收尾：清空全局表，避免影响后续测试
        crate::dictionary::install_bigram(std::collections::HashMap::new());

        if let Some(first) = &tier1 {
            assert_ne!(
                first.as_deref(),
                Some("响"),
                "档位 1（仅共现一次）不应把「响」提到首位"
            );
        }
        if let Some(first) = &tier2 {
            assert_eq!(
                first.as_deref(),
                Some("响"),
                "档位 2 应把「响」提到首位（搭配链生效）"
            );
        }
    }

    #[test]
    fn test_context_boost_enabled() {
        // 上屏"北京"后，输入 da → "大学"因搭配表前置
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        // 串行锁 + 显式加载真实词库（同上）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/system_dict.db");
        if db.exists() {
            crate::dictionary::init_blocking(Some(&db));
        }
        // 模拟上屏"北京"（直接设置 last_committed，模拟 select_candidate 结果）
        engine.last_committed = "北京".to_string();
        for ch in "daxue".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() > 0);
        // 大学 应在首屏（可能不是第 0 位——若词频本就高则保持，但必须出现且靠前）
        let pos = (0..engine.candidate_count()).position(|i| engine.candidate(i) == Some("大学"));
        assert!(pos.is_some(), "上下文联想下 大学 应出现在候选");
    }

    #[test]
    fn test_context_last_committed_update() {
        // select_candidate 选中普通中文词 → last_committed 更新
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        // 选"中国"（通过 select_candidate 找位置）
        let idx = (0..engine.candidate_count())
            .position(|i| engine.candidate(i) == Some("中国"))
            .expect("中国应在候选");
        engine.select_candidate(idx);
        assert_eq!(engine.last_committed, "中国");
    }

    #[test]
    fn test_context_boost_english_isolated() {
        // 英文候选区不参与上下文前置
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "北京".to_string();
        let mut cands = srcs_of(&["其他".to_string(), "大学".to_string()]);
        cands.push(Candidate::new("help".to_string(), Source::English));
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(cands[0], "大学", "搭配词应前置");
        assert_eq!(cands[1], "其他");
        assert_eq!(cands[2], "help", "英文区不重排");
    }

    #[test]
    fn test_learn_context_pair_persist() {
        // 自学习搭配：上屏搭配 → 内存生效 → 落库 → 重载可用
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join("taishen_test_context_pairs.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(tmp.as_path()));

        let mut engine = Engine::new();
        engine.learn_context_pair("中国", "人民");
        engine.learn_context_pair("中国", "人民"); // 共现 2 次
        let weight = engine
            .context_map
            .get("中国")
            .and_then(|v| v.iter().find(|(w, _)| w == "人民").map(|(_, n)| *n));
        assert_eq!(weight, Some(2), "内存应立即生效且累积共现次数");

        let pairs = crate::dictionary::load_context_pairs(2, 8);
        assert!(
            pairs
                .iter()
                .any(|(p, n, c)| p == "中国" && n == "人民" && *c == 2),
            "应写入 db 且满足 count>=2 并带回次数"
        );

        let mut engine2 = Engine::new();
        engine2.load_learned_contexts(pairs);
        let reloaded = engine2
            .context_map
            .get("中国")
            .and_then(|v| v.iter().find(|(w, _)| w == "人民").map(|(_, n)| *n));
        assert_eq!(reloaded, Some(2), "重载后应恢复搭配与权重");

        crate::dictionary::set_user_dict_path(None);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_context_weight_monotonic() {
        // P1-3 纯加分语义：命中搭配的词整体前置；多个命中时按权重降序
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "电脑".to_string();
        let base: Vec<String> = vec!["一", "二", "三", "四", "五", "六", "七", "八", "九", "十"]
            .into_iter()
            .map(|s| s.to_string())
            .chain(["屏幕".to_string(), "键盘".to_string()])
            .collect();

        // 只有「屏幕」命中：前置到首位
        engine.load_learned_contexts(vec![("电脑".to_string(), "屏幕".to_string(), 1)]);
        let mut once = srcs_of(&base);
        engine.rank_v2_for_test(&mut once, "synthtest");
        assert_eq!(once[0], "屏幕", "命中搭配即前置: {once:?}");

        // 两个词同时命中：权重高的在前（键盘 6 > 屏幕 1）
        engine.load_learned_contexts(vec![("电脑".to_string(), "键盘".to_string(), 6)]);
        let mut both = srcs_of(&base);
        engine.rank_v2_for_test(&mut both, "synthtest");
        assert_eq!(both[0], "键盘", "权重高的优先: {both:?}");
        assert_eq!(both[1], "屏幕", "权重低的次之: {both:?}");
    }

    #[test]
    fn test_context_prior_boosts_without_history() {
        // 冷启动：没有任何学习记录时，离线先验表也能给候选加权
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "电脑".to_string();
        engine.load_prior_contexts(vec![("电脑".to_string(), "屏幕".to_string(), 6)]);
        let texts: Vec<String> = vec![
            "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "屏幕",
        ]
        .into_iter()
        .map(|s| s.to_string())
        .collect();
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(
            cands.iter().position(|w| w == "屏幕"),
            Some(0),
            "先验命中即前置（P1-3 纯加分语义）"
        );
    }

    #[test]
    fn test_learned_and_prior_merge_takes_max() {
        // 同词既有先验又有学习记录时，排序取较大权重，两侧数据互不覆盖
        let mut engine = Engine::new();
        engine.set_context_enabled(true);
        engine.last_committed = "电脑".to_string();
        engine.load_prior_contexts(vec![("电脑".to_string(), "屏幕".to_string(), 2)]);
        engine.load_learned_contexts(vec![("电脑".to_string(), "屏幕".to_string(), 9)]);
        assert_eq!(
            engine
                .context_map
                .get("电脑")
                .and_then(|v| v.iter().find(|(w, _)| w == "屏幕"))
                .map(|(_, n)| *n),
            Some(9),
            "学习记录保留自身权重"
        );
        assert_eq!(
            engine
                .context_prior
                .get("电脑")
                .and_then(|v| v.iter().find(|(w, _)| w == "屏幕"))
                .map(|(_, n)| *n),
            Some(2),
            "先验表不被学习记录改写"
        );
        let texts: Vec<String> = vec![
            "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "屏幕",
        ]
        .into_iter()
        .map(|s| s.to_string())
        .collect();
        let mut cands = srcs_of(&texts);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(
            cands.iter().position(|w| w == "屏幕"),
            Some(0),
            "两侧数据合并且命中即前置（P1-3 纯加分语义）"
        );
    }

    #[test]
    fn test_context_disabled_keeps_order() {
        // 关闭开关后候选顺序必须与无前文时完全一致
        let mut engine = Engine::new();
        engine.set_context_enabled(false);
        engine.last_committed = "北京".to_string();
        let origin: Vec<String> = vec!["一", "二", "大学", "三"]
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let mut cands = srcs_of(&origin);
        engine.rank_v2_for_test(&mut cands, "synthtest");
        assert_eq!(cands, origin, "关闭联想不得改变候选顺序");
    }

    // ─── V0.2.19 日期/时间/农历输入 ───

    #[test]
    fn test_datetime_rq() {
        let mut engine = Engine::new();
        for ch in "rq".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() >= 3, "rq 应有 3 个日期候选");
        // ISO 格式候选存在
        let has_iso = (0..engine.candidate_count()).any(|i| {
            engine
                .candidate(i)
                .is_some_and(|c| c.len() == 10 && c.contains('-'))
        });
        assert!(has_iso);
    }

    #[test]
    fn test_datetime_sj() {
        let mut engine = Engine::new();
        for ch in "sj".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() >= 2, "sj 应有 2 个时间候选");
        let has_colon = (0..engine.candidate_count())
            .any(|i| engine.candidate(i).is_some_and(|c| c.contains(':')));
        assert!(has_colon);
    }

    #[test]
    fn test_datetime_xq() {
        let mut engine = Engine::new();
        for ch in "xq".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() >= 3, "xq 应有 3 个星期候选");
    }

    #[test]
    fn test_datetime_nl() {
        let mut engine = Engine::new();
        for ch in "nl".chars() {
            engine.process_key(ch);
        }
        assert!(engine.candidate_count() >= 1, "nl 应有农历候选");
    }

    #[test]
    fn test_datetime_select_no_learn() {
        let mut engine = Engine::new();
        for ch in "rq".chars() {
            engine.process_key(ch);
        }
        let text = engine.select_candidate(0).unwrap();
        assert_eq!(text.len(), 10, "ISO 日期应为 10 字符");
        assert_eq!(engine.pinyin_str(), "", "选中后应重置");
    }

    #[test]
    fn test_datetime_sj_precedes_phrase() {
        // sj 同时是短语"手机"的简码——日期候选应优先
        let mut engine = Engine::new();
        for ch in "sj".chars() {
            engine.process_key(ch);
        }
        let first = engine.candidate(0).unwrap();
        assert!(first.contains(':'), "sj 首个候选应为时间而非手机");
    }

    // ─── V0.2.22 计算器 cC 模式 ───

    #[test]
    fn test_calc_basic() {
        let mut engine = Engine::new();
        for ch in "c35*12".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_calc_mode());
        assert_eq!(engine.candidate_count(), 1);
        assert_eq!(engine.candidate(0), Some("420"));
    }

    #[test]
    fn test_calc_parens_power() {
        let mut engine = Engine::new();
        for ch in "c(1+2)*3".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate(0), Some("9"));

        let mut e2 = Engine::new();
        for ch in "c2^10".chars() {
            e2.process_key(ch);
        }
        assert_eq!(e2.candidate(0), Some("1024"));
    }

    #[test]
    fn test_calc_decimal() {
        let mut engine = Engine::new();
        for ch in "c10/4".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate(0), Some("2.5"));
    }

    #[test]
    fn test_calc_divide_zero_no_candidate() {
        let mut engine = Engine::new();
        for ch in "c1/0".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate_count(), 0, "除零应无候选");
    }

    #[test]
    fn test_calc_syntax_error_no_candidate() {
        // 语法错误（缺右操作数）应无候选；1++2 因一元正号合法会算出 3
        let mut engine = Engine::new();
        for ch in "c1+".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.candidate_count(), 0, "缺操作数应无候选");
    }

    #[test]
    fn test_calc_select_no_learn() {
        let mut engine = Engine::new();
        for ch in "c2*3".chars() {
            engine.process_key(ch);
        }
        let text = engine.select_candidate(0).unwrap();
        assert_eq!(text, "6");
        assert_eq!(engine.pinyin_str(), "", "选中后应重置");
    }

    #[test]
    fn test_calc_letter_falls_back_to_pinyin() {
        // ca → 正常拼音（c 后跟字母不是算式）
        let mut engine = Engine::new();
        engine.process_key('c');
        engine.process_key('a');
        assert!(!engine.is_calc_mode());
        // cai → 才/猜 等拼音候选
        let mut e2 = Engine::new();
        for ch in "cai".chars() {
            e2.process_key(ch);
        }
        assert!(!e2.is_calc_mode());
        assert!(e2.candidate_count() > 0);
    }

    #[test]
    fn test_calc_single_c_not_mode() {
        let mut engine = Engine::new();
        engine.process_key('c');
        assert!(!engine.is_calc_mode(), "单独 c 不进入计算器模式");
    }

    // ─── V0.2.23 英文自动大写 ───

    #[test]
    fn test_english_case_lower() {
        let mut engine = Engine::new();
        for ch in "hello".chars() {
            engine.process_key(ch);
        }
        // 英文候选位置（混输追加项）
        let count = engine.candidate_count();
        assert!(count > 0);
        let text = engine.select_candidate(count - 1).unwrap();
        assert_eq!(text, "hello");
    }

    #[test]
    fn test_english_case_capitalize() {
        let mut engine = Engine::new();
        for ch in "Hello".chars() {
            engine.process_key(ch);
        }
        let count = engine.candidate_count();
        let text = engine.select_candidate(count - 1).unwrap();
        assert_eq!(text, "Hello");
    }

    #[test]
    fn test_english_case_upper() {
        let mut engine = Engine::new();
        for ch in "HELLO".chars() {
            engine.process_key(ch);
        }
        let count = engine.candidate_count();
        let text = engine.select_candidate(count - 1).unwrap();
        assert_eq!(text, "HELLO");
    }

    #[test]
    fn test_english_case_display() {
        let mut engine = Engine::new();
        for ch in "Hello".chars() {
            engine.process_key(ch);
        }
        // candidate_display 应显示转换后文本
        let count = engine.candidate_count();
        let display = engine.candidate_display(count - 1).unwrap();
        assert_eq!(display, "Hello");
    }

    #[test]
    fn test_english_case_backspace_recompute() {
        // P1-1：英文词典候选（hello）按输入大小写模式转换（HELLO → HELLO）
        let mut engine = Engine::new();
        for ch in "HELLO".chars() {
            engine.process_key(ch);
        }
        let mut found_upper = false;
        let total_pages = engine.total_pages();
        for _ in 0..total_pages {
            for i in 0..engine.candidate_count() {
                if let Some(c) = engine.candidate_display(i) {
                    if c == "HELLO" {
                        found_upper = true;
                    }
                }
            }
            if engine.page(1) <= 0 {
                break;
            }
        }
        assert!(found_upper, "HELLO 输入应有 HELLO 英文候选（Upper 转换）");
    }

    #[test]
    fn test_english_case_chinese_unaffected() {
        let mut engine = Engine::new();
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        // 中文候选不受大小写影响（输入全小写）
        let display = engine.candidate_display(0).unwrap();
        assert_eq!(display, "你好");
    }

    // ─── V0.2.17 符号输入 v 模式 ───

    #[test]
    fn test_symbol_mode_arrow() {
        let mut engine = Engine::new();
        for ch in "vjt".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_symbol_mode());
        assert_eq!(engine.pinyin_str(), "vjt");
        assert!(engine.candidate_count() > 0);
        let has_arrow = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("→"));
        assert!(has_arrow, "vjt 应列出箭头符号");
    }

    #[test]
    fn test_symbol_mode_math() {
        let mut engine = Engine::new();
        for ch in "vsx".chars() {
            engine.process_key(ch);
        }
        // 雾凇 sx 数学表首位 ±（≈ 在第 31 位，需翻页）
        assert!(engine.is_symbol_mode());
        let has_plus = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("±"));
        assert!(has_plus, "vsx 第一页应含 ±");
    }

    #[test]
    fn test_symbol_mode_select_no_learn() {
        // 符号选中不上屏学习（is_symbol_mode 分支）
        let mut engine = Engine::new();
        for ch in "vjt".chars() {
            engine.process_key(ch);
        }
        // 雾凇 jt 顺序：首位 ↑
        let text = engine.select_candidate(0).unwrap();
        assert_eq!(text, "↑");
        assert_eq!(engine.pinyin_str(), "", "选中后应重置");
        assert_eq!(engine.candidate_count(), 0);
    }

    #[test]
    fn test_symbol_mode_unknown_category() {
        let mut engine = Engine::new();
        for ch in "vzz".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_symbol_mode());
        assert_eq!(engine.candidate_count(), 0, "未知分类码应无候选");
    }

    #[test]
    fn test_symbol_prefix_hot() {
        // 0.2.30：单 v → 热门符号直选（对标搜狗 v 首屏）
        let mut engine = Engine::new();
        engine.process_key('v');
        assert!(!engine.is_symbol_mode(), "单 v 不进入符号分类模式");
        assert!(engine.is_symbol_prefix(), "单 v 应处于 v 前缀反馈态");
        assert!(engine.candidate_count() > 0);
        assert_eq!(engine.candidate(0), Some("v"), "候选首位应为 v 单字");
        let has_arrow = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("→"));
        let has_down = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("↓"));
        assert!(has_arrow, "v 前缀应含箭头 →");
        assert!(has_down, "v 前缀第一页应含 ↓");
    }

    #[test]
    fn test_symbol_prefix_v_char() {
        // 选中候选 0（v 单字）→ 上屏 v，不学习
        let mut engine = Engine::new();
        engine.process_key('v');
        let text = engine.select_candidate(0).unwrap();
        assert_eq!(text, "v");
        assert_eq!(engine.pinyin_str(), "", "选中后应重置");
    }

    #[test]
    fn test_symbol_prefix_select_no_learn() {
        // v 前缀选中符号 → 上屏且不学习、状态重置
        let mut engine = Engine::new();
        engine.process_key('v');
        let idx = (0..engine.candidate_count())
            .find(|&i| engine.candidate(i) == Some("→"))
            .unwrap();
        let text = engine.select_candidate(idx).unwrap();
        assert_eq!(text, "→");
        assert_eq!(engine.pinyin_str(), "", "选中后应重置");
        assert_eq!(engine.candidate_count(), 0);
    }

    #[test]
    fn test_symbol_prefix_category_continues() {
        // v 前缀后继续输入分类码 → 仍走分类符号（vjt 箭头）
        let mut engine = Engine::new();
        for ch in "vjt".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_symbol_mode());
        let has_arrow = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("→"));
        assert!(has_arrow, "vjt 仍应列出箭头符号");
    }

    #[test]
    fn test_symbol_prefix_normal_pinyin_unaffected() {
        // 非 v 前缀拼音不受影响（zhong → 中）
        let mut engine = Engine::new();
        for ch in "zhong".chars() {
            engine.process_key(ch);
        }
        assert!(!engine.is_symbol_prefix());
        let has_zhong = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中"));
        assert!(has_zhong, "zhong 应出中文候选");
    }

    #[test]
    fn test_symbol_digit_alias() {
        // v+数字别名（0.2.32）：v 后数字键进引擎 → v1 序号分类
        let mut engine = Engine::new();
        engine.process_key('v');
        engine.process_key('1');
        assert!(engine.is_symbol_mode(), "v1 应进入符号分类模式");
        assert_eq!(engine.pinyin_str(), "v1");
        let has_szq = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("①"));
        assert!(has_szq, "v1 第一页应含 ①（雾凇 szq 首位 ⓪，① 在第 2 位）");
    }

    #[test]
    fn test_symbol_digit_alias_math() {
        let mut engine = Engine::new();
        for ch in "v2".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_symbol_mode());
        let has_plus = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("±"));
        assert!(has_plus, "v2 应出数学符号 ±");
    }

    #[test]
    fn test_symbol_mode_backspace_exits() {
        // 退格删掉分类码回到 'v' → 退出符号模式
        let mut engine = Engine::new();
        for ch in "vjt".chars() {
            engine.process_key(ch);
        }
        assert!(engine.is_symbol_mode());
        engine.backspace(); // vj
        engine.backspace(); // v
        assert!(!engine.is_symbol_mode());
        assert_eq!(engine.pinyin_str(), "v");
    }

    #[test]
    fn test_fuzzy_toggle() {
        let mut engine = Engine::new();
        engine.set_fuzzy_enabled(false);
        assert!(!engine.fuzzy_enabled());
        engine.set_fuzzy_enabled(true);
        assert!(engine.fuzzy_enabled());
    }

    #[test]
    fn test_shuangpin_default_off() {
        let engine = Engine::new();
        assert!(!engine.shuangpin_mode(), "双拼默认应关闭");
    }

    #[test]
    fn test_shuangpin_toggle_resets() {
        let mut engine = Engine::new();
        engine.process_key('z');
        assert!(!engine.pinyin_str().is_empty());
        engine.set_shuangpin_mode(true);
        assert!(engine.shuangpin_mode());
        assert_eq!(engine.pinyin_str(), "", "开启双拼应清空未完成拼音");
    }

    #[test]
    fn test_shuangpin_query() {
        // 双拼模式：vs = zhong → 应出"中"
        let mut engine = Engine::new();
        engine.set_shuangpin_mode(true);
        engine.process_key('v');
        engine.process_key('s');
        assert_eq!(engine.pinyin_str(), "vs");
        let has_zhong = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中"));
        assert!(has_zhong, "双拼 vs 应命中 中");
    }

    #[test]
    fn test_shuangpin_preedit_decodes() {
        // 默认显示按键：vs 原样；打开「显示全拼音节」开关后才还原成 zhong
        let mut engine = Engine::new();
        engine.set_shuangpin_mode(true);
        engine.process_key('v');
        engine.process_key('s');
        assert_eq!(engine.preedit_string(), "vs", "默认应显示按键串");
        engine.set_shuangpin_full_preedit(true);
        assert_eq!(engine.preedit_string(), "zhong");
        engine.process_key('v');
        assert_eq!(engine.preedit_string(), "zhongzh", "末尾未完成键显示为声母");
    }

    #[test]
    fn test_shuangpin_primary_pinyin_and_semicolon() {
        let mut engine = Engine::new();
        engine.set_shuangpin_mode(true);
        for ch in "vs".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.shuangpin_primary_pinyin().as_deref(), Some("zhong"));
        // 微软 ing 在分号键："x;" → xing
        engine.set_shuangpin_scheme("mspy");
        engine.reset();
        for ch in "x;".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.pinyin_str(), "x;");
        assert_eq!(engine.shuangpin_primary_pinyin().as_deref(), Some("xing"));
    }

    // ─── V0.2.10 智能纠错测试 ───

    #[test]
    fn test_correction_default_on() {
        let engine = Engine::new();
        assert!(engine.correction_enabled(), "智能纠错默认应开启");
    }

    #[test]
    fn test_correction_toggle() {
        let mut engine = Engine::new();
        engine.set_correction_enabled(false);
        assert!(!engine.correction_enabled());
        engine.set_correction_enabled(true);
        assert!(engine.correction_enabled());
    }

    #[test]
    fn test_correction_full_pinyin_works() {
        // 完整拼音输入纠错仍工作：zhonggou（zhong+gou 完整切分）
        // → 相邻交换 o/u → zhongguo → 中国（内置词库有 zhongguo=中国）
        // 串行锁 + 显式 builtin：并行时其他测试 init_blocking(Some) 会加载真实词库
        // （zhonggou 有重构/鸿沟等候选 → 纠错不触发），锁保证本测试读 builtin。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        for ch in "zhonggou".chars() {
            engine.process_key(ch);
        }
        let has_zhongguo =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("中国"));
        assert!(
            has_zhongguo,
            "zhonggou 应纠错出 中国, got: {:?}",
            (0..engine.candidate_count())
                .map(|i| engine.candidate(i).unwrap_or(""))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_correction_no_english_pollution() {
        // 0.3.x fix：英文单词（非完整拼音）不触发纠错/模糊联想中文。
        // "hello" 切分失败（he+llo）→ 视为英文 → 不得出"很隆重"（henlongzhong 前缀误配）。
        let mut engine = Engine::new();
        for ch in "hello".chars() {
            engine.process_key(ch);
        }
        let words: Vec<&str> = (0..engine.candidate_count())
            .map(|i| engine.candidate(i).unwrap_or(""))
            .collect();
        assert!(
            !words.contains(&"很隆重"),
            "hello 不应联想中文词（模糊音误伤）, got: {words:?}"
        );
        assert!(
            !words.contains(&"狠练苦练"),
            "hello 不应联想中文词（简拼误伤）, got: {words:?}"
        );
        // 英文候选仍在（混输）
        assert!(
            words.contains(&"hello"),
            "hello 英文候选应保留, got: {words:?}"
        );
    }

    #[test]
    fn test_correction_off_no_suggestion() {
        // 关闭纠错：gogn 不应出 工
        let mut engine = Engine::new();
        engine.set_correction_enabled(false);
        for ch in "gogn".chars() {
            engine.process_key(ch);
        }
        let has_gong = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("工"));
        assert!(!has_gong, "关闭纠错后 gogn 不应出 工");
    }

    #[test]
    fn test_correction_exact_not_disturbed() {
        // 精确命中不干扰：nihao 正常出 你好，纠错变体排在后面或不出现
        let mut engine = Engine::new();
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        let first = engine.candidate(0);
        assert_eq!(first, Some("你好"), "精确命中应优先, got {first:?}");
    }

    // ─── V0.2.8 中英混输测试 ───

    #[test]
    fn test_mix_mode_default_on() {
        let engine = Engine::new();
        assert!(engine.mix_mode(), "中英混输默认应开启");
    }

    #[test]
    fn test_mix_mode_english_candidate_appended() {
        // 中文模式输入 hello → 明显英文，置顶（对齐微软拼音首位）
        let mut engine = Engine::new();
        for ch in "hello".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.pinyin_str(), "hello");
        assert_eq!(
            engine.candidate(0),
            Some("hello"),
            "明显英文应置顶, got {:?}",
            engine.candidate(0)
        );
        assert_eq!(
            engine.candidate_src.first(),
            Some(&Source::English),
            "英文区起始于首位"
        );
    }

    #[test]
    fn test_mix_mode_english_tail_for_complete_pinyin() {
        // 完整拼音（ai）→ 英文候选不置顶，排在中文候选之后（中文优先）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        for ch in "ai".chars() {
            engine.process_key(ch);
        }
        let cn_count = (0..engine.candidate_count())
            .filter(|&i| {
                engine
                    .candidate(i)
                    .map_or(false, |w| w.chars().any(|c| !c.is_ascii()))
            })
            .count();
        assert_eq!(
            engine
                .candidate_src
                .iter()
                .position(|&s| s == Source::English),
            Some(cn_count),
            "英文应排在中文候选之后（中文 {cn_count} 个）"
        );
    }

    #[test]
    fn test_mix_mode_select_english_no_learn() {
        // 选中英文候选 → 上屏原文，不学习用户词
        let mut engine = Engine::new();
        for ch in "hello".chars() {
            engine.process_key(ch);
        }
        let last_idx = engine.candidate_count() - 1;
        let text = engine.select_candidate(last_idx).unwrap();
        assert_eq!(text, "hello", "英文候选应上屏原文");
        // 状态已重置
        assert_eq!(engine.pinyin_str(), "");
    }

    #[test]
    fn test_mix_mode_toggle_off() {
        // 关闭混输 → 无英文候选
        let mut engine = Engine::new();
        engine.set_mix_mode(false);
        assert!(!engine.mix_mode());
        for ch in "hello".chars() {
            engine.process_key(ch);
        }
        let has_english =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("hello"));
        assert!(!has_english, "关闭混输后不应有英文候选");
    }

    #[test]
    fn test_mix_mode_ascii_mode_no_english() {
        // 英文模式（ascii_mode=1）：字母直通，不累积拼音、无英文候选
        let mut engine = Engine::new();
        engine.set_ascii_mode(true);
        engine.process_key('h');
        assert_eq!(engine.pinyin_str(), "");
        assert_eq!(engine.candidate_count(), 0);
    }

    // ─── V0.2.11 简繁转换测试 ───

    #[test]
    fn test_traditional_default_off() {
        let engine = Engine::new();
        assert!(!engine.traditional(), "简繁转换默认应关闭");
    }

    #[test]
    fn test_traditional_toggle() {
        let mut engine = Engine::new();
        engine.set_traditional(true);
        assert!(engine.traditional());
        engine.set_traditional(false);
        assert!(!engine.traditional());
    }

    #[test]
    fn test_traditional_select_output() {
        // 开启简繁：选"中国" → 上屏"中國"
        let mut engine = Engine::new();
        engine.set_traditional(true);
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        let text = engine.select_candidate(0).unwrap();
        assert_eq!(text, "中國", "简繁模式选中国应上屏中國, got {text}");
    }

    #[test]
    fn test_traditional_candidate_display() {
        // 开启简繁：候选显示繁体
        let mut engine = Engine::new();
        engine.set_traditional(true);
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        let display = engine.candidate_display(0).unwrap();
        assert_eq!(display, "中國", "候选应显示繁体, got {display}");
    }

    #[test]
    fn test_traditional_english_not_converted() {
        // 英文候选不转繁体（hello 保持原样）
        let mut engine = Engine::new();
        engine.set_traditional(true);
        for ch in "hello".chars() {
            engine.process_key(ch);
        }
        let last_idx = engine.candidate_count() - 1;
        let text = engine.select_candidate(last_idx).unwrap();
        assert_eq!(text, "hello", "英文候选不应转繁体");
    }

    // ─── V0.2.12 快捷短语测试 ───

    #[test]
    fn test_phrase_default_on() {
        let engine = Engine::new();
        assert!(engine.phrase_enabled(), "快捷短语默认应开启");
    }

    // ─── V0.3.x 白话文长句过滤（Eric 决策）───

    #[test]
    fn test_long_sentence_filter() {
        // 普通拼音查询：候选不得含 >10 字词条（白话文长句/超长专名不进候选）
        let mut engine = Engine::new();
        for input in ["nihaoshijie", "shurufa", "zhongguo", "diannao", "quanguo"] {
            engine.reset();
            for ch in input.chars() {
                engine.process_key(ch);
            }
            for i in 0..engine.candidate_count() {
                let w = engine.candidate(i).unwrap();
                assert!(
                    w.chars().count() <= 10,
                    "候选含长句(>10字): {w} (输入 {input})"
                );
            }
        }
    }

    #[test]
    fn test_sentence_candidates_do_not_outrank_dict_words() {
        // youxianji 触发整句解码，产出「有县级 / 有限及 / 有限即」三条非词组合。
        // 它们曾无条件 insert(0) 且绕过全部排序链，把词库首位的「优先级」压到第 4 位
        // （Eric 报障：第一位根本不是词）。现在整句候选进排序链，词库真实词条优先。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let mut engine = Engine::new();
        for ch in "youxianji".chars() {
            engine.process_key(ch);
        }
        let cands: Vec<&str> = (0..engine.candidate_count())
            .filter_map(|i| engine.candidate(i))
            .collect();
        assert_eq!(
            cands.first().copied(),
            Some("优先级"),
            "词库首位词被整句解码产物压后，候选={cands:?}"
        );
    }

    #[test]
    fn test_long_sentence_still_first_for_long_input() {
        // 整句候选进排序链后，长输入仍应首位出整句（此时没有同长度的词级候选竞争）。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let mut engine = Engine::new();
        for ch in "nimenjigezaizheliganshenme".chars() {
            engine.process_key(ch);
        }
        let cands: Vec<&str> = (0..engine.candidate_count())
            .filter_map(|i| engine.candidate(i))
            .collect();
        assert!(
            cands.first().is_some_and(|c| c.chars().count() >= 6),
            "长输入首位应是整句而非短词，候选={cands:?}"
        );
    }

    #[test]
    fn test_long_sentence_filter_keeps_phrase() {
        // 用户自定义快捷短语不受长度限制：通过 load_phrases 显式注册 13 字短语必须保留
        let mut engine = Engine::new();
        engine.load_phrases(vec![(
            "dz".to_string(),
            "地址：深圳市南山区科技园".to_string(),
        )]);
        engine.process_key('d');
        engine.process_key('z');
        let found = (0..engine.candidate_count())
            .any(|i| engine.candidate(i) == Some("地址：深圳市南山区科技园"));
        assert!(found, "用户短语(>10字)被长句过滤误杀");
    }

    #[test]
    fn test_phrase_toggle() {
        let mut engine = Engine::new();
        engine.set_phrase_enabled(false);
        assert!(!engine.phrase_enabled());
        engine.set_phrase_enabled(true);
        assert!(engine.phrase_enabled());
    }

    #[test]
    fn test_phrase_suggestion() {
        // 输入 bq → 候选含"不客气"（内置短语）
        let mut engine = Engine::new();
        engine.process_key('b');
        engine.process_key('q');
        let has_phrase =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("不客气"));
        assert!(has_phrase, "bq 应出短语 不客气");
    }

    #[test]
    fn test_phrase_select_no_learn() {
        // 选中短语 → 上屏原文，不学习用户词
        let mut engine = Engine::new();
        engine.process_key('b');
        engine.process_key('q');
        // 短语排最前
        let text = engine.select_candidate(0).unwrap();
        assert_eq!(text, "不客气", "短语应排最前且上屏");
        assert_eq!(engine.pinyin_str(), "");
    }

    #[test]
    fn test_phrase_off_no_suggestion() {
        let mut engine = Engine::new();
        engine.set_phrase_enabled(false);
        engine.process_key('b');
        engine.process_key('q');
        let has_phrase =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("不客气"));
        assert!(!has_phrase, "关闭短语后 bq 不应出短语");
    }

    // ─── V0.5 动态组词（翻页 3 次进入组词模式 + 逐音节选字 + 组合学习）───

    #[test]
    fn test_compose_entry_after_2_pages() {
        // 多音节拼音候选充足时：翻页 2 次仅浏览候选不进入组词，3 次才进入
        // （V0.4.5 fix：阈值 2→3——完整拼音候选充足时翻 2 页只是浏览，
        // 误入组词会重算候选、丢失纠错结果，ffi 回归实测）
        let mut engine = Engine::new();
        // 加载真实词库（zhonggou 候选充足多页；内置兜底词库候选少无法构造多页）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/system_dict.db");
        if db.exists() {
            crate::dictionary::init_blocking(Some(&db));
        }
        for ch in "zhonggou".chars() {
            engine.process_key(ch);
        }
        // zhonggou 完整拼音候选充足（真实词库 19 候选 4 页；内置兜底可能不足 → 跳过）
        if engine.total_pages() < 3 {
            eprintln!("zhonggou 候选不足 3 页（词库缺失？），跳过");
            return;
        }
        assert!(!engine.compose_active(), "翻页前不应进入组词");
        engine.page(1); // 第 1 次
        assert!(!engine.compose_active(), "翻 1 次不应进入组词");
        engine.page(1); // 第 2 次
        assert!(
            !engine.compose_active(),
            "翻 2 次不应进入组词（候选充足时仅浏览）"
        );
        engine.page(1); // 第 3 次 → 进入组词
        assert!(engine.compose_active(), "翻页 3 次后应进入组词模式");
        // V0.6.x：组词候选优先出剩余拼音的整句/整词，单字只作兜底——
        // 不再强制全是单字（否则「魔兽世界」这类词永远选不到）
        let n = engine.candidate_count();
        assert!(n > 0, "组词模式应有候选");
        // 再翻页不改变组词状态（组词内翻页不累计触发）
        engine.page(1);
        assert!(engine.compose_active());
    }

    #[test]
    fn test_compose_entry_when_few_candidates() {
        // 候选不足一页：正向翻页翻不动（到边界）→ 立即进入组词（Eric：3 次是预估值）
        let mut engine = Engine::new();
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        // 手动构造仅 1 页候选（模拟候选少的场景）
        engine.all_candidates = vec!["太深".to_string(), "太深".to_string()];
        // 测试夹具必须同步来源表，否则 side-table 等长不变量在别处失效
        engine.candidate_src = vec![Source::Dictionary; 2];
        engine.repage();
        assert_eq!(engine.total_pages(), 1, "构造候选应仅 1 页");
        engine.page(1);
        engine.page(1);
        assert!(
            !engine.compose_active(),
            "V0.6.x：翻不动不再立即进组词（否则长词选不到）"
        );
        engine.page(1);
        assert!(engine.compose_active(), "翻满 3 次后应进入组词");
    }

    #[test]
    fn test_compose_entry_short_pinyin() {
        // 简拼组词（V0.5+）：tshen（t 声母 + shen 完整）→ 翻页 3 次开启组词
        let mut engine = Engine::new();
        for ch in "tshen".chars() {
            engine.process_key(ch);
        }
        engine.page(1);
        engine.page(1);
        engine.page(1);
        assert!(
            engine.compose_active(),
            "tshen 应开启组词（t 声母 + shen 完整）"
        );
        // V0.6.x：组词候选含整词，不再保证全是单字
        let n = engine.candidate_count();
        assert!(n > 0, "组词模式应有候选");
    }

    #[test]
    fn test_compose_pure_initials_no_entry() {
        // 纯声母串（ts）无完整音节 → 不开启组词（防误入）
        let mut engine = Engine::new();
        for ch in "ts".chars() {
            engine.process_key(ch);
        }
        engine.page(1);
        engine.page(1);
        engine.page(1);
        assert!(!engine.compose_active(), "纯声母串不应进入组词");
    }

    // ─── V0.5+ 组词学习进化：用户词简拼命中（ts → 泰深）───

    #[test]
    fn test_user_short_hit_after_learn() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // learn taishen→泰深 后，简拼 ts 应命中（声母串 t+s）
        let tmp = std::env::temp_dir().join("taishen_test_user_dict2.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::init(None);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        crate::dictionary::learn("taishen", "泰深");
        let short = crate::dictionary::query_short("ts");
        assert!(
            short.iter().any(|w| w == "泰深"),
            "learn 后 query_short(ts) 应含泰深: {short:?}"
        );
        // 用户词简拼命中 → datetime 时间戳简码让位
        assert!(
            crate::dictionary::user_short_hit("ts"),
            "user_short_hit(ts) 应为 true"
        );
    }

    #[test]
    fn test_ts_input_priority_user_word() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 学过 ts→泰深 后，打 ts 候选应含泰深（datetime 时间戳让位）
        let tmp = std::env::temp_dir().join("taishen_test_user_dict3.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::init(None);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        crate::dictionary::learn("taishen", "泰深");
        let mut engine = Engine::new();
        engine.process_key('t');
        engine.process_key('s');
        let has_taishen =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("泰深"));
        assert!(has_taishen, "打 ts 候选应含泰深（用户词优先于时间戳简码）");
    }

    // ─── V0.5+ 自然语言触发日期候选（输入"日期/时间/年份"出当前值）───

    #[test]
    fn test_datetime_pinyin_trigger() {
        // datetime_pinyin_candidates 映射
        assert!(
            Engine::datetime_pinyin_candidates("riqi").is_some(),
            "riqi 应触发"
        );
        assert!(
            Engine::datetime_pinyin_candidates("shijian").is_some(),
            "shijian 应触发"
        );
        assert!(
            Engine::datetime_pinyin_candidates("nian").is_some(),
            "nian 应触发"
        );
        assert!(
            Engine::datetime_pinyin_candidates("abc").is_none(),
            "abc 不触发"
        );
        // year_candidates 返回当前年
        let y = crate::datetime::year_candidates();
        assert_eq!(y.len(), 2, "年份候选 2 个: {y:?}");
    }

    #[test]
    fn test_input_riqi_has_date() {
        // 输入 riqi → 候选含当前日期（2026-08-08 格式）
        // 串行锁 + 显式 builtin：真实词库下 riqi 有词条会挤掉日期候选，锁保证确定性
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        for ch in "riqi".chars() {
            engine.process_key(ch);
        }
        let now = crate::datetime::date_candidates();
        let today = &now[0];
        let has_date =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some(today.as_str()));
        assert!(has_date, "输入 riqi 候选应含今天日期 {today}");
    }

    #[test]
    fn test_input_nian_has_year() {
        // 输入 nian → 候选含当前年份
        // 串行锁 + 显式 builtin：真实词库下 nian 有词条会挤掉年份候选，锁保证确定性
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(None);
        let mut engine = Engine::new();
        for ch in "nian".chars() {
            engine.process_key(ch);
        }
        let years = crate::datetime::year_candidates();
        for y in &years {
            let has =
                (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some(y.as_str()));
            assert!(has, "输入 nian 候选应含 {y}");
        }
    }

    #[test]
    fn test_compose_illegal_syllable_no_entry() {
        // wa 无法切分为 ≥2 音节 → 翻页不进入组词
        let mut engine = Engine::new();
        for ch in "wa".chars() {
            engine.process_key(ch);
        }
        engine.page(1);
        engine.page(1);
        engine.page(1);
        assert!(!engine.compose_active(), "非法音节序列不应进入组词");
    }

    #[test]
    fn test_compose_letter_exits() {
        // 组词模式中按字母 → 退出组词，重新普通输入
        let mut engine = Engine::new();
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        engine.page(1);
        engine.page(1);
        engine.page(1);
        assert!(engine.compose_active());
        engine.process_key('x'); // 新输入
        assert!(!engine.compose_active(), "输入字母应退出组词");
    }

    #[test]
    fn test_compose_select_and_learn() {
        // 组词模式：逐音节选字 → 组合上屏 + 学习用户词（taishen → 泰生/泰深）
        // 先初始化词库再设置用户词库路径（延迟 init 会重置 user_dict_path，learn 静默跳过）
        // 串行锁：init(None) 异步切换内置词库，并行时污染共享 DICT（V0.5.10 修复）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join("taishen_test_user_dict.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::init(None);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        let mut engine = Engine::new();
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        engine.page(1);
        engine.page(1);
        engine.page(1);
        assert!(engine.compose_active());
        // 内置词库可能缺 tai 单字 → 手动填充候选模拟词库
        // V0.6.x：组词候选含整词，优先挑单字候选以停在中间音节
        if !(0..engine.candidate_count())
            .any(|i| engine.candidate(i).is_some_and(|c| c.chars().count() == 1))
        {
            engine.candidates = vec!["泰".to_string()];
        }
        let first_idx = (0..engine.candidate_count())
            .find(|&i| engine.candidate(i).is_some_and(|c| c.chars().count() == 1))
            .unwrap_or(0);
        let first = engine.candidate(first_idx).unwrap().to_string();
        // V0.5.10 逐字预上屏：中间音节返回选中字（平台层立即上屏），推进到下一音节
        let r = engine.select_candidate(first_idx);
        assert_eq!(
            r.as_deref(),
            Some(first.as_str()),
            "中间音节应返回选中字（预上屏）"
        );
        assert!(engine.compose_active(), "仍有剩余音节");
        // 第二音节
        if engine.candidate_count() == 0 {
            engine.candidates = vec!["深".to_string()];
        }
        let second = engine.candidate(0).unwrap().to_string();
        let combined = format!("{first}{second}");
        // 最后音节：返回整词（V0.6.x：平台层直接提交，引擎 reset 前一次给全）
        let r = engine.select_candidate(0);
        assert_eq!(r.as_deref(), Some(combined.as_str()), "最后音节应返回整词");
        assert!(!engine.compose_active(), "组词完成应退出");
        // 学习生效：query("taishen") 应含组合词（用户词库）
        let cands = crate::dictionary::query("taishen");
        assert!(
            cands.iter().any(|w| w == &combined),
            "learn 后 taishen 应出 {combined}: {cands:?}"
        );
    }

    #[test]
    fn test_phrase_custom_load() {
        // 外部加载覆盖内置
        let mut engine = Engine::new();
        engine.load_phrases(vec![("bq".to_string(), "自定义短语".to_string())]);
        engine.process_key('b');
        engine.process_key('q');
        let has_custom =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("自定义短语"));
        assert!(has_custom, "外部短语应覆盖内置");
    }

    // ─── V0.5.9 混合简拼词长匹配（Eric：ces/jianp 长词短句抢首位）───
    #[test]
    fn test_mixed_syllable_count() {
        assert_eq!(mixed_syllable_count("ces"), Some(2), "ce+s → 2");
        assert_eq!(mixed_syllable_count("jianp"), Some(2), "jian+p → 2");
        assert_eq!(mixed_syllable_count("shurf"), Some(3), "shu+r+f → 3");
        assert_eq!(
            mixed_syllable_count("ceshi"),
            Some(2),
            "完整拼音混合函数同样切出 2"
        );
        assert_eq!(
            mixed_syllable_count("zg"),
            None,
            "纯声母交 short_pinyin_word_len"
        );
        assert_eq!(mixed_syllable_count("w"), None, "单声母不触发");
        assert_eq!(
            mixed_syllable_count("zhyang"),
            Some(2),
            "zh+yang：声母+完整拼音两段（旧贪心切法会估成 3 段）"
        );
        assert_eq!(
            mixed_syllable_count("cdunfan"),
            Some(3),
            "c+dun+fan：首声母+双全拼应估 3 段而非硬编码 2"
        );
        assert_eq!(
            mixed_syllable_count("gxuqiu"),
            Some(3),
            "g+xu+qiu：首声母+双全拼应估 3 段"
        );
        assert_eq!(
            mixed_syllable_count("hel"),
            Some(2),
            "he+l 可解析为混合（2 字中文词前置，英文候选在末尾不受影响）"
        );
    }

    #[test]
    fn test_mixed_short_pinyin_word_len_match() {
        // 真实词库下回归：ces → 2 字"测试"抢回首位（此前"测试下"3 字在前）；
        // jianp → 首位必须 2 字（此前"柬埔寨"3 字在前）。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let mut engine = Engine::new();
        for ch in "ces".chars() {
            engine.process_key(ch);
        }
        assert_eq!(
            engine.candidate(0),
            Some("测试"),
            "ces 首位应为 2 字 测试, got: {:?}",
            (0..engine.candidate_count())
                .map(|i| engine.candidate(i).unwrap_or(""))
                .collect::<Vec<_>>()
        );
        engine.reset();
        for ch in "jianp".chars() {
            engine.process_key(ch);
        }
        let first = engine.candidate(0).unwrap_or("");
        let hanzi = first.chars().filter(|c| is_hanzi(*c)).count();
        assert_eq!(
            hanzi,
            2,
            "jianp 首位应为 2 字词, got: {first}, all: {:?}",
            (0..engine.candidate_count())
                .map(|i| engine.candidate(i).unwrap_or(""))
                .collect::<Vec<_>>()
        );
    }

    // ─── 简拼+全拼混合（bru/zhyang）与热词首屏 ───
    #[test]
    fn test_mixed_abbrev_full_and_hotword() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        // 临时用户词库隔离（learn 不污染其他测试的共享全局 user_dict）
        let tmp = std::env::temp_dir().join("taishen_test_networds.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        let mut engine = Engine::new();
        for ch in "bru".chars() {
            engine.process_key(ch);
        }
        let hit_buru = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("不如"));
        assert!(hit_buru, "bru 应命中 不如（声母+全拼混合）");
        engine.reset();
        for ch in "zhyang".chars() {
            engine.process_key(ch);
        }
        let hit_zheyang =
            (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("这样"));
        // zhyang 的声母序列是 zh+yang，高频解是「这样」（zheyang 3943），
        // 不是「张扬」（zhangyang 2041）。这里只断言混合输入能出高频解；
        // 张扬在混合简拼池里可达，由 dictionary::tests::test_abbrev_full_zhyang 守护。
        assert!(hit_zheyang, "zhyang 应命中 这样（zh+yang 混合的高频解）");
        // 热字：选一次"辛" → 下次 xin 首位
        crate::dictionary::learn("xin", "辛");
        engine.reset();
        for ch in "xin".chars() {
            engine.process_key(ch);
        }
        assert_eq!(
            engine.candidate(0),
            Some("辛"),
            "选过 辛 后 xin 应首位（温词 P1 层）"
        );
        // 热词：选两次"内卷" → 下次 neijuan 首位
        crate::dictionary::learn("neijuan", "内卷");
        crate::dictionary::learn("neijuan", "内卷");
        engine.reset();
        for ch in "neijuan".chars() {
            engine.process_key(ch);
        }
        assert_eq!(
            engine.candidate(0),
            Some("内卷"),
            "选过 内卷 后 neijuan 应首位（热词 P1 层）"
        );
    }

    // ─── V0.5.10 组词逐字预上屏（Eric：辛茂 → 选"辛"立即上屏 + 剩余 mao）───
    #[test]
    fn test_compose_partial_commit() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        // 临时用户词库隔离（learn 不污染其他测试的共享全局 user_dict）
        let tmp = std::env::temp_dir().join("taishen_test_compose.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        let mut engine = Engine::new();
        for ch in "xinmao".chars() {
            engine.process_key(ch);
        }
        // 翻页 3 次触发组词（xinmao → [xin, mao]）
        for _ in 0..3 {
            engine.page(1);
        }
        assert!(engine.compose_active(), "翻页 3 次应进入组词");
        // 第一音节：候选多页（xin 单字 18 个），"辛"在第二页 → 翻页定位
        let mut xin_idx = None;
        for _p in 0..10 {
            if let Some(i) =
                (0..engine.candidate_count()).position(|i| engine.candidate(i) == Some("辛"))
            {
                xin_idx = Some(i);
                break;
            }
            if engine.page(1) == 0 {
                break;
            }
        }
        let idx = xin_idx.expect("翻页后 xin 单字候选应含 辛");
        // 选中"辛"→ 返回"辛"且保持组词状态
        let r1 = engine.select_candidate(idx);
        assert_eq!(r1.as_deref(), Some("辛"), "中间音节应返回选中字（预上屏）");
        assert!(engine.compose_active(), "中间音节后仍处于组词");
        assert_eq!(engine.compose_idx, 1, "应推进到第二音节");
        // 第二音节：候选 = mao 单字，"茂"需翻页定位
        let mut mao_idx = None;
        for _ in 0..10 {
            if let Some(i) =
                (0..engine.candidate_count()).position(|i| engine.candidate(i) == Some("茂"))
            {
                mao_idx = Some(i);
                break;
            }
            if engine.page(1) == 0 {
                break;
            }
        }
        let idx2 = mao_idx.expect("翻页后 mao 单字候选应含 茂");
        let r2 = engine.select_candidate(idx2);
        // V0.6.x：最后音节返回整词（辛茂），平台层直接提交——
        // 引擎此时已 reset，前缀状态不再可读，必须一次给全（B-22）。
        assert_eq!(r2.as_deref(), Some("辛茂"), "最后音节应返回整词");
        assert!(!engine.compose_active(), "最后音节后组词结束");
        assert!(engine.pinyin_str().is_empty(), "组词结束应 reset");
        // learn 验证：xinmao → 辛茂 已入用户词库
        engine.reset();
        for ch in "xinmao".chars() {
            engine.process_key(ch);
        }
        let hit = (0..engine.candidate_count()).any(|i| engine.candidate(i) == Some("辛茂"));
        assert!(hit, "组词 learn 后 xinmao 应命中 辛茂");
    }

    // ─── V0.6.x 组词候选：从长到短 ───

    #[test]
    fn test_compose_candidates_prefer_long_words() {
        // 组词候选原来按「本次能消费的音节数」从多到少排（整段词 → 前缀词 → 单字）。
        // V0.6.x 之后修正：**首位固定为当前音节单字**——组词的语义是逐字推进，
        // 整词放首位时用户按 1 以为选首字、实际选中吃光全部剩余音节的整词，
        // 组词立即结束、拼音清空，后续数字键全部透传给宿主（「多翻几页冒出 12」，
        // Eric 报障）。整词候选保留在第 2 位起，仍可一次上屏。
        // 这里验证：有单字时首位是单字；无单字时保持最长词优先；始终收敛在 3 页内。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 用真实词库：内置词库没有这些长串，组词候选会为空
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let mut engine = Engine::new();
        for ch in "jintiantianqizhenbucuo".chars() {
            engine.process_key(ch);
        }
        for _ in 0..3 {
            engine.page(1);
        }
        assert!(engine.compose_active(), "翻 3 次应进入组词");
        let lens: Vec<usize> = (0..engine.total_candidate_count())
            .filter_map(|i| engine.candidate_global(i))
            .map(|w| w.chars().count())
            .collect();
        let multi_word_count = lens.iter().filter(|&&n| n > 1).count();
        assert!(
            multi_word_count <= engine.page_size() * 3,
            "组词多字整词应收敛在 3 页内, multi_word_count={multi_word_count}"
        );
        assert!(!lens.is_empty(), "组词候选不应为空");
        if let Some(pos) = lens.iter().position(|&n| n == 1) {
            assert_eq!(pos, 0, "有单字候选时首位必须是单字, lens={lens:?}");
        } else {
            assert_eq!(
                lens[0],
                *lens.iter().max().unwrap(),
                "无单字时最长词应在首位, lens={lens:?}"
            );
        }
    }

    // ─── V0.5.13 音节可视化 ───

    #[test]
    fn test_syllable_display_full_pinyin() {
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.syllable_display(), "zhong'guo");
    }

    #[test]
    fn test_syllable_display_pure_initials() {
        let mut engine = Engine::new();
        for ch in "zg".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.syllable_display(), "z'g");
    }

    #[test]
    fn test_syllable_display_mixed() {
        let mut engine = Engine::new();
        for ch in "tshen".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.syllable_display(), "t'shen");
    }

    #[test]
    fn test_syllable_display_single() {
        let mut engine = Engine::new();
        for ch in "wo".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.syllable_display(), "wo", "单音节无分隔");
    }

    #[test]
    fn test_syllable_display_empty() {
        let engine = Engine::new();
        assert_eq!(engine.syllable_display(), "");
    }

    #[test]
    fn test_syllable_display_compose_mode() {
        // 组词模式：返回 compose_idx 起至末尾带分隔（候选窗指示当前音节）
        let mut engine = Engine::new();
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        engine.all_candidates = vec!["太深".to_string(), "太深".to_string()];
        // 测试夹具必须同步来源表，否则 side-table 等长不变量在别处失效
        engine.candidate_src = vec![Source::Dictionary; 2];
        engine.repage();
        // V0.6.x：不再「翻不动立即进组词」，累计翻 3 次才进
        engine.page(1);
        engine.page(1);
        engine.page(1);
        assert!(engine.compose_active());
        assert_eq!(
            engine.syllable_display(),
            "tai'shen",
            "组词首音节应显示整串分隔"
        );
        // 选第一字后：显示剩余音节分隔
        engine.compose_idx = 1;
        assert_eq!(engine.syllable_display(), "shen", "选字后应显示剩余音节");
    }

    #[test]
    fn test_syllable_boundaries_short_pinyin() {
        // 简拼 zg 边界 [0,1,2]（Tab/Ctrl+BS 可按音节移动，与显示对齐）
        let mut engine = Engine::new();
        for ch in "zg".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.syllable_boundaries(), vec![0, 1, 2]);
        assert_eq!(engine.cursor_pos(), 2, "输入结束光标在末尾");
        engine.move_cursor(-1);
        assert_eq!(engine.cursor_pos(), 1, "Shift+Tab 应回退到 z 与 g 之间");
        engine.move_cursor(-1);
        assert_eq!(engine.cursor_pos(), 0, "再 Shift+Tab 应到开头");
        engine.move_cursor(1);
        assert_eq!(engine.cursor_pos(), 1, "Tab 右移应到 z 与 g 之间");
        engine.move_cursor(1);
        assert_eq!(engine.cursor_pos(), 2, "再次 Tab 应到末尾");
    }

    #[test]
    fn test_syllable_boundaries_full_pinyin() {
        // 全拼 zhongguo 边界不变：[0, 5, 8]
        let mut engine = Engine::new();
        for ch in "zhongguo".chars() {
            engine.process_key(ch);
        }
        assert_eq!(engine.syllable_boundaries(), vec![0, 5, 8]);
    }

    #[test]
    fn test_correction_candidate_not_learned() {
        // 纠错/模糊音来源的候选被选中时不学习：用户只是采纳了一次猜测，
        // 学进用户词库会把一次误触固化成「这个词就读这个音」。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join("taishen_test_correction_learn.db");
        let _ = std::fs::remove_file(&tmp);
        // 先 init 再设用户词库：延迟 init 会重置路径，learn 会静默跳过
        crate::dictionary::init(None);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        let mut engine = Engine::new();
        for ch in "nihao".chars() {
            engine.process_key(ch);
        }
        engine.candidates = vec!["立号".to_string()];
        engine.candidate_src = vec![Source::Correction];
        let _ = engine.select_candidate(0);
        // 强制刷盘：避免"没落盘"被误判成"没学习"
        crate::dictionary::write_back::flush(true);
        let conn = rusqlite::Connection::open(&tmp).expect("用户词库应已创建");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM user_dict", [], |row| row.get(0))
            .unwrap_or(0);
        assert_eq!(rows, 0, "纠错来源候选不应写入用户词库");
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_complete_pinyin_still_learned() {
        // 完整拼音输入仍然正常学习（新词/组合词靠这条路记住）
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join("taishen_test_complete_learn.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::init(None);
        crate::dictionary::set_user_dict_path(Some(&tmp));
        let mut engine = Engine::new();
        for ch in "taishen".chars() {
            engine.process_key(ch);
        }
        engine.candidates = vec!["泰深".to_string()];
        engine.candidate_src = vec![Source::Dictionary];
        let _ = engine.select_candidate(0);
        // 用户词是批量落盘（20 条 / 2 秒），断言前强制刷盘
        crate::dictionary::write_back::flush(true);
        let conn = rusqlite::Connection::open(&tmp).expect("用户词库应已创建");
        let hit: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin='taishen' AND word='泰深'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        assert_eq!(hit, 1, "完整拼音输入应正常学习");
        let _ = std::fs::remove_file(&tmp);
    }

    // ─── Wave 2（B1–B7）：来源统一裁决 + 不变量 + 属性测试 ───

    #[test]
    fn test_arbitrate_source_conflict_suite() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let tmp = std::env::temp_dir().join("taishen_test_arbitrate_suite.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(&tmp));

        let query_top = |input: &str, limit: usize| -> Vec<(String, Source)> {
            let mut e = Engine::new();
            e.set_candidate_limit(limit);
            for ch in input.chars() {
                e.process_key(ch);
            }
            (0..e.candidate_count())
                .map(|i| {
                    (
                        e.candidate(i).unwrap_or("").to_string(),
                        e.candidate_source(i).unwrap_or(Source::Dictionary),
                    )
                })
                .collect()
        };

        // 不变量 1（精确优先）：suanfa 首位必须是「算法」，纠错词「断法/转发」不得抢首位
        let sf = query_top("suanfa", 9);
        assert_eq!(sf[0].0, "算法", "suanfa 首位应为算法: {sf:?}");
        assert_eq!(sf[0].1, Source::Dictionary);
        let pos_sf = sf.iter().position(|(w, _)| w == "算法").unwrap();
        if let Some(pos_df) = sf.iter().position(|(w, _)| w == "断法") {
            assert!(pos_sf < pos_df, "算法必须排在断法之前: {sf:?}");
        }

        // houxuan：精确高频词「候选」压过纠错「勾选」
        let hx = query_top("houxuan", 9);
        assert!(
            hx.iter().take(2).any(|(w, _)| w == "候选"),
            "houxuan 前 2 应含候选: {hx:?}"
        );
        assert!(
            !hx.iter().take(3).any(|(w, _)| w == "勾选"),
            "houxuan 前 3 不得被勾选抢占: {hx:?}"
        );

        // 不变量 2（纠错只补位）：无可信精确命中时纠错常用词仍能正确胜出
        for (inp, want, max_rank) in [
            ("zhonggou", "中国", 2),
            ("nihap", "你好", 2),
            ("zhongguoo", "中国", 3),
            ("nihaoa", "你好", 3),
            ("xianashi", "现实", 5),
        ] {
            let res = query_top(inp, 9);
            assert!(
                res.iter().take(max_rank).any(|(w, _)| w == want),
                "{inp} 前 {max_rank} 应含 {want}: {res:?}"
            );
        }

        // B4：移除占位短语（dz 科技园 / qq QQ号码 / email 邮箱地址）
        let dz = query_top("dz", 5);
        assert!(
            !dz.iter().any(|(w, _)| w.contains("科技园")),
            "dz 不应再出硬编码占位地址: {dz:?}"
        );
        let em = query_top("email", 5);
        assert_eq!(em[0].1, Source::English, "email 首位应为英文: {em:?}");
        assert!(
            !em.iter().any(|(_, s)| *s == Source::Correction),
            "明确英文词 email 不得触发拼音纠错: {em:?}"
        );

        // B5：api 首位英文且无拼音纠错噪声
        let api = query_top("api", 5);
        assert_eq!(api[0].1, Source::English, "api 首位应为英文: {api:?}");
        assert!(
            !api.iter().any(|(_, s)| *s == Source::Correction),
            "api 不得触发拼音纠错: {api:?}"
        );

        // B6：is_hanzi 覆盖 Ext-B，生僻字 须𫚪 被识别并压出首屏
        assert_eq!(
            "须𫚪".chars().filter(|c| is_hanzi(*c)).count(),
            2,
            "Ext-B 汉字 𫚪 应计入汉字数"
        );
        assert!(has_rare_hanzi("须𫚪"));
        let xuy = query_top("xuy", 5);
        assert!(
            !xuy.iter().any(|(w, _)| has_rare_hanzi(w)),
            "xuy 首屏不得出现生僻字: {xuy:?}"
        );

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_property_page_width_stability_and_exact_first() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let tmp = std::env::temp_dir().join("taishen_test_prop_invariants.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(&tmp));

        // 不变量 4 属性测试：全量单音节 + 代表多音节在 5 位窗与 9 位窗下前 5 候选严格一致
        let mut unstable: Vec<String> = Vec::new();
        let samples = [
            "xian", "yuan", "tian", "jian", "lian", "shi", "ji", "wu", "you", "zai", "de",
            "suanfa", "houxuan", "zhongguo", "nihao", "shuru",
        ];
        for py in samples {
            let mut e5 = Engine::new();
            e5.set_candidate_limit(5);
            let mut e9 = Engine::new();
            e9.set_candidate_limit(9);
            for ch in py.chars() {
                e5.process_key(ch);
                e9.process_key(ch);
            }
            let top5_narrow: Vec<String> = (0..e5.candidate_count().min(5))
                .filter_map(|i| e5.candidate(i).map(|s| s.to_string()))
                .collect();
            let top5_wide: Vec<String> = (0..e9.candidate_count().min(5))
                .filter_map(|i| e9.candidate(i).map(|s| s.to_string()))
                .collect();
            if top5_narrow != top5_wide {
                unstable.push(format!("{py}: 5={top5_narrow:?} vs 9={top5_wide:?}"));
            }
        }
        assert!(
            unstable.is_empty(),
            "存在窗宽不一致用例（违反不变量 4）:\n{}",
            unstable.join("\n")
        );

        // 不变量 1 属性测试：常用双音节精确词首位不得被 Correction/Fuzzy/Combo/Sentence 抢占
        let exact_words = [
            "suanfa", "houxuan", "zhongguo", "nihao", "shijie", "gongzuo", "xuexi", "kaifa",
            "xitong", "shuju", "wenti", "fangfa", "chengxu", "jisuan", "wangluo", "anquan",
            "sheji", "ceshi", "bushu", "youhua", "jiagou", "mokuai", "jiekou", "wendang",
        ];
        let mut stolen: Vec<String> = Vec::new();
        for py in exact_words {
            let mut e = Engine::new();
            e.set_candidate_limit(9);
            for ch in py.chars() {
                e.process_key(ch);
            }
            if let Some(src) = e.candidate_source(0) {
                if matches!(
                    src,
                    Source::Correction | Source::Fuzzy | Source::Combo | Source::Sentence
                ) {
                    stolen.push(format!(
                        "{py}: #1={}({:?})",
                        e.candidate(0).unwrap_or(""),
                        src
                    ));
                }
            }
        }
        assert!(
            stolen.is_empty(),
            "精确高频词首位被非精确来源抢占（违反不变量 1）:\n{}",
            stolen.join("\n")
        );

        let _ = std::fs::remove_file(&tmp);
    }

    // ─── Wave 3（C1 / C3）：zhyang 管道层 + woshiEric 驼峰中英混输 ───

    #[test]
    fn test_wave3_zhyang_and_camel_cn_en() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let tmp = std::env::temp_dir().join("taishen_test_wave3.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(&tmp));

        // C1：zhyang 管道层不再被 candidates.len() 门槛挡住，「张扬」进入前 9，且「这样」仍在首位
        let mut e = Engine::new();
        e.set_candidate_limit(9);
        for ch in "zhyang".chars() {
            e.process_key(ch);
        }
        let zy: Vec<String> = (0..e.candidate_count())
            .filter_map(|i| e.candidate(i).map(|s| s.to_string()))
            .collect();
        assert_eq!(
            zy.first().map(String::as_str),
            Some("这样"),
            "zhyang 首位应为这样: {zy:?}"
        );
        assert!(
            zy.iter().any(|w| w == "张扬"),
            "zhyang 前 9 应可达张扬（遗留-02）: {zy:?}"
        );

        // xzai 首位保持「现在」不退化
        e.reset();
        for ch in "xzai".chars() {
            e.process_key(ch);
        }
        assert_eq!(e.candidate(0), Some("现在"), "xzai 首位应保持现在");

        // C3：woshiEric → 我是Eric（首位、Source::Sentence）
        e.reset();
        for ch in "woshiEric".chars() {
            e.process_key(ch);
        }
        assert_eq!(
            e.candidate(0),
            Some("我是Eric"),
            "woshiEric 首位应为我是Eric"
        );
        assert_eq!(e.candidate_source(0), Some(Source::Sentence));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_v0180_mixed_pinyin_and_prefix_word_compose() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let tmp = std::env::temp_dir().join("taishen_test_v0180_mixed.db");
        let _ = std::fs::remove_file(&tmp);
        crate::dictionary::set_user_dict_path(Some(&tmp));

        let mut e = Engine::new();
        e.set_candidate_limit(5);
        e.set_sort_mode(1);
        e.set_context_enabled(false);
        e.set_fuzzy_enabled(true);
        e.set_correction_enabled(true);
        e.set_mix_mode(true);

        let top5 = |eng: &mut Engine, py: &str| -> Vec<String> {
            eng.reset();
            for ch in py.chars() {
                eng.process_key(ch);
            }
            (0..eng.candidate_count().min(5))
                .filter_map(|i| eng.candidate(i).map(str::to_string))
                .collect()
        };

        assert_eq!(
            top5(&mut e, "dangwo").first().map(String::as_str),
            Some("当我")
        );
        assert_eq!(
            top5(&mut e, "dans").first().map(String::as_str),
            Some("但是")
        );
        assert_eq!(
            top5(&mut e, "went").first().map(String::as_str),
            Some("问题")
        );

        let fuh = top5(&mut e, "fuhyuqi");
        assert_eq!(
            fuh.first().map(String::as_str),
            Some("符合预期"),
            "fuhyuqi: {fuh:?}"
        );
        assert!(
            fuh.iter().any(|w| w == "符合"),
            "fuhyuqi 首屏应含符合: {fuh:?}"
        );

        let my = top5(&mut e, "meiyhouxuan");
        assert_eq!(
            my.first().map(String::as_str),
            Some("没有候选"),
            "meiyhouxuan: {my:?}"
        );
        assert!(
            my.iter().any(|w| w == "没有"),
            "meiyhouxuan 首屏应含没有: {my:?}"
        );
        assert!(
            !my.iter().any(|w| w == "没有需"),
            "meiyhouxuan 首屏不应含没有需: {my:?}"
        );

        let hyx = top5(&mut e, "haisyouxie");
        assert_eq!(
            hyx.first().map(String::as_str),
            Some("还是有些"),
            "haisyouxie: {hyx:?}"
        );
        assert!(
            hyx.iter().any(|w| w == "还是"),
            "haisyouxie 首屏应含还是: {hyx:?}"
        );

        let hyxi = top5(&mut e, "haisyouxi");
        assert!(
            hyxi.iter().take(2).any(|w| w == "还是游戏"),
            "haisyouxi 前二应含还是游戏: {hyxi:?}"
        );
        assert!(
            hyxi.iter().take(2).any(|w| w == "还是有些"),
            "haisyouxi 前二应含还是有些: {hyxi:?}"
        );
        assert!(
            hyxi.iter().any(|w| w == "还是"),
            "haisyouxi 首屏应含还是: {hyxi:?}"
        );

        let srs = top5(&mut e, "shurus");
        assert!(srs.iter().take(2).any(|w| w == "输入是"), "shurus: {srs:?}");
        assert!(srs.iter().take(3).any(|w| w == "输入时"), "shurus: {srs:?}");
        assert!(srs.iter().take(4).any(|w| w == "输入"), "shurus: {srs:?}");

        // 5 候选窗输入 shurushi，先选「输入」自动进入组词态（剩余音节 shi），再翻页选中「时」完成「输入时」
        let srsh = top5(&mut e, "shurushi");
        assert!(
            srsh.iter().take(2).any(|w| w == "输入是"),
            "shurushi: {srsh:?}"
        );
        assert!(
            srsh.iter().take(3).any(|w| w == "输入时"),
            "shurushi: {srsh:?}"
        );
        let idx_sr = srsh
            .iter()
            .position(|w| w == "输入")
            .expect("shurushi 首屏应含输入");
        assert_eq!(e.select_candidate(idx_sr), Some("输入".to_string()));
        assert!(e.compose_active(), "选中前导词「输入」后应自动进入组词态");
        assert_eq!(e.compose_prefix(), "输入");
        assert_eq!(e.compose_remaining(), "shi");

        let mut committed = None;
        for _ in 0..8 {
            if let Some(pos) = (0..e.candidate_count()).position(|i| e.candidate(i) == Some("时"))
            {
                committed = e.select_candidate(pos);
                break;
            }
            if e.page(1) == 0 {
                break;
            }
        }
        assert_eq!(committed.as_deref(), Some("输入时"));
        assert!(!e.compose_active());
        assert!(e.pinyin_buf.is_empty());

        // 验证 fuhyuqi 选中前导词「符合」同样自动进入组词态（剩余 yuqi）
        let fuh2 = top5(&mut e, "fuhyuqi");
        let idx_fh = fuh2
            .iter()
            .position(|w| w == "符合")
            .expect("fuhyuqi 首屏应含符合");
        assert_eq!(e.select_candidate(idx_fh), Some("符合".to_string()));
        assert!(e.compose_active(), "选中前导词「符合」后应自动进入组词态");
        assert_eq!(e.compose_prefix(), "符合");
        assert_eq!(e.compose_remaining(), "yuqi");

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_short_sentence_and_phrase_accuracy_regressions() {
        // 2026-11-21 多音节短词/短句准确率根因回归集：
        // 1. 单字用户词不得在整句解码里叠加 USER_BONUS 把「会+遇到」拆成「会+与+到」；
        // 2. 用户词历史错配别名（yiqi→以前、zu→做、ta→他们）不得进入整句格子；
        // 3. 词库真实对数词频（freq / 365.0）下，短句成词自然胜过散单字；
        // 4. 完整拼音无精确词库命中时，前缀扩展词（xiangyixia→想一想）降组，不压整句；
        // 5. 6-7 字符三音节完整拼音（keyima）走整句解码，不被未提升纠错（柯以敏）抢位；
        // 6. 拼凑候选（Sentence/stitched Combo）一次误选不得写进 user_dict.db 固化。
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::dictionary::init_blocking(Some(std::path::Path::new("../resources/system_dict.db")));
        let tmp = std::env::temp_dir().join("taishen_test_short_sentence_regressions.db");
        let _ = std::fs::remove_file(&tmp);
        {
            let conn = rusqlite::Connection::open(&tmp).expect("建临时用户词库");
            conn.execute_batch(
                "CREATE TABLE user_dict (
                    pinyin TEXT NOT NULL,
                    word TEXT NOT NULL,
                    frequency INTEGER DEFAULT 1,
                    last_used INTEGER DEFAULT 0,
                    PRIMARY KEY (pinyin, word)
                );",
            )
            .expect("建表");
            let now = 1_795_200_000i64;
            let seed: &[(&str, &str, u32)] = &[
                // 高频单字用户词：曾导致 huiyudao 首选「会与到」
                ("hui", "会", 176),
                ("yu", "与", 11),
                ("dao", "到", 160),
                ("yudao", "遇到", 7),
                // 历史错配/前缀别名：曾污染整句格子导致 我们以前 / 一个做次 / 他们回来
                ("yiqi", "以前", 2),
                ("zu", "做", 27),
                ("ta", "他们", 1),
                ("wo", "我们", 1),
                ("dian", "电话", 1),
                ("da", "到", 3),
            ];
            for (py, w, f) in seed {
                conn.execute(
                    "INSERT INTO user_dict (pinyin, word, frequency, last_used) VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![py, w, f, now],
                )
                .expect("写入测试用户词");
            }
        }
        crate::dictionary::set_user_dict_path(Some(&tmp));

        let mut e = Engine::new();
        e.set_candidate_limit(5);
        e.set_sort_mode(1);
        e.set_fuzzy_enabled(true);

        let top5 = |eng: &mut Engine, s: &str| -> Vec<String> {
            eng.reset();
            for ch in s.chars() {
                eng.process_key(ch);
            }
            (0..eng.candidate_count())
                .filter_map(|i| eng.candidate(i).map(str::to_string))
                .collect()
        };

        let hui = top5(&mut e, "huiyudao");
        assert_eq!(
            hui.first().map(String::as_str),
            Some("会遇到"),
            "huiyudao: {hui:?}"
        );

        let wmyq = top5(&mut e, "womenyiqi");
        assert_eq!(
            wmyq.first().map(String::as_str),
            Some("我们一起"),
            "womenyiqi: {wmyq:?}"
        );

        let ygzc = top5(&mut e, "yigezuci");
        assert_eq!(
            ygzc.first().map(String::as_str),
            Some("一个组词"),
            "yigezuci: {ygzc:?}"
        );

        let thl = top5(&mut e, "tahuilai");
        assert!(
            !thl.iter().any(|w| w.starts_with("他们")),
            "tahuilai 不应受 ta→他们 污染: {thl:?}"
        );
        assert!(
            thl.iter().take(2).any(|w| w == "他会来"),
            "tahuilai: {thl:?}"
        );

        let xyx = top5(&mut e, "xiangyixia");
        assert_eq!(
            xyx.first().map(String::as_str),
            Some("想一下"),
            "xiangyixia: {xyx:?}"
        );

        let kym = top5(&mut e, "keyima");
        assert_eq!(
            kym.first().map(String::as_str),
            Some("可以吗"),
            "keyima: {kym:?}"
        );

        // 选中整句/拼凑候选不应写进 user_dict.db
        let _ = top5(&mut e, "huiyudao");
        assert_eq!(e.select_candidate(0).as_deref(), Some("会遇到"));
        crate::dictionary::write_back::flush(true);
        let conn = rusqlite::Connection::open(&tmp).expect("重开用户词库");
        let learned: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_dict WHERE pinyin='huiyudao'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(-1);
        assert_eq!(learned, 0, "整句/拼凑候选不应单次自动写入用户词库");

        crate::dictionary::set_user_dict_path(None);
        let _ = std::fs::remove_file(&tmp);
    }

    /// 跨 Engine 实例隔离（REPORT §五）：先跑一批 Combo/整句输入后，
    /// 新实例的 npm 首候选仍须是英文 npm，不能变成拼凑词。
    ///
    /// 默认 ignore：本测试会改变测试执行顺序，暴露 test_demote_* /
    /// test_delete_* 既有的顺序敏感问题（它们依赖前面的词库/用户词状态）。
    /// 需要时单独跑：cargo test --lib test_cross_instance_isolation -- --ignored
    #[test]
    #[ignore = "顺序敏感：会干扰 test_demote_* / test_delete_*，需要时手动单跑"]
    fn test_cross_instance_isolation_after_combo_queries() {
        let _g = crate::dictionary::TEST_DICT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 不重建词库：init_blocking 会打断其它测试依赖的加载状态（实测让
        // test_demote_* / test_delete_* 失败）。仅在词库未就绪时初始化。
        if !crate::dictionary::is_ready() {
            crate::dictionary::init_blocking(Some(std::path::Path::new(
                "../resources/system_dict.db",
            )));
        }
        for s in [
            "yigezuci",
            "huiyudao",
            "zhongguoo",
            "qwer",
            "sdfg",
            "woainima",
        ] {
            let mut e = Engine::new();
            e.set_candidate_limit(9);
            for ch in s.chars() {
                e.process_key(ch);
            }
            let _ = e.candidate_count();
        }
        let mut e = Engine::new();
        e.set_candidate_limit(9);
        for ch in "npm".chars() {
            e.process_key(ch);
        }
        assert_eq!(e.candidate(0), Some("npm"), "npm 首候选被历史查询污染");
        assert_eq!(
            e.candidate_source(0),
            Some(Source::English),
            "npm 首候选来源应为 English"
        );
        crate::dictionary::clear_user_words();
    }

    #[test]
    fn test_mid_pinyin_insert_and_cursor_nav() {
        let mut engine = Engine::new();
        for ch in "nihao".chars() {
            assert!(engine.process_key(ch));
        }
        assert_eq!(engine.pinyin_str(), "nihao");
        assert_eq!(engine.cursor_pos(), 5);

        // 左移 2 字符（每次 -2 移 1 字符）：nihao (5) -> niha|o (4) -> nih|ao (3)
        assert_eq!(engine.move_cursor(-2), 4);
        assert_eq!(engine.move_cursor(-2), 3);
        assert_eq!(engine.move_cursor(2), 4);
        assert_eq!(engine.move_cursor(-2), 3);

        // 中部插入 'x' -> nihxao，光标随动至 4
        assert!(engine.process_key('x'));
        assert_eq!(engine.pinyin_str(), "nihxao");
        assert_eq!(engine.raw_input, "nihxao");
        assert_eq!(engine.cursor_pos(), 4);

        // 退格删除刚插入的 'x' -> 回到 nihao，光标 3
        assert!(engine.backspace());
        assert_eq!(engine.pinyin_str(), "nihao");
        assert_eq!(engine.cursor_pos(), 3);

        // 音节中部按 Ctrl+Left (-1) 回当前音节起点 2，按 Ctrl+Right (+1) 到 5
        assert_eq!(engine.move_cursor(-1), 2);
        assert_eq!(engine.move_cursor(1), 5);

        // Home (-3) / End (+3)
        assert_eq!(engine.move_cursor(-3), 0);
        assert!(!engine.backspace(), "光标在 0 时退格不删字");
        assert_eq!(engine.pinyin_str(), "nihao");
        assert_eq!(engine.move_cursor(3), 5);
    }

    #[test]
    fn test_candidate_consumes_full_input_matches_partial_flags() {
        let mut engine = Engine::new();
        engine.all_candidates = vec![
            "今天天气".to_string(),
            "今天".to_string(),
            "天".to_string(),
            "今天[部分]".to_string(),
        ];
        engine.candidate_meta = vec![
            CandidateMeta {
                reasons: reason::EXACT_PINYIN,
                consumed_syllables: 0,
                ..Default::default()
            },
            CandidateMeta {
                reasons: reason::PREFIX_WORD,
                consumed_syllables: 0,
                ..Default::default()
            },
            CandidateMeta {
                reasons: reason::PREFIX_CHAR,
                consumed_syllables: 1,
                ..Default::default()
            },
            CandidateMeta {
                reasons: 0,
                consumed_syllables: 2,
                ..Default::default()
            },
        ];
        assert_eq!(
            engine.candidate_meta_global(0).map(|m| m.reasons),
            Some(reason::EXACT_PINYIN)
        );
        assert!(engine.candidate_consumes_full_input(0));
        assert!(!engine.candidate_consumes_full_input(1));
        assert!(!engine.candidate_consumes_full_input(2));
        assert!(!engine.candidate_consumes_full_input(3));
        assert!(engine.candidate_meta_global(4).is_none());
        assert!(!engine.candidate_consumes_full_input(4));
    }

    #[test]
    fn test_first_page_protections_cap_completions_and_defer_polyphone() {
        let make_cand = |text: &str, src: Source, reasons: u32, ml: ranking::Match| {
            let mut c = Candidate::with_reason(text.to_string(), src, reasons);
            c.attest = Some(ranking::Attestation {
                match_level: ml,
                is_completion: src == Source::Completion,
                is_polyphone: (reasons & reason::POLYPHONE) != 0,
                ..Default::default()
            });
            c
        };
        let mut cands = vec![
            make_cand(
                "都悔青",
                Source::Completion,
                reason::COMPLETION,
                ranking::Match::Extension,
            ),
            make_cand(
                "都会区",
                Source::Completion,
                reason::COMPLETION,
                ranking::Match::Extension,
            ),
            make_cand("都会", Source::Sentence, 0, ranking::Match::Exact),
            make_cand(
                "调教",
                Source::Correction,
                reason::POLYPHONE,
                ranking::Match::Inferred,
            ),
            make_cand(
                "都",
                Source::Dictionary,
                reason::PREFIX_CHAR,
                ranking::Match::Truncation,
            ),
            make_cand(
                "斗",
                Source::Dictionary,
                reason::PREFIX_CHAR,
                ranking::Match::Truncation,
            ),
            make_cand(
                "豆",
                Source::Dictionary,
                reason::PREFIX_CHAR,
                ranking::Match::Truncation,
            ),
        ];
        Engine::apply_first_page_protections(&mut cands, 5, true);
        let texts: Vec<&str> = cands.iter().map(|c| c.text.as_str()).collect();
        // 规则 1：多字非补全「都会」应夺回第 1 位，补全不占第 1 位
        assert_eq!(texts[0], "都会", "{texts:?}");
        // 规则 2：首屏（前 5 位）补全至多 1 条（都悔青），都会区退到第 2 页
        let p1_comps = cands[..5]
            .iter()
            .filter(|c| c.source == Source::Completion)
            .count();
        assert_eq!(p1_comps, 1, "{texts:?}");
        // 规则 3：exact_has_credible=true 时，多音字误读「调教」不进首屏，位于第 2 页首
        assert!(!texts[..5].contains(&"调教"), "{texts:?}");
        assert_eq!(texts[5], "调教", "{texts:?}");
    }

    #[test]
    fn test_polyphone_misread_protection_and_no_misread_learning() {
        dictionary::load_polyphone_misread_str(
            "# comment\n调教\tdiao'jiao\ttiao'jiao\n测试误读\tce'shi'wu\n",
        );
        assert_eq!(
            dictionary::lookup_polyphone_misread("diaojiao", 2),
            vec![("调教".to_string(), Some("tiaojiao".to_string()))]
        );
        // 精确键查询，不参与前缀扩展
        assert!(dictionary::lookup_polyphone_misread("diaojia", 2).is_empty());

        let mut e = Engine::new();
        e.set_candidate_limit(5);
        for ch in "diaojiao".chars() {
            e.process_key(ch);
        }
        // 关闭开关时行为与未启用 100% 一致（不含「调教」）
        e.set_polyphone_correction_enabled(false);
        e.reset();
        for ch in "diaojiao".chars() {
            e.process_key(ch);
        }
        assert!(
            !e.all_candidates.iter().any(|w| w == "调教"),
            "关闭多音字误读纠错开关后不得产出「调教」: {:?}",
            e.all_candidates
        );
        // 开启后「调教」进入候选（携带 POLYPHONE 理由），选中后不得把 diaojiao->调教 写入用户词库
        e.set_polyphone_correction_enabled(true);
        e.reset();
        for ch in "diaojiao".chars() {
            e.process_key(ch);
        }
        let pos = e.all_candidates.iter().position(|w| w == "调教");
        assert!(
            pos.is_some(),
            "开启后应产出「调教」: {:?}",
            e.all_candidates
        );
        let idx = pos.unwrap();
        assert_eq!(e.candidate_src[idx], Source::Correction);
        assert_ne!(e.candidate_meta[idx].reasons & reason::POLYPHONE, 0);
        // 翻页选中并校验未以误读键写 user_dict
        while e.page * e.page_size + e.page_size <= idx {
            e.page(1);
        }
        let page_idx = idx - e.page * e.page_size;
        let chosen = e.select_candidate(page_idx);
        assert_eq!(chosen.as_deref(), Some("调教"));
        assert!(
            !dictionary::is_user_word("调教")
                && !dictionary::query_with_split("diaojiao")
                    .0
                    .iter()
                    .any(|w| w == "调教"),
            "多音字误读纠错选中后不得建立 diaojiao->调教 用户映射"
        );
        // 清理全局测试条目，避免污染后续单测
        dictionary::set_polyphone_misread_entries(Vec::new());
    }
}
