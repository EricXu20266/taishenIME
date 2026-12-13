//! 声明式 schema 解析与一致性校验（消费 `crates/schema/*.toml`）。
//!
//! 本模块读取并校验：
//! - `classify.toml`（26 条吞键规则与 17 项 α 状态字段）
//! - `punct_fst.toml`（10 组配对符号 + 30 条 Mealy 转移与无冲突校验）
//! - `keymaps/win.toml` & `keymaps/mac.toml`（`(code, keypad, mods) -> intent` 绑定）
//! - `settings.toml`（核对 `ClassifyConfig::default()` 与 `affects_classify` 默认值一致）

use core_engine::ClassifyConfig;
use protocol::{ISA_VERSION, KeyIntent, Mods};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// `classify.toml` 26 条规则的权威顺序与对应历史 C++ 行号勾销表。
pub const CLASSIFY_RULE_SPEC: &[(&str, &str)] = &[
    ("secure_passthrough", "N11 (tsf_contracts.h:25)"),
    ("vim_escape_passthrough", "tsf_keyevent.cpp:229-237,243"),
    ("pre_shift_tap", "tsf_keyevent.cpp:246"),
    ("pre_toggle_ascii_ctrl_space", "tsf_keyevent.cpp:249"),
    ("pre_toggle_fullwidth", "tsf_keyevent.cpp:253"),
    ("pre_toggle_punct", "tsf_keyevent.cpp:257"),
    ("pre_toggle_traditional", "tsf_keyevent.cpp:261"),
    ("pre_delete_user_candidate_hotkey", "tsf_keyevent.cpp:267"),
    ("special_mode_digits", "tsf_keyevent.cpp:292-298"),
    ("special_calculator_ops", "tsf_keyevent.cpp:299-311"),
    ("page_comma_period", "tsf_keyevent.cpp:315-318"),
    ("shuangpin_semicolon", "tsf_keyevent.cpp:321-323"),
    ("pinyin_apostrophe_separator", "tsf_keyevent.cpp:326-333"),
    (
        "chinese_fullwidth_punct",
        "tsf_keyevent.cpp:196-220,336-341 + punct_fst.toml",
    ),
    ("ascii_mode_letter_pass", "tsf_keyevent.cpp:344-348"),
    ("chinese_letter_eat", "tsf_keyevent.cpp:351-358"),
    ("edit_keys_with_buffer", "tsf_keyevent.cpp:360-373"),
    ("ctrl_delete_candidate", "tsf_keyevent.cpp:374-376"),
    ("space_commit_first", "tsf_keyevent.cpp:377-379"),
    ("digit_in_buffer_or_compose", "tsf_keyevent.cpp:380-382"),
    ("digit_select_candidate", "tsf_keyevent.cpp:383-385"),
    ("page_nav_keys", "tsf_keyevent.cpp:386-391"),
    ("escape_pass_when_idle", "tsf_keyevent.cpp:392-394"),
    ("page_minus_equal_or_numpad", "tsf_keyevent.cpp:395-398"),
    ("page_brackets", "tsf_keyevent.cpp:399-401"),
    ("default_pass", "tsf_keyevent.cpp:402"),
];

pub const EXPECTED_ALPHA_FIELDS: &[&str] = &[
    "mode.ascii",
    "mode.ascii_punct",
    "mode.full_width",
    "mode.traditional",
    "mode.vim_app",
    "mode.secure",
    "special",
    "semicolon_active",
    "in_compose",
    "buffer_empty",
    "cursor_at_end",
    "page_len",
    "punct.double_quote_open",
    "punct.single_quote_open",
    "punct.after_digit",
    // FIX-PLAN-OMNIPLATFORM §零：α 完备性清单新增（symbol_prefix 由 F1 规则 20 消费，
    // page_advances 为 state-only，由 F2 core::step 翻页进组词消费）。
    "symbol_prefix",
    "page_advances",
];

#[derive(Debug, Deserialize)]
pub struct ClassifySchema {
    pub meta: ClassifyMeta,
    pub rule: Vec<ClassifyRule>,
}

