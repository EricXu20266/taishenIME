//! 声明式 schema 解析与一致性校验（消费 `crates/schema/*.toml`）。
//!
//! 本模块读取并校验：
//! - `classify.toml`（26 条吞键规则与 15 项 α 状态字段）
//! - `punct_fst.toml`（10 组配对符号 + 30 条 Mealy 转移与无冲突校验）
//! - `keymaps/win.toml` & `keymaps/mac.toml`（`(code, keypad, mods) -> intent` 绑定）
//! - `settings.toml`（核对 `ClassifyConfig::default()` 与 `affects_classify` 默认值一致）

use core_engine::ClassifyConfig;
use protocol::{ISA_VERSION, KeyIntent, Mods};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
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

#[derive(Debug, Deserialize)]
pub struct PunctFstSchema {
    pub meta: PunctMeta,
    pub pair: Vec<PunctPair>,
    pub transition: Vec<PunctTransition>,
}

#[derive(Debug, Deserialize)]
pub struct PunctMeta {
    pub isa_target: u16,
    pub pair_count: usize,
}

#[derive(Debug, Deserialize)]
pub struct PunctPair {
    pub open: String,
    pub close: String,
    pub caret_delta: i8,
}

#[derive(Debug, Deserialize)]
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
            "classify.toml alpha_fields 与 ISA v1 15 项表不一致: actual={alpha_refs:?}"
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

fn validate_punct_fst(punct: &PunctFstSchema) -> Result<(), String> {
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

    for pair_punct in [false, true] {
        for dq in [false, true] {
            for sq in [false, true] {
                for ad in [false, true] {
                    let mut hit_by_key: BTreeMap<(&str, bool), &str> = BTreeMap::new();
                    for (t, g) in &parsed_list {
                        if g.pair_punct.is_some_and(|v| v != pair_punct) {
                            continue;
                        }
                        if g.double_quote_open.is_some_and(|v| v != dq) {
                            continue;
                        }
                        if g.single_quote_open.is_some_and(|v| v != sq) {
                            continue;
                        }
                        if g.after_digit.is_some_and(|v| v != ad) {
                            continue;
                        }
                        if let Some(prev) = hit_by_key.insert((t.on.as_str(), t.shift), &t.id) {
                            return Err(format!(
                                "punct_fst.toml 转移冲突: ({}, shift={}, pair={}, dq={}, sq={}, ad={}) 同时命中 `{prev}` 与 `{}`",
                                t.on, t.shift, pair_punct, dq, sq, ad, t.id
                            ));
                        }
                    }
                }
            }
        }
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