#[derive(Debug, Deserialize)]
pub struct ClassifyMeta {
    pub isa_target: u16,
    pub alpha_fields: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ClassifyRule {
    pub id: String,
    pub desc: String,
    pub when: String,
    pub verdict: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PunctFstSchema {
    pub meta: PunctMeta,
    pub pair: Vec<PunctPair>,
    pub transition: Vec<PunctTransition>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PunctMeta {
    pub isa_target: u16,
    pub pair_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PunctPair {
    pub open: String,
    pub close: String,
    pub caret_delta: i8,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PunctTransition {
    pub id: String,
    pub on: String,
    pub shift: bool,
    pub guard: Option<String>,
    pub out: String,
    pub caret_delta: i8,
    #[serde(default)]
    pub toggle_double_quote: bool,
    #[serde(default)]
    pub toggle_single_quote: bool,
    pub set_after_digit: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct KeymapSchema {
    pub layout: String,
    pub platform: String,
    pub bind: Vec<KeymapBind>,
}

#[derive(Debug, Deserialize)]
pub struct KeymapBind {
    pub code: u32,
    pub keypad: bool,
    pub mods: Vec<String>,
    pub intent: String,
    pub when_setting: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SettingsSchema {
    setting: Vec<SettingDef>,
}

#[derive(Debug, Deserialize)]
struct SettingDef {
    key: String,
    default: toml::Value,
    affects_classify: bool,
}

/// 解析后的 `punct_fst.toml` 守卫条件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParsedPunctGuard {
    pub pair_punct: Option<bool>,
    pub double_quote_open: Option<bool>,
    pub single_quote_open: Option<bool>,
    pub after_digit: Option<bool>,
}

/// 已加载并通过静态结构校验的全套 schema 集合。
#[derive(Debug)]
pub struct SchemaBundle {
    pub classify: ClassifySchema,
    pub punct_fst: PunctFstSchema,
    pub keymap_win: KeymapSchema,
    pub keymap_mac: KeymapSchema,
}

impl SchemaBundle {
    /// 从仓库默认 `crates/schema` 路径加载并校验全部 schema。
    pub fn load_default() -> Result<Self, String> {
        let dir = default_schema_dir()?;
        Self::load_from_dir(&dir)
    }

    /// 从指定 schema 目录加载并校验全部声明式真源。
    pub fn load_from_dir(schema_dir: &Path) -> Result<Self, String> {
        let classify: ClassifySchema = read_toml(&schema_dir.join("classify.toml"))?;
        let punct_fst: PunctFstSchema = read_toml(&schema_dir.join("punct_fst.toml"))?;
        let keymap_win: KeymapSchema = read_toml(&schema_dir.join("keymaps").join("win.toml"))?;
        let keymap_mac: KeymapSchema = read_toml(&schema_dir.join("keymaps").join("mac.toml"))?;
        let settings: SettingsSchema = read_toml(&schema_dir.join("settings.toml"))?;

        validate_classify(&classify)?;
        validate_punct_fst(&punct_fst)?;
        validate_keymap(&keymap_win, "windows")?;
        validate_keymap(&keymap_mac, "macos")?;
        validate_settings_defaults(&settings)?;

        Ok(Self {
            classify,
            punct_fst,
            keymap_win,
            keymap_mac,
        })
    }
}

/// 定位 `crates/schema` 目录（编译期 `CARGO_MANIFEST_DIR` 回退到工作目录）。
pub fn default_schema_dir() -> Result<PathBuf, String> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sibling = manifest_dir.join("..").join("schema");
    if sibling.is_dir() {
        return Ok(sibling);
    }
    let cwd = PathBuf::from("crates/schema");
    if cwd.is_dir() {
        return Ok(cwd);
    }
    Err("无法定位 crates/schema 目录".to_string())
}

fn read_toml<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("解析 {} 失败: {e}", path.display()))
}

fn validate_classify(classify: &ClassifySchema) -> Result<(), String> {
    if classify.meta.isa_target != ISA_VERSION {
        return Err(format!(
            "classify.toml isa_target={} 与 ISA_VERSION={} 不一致",
            classify.meta.isa_target, ISA_VERSION
        ));
    }
    let alpha_refs: Vec<&str> = classify
        .meta
        .alpha_fields
        .iter()
        .map(String::as_str)
        .collect();
    if alpha_refs.as_slice() != EXPECTED_ALPHA_FIELDS {
        return Err(format!(
            "classify.toml alpha_fields 与 ISA v1 17 项表不一致: actual={alpha_refs:?}"
        ));
    }
    if classify.rule.len() != CLASSIFY_RULE_SPEC.len() {
        return Err(format!(
            "classify.toml 规则数 {} 与预期 {} 不一致（修改 classify.toml 后须同步更新 compiler 与 classify_ref）",
            classify.rule.len(),
            CLASSIFY_RULE_SPEC.len()
        ));
    }
    for (idx, (rule, &(expected_id, _))) in classify
        .rule
        .iter()
        .zip(CLASSIFY_RULE_SPEC.iter())
        .enumerate()
    {
        if rule.id != expected_id {
            return Err(format!(
                "classify.toml 第 {idx} 条规则 id=`{}` 与预期 `{expected_id}` 不一致",
                rule.id
            ));
        }
        if !matches!(rule.verdict.as_str(), "Pass" | "Eat" | "EatAndStep") {
            return Err(format!(
                "classify.toml 规则 `{}` verdict=`{}` 非法",
                rule.id, rule.verdict
            ));
        }
    }
    Ok(())
}

/// 解析 `punct_fst.toml` 中的 `guard` 表达式（支持 `&&` 连接的布尔等式）。
pub fn parse_punct_guard(raw: Option<&str>) -> Result<ParsedPunctGuard, String> {
    let mut g = ParsedPunctGuard::default();
    let Some(expr) = raw else {
        return Ok(g);
    };
    for part in expr.split("&&") {
        let term = part.trim();
        let (lhs, rhs) = term
            .split_once("==")
            .ok_or_else(|| format!("punct_fst guard 语法不支持: `{term}`"))?;
        let val = match rhs.trim() {
            "true" => true,
            "false" => false,
            other => return Err(format!("punct_fst guard 非法布尔值: `{other}`")),
        };
        match lhs.trim() {
            "pair_punct" => g.pair_punct = Some(val),
            "double_quote_open" => g.double_quote_open = Some(val),
            "single_quote_open" => g.single_quote_open = Some(val),
            "after_digit" => g.after_digit = Some(val),
            other => return Err(format!("punct_fst guard 未知变量: `{other}`")),
        }
    }
    Ok(g)
}

/// 标点 Mealy 状态机 16 态状态空间中的一个状态点：
/// `double_quote_open × single_quote_open × after_digit × pair_punct`（共 2⁴ = 16 态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PunctFstState {
    pub pair_punct: bool,
    pub double_quote_open: bool,
    pub single_quote_open: bool,
    pub after_digit: bool,
}

impl PunctFstState {
    pub const fn initial_states() -> [Self; 2] {
        [
            Self {
                pair_punct: false,
                double_quote_open: false,
                single_quote_open: false,
                after_digit: false,
            },
            Self {
                pair_punct: true,
                double_quote_open: false,
                single_quote_open: false,
                after_digit: false,
            },
        ]
    }

    pub fn all_16() -> [Self; 16] {
        let mut out = [Self {
            pair_punct: false,
            double_quote_open: false,
            single_quote_open: false,
            after_digit: false,
        }; 16];
        let mut idx = 0usize;
        for pair_punct in [false, true] {
            for double_quote_open in [false, true] {
                for single_quote_open in [false, true] {
                    for after_digit in [false, true] {
                        out[idx] = Self {
                            pair_punct,
                            double_quote_open,
                            single_quote_open,
                            after_digit,
                        };
                        idx += 1;
                    }
                }
            }
        }
        out
    }
}

/// `punct_fst.toml` Mealy 状态可达性与死状态分析报告（S2-2 R2）。
///
/// 在 16 态空间（`pair_punct × double_quote_open × single_quote_open × after_digit`）上构建转移图：
/// - `reachable_states`：从双初态 `(pair=false/true, dq=false, sq=false, ad=false)` 沿 FST 转移
///   与外部数字输入边（将 `after_digit` 置 `true`）可达的状态集合；
/// - `unreachable_states`：不可达状态集合（无害则允许登记留档，不强行篡改转移表）；
/// - `fst_only_reachable_states`：仅沿 `punct_fst.toml` 转移（不含外部数字输入边）可达的状态集合；
/// - `dead_reachable_states`：可达但没有任何 `punct_fst.toml` 出边的死状态（非空即判 FAIL）；
/// - `outgoing_counts`：16 个状态各自的 `punct_fst.toml` 有效出边数；
/// - `unfireable_transitions`：在可达状态上从未被触发的转移 `id` 列表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PunctReachabilityReport {
    pub reachable_states: BTreeSet<PunctFstState>,
    pub unreachable_states: BTreeSet<PunctFstState>,
    pub fst_only_reachable_states: BTreeSet<PunctFstState>,
    pub dead_reachable_states: Vec<PunctFstState>,
    pub outgoing_counts: BTreeMap<PunctFstState, usize>,
    pub unfireable_transitions: Vec<String>,
}

fn guard_matches_state(g: &ParsedPunctGuard, s: PunctFstState) -> bool {
    if g.pair_punct.is_some_and(|v| v != s.pair_punct) {
        return false;
    }
    if g.double_quote_open
        .is_some_and(|v| v != s.double_quote_open)
    {
        return false;
    }
    if g.single_quote_open
        .is_some_and(|v| v != s.single_quote_open)
    {
        return false;
    }
    if g.after_digit.is_some_and(|v| v != s.after_digit) {
        return false;
    }
    true
}

fn step_punct_state(s: PunctFstState, t: &PunctTransition) -> PunctFstState {
    PunctFstState {
        pair_punct: s.pair_punct,
        double_quote_open: s.double_quote_open ^ t.toggle_double_quote,
        single_quote_open: s.single_quote_open ^ t.toggle_single_quote,
        after_digit: t.set_after_digit.unwrap_or(s.after_digit),
    }
}

/// 对 `punct_fst.toml` 的 16 态状态空间构建 Mealy 状态可达图并检测死状态（S2-2 R2）。
pub fn analyze_punct_fst_reachability(
    punct: &PunctFstSchema,
) -> Result<PunctReachabilityReport, String> {
    let mut parsed_list = Vec::with_capacity(punct.transition.len());
    for t in &punct.transition {
        let guard = parse_punct_guard(t.guard.as_deref())?;
        parsed_list.push((t, guard));
    }

    // 统计全部 16 态的 FST 出边数与邻接表
    let mut outgoing_counts: BTreeMap<PunctFstState, usize> = BTreeMap::new();
    let mut adj_fst: BTreeMap<PunctFstState, Vec<(PunctFstState, &str)>> = BTreeMap::new();
    for s in PunctFstState::all_16() {
        let mut edges = Vec::new();
        for (t, g) in &parsed_list {
            if guard_matches_state(g, s) {
                edges.push((step_punct_state(s, t), t.id.as_str()));
            }
        }
        outgoing_counts.insert(s, edges.len());
        adj_fst.insert(s, edges);
    }

    // BFS 1: 含外部数字输入边（数字上屏置 after_digit = true）的真实会话可达图
    let mut reachable_states = BTreeSet::new();
    let mut queue = VecDeque::new();
    for init in PunctFstState::initial_states() {
        if reachable_states.insert(init) {
            queue.push_back(init);
        }
    }
    let mut fired_ids: BTreeSet<&str> = BTreeSet::new();
    while let Some(cur) = queue.pop_front() {
        if let Some(edges) = adj_fst.get(&cur) {
            for &(next, tid) in edges {
                fired_ids.insert(tid);
                if reachable_states.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        // 外部数字输入事件：仅将 after_digit 置 true，不改其他状态位
        let after_digit_next = PunctFstState {
            after_digit: true,
            ..cur
        };
        if reachable_states.insert(after_digit_next) {
            queue.push_back(after_digit_next);
        }
    }

    // BFS 2: 仅沿 FST 转移（不含外部数字边）的纯内部可达图（用于 SPEC 完整留档）
    let mut fst_only_reachable_states = BTreeSet::new();
    let mut q2 = VecDeque::new();
    for init in PunctFstState::initial_states() {
        if fst_only_reachable_states.insert(init) {
            q2.push_back(init);
        }
    }
    while let Some(cur) = q2.pop_front() {
        if let Some(edges) = adj_fst.get(&cur) {
            for &(next, _) in edges {
                if fst_only_reachable_states.insert(next) {
                    q2.push_back(next);
                }
            }
        }
    }

    let mut unreachable_states = BTreeSet::new();
    let mut dead_reachable_states = Vec::new();
    for s in PunctFstState::all_16() {
        if reachable_states.contains(&s) {
            if outgoing_counts.get(&s).copied().unwrap_or(0) == 0 {
                dead_reachable_states.push(s);
            }
        } else {
            unreachable_states.insert(s);
        }
    }

    let unfireable_transitions = punct
        .transition
        .iter()
        .filter(|t| !fired_ids.contains(t.id.as_str()))
        .map(|t| t.id.clone())
        .collect();

    Ok(PunctReachabilityReport {
        reachable_states,
        unreachable_states,
        fst_only_reachable_states,
        dead_reachable_states,
        outgoing_counts,
        unfireable_transitions,
    })
}

pub fn validate_punct_fst(punct: &PunctFstSchema) -> Result<(), String> {
    if punct.meta.isa_target != ISA_VERSION {
        return Err(format!(
            "punct_fst.toml isa_target={} 与 ISA_VERSION={} 不一致",
            punct.meta.isa_target, ISA_VERSION
        ));
    }
    if punct.pair.len() != punct.meta.pair_count || punct.pair.len() != 10 {
        return Err(format!(
            "punct_fst.toml pair 数量={} (meta={})，必须严格为 10 组并集定稿",
            punct.pair.len(),
            punct.meta.pair_count
        ));
    }
    let mut seen_pairs = BTreeSet::new();
    for p in &punct.pair {
        if p.open.chars().count() != 1 || p.close.chars().count() != 1 || p.caret_delta != -1 {
            return Err(format!(
                "punct_fst.toml pair ({}, {}, {}) 非法",
                p.open, p.close, p.caret_delta
            ));
        }
        if !seen_pairs.insert((p.open.as_str(), p.close.as_str())) {
            return Err(format!(
                "punct_fst.toml 存在重复配对: {}{}",
                p.open, p.close
            ));
        }
    }

    // 对全部 (on, shift, pair_punct, double_quote_open, single_quote_open, after_digit)
    // 状态点做静态冲突检查：同一输入状态点不得命中两条及以上转移。
    let mut seen_ids = BTreeSet::new();
    let mut parsed_list = Vec::with_capacity(punct.transition.len());
    for t in &punct.transition {
        if !seen_ids.insert(t.id.as_str()) {
            return Err(format!("punct_fst.toml 重复 transition id: `{}`", t.id));
        }
        let guard = parse_punct_guard(t.guard.as_deref())?;
        parsed_list.push((t, guard));
    }

    for s in PunctFstState::all_16() {
        let mut hit_by_key: BTreeMap<(&str, bool), &str> = BTreeMap::new();
        for (t, g) in &parsed_list {
            if !guard_matches_state(g, s) {
                continue;
            }
            if let Some(prev) = hit_by_key.insert((t.on.as_str(), t.shift), &t.id) {
                return Err(format!(
                    "punct_fst.toml 转移冲突: ({}, shift={}, pair={}, dq={}, sq={}, ad={}) 同时命中 `{prev}` 与 `{}`",
                    t.on,
                    t.shift,
                    s.pair_punct,
                    s.double_quote_open,
                    s.single_quote_open,
                    s.after_digit,
                    t.id
                ));
            }
        }
    }

    // S2-2 R2：16 态 Mealy 状态可达性检查与死状态拒绝（无害不可达状态允许登记留档，可达但零出边判 FAIL）
    let reachability = analyze_punct_fst_reachability(punct)?;
    if !reachability.dead_reachable_states.is_empty() {
        return Err(format!(
            "punct_fst.toml 存在可达但无任何出边的死状态: {:?}",
            reachability.dead_reachable_states
        ));
    }
    Ok(())
}

/// 将 `keymaps/*.toml` 的 `mods` 字符串数组解析为 `Mods` 位图（不含 KEYPAD）。
pub fn parse_keymap_mods(mods: &[String]) -> Result<u16, String> {
    let mut bits = 0u16;
    for m in mods {
        match m.as_str() {
            "shift" => bits |= Mods::SHIFT,
            "ctrl" => bits |= Mods::CTRL,
            "alt" => bits |= Mods::ALT,
            "super" => bits |= Mods::SUPER,
            other => return Err(format!("keymap 含未知修饰键: `{other}`")),
        }
    }
    Ok(bits)
}

/// 将 `keymaps/*.toml` 的 `intent` 名称解析为 `protocol::KeyIntent`。
pub fn parse_keymap_intent(name: &str) -> Result<KeyIntent, String> {
    match name {
        "Backspace" => Ok(KeyIntent::Backspace),
        "Delete" => Ok(KeyIntent::Delete),
        "DeleteCandidate" => Ok(KeyIntent::DeleteCandidate),
        "MoveLeft" => Ok(KeyIntent::MoveLeft),
        "MoveRight" => Ok(KeyIntent::MoveRight),
        "MoveHome" => Ok(KeyIntent::MoveHome),
        "MoveEnd" => Ok(KeyIntent::MoveEnd),
        "PagePrev" => Ok(KeyIntent::PagePrev),
        "PageNext" => Ok(KeyIntent::PageNext),
        "CandidatePrev" => Ok(KeyIntent::CandidatePrev),
        "CandidateNext" => Ok(KeyIntent::CandidateNext),
        "SelectEdgeLeft" => Ok(KeyIntent::SelectEdgeLeft),
        "SelectEdgeRight" => Ok(KeyIntent::SelectEdgeRight),
        "Confirm" => Ok(KeyIntent::Confirm),
        "ToggleAscii" => Ok(KeyIntent::ToggleAscii),
        "ToggleTraditional" => Ok(KeyIntent::ToggleTraditional),
        "ToggleFullWidth" => Ok(KeyIntent::ToggleFullWidth),
        "TogglePunct" => Ok(KeyIntent::TogglePunct),
        "CommitRaw" => Ok(KeyIntent::CommitRaw),
        "Cancel" => Ok(KeyIntent::Cancel),
        "VimEscape" => Ok(KeyIntent::VimEscape),
        other => Err(format!("keymap 含未知 intent: `{other}`")),
    }
}

fn validate_keymap(km: &KeymapSchema, expected_platform: &str) -> Result<(), String> {
    if km.platform != expected_platform {
        return Err(format!(
            "keymap platform=`{}` 与预期 `{expected_platform}` 不一致",
            km.platform
        ));
    }
    let mut seen = BTreeSet::new();
    for b in &km.bind {
        let mods = parse_keymap_mods(&b.mods)?;
        let _ = parse_keymap_intent(&b.intent)?;
        if !seen.insert((b.code, b.keypad, mods)) {
            return Err(format!(
                "keymap ({}) 含重复三元组 (code={:#x}, keypad={}, mods={:#x})",
                km.platform, b.code, b.keypad, mods
            ));
        }
    }
    Ok(())
}

fn validate_settings_defaults(settings: &SettingsSchema) -> Result<(), String> {
    let def = ClassifyConfig::default();
    let by_key: BTreeMap<&str, &SettingDef> = settings
        .setting
        .iter()
        .map(|s| (s.key.as_str(), s))
        .collect();

    let check_bool = |key: &str, expected: bool| -> Result<(), String> {
        let item = by_key
            .get(key)
            .ok_or_else(|| format!("settings.toml 缺少 `{key}`"))?;
        if !item.affects_classify {
            return Err(format!(
                "settings.toml `{key}` 必须标记 affects_classify=true"
            ));
        }
        if item.default.as_bool() != Some(expected) {
            return Err(format!(
                "settings.toml `{key}` 默认值 {:?} 与 ClassifyConfig::default()={expected} 不一致",
                item.default
            ));
        }
        Ok(())
    };
    let check_int = |key: &str, expected: u8| -> Result<(), String> {
        let item = by_key
            .get(key)
            .ok_or_else(|| format!("settings.toml 缺少 `{key}`"))?;
        if !item.affects_classify {
            return Err(format!(
                "settings.toml `{key}` 必须标记 affects_classify=true"
            ));
        }
        if item.default.as_integer() != Some(i64::from(expected)) {
            return Err(format!(
                "settings.toml `{key}` 默认值 {:?} 与 ClassifyConfig::default()={expected} 不一致",
                item.default
            ));
        }
        Ok(())
    };

    check_bool(
        "key_toggle_ascii_ctrl_space",
        def.key_toggle_ascii_ctrl_space,
    )?;
    check_bool("key_toggle_ascii_shift", def.key_toggle_ascii_shift)?;
    check_int("key_toggle_fullwidth", def.key_toggle_fullwidth)?;
    check_int("key_toggle_punct", def.key_toggle_punct)?;
    check_int("key_toggle_traditional", def.key_toggle_traditional)?;
    check_bool("page_comma_period", def.page_comma_period)?;
    check_bool("page_minus_equal", def.page_minus_equal)?;
    check_bool("page_brackets", def.page_brackets)?;
    check_bool("page_numpad", def.page_numpad)?;
    check_bool("pair_punct", def.pair_punct)?;
    Ok(())
}
