use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

#[derive(Deserialize)]
struct SettingsFile {
    setting: Vec<SettingDef>,
}

#[derive(Deserialize)]
struct SettingDef {
    key: String,
    #[serde(rename = "type")]
    kind: String,
    default: toml::Value,
    range: Option<[i64; 2]>,
    page: String,
    control: String,
    i18n: String,
    affects_classify: bool,
}

// ---- ini_layout.toml（config.ini canonical 布局单一真源）----

#[derive(Deserialize)]
struct IniLayoutFile {
    meta: SchemaMeta,
    line: Vec<IniLine>,
}

/// 布局的一行：`comment` / `blank` / `key` 三选一。
#[derive(Deserialize)]
struct IniLine {
    comment: Option<String>,
    blank: Option<bool>,
    key: Option<String>,
}

#[derive(Deserialize)]
struct ProtocolFile {
    protocol: ProtocolDef,
}

#[derive(Deserialize)]
struct ProtocolDef {
    version: u32,
    isa_version: u16,
    min_ipc_version: u32,
    current_ipc_version: u32,
    planned_ipc_version: u32,
    edit_state_max_bytes: usize,
    buffer_capacity: usize,
    rolling_cjk_capacity: usize,
    compose_stack_capacity: usize,
}

#[derive(Deserialize)]
struct ClassifyFile {
    meta: ClassifyMeta,
    rule: Vec<ClassifyRule>,
}

#[derive(Deserialize)]
struct ClassifyMeta {
    isa_target: u16,
    alpha_fields: Vec<String>,
}

#[derive(Deserialize)]
struct ClassifyRule {
    id: String,
    when: String,
    verdict: String,
}

#[derive(Deserialize)]
struct PunctFstFile {
    meta: PunctMeta,
    pair: Vec<PunctPair>,
    transition: Vec<PunctTransition>,
}

#[derive(Deserialize)]
struct PunctMeta {
    isa_target: u16,
    pair_count: usize,
}

#[derive(Deserialize)]
struct PunctPair {
    open: String,
    close: String,
    caret_delta: i8,
}

#[derive(Deserialize)]
struct PunctTransition {
    id: String,
    on: String,
    shift: bool,
    guard: Option<String>,
    out: String,
    caret_delta: i8,
    #[serde(default)]
    toggle_double_quote: bool,
    #[serde(default)]
    toggle_single_quote: bool,
    set_after_digit: Option<bool>,
}

#[derive(Deserialize)]
struct KeymapFile {
    layout: String,
    platform: String,
    bind: Vec<KeymapBind>,
}

#[derive(Deserialize)]
struct KeymapBind {
    code: u32,
    keypad: bool,
    mods: Vec<String>,
    intent: String,
    when_setting: Option<String>,
}

#[derive(Deserialize)]
struct LayoutFile {
    layout: String,
    coord_max: u32,
    key: Vec<LayoutKey>,
}

#[derive(Deserialize)]
struct LayoutKey {
    label: String,
    cx: u32,
    cy: u32,
    w: u32,
    h: u32,
}

// ---- ranking_weights.toml（S3-1 D5.2，零浮点：全部定长整数）----

#[derive(Deserialize)]
struct RankingWeightsFile {
    meta: RankingWeightsMeta,
    invariants: RankingWeightsInvariants,
    credibility: RankingCredibility,
    user_memory: RankingUserMemory,
    context: RankingContext,
    sentence: RankingSentence,
    neural_lm: RankingNeuralLm,
    linear_tiebreak: RankingLinearTiebreak,
    filter: RankingFilter,
    bounds: BTreeMap<String, RankingWeightBound>,
}

#[derive(Deserialize)]
struct RankingWeightsMeta {
    schema_version: u32,
}

#[derive(Deserialize)]
struct RankingWeightsInvariants {
    respect_user_pin_demote: bool,
}

#[derive(Deserialize)]
struct RankingCredibility {
    credible_exact_freq: u32,
    credible_single_char_freq: u32,
    low_freq_exact_word_threshold: u32,
    english_prefix_demote_oov: u32,
    enable_rare_demote: bool,
    enable_lm_freq_calibration: bool,
}

#[derive(Deserialize)]
struct RankingUserMemory {
    single_initial_user_log_scale: u32,
    single_initial_common_top100_bonus: u32,
}

#[derive(Deserialize)]
struct RankingContext {
    context_weight_cap: u32,
    context_builtin_weight: u32,
    bigram_min_count: u32,
    context_tier1_min_lift: u8,
}

#[derive(Deserialize)]
struct RankingSentence {
    abbrev_penalty_q20: i64,
    edit_cost_q20: i64,
    low_freq_cutoff: u32,
    low_freq_penalty_q20: i64,
    two_char_strong_score_q20: i64,
    two_char_margin_score_q20: i64,
    sentence_delta_limit_q20: i64,
    sentence_abbrev_delta_limit_q20: i64,
    sentence_alt_split_delta_limit_q20: i64,
    sentence_lm_floor_q20: i64,
    phrase_group_consensus_lift_q20: i64,
}

#[derive(Deserialize)]
struct RankingNeuralLm {
    neural_lm_weight_milli: i64,
    neural_rerank_top_n: u16,
    neural_beam_width: u16,
    neural_sentence_lm_floor_q20: i64,
}

#[derive(Deserialize)]
struct RankingLinearTiebreak {
    enabled: bool,
    w_user_decay_milli: i32,
    w_ctx_lift_milli: i32,
    w_lex_freq_milli: i32,
    w_neural_milli: i32,
}

#[derive(Deserialize)]
struct RankingFilter {
    cluster_slot_limit: u8,
    page1_sentence_limit: u8,
    long_sentence_limit: u8,
    long_sentence_secondary_cap: u8,
    page1_completion_limit: u8,
    symbol_hint_slot: u8,
    max_cand_word_len: u8,
}

#[derive(Deserialize)]
struct RankingWeightBound {
    min: i64,
    max: i64,
    step: i64,
    tunable: bool,
}

// ---- shuangpin.toml（S3-1 B7c-1：双拼键位表单一真源）----

#[derive(Deserialize)]
struct ShuangpinFile {
    meta: ShuangpinMeta,
    shengmu: BTreeMap<String, String>,
    schemes: BTreeMap<String, SchemeDef>,
}

#[derive(Deserialize)]
struct ShuangpinMeta {
    schema_version: u32,
}

#[derive(Deserialize)]
struct SchemeDef {
    id: String,
    shengmu: String,
    yunmu_to_key: BTreeMap<String, String>,
    key_to_yunmu: BTreeMap<String, Vec<String>>,
}

/// S3-1 B7c-2：syllables.toml / stages.toml 共用的元信息头。
#[derive(Deserialize)]
struct SchemaMeta {
    schema_version: u32,
}

#[derive(Deserialize)]
struct SyllablesFile {
    meta: SchemaMeta,
    syllables: Vec<String>,
}

#[derive(Deserialize)]
struct StagesFile {
    meta: SchemaMeta,
    full_pinyin: ChannelStages,
    shuangpin: ChannelStages,
}

#[derive(Deserialize)]
struct ChannelStages {
    stages: Vec<String>,
}

fn to_pascal_case(s: &str) -> String {
    s.split('_')
        .filter(|p| !p.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect()
}

fn format_default(val: &toml::Value) -> String {
    match val {
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::String(s) => s.clone(),
        toml::Value::Array(_) => "[]".to_string(),
        other => other.to_string(),
    }
}

/// `SettingMeta` 的 (default_int, default_str) 拆分：bool/int 落 default_int，
/// string 落 default_str，list/其他落 (0, "")。与 settings 侧 `KeyDef` 口径一致。
fn default_pair(val: &toml::Value) -> (i64, &str) {
    match val {
        toml::Value::Boolean(b) => (i64::from(*b), ""),
        toml::Value::Integer(i) => (*i, ""),
        toml::Value::String(s) => (0, s.as_str()),
        _ => (0, ""),
    }
}

fn setting_type_name(kind: &str) -> &'static str {
    match kind {
        "bool" => "SettingType::Bool",
        "int" => "SettingType::Int",
        "list" => "SettingType::List",
        _ => "SettingType::Str",
    }
}

/// 对生成内容跑 rustfmt，保证 codegen 输出 == rustfmt 输出（幂等 + `--check` 零漂移）。
///
/// rustfmt 不可用或失败时回落原始内容（此时 `--check` 可能报格式漂移，但生成语义不变）。
fn rustfmt_source(src: &str) -> String {
    let Ok(mut child) = Command::new("rustfmt")
        .args(["--edition", "2024", "--quiet", "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return src.to_string();
    };
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(src.as_bytes());
    }
    match child.wait_with_output() {
        Ok(output) if output.status.success() => {
            String::from_utf8(output.stdout).unwrap_or_else(|_| src.to_string())
        }
        _ => src.to_string(),
    }
}

fn generate_protocol_rust(p: &ProtocolDef) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("// 单一真源：crates/schema/protocol.toml\n\n");
    out.push_str(&format!(
        "pub const PROTOCOL_VERSION: u32 = {};\n",
        p.version
    ));
    out.push_str(&format!(
        "pub const ISA_VERSION: u16 = {};\n",
        p.isa_version
    ));
    out.push_str(&format!(
        "pub const MIN_IPC_VERSION: u32 = {};\n",
        p.min_ipc_version
    ));
    out.push_str(&format!(
        "pub const CURRENT_IPC_VERSION: u32 = {};\n",
        p.current_ipc_version
    ));
    out.push_str(&format!(
        "pub const PLANNED_IPC_VERSION: u32 = {};\n",
        p.planned_ipc_version
    ));
    out.push_str(&format!(
        "pub const EDIT_STATE_MAX_BYTES: usize = {};\n",
        p.edit_state_max_bytes
    ));
    out.push_str(&format!(
        "pub const BUFFER_CAPACITY: usize = {};\n",
        p.buffer_capacity
    ));
    out.push_str(&format!(
        "pub const ROLLING_CJK_CAPACITY: usize = {};\n",
        p.rolling_cjk_capacity
    ));
    out.push_str(&format!(
        "pub const COMPOSE_STACK_CAPACITY: usize = {};\n",
        p.compose_stack_capacity
    ));
    out
}

fn generate_rust(defs: &[SettingDef]) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n\n");
    out.push_str("use serde::{Deserialize, Serialize};\n\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]\n");
    out.push_str("#[repr(u16)]\n");
    out.push_str("pub enum SettingKey {\n");
    for d in defs {
        out.push_str(&format!("    {},\n", to_pascal_case(&d.key)));
    }
    out.push_str("}\n\n");

    out.push_str("/// 设置项值类型（`settings.toml` 的 `type` 字段）。\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]\n");
    out.push_str("#[repr(u8)]\n");
    out.push_str("pub enum SettingType {\n    Bool,\n    Int,\n    Str,\n    List,\n}\n\n");
    out.push_str("/// 设置项元数据（单一真源：`crates/schema/settings.toml`）。\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct SettingMeta {\n");
    out.push_str("    pub ty: SettingType,\n");
    out.push_str("    pub default_int: i64,\n");
    out.push_str("    pub default_str: &'static str,\n");
    out.push_str("    pub page: &'static str,\n");
    out.push_str("    pub control: &'static str,\n");
    out.push_str("    pub i18n: &'static str,\n");
    out.push_str("}\n\n");

    out.push_str("impl SettingKey {\n");
    out.push_str(&format!("    pub const COUNT: usize = {};\n\n", defs.len()));
    out.push_str("    pub const ALL: &[SettingKey] = &[\n");
    for d in defs {
        out.push_str(&format!("        Self::{},\n", to_pascal_case(&d.key)));
    }
    out.push_str("    ];\n\n");
    out.push_str("    pub const fn as_str(self) -> &'static str {\n        match self {\n");
    for d in defs {
        out.push_str(&format!(
            "            Self::{} => {:?},\n",
            to_pascal_case(&d.key),
            d.key
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str("    pub const fn affects_classify(self) -> bool {\n        match self {\n");
    for d in defs {
        out.push_str(&format!(
            "            Self::{} => {},\n",
            to_pascal_case(&d.key),
            d.affects_classify
        ));
    }
    out.push_str("        }\n    }\n\n");

    out.push_str(
        "    pub const fn int_range(self) -> Option<(i64, i64)> {\n        match self {\n",
    );
    for d in defs {
        if let Some([lo, hi]) = d.range {
            out.push_str(&format!(
                "            Self::{} => Some(({}, {})),\n",
                to_pascal_case(&d.key),
                lo,
                hi
            ));
        }
    }
    out.push_str("            _ => None,\n        }\n    }\n\n");

    out.push_str("    pub const fn meta(self) -> SettingMeta {\n        match self {\n");
    for d in defs {
        let (default_int, default_str) = default_pair(&d.default);
        out.push_str(&format!(
            "            Self::{} => SettingMeta {{\n                ty: {},\n                default_int: {},\n                default_str: {:?},\n                page: {:?},\n                control: {:?},\n                i18n: {:?},\n            }},\n",
            to_pascal_case(&d.key),
            setting_type_name(&d.kind),
            default_int,
            default_str,
            d.page,
            d.control,
            d.i18n
        ));
    }
    out.push_str("        }\n    }\n");
    out.push_str("}\n");
    out
}

/// 生成 `platform/windows/settings/src/config/generated_layout.rs`（CANONICAL_LAYOUT 表）。
fn generate_ini_layout_rust(f: &IniLayoutFile) -> Result<String, String> {
    if f.meta.schema_version != 1 {
        return Err(format!(
            "ini_layout.toml: 不支持的 schema_version {}",
            f.meta.schema_version
        ));
    }
    if f.line.is_empty() {
        return Err("ini_layout.toml: line 不能为空".into());
    }
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("// 单一真源：crates/schema/ini_layout.toml（config_reader.cpp SaveConfig 的逐行镜像）。\n\n");
    out.push_str("use super::ini::LayoutLine;\n\n");
    out.push_str("/// `SaveConfig` 的逐行镜像。由 `crates/schema/ini_layout.toml` 生成。\n");
    out.push_str("pub const CANONICAL_LAYOUT: &[LayoutLine] = &[\n");
    for l in &f.line {
        match (&l.comment, l.blank, &l.key) {
            (Some(c), None, None) => {
                // rustfmt fn_call_width=60：参数（注释串）字符数超 60 时换行独占，
                // 生成器直接输出该形态，保证 codegen 输出 == rustfmt 输出（幂等）。
                if c.chars().count() > 60 {
                    out.push_str("    LayoutLine::Comment(\n");
                    out.push_str(&format!("        {:?},\n", c));
                    out.push_str("    ),\n");
                } else {
                    out.push_str(&format!("    LayoutLine::Comment({:?}),\n", c));
                }
            }
            (None, Some(true), None) => out.push_str("    LayoutLine::Blank,\n"),
            (None, None, Some(k)) => out.push_str(&format!("    LayoutLine::Key({:?}),\n", k)),
            _ => {
                return Err(
                    "ini_layout.toml: 每个 [[line]] 必须恰有 comment / blank / key 之一".into(),
                );
            }
        }
    }
    out.push_str("];\n");
    Ok(out)
}

/// settings.toml 中无直接 `config.ini` 载体的键（写盘时拆分 / 合回 / 无载体）。
const INI_KEY_EXCLUSIONS: &[&str] = &[
    // 拆分键：写盘合回组合键 key_toggle_ascii / key_page_extra
    "key_toggle_ascii_ctrl_space",
    "key_toggle_ascii_shift",
    "page_comma_period",
    "page_minus_equal",
    "page_brackets",
    "page_numpad",
    // 单位变更键：写盘回旧 *_sec 浮点
    "voice_vad_silence_timeout_ds",
    "voice_vad_min_speech_ds",
    // 无 ini 载体：事件日志模块自行落盘
    "event_log_enabled",
    "event_log_retention_days",
];

/// 布局中有、settings.toml 无的键（组合键 / 旧单位键 / 废弃键）。
const INI_KEY_ADDITIONS: &[&str] = &[
    "key_toggle_ascii",
    "key_page_extra",
    "voice_vad_silence_timeout_sec",
    "voice_vad_min_speech_sec",
    "use_server_render",
    "use_server_engine",
];

/// 解析 `config_reader.cpp` 中 `line("key="` 的键写出顺序（与 verify_config_defaults.py 同口径）。
fn parse_save_config_keys(cpp: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = cpp;
    while let Some(pos) = rest.find("line(\"") {
        rest = &rest[pos + 6..];
        let end = rest.find(['=', '"']).unwrap_or(rest.len());
        let key = &rest[..end];
        let valid = !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if valid && end < rest.len() && rest.as_bytes()[end] == b'=' {
            keys.push(key.to_string());
        }
    }
    keys
}

/// 校验 ini_layout.toml 与 settings.toml / config_reader.cpp 同源不漂移。
fn validate_ini_layout(
    f: &IniLayoutFile,
    settings: &[SettingDef],
    cpp_source: &str,
) -> Result<(), String> {
    let layout_keys: Vec<&str> = f.line.iter().filter_map(|l| l.key.as_deref()).collect();

    // 重复键检查
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for k in &layout_keys {
        if !seen.insert(k) {
            return Err(format!("ini_layout.toml: 重复键 {k}"));
        }
    }

    // 校验 1：键集合 == (settings.toml − EXCLUSIONS) ∪ ADDITIONS
    let mut expected: BTreeSet<&str> = BTreeSet::new();
    for s in settings {
        if !INI_KEY_EXCLUSIONS.contains(&s.key.as_str()) {
            expected.insert(s.key.as_str());
        }
    }
    for k in INI_KEY_ADDITIONS {
        expected.insert(k);
    }
    let actual: BTreeSet<&str> = layout_keys.iter().copied().collect();
    if expected != actual {
        let missing: Vec<&&str> = expected.difference(&actual).collect();
        let extra: Vec<&&str> = actual.difference(&expected).collect();
        return Err(format!(
            "ini_layout.toml 键集合与 settings.toml 映射不一致：布局缺失 {missing:?}，布局多出 {extra:?}"
        ));
    }

    // 校验 2：键顺序 == config_reader.cpp SaveConfig 写出顺序
    let cpp_keys = parse_save_config_keys(cpp_source);
    if layout_keys
        != cpp_keys
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
    {
        return Err("ini_layout.toml 键顺序与 config_reader.cpp SaveConfig 不一致".into());
    }

    Ok(())
}

fn generate_cpp_header(defs: &[SettingDef]) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("#pragma once\n\n");
    out.push_str("#include <cstddef>\n\n");
    out.push_str("namespace taishen::schema {\n\n");
    out.push_str(&format!(
        "constexpr std::size_t kSettingCount = {};\n\n",
        defs.len()
    ));
    for d in defs {
        let name = format!("kKey{}", to_pascal_case(&d.key));
        out.push_str(&format!("constexpr const char* {} = {:?};\n", name, d.key));
    }
    out.push_str("\n} // namespace taishen::schema\n");
    out
}

fn parse_note_number(comment_body: &str) -> Option<usize> {
    if comment_body.starts_with('/') {
        return None;
    }
    let trimmed = comment_body.trim_start();
    let digits_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let after_digits = trimmed[digits_len..].trim_start();
    if !after_digits.starts_with(':') {
        return None;
    }
    trimmed[..digits_len].parse::<usize>().ok()
}

fn try_skip_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if bytes.get(i) == Some(&b'b') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

fn try_skip_string_or_char(src: &str, i: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let b = *bytes.get(i)?;
    let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
    if !prev_is_ident && (b == b'r' || b == b'b') {
        if let Some(end) = try_skip_raw_string(bytes, i) {
            return Some(end);
        }
        if b == b'b' && matches!(bytes.get(i + 1), Some(b'"' | b'\'')) {
            return try_skip_string_or_char(src, i + 1);
        }
    }
    if b == b'"' {
        let mut p = i + 1;
        while p < bytes.len() {
            if bytes[p] == b'\\' {
                p = (p + 2).min(bytes.len());
                continue;
            }
            if bytes[p] == b'"' {
                return Some(p + 1);
            }
            p += 1;
        }
        return Some(bytes.len());
    }
    if b == b'\'' {
        if bytes.get(i + 1) == Some(&b'\\') {
            let mut p = i + 2;
            while p < bytes.len() && bytes[p] != b'\n' {
                if bytes[p] == b'\\' {
                    p = (p + 2).min(bytes.len());
                    continue;
                }
                if bytes[p] == b'\'' {
                    return Some(p + 1);
                }
                p += 1;
            }
            return Some(i + 1);
        }
        if let Some(ch) = src[i + 1..].chars().next() {
            let after_ch = i + 1 + ch.len_utf8();
            if ch != '\'' && ch != '\n' && bytes.get(after_ch) == Some(&b'\'') {
                return Some(after_ch + 1);
            }
        }
        return None;
    }
    None
}

fn try_skip_block_comment(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i) != Some(&b'/') || bytes.get(i + 1) != Some(&b'*') {
        return None;
    }
    let mut p = i + 2;
    let mut depth = 1usize;
    while p < bytes.len() && depth > 0 {
        if bytes[p] == b'/' && bytes.get(p + 1) == Some(&b'*') {
            depth += 1;
            p += 2;
        } else if bytes[p] == b'*' && bytes.get(p + 1) == Some(&b'/') {
            depth -= 1;
            p += 2;
        } else {
            p += 1;
        }
    }
    Some(p)
}

fn skip_ws_and_comments(src: &str, mut i: usize) -> usize {
    let bytes = src.as_bytes();
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if let Some(end) = try_skip_block_comment(bytes, i) {
            i = end;
        } else {
            break;
        }
    }
    i
}

fn read_ident(src: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = src.as_bytes();
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    Some((&src[start..end], end))
}

fn find_pub_enum_body_start(src: &str, enum_name: &str) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if let Some(end) = try_skip_block_comment(bytes, i) {
            i = end;
            continue;
        }
        if let Some(end) = try_skip_string_or_char(src, i) {
            i = end;
            continue;
        }
        if let Some((ident, next)) = read_ident(src, i) {
            if ident == "pub" {
                let p1 = skip_ws_and_comments(src, next);
                if let Some(("enum", after_enum)) = read_ident(src, p1) {
                    let p2 = skip_ws_and_comments(src, after_enum);
                    if let Some((name, after_name)) = read_ident(src, p2)
                        && name == enum_name
                    {
                        let p3 = skip_ws_and_comments(src, after_name);
                        if bytes.get(p3) == Some(&b'{') {
                            return Some(p3 + 1);
                        }
                    }
                }
            }
            i = next;
            continue;
        }
        i += 1;
    }
    None
}

/// 按 `pub enum <Name> {` 定位并用大括号/圆括号/方括号深度计数解析枚举变体名顺序。
///
/// 交叉校验规则：若变体前存在 `// N:` 注释，则 `N` 必须严格等于真实变体索引，否则报错。
fn parse_rust_enum_variants(src: &str, enum_name: &str) -> Result<Vec<String>, String> {
    let body_start = find_pub_enum_body_start(src, enum_name)
        .ok_or_else(|| format!("未找到 `pub enum {enum_name} {{` 定义"))?;
    let bytes = src.as_bytes();
    let mut i = body_start;
    let mut brace_depth = 1usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut expect_variant = true;
    let mut pending_note: Option<usize> = None;
    let mut variants: Vec<String> = Vec::new();

    while i < bytes.len() && brace_depth > 0 {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let line_start = i + 2;
            let mut end = line_start;
            while end < bytes.len() && bytes[end] != b'\n' {
                end += 1;
            }
            if brace_depth == 1
                && paren_depth == 0
                && bracket_depth == 0
                && let Some(n) = parse_note_number(&src[line_start..end])
            {
                pending_note = Some(n);
            }
            i = end;
            continue;
        }
        if let Some(end) = try_skip_block_comment(bytes, i) {
            i = end;
            continue;
        }
        if let Some(end) = try_skip_string_or_char(src, i) {
            i = end;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'{' => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            b'}' => {
                brace_depth -= 1;
                i += 1;
                continue;
            }
            b'(' => {
                paren_depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            b'[' => {
                bracket_depth += 1;
                i += 1;
                continue;
            }
            b']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            b',' => {
                if brace_depth == 1 && paren_depth == 0 && bracket_depth == 0 {
                    expect_variant = true;
                }
                i += 1;
                continue;
            }
            b'#' if brace_depth == 1 && paren_depth == 0 && bracket_depth == 0 => {
                i = skip_ws_and_comments(src, i + 1);
                if bytes.get(i) == Some(&b'!') {
                    i = skip_ws_and_comments(src, i + 1);
                }
                continue;
            }
            _ => {}
        }

        if brace_depth == 1
            && paren_depth == 0
            && bracket_depth == 0
            && expect_variant
            && let Some((ident, next)) = read_ident(src, i)
        {
            if !ident.as_bytes()[0].is_ascii_uppercase() {
                return Err(format!(
                    "{enum_name}: 变体位置出现非大写开头标识符 `{ident}`"
                ));
            }
            let after = skip_ws_and_comments(src, next);
            if !matches!(bytes.get(after), Some(b'{' | b'(' | b',' | b'}' | b'=')) {
                return Err(format!(
                    "{enum_name}::{ident}: 变体后缺少合法分隔符 (`{{`, `(`, `,`, `}}`)"
                ));
            }
            let idx = variants.len();
            if let Some(note) = pending_note.take()
                && note != idx
            {
                return Err(format!(
                    "{enum_name}::{ident}: 注释编号 // {note}: 与真实变体序号 {idx} 不一致"
                ));
            }
            variants.push(ident.to_string());
            expect_variant = false;
            i = next;
            continue;
        }
        i += 1;
    }

    if brace_depth != 0 {
        return Err(format!("`pub enum {enum_name}` 枚举体大括号未闭合"));
    }
    if variants.is_empty() {
        return Err(format!("`pub enum {enum_name}` 未解析到任何变体"));
    }
    Ok(variants)
}

fn generate_wire_tags_header(
    proto: &ProtocolDef,
    req_variants: &[String],
    resp_variants: &[String],
) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("#pragma once\n");
    out.push_str("#include <cstdint>\n\n");
    out.push_str("namespace taishen::wire {\n\n");
    out.push_str(&format!(
        "constexpr uint32_t kProtocolVersion = {};\n\n",
        proto.version
    ));
    out.push_str("// RuntimeRequest（顺序即判别值，真源：crates/runtime/src/wire.rs）\n");
    for (idx, name) in req_variants.iter().enumerate() {
        out.push_str(&format!("constexpr uint32_t kReq{name} = {idx};\n"));
    }
    out.push_str("\n// RuntimeResponse\n");
    for (idx, name) in resp_variants.iter().enumerate() {
        out.push_str(&format!("constexpr uint32_t kResp{name} = {idx};\n"));
    }
    out.push_str("\n} // namespace taishen::wire\n");
    out
}

fn generate_key_intent_tags_header(variants: &[String]) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("#pragma once\n");
    out.push_str("#include <cstdint>\n\n");
    out.push_str("namespace taishen::keyintent {\n\n");
    out.push_str("// KeyIntent（顺序即判别值，真源：crates/protocol/src/lib.rs）\n");
    for (idx, name) in variants.iter().enumerate() {
        out.push_str(&format!("constexpr uint32_t kTag{name} = {idx};\n"));
    }
    out.push_str(&format!(
        "\nconstexpr uint32_t kKeyIntentCount = {};\n",
        variants.len()
    ));
    out.push_str("\n} // namespace taishen::keyintent\n");
    out
}

fn generate_input_event_tags_header(variants: &[String]) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("#pragma once\n");
    out.push_str("#include <cstdint>\n\n");
    out.push_str("namespace taishen::inputevent {\n\n");
    out.push_str("// InputEvent（顺序即判别值，真源：crates/protocol/src/lib.rs）\n");
    for (idx, name) in variants.iter().enumerate() {
        out.push_str(&format!("constexpr uint32_t kTag{name} = {idx};\n"));
    }
    out.push_str(&format!(
        "\nconstexpr uint32_t kInputEventCount = {};\n",
        variants.len()
    ));
    out.push_str("\n} // namespace taishen::inputevent\n");
    out
}

fn generate_markdown(defs: &[SettingDef]) -> String {
    let mut out = String::new();
    out.push_str("<!-- @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT. -->\n\n");
    out.push_str("# 泰深输入法设置项 Schema 清单\n\n");
    out.push_str(&format!(
        "> 单一真源：`crates/schema/settings.toml`（共 {} 项）\n\n",
        defs.len()
    ));
    out.push_str("| Key | 类型 | 默认值 | 范围 | 页面 | 控件 | 影响 classify | i18n |\n");
    out.push_str("|---|---|---|---|---|---|---|---|\n");
    for d in defs {
        let rng = d
            .range
            .map(|[a, b]| format!("{a}..={b}"))
            .unwrap_or_else(|| "—".to_string());
        let aff = if d.affects_classify { "是" } else { "否" };
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | {} | `{}` | `{}` | {} | `{}` |\n",
            d.key,
            d.kind,
            format_default(&d.default),
            rng,
            d.page,
            d.control,
            aff,
            d.i18n
        ));
    }
    out
}

fn generate_json_schema(defs: &[SettingDef]) -> String {
    let mut props = serde_json::Map::new();
    for d in defs {
        let mut obj = serde_json::Map::new();
        let js_type = match d.kind.as_str() {
            "int" => "integer",
            "bool" => "boolean",
            "list" => "array",
            _ => "string",
        };
        obj.insert("type".into(), serde_json::Value::String(js_type.into()));
        if let Some([lo, hi]) = d.range {
            obj.insert("minimum".into(), serde_json::Value::from(lo));
            obj.insert("maximum".into(), serde_json::Value::from(hi));
        }
        obj.insert("x-page".into(), serde_json::Value::String(d.page.clone()));
        obj.insert(
            "x-affects-classify".into(),
            serde_json::Value::Bool(d.affects_classify),
        );
        props.insert(d.key.clone(), serde_json::Value::Object(obj));
    }
    let mut root = serde_json::Map::new();
    root.insert(
        "$schema".into(),
        serde_json::Value::String("https://json-schema.org/draft/2020-12/schema".into()),
    );
    root.insert(
        "title".into(),
        serde_json::Value::String("TaishenIME Settings Schema".into()),
    );
    root.insert("type".into(), serde_json::Value::String("object".into()));
    root.insert("properties".into(), serde_json::Value::Object(props));
    serde_json::to_string_pretty(&serde_json::Value::Object(root)).unwrap() + "\n"
}

/// 生成 `crates/protocol/src/generated_ranking_weights.rs`（S3-1 B7a）。
/// 字段清单与类型严格对齐 D5.2 表；BASELINE 常量取自 TOML 实际值；
/// WEIGHT_BOUNDS 覆盖全部 `[bounds.<field>]` 条目（按名排序，保证幂等）。
fn generate_ranking_weights_rust(f: &RankingWeightsFile) -> Result<String, String> {
    if f.bounds.is_empty() {
        return Err("ranking_weights.toml: [bounds] 不能为空".into());
    }
    // (字段名, 类型, 基线值) —— 结构体定义与 BASELINE 常量共用同一清单，防漂移
    let fields: [(&str, &str, String); 41] = [
        ("schema_version", "u32", f.meta.schema_version.to_string()),
        (
            "respect_user_pin_demote",
            "bool",
            f.invariants.respect_user_pin_demote.to_string(),
        ),
        (
            "credible_exact_freq",
            "u32",
            f.credibility.credible_exact_freq.to_string(),
        ),
        (
            "credible_single_char_freq",
            "u32",
            f.credibility.credible_single_char_freq.to_string(),
        ),
        (
            "low_freq_exact_word_threshold",
            "u32",
            f.credibility.low_freq_exact_word_threshold.to_string(),
        ),
        (
            "english_prefix_demote_oov",
            "u32",
            f.credibility.english_prefix_demote_oov.to_string(),
        ),
        (
            "enable_rare_demote",
            "bool",
            f.credibility.enable_rare_demote.to_string(),
        ),
        (
            "enable_lm_freq_calibration",
            "bool",
            f.credibility.enable_lm_freq_calibration.to_string(),
        ),
        (
            "single_initial_user_log_scale",
            "u32",
            f.user_memory.single_initial_user_log_scale.to_string(),
        ),
        (
            "single_initial_common_top100_bonus",
            "u32",
            f.user_memory.single_initial_common_top100_bonus.to_string(),
        ),
        (
            "context_weight_cap",
            "u32",
            f.context.context_weight_cap.to_string(),
        ),
        (
            "context_builtin_weight",
            "u32",
            f.context.context_builtin_weight.to_string(),
        ),
        (
            "bigram_min_count",
            "u32",
            f.context.bigram_min_count.to_string(),
        ),
        (
            "context_tier1_min_lift",
            "u8",
            f.context.context_tier1_min_lift.to_string(),
        ),
        (
            "abbrev_penalty_q20",
            "i64",
            f.sentence.abbrev_penalty_q20.to_string(),
        ),
        ("edit_cost_q20", "i64", f.sentence.edit_cost_q20.to_string()),
        (
            "low_freq_cutoff",
            "u32",
            f.sentence.low_freq_cutoff.to_string(),
        ),
        (
            "low_freq_penalty_q20",
            "i64",
            f.sentence.low_freq_penalty_q20.to_string(),
        ),
        (
            "two_char_strong_score_q20",
            "i64",
            f.sentence.two_char_strong_score_q20.to_string(),
        ),
        (
            "two_char_margin_score_q20",
            "i64",
            f.sentence.two_char_margin_score_q20.to_string(),
        ),
        (
            "sentence_delta_limit_q20",
            "i64",
            f.sentence.sentence_delta_limit_q20.to_string(),
        ),
        (
            "sentence_abbrev_delta_limit_q20",
            "i64",
            f.sentence.sentence_abbrev_delta_limit_q20.to_string(),
        ),
        (
            "sentence_alt_split_delta_limit_q20",
            "i64",
            f.sentence.sentence_alt_split_delta_limit_q20.to_string(),
        ),
        (
            "sentence_lm_floor_q20",
            "i64",
            f.sentence.sentence_lm_floor_q20.to_string(),
        ),
        (
            "phrase_group_consensus_lift_q20",
            "i64",
            f.sentence.phrase_group_consensus_lift_q20.to_string(),
        ),
        (
            "neural_lm_weight_milli",
            "i64",
            f.neural_lm.neural_lm_weight_milli.to_string(),
        ),
        (
            "neural_rerank_top_n",
            "u16",
            f.neural_lm.neural_rerank_top_n.to_string(),
        ),
        (
            "neural_beam_width",
            "u16",
            f.neural_lm.neural_beam_width.to_string(),
        ),
        (
            "neural_sentence_lm_floor_q20",
            "i64",
            f.neural_lm.neural_sentence_lm_floor_q20.to_string(),
        ),
        ("enabled", "bool", f.linear_tiebreak.enabled.to_string()),
        (
            "w_user_decay_milli",
            "i32",
            f.linear_tiebreak.w_user_decay_milli.to_string(),
        ),
        (
            "w_ctx_lift_milli",
            "i32",
            f.linear_tiebreak.w_ctx_lift_milli.to_string(),
        ),
        (
            "w_lex_freq_milli",
            "i32",
            f.linear_tiebreak.w_lex_freq_milli.to_string(),
        ),
        (
            "w_neural_milli",
            "i32",
            f.linear_tiebreak.w_neural_milli.to_string(),
        ),
        (
            "cluster_slot_limit",
            "u8",
            f.filter.cluster_slot_limit.to_string(),
        ),
        (
            "page1_sentence_limit",
            "u8",
            f.filter.page1_sentence_limit.to_string(),
        ),
        (
            "long_sentence_limit",
            "u8",
            f.filter.long_sentence_limit.to_string(),
        ),
        (
            "long_sentence_secondary_cap",
            "u8",
            f.filter.long_sentence_secondary_cap.to_string(),
        ),
        (
            "page1_completion_limit",
            "u8",
            f.filter.page1_completion_limit.to_string(),
        ),
        (
            "symbol_hint_slot",
            "u8",
            f.filter.symbol_hint_slot.to_string(),
        ),
        (
            "max_cand_word_len",
            "u8",
            f.filter.max_cand_word_len.to_string(),
        ),
    ];

    let mut out = String::new();
    out.push_str("// @generated by cargo run -p xtask -- codegen. DO NOT EDIT.\n");
    out.push_str("//! 唯一真源：`crates/schema/ranking_weights.toml`（S3-1 D5.2），手改会被 codegen 覆盖。\n");
    out.push_str(
        "//! 零浮点：对数概率/阈值一律定点整数（Q20：1.0 = 1_048_576；毫分比：1.0 = 1000）。\n",
    );
    out.push('\n');
    out.push_str("/// 排序权重强类型（零浮点，N5）；字段名与 `ranking_weights.toml` 一致。\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct RankingWeights {\n");
    for (name, ty, _) in &fields {
        out.push_str(&format!("    pub {name}: {ty},\n"));
    }
    out.push_str("}\n\n");
    out.push_str("/// 基线排序权重（100% 等价基线 8d0ba4c；CI `git diff --exit-code` 防漂移）。\n");
    out.push_str("pub const BASELINE_RANKING_WEIGHTS: RankingWeights = RankingWeights {\n");
    for (name, _, val) in &fields {
        out.push_str(&format!("    {name}: {val},\n"));
    }
    out.push_str("};\n\n");
    out.push_str("/// 单个可调权重的边界元数据（S3-4 坐标下降搜索空间）。\n");
    out.push_str("pub struct WeightBound {\n");
    out.push_str("    pub name: &'static str,\n");
    out.push_str("    pub min: i64,\n");
    out.push_str("    pub max: i64,\n");
    out.push_str("    pub step: i64,\n");
    out.push_str("    pub tunable: bool,\n");
    out.push_str("}\n\n");
    out.push_str("/// 全部可调权重边界表（按名排序，与 TOML `[bounds.<field>]` 一一对应）。\n");
    out.push_str("pub const WEIGHT_BOUNDS: &[WeightBound] = &[\n");
    for (name, b) in &f.bounds {
        // rustfmt struct_lit_width 默认 18：超过即展开多行。生成器直接输出多行形态，
        // 保证 codegen 输出 == rustfmt 输出（幂等 + `fmt --check` 零漂移）。
        out.push_str(&format!("    WeightBound {{\n        name: \"{name}\",\n"));
        out.push_str(&format!(
            "        min: {},\n        max: {},\n",
            b.min, b.max
        ));
        out.push_str(&format!(
            "        step: {},\n        tunable: {},\n    }},\n",
            b.step, b.tunable
        ));
    }
    out.push_str("];\n");
    Ok(out)
}

/// 校验 syllables.toml（S3-1 B7c-2）：非空、无重复、全小写 ASCII 字母、严格字典序递增。
fn validate_syllables(f: &SyllablesFile) -> Result<(), String> {
    if f.meta.schema_version != 1 {
        return Err(format!(
            "syllables.toml: 不支持的 schema_version {}",
            f.meta.schema_version
        ));
    }
    if f.syllables.is_empty() {
        return Err("syllables.toml: syllables 不能为空".into());
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut prev: Option<&str> = None;
    for s in &f.syllables {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(format!(
                "syllables.toml: 音节 {s:?} 必须为非空全小写 ASCII 字母"
            ));
        }
        if !seen.insert(s) {
            return Err(format!("syllables.toml: 重复音节 {s:?}"));
        }
        if let Some(p) = prev
            && p >= s.as_str()
        {
            return Err(format!(
                "syllables.toml: 音节须严格字典序递增：{p:?} >= {s:?}"
            ));
        }
        prev = Some(s.as_str());
    }
    Ok(())
}

/// 从 record.rs 解析全部 StageId 常量名（匹配 `pub const <NAME>: Self = Self(<数字>);`）。
fn parse_stage_id_names(record_rs: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in record_rs.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("pub const ") else {
            continue;
        };
        let Some((name, tail)) = rest.split_once(": Self = Self(") else {
            continue;
        };
        let Some(num) = tail.strip_suffix(");") else {
            continue;
        };
        if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
            names.insert(name.to_string());
        }
    }
    names
}

/// 校验 stages.toml（S3-1 B7c-2）：每个阶段名须在 record.rs 有对应 pub const，
/// 两列表各自无重复，且不得包含 UNKNOWN。
fn validate_stages(st: &StagesFile, record_rs: &str) -> Result<(), String> {
    if st.meta.schema_version != 1 {
        return Err(format!(
            "stages.toml: 不支持的 schema_version {}",
            st.meta.schema_version
        ));
    }
    let names = parse_stage_id_names(record_rs);
    if names.is_empty() {
        return Err("stages.toml: 未能从 record.rs 解析出任何 StageId 常量".into());
    }
    for (channel, list) in [
        ("full_pinyin", &st.full_pinyin.stages),
        ("shuangpin", &st.shuangpin.stages),
    ] {
        if list.is_empty() {
            return Err(format!("stages.toml: [{channel}].stages 不能为空"));
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for name in list {
            if name == "UNKNOWN" {
                return Err(format!("stages.toml: [{channel}].stages 不得包含 UNKNOWN"));
            }
            if !names.contains(name.as_str()) {
                return Err(format!(
                    "stages.toml: [{channel}].stages 含未知阶段 {name:?}（record.rs 无对应 pub const）"
                ));
            }
            if !seen.insert(name.as_str()) {
                return Err(format!("stages.toml: [{channel}].stages 重复阶段 {name:?}"));
            }
        }
    }
    Ok(())
}

/// 校验 settings.toml 与 shuangpin.toml 一致性（S3-1 B7c-2）：
/// `shuangpin_scheme` 的 default 必须是某方案 id，且 `shuangpin` 键存在。
fn validate_settings_scheme(settings: &[SettingDef], sp: &ShuangpinFile) -> Result<(), String> {
    let mut scheme_default: Option<String> = None;
    let mut has_shuangpin = false;
    for s in settings {
        match s.key.as_str() {
            "shuangpin_scheme" => match &s.default {
                toml::Value::String(v) => scheme_default = Some(v.clone()),
                other => {
                    return Err(format!(
                        "settings.toml: shuangpin_scheme default 必须为字符串，得到 {other}"
                    ));
                }
            },
            "shuangpin" => has_shuangpin = true,
            _ => {}
        }
    }
    let Some(def) = scheme_default else {
        return Err("settings.toml: 缺少 key = \"shuangpin_scheme\"".into());
    };
    if !sp.schemes.contains_key(&def) {
        return Err(format!(
            "settings.toml: shuangpin_scheme default {def:?} 不是 shuangpin.toml 中的方案 id"
        ));
    }
    if !has_shuangpin {
        return Err("settings.toml: 缺少 key = \"shuangpin\"".into());
    }
    Ok(())
}

/// 全音节闭合性检查（纯静态，S3-1 B7c-2）：对每套方案、每个音节，剥掉最长声母后
/// 余下韵母必须存在于该方案 yunmu_to_key 键集中。声母剥离规则与
/// `crates/core/src/shuangpin.rs` 的 `Scheme::split` 一致：zh/ch/sh 优先（长 2），
/// 否则首字母在 SINGLE_SHENGMU 中剥 1 字符，零声母音节整串当韵母。
fn validate_syllable_closure(syllables: &[String], sp: &ShuangpinFile) -> Result<(), String> {
    const SINGLE_SHENGMU: &[u8] = b"bpmfdtnlgkhjqxrzcsyw";
    let mut failures: Vec<String> = Vec::new();
    for (scheme_name, scheme) in &sp.schemes {
        for syl in syllables {
            let bytes = syl.as_bytes();
            let yunmu = if bytes.len() > 2
                && (syl.starts_with("zh") || syl.starts_with("ch") || syl.starts_with("sh"))
            {
                &syl[2..]
            } else if bytes.len() > 1 && SINGLE_SHENGMU.contains(&bytes[0]) {
                &syl[1..]
            } else {
                syl.as_str()
            };
            if !scheme.yunmu_to_key.contains_key(yunmu) {
                failures.push(format!(
                    "{scheme_name}: {syl} -> 韵母 {yunmu:?} 不在 yunmu_to_key"
                ));
            }
        }
    }
    if !failures.is_empty() {
        let shown: Vec<&str> = failures.iter().take(10).map(String::as_str).collect();
        return Err(format!(
            "音节闭合性检查失败（共 {} 条，列出前 10）：{}",
            failures.len(),
            shown.join("; ")
        ));
    }
    Ok(())
}

/// 生成 `crates/dict/src/generated_syllables.rs`（S3-1 B7c-2）。
/// 校验门见 [`validate_syllables`]；数组体按 rustfmt 实测贪心换行（行宽 ≤ 99）输出，
/// 保证 codegen 产物 == rustfmt 输出（幂等 + `fmt --check` 零漂移）。
fn generate_syllables_rust(f: &SyllablesFile) -> Result<String, String> {
    validate_syllables(f)?;
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("// 单一真源：crates/schema/channels/syllables.toml\n\n");
    out.push_str("/// 全部合法拼音音节表（含词库实际使用的边缘音节）。\n");
    out.push_str("pub const VALID_SYLLABLES: &[&str] = &[\n");
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::from("    ");
    let mut cur_w = 4usize;
    for s in &f.syllables {
        let rendered = format!("{s:?},");
        let first_on_line = cur == "    ";
        let mut add = if first_on_line {
            rendered.len()
        } else {
            rendered.len() + 1
        };
        if !first_on_line && cur_w + add > 99 {
            lines.push(std::mem::take(&mut cur));
            cur = String::from("    ");
            cur_w = 4;
            add = rendered.len();
        }
        if cur != "    " {
            cur.push(' ');
        }
        cur.push_str(&rendered);
        cur_w += add;
    }
    if cur != "    " {
        lines.push(cur);
    }
    for l in &lines {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str("];\n");
    Ok(out)
}

/// 生成 `crates/core/src/generated_channels.rs`（S3-1 B7c-1）。
///
/// 校验门（任一不满足即返回 Err，codegen 退出码非 0）：
/// 1. `[shengmu]` 的 zh/ch/sh 各映射到单个字符；
/// 2. `[schemes]` 恰为 mspy/flypy/zrm（sogou 复用 mspy 表，不单独定义），
///    且每方案 id 等于表名、shengmu 字段为 "ms"（顶层 `[shengmu]` 表即 SM_MS 唯一数据源）；
/// 3. 每方案 y2k 值与 k2y 键均为单字符，且两表双向一致：
///    - y2k→k2y 严格：y2k 每个 (yunmu, key) 必须出现在 k2y[key]；
///    - k2y→y2k 允许「双键可达扩展项」（如 mspy 'v' 键挂 ve/ue，其主键 't'
///      的 k2y 列表亦覆盖），其余情况必须存在 (yunmu, key)；
/// 4. 三套方案 yunmu 集合完全相同（集合相等，允许映射到不同键）；
/// 5. （S3-1 B7c-2）stages.toml 每个阶段名须在 record.rs 有对应 pub const、
///    两列表各自无重复、不含 UNKNOWN（见 [`validate_stages`]）。
fn generate_channels_rust(
    f: &ShuangpinFile,
    st: &StagesFile,
    record_rs: &str,
) -> Result<String, String> {
    if f.meta.schema_version != 1 {
        return Err(format!(
            "shuangpin.toml: 不支持的 schema_version {}",
            f.meta.schema_version
        ));
    }
    for name in ["zh", "ch", "sh"] {
        match f.shengmu.get(name) {
            None => return Err(format!("shuangpin.toml: [shengmu] 缺少 {name}")),
            Some(v) if v.chars().count() == 1 => {}
            Some(v) => {
                return Err(format!(
                    "shuangpin.toml: [shengmu].{name} 必须为单字符，得到 {v:?}"
                ));
            }
        }
    }
    let expected: BTreeSet<&str> = ["mspy", "flypy", "zrm"].into_iter().collect();
    let got: BTreeSet<&str> = f.schemes.keys().map(String::as_str).collect();
    if got != expected {
        return Err(format!(
            "shuangpin.toml: [schemes] 必须恰为 mspy/flypy/zrm（sogou 复用 mspy 表），得到 {got:?}"
        ));
    }

    let mut yunmu_sets: Vec<BTreeSet<&str>> = Vec::new();
    for (name, s) in &f.schemes {
        if s.id != *name {
            return Err(format!(
                "shuangpin.toml: [schemes.{name}].id 必须等于表名，得到 {:?}",
                s.id
            ));
        }
        if s.shengmu != "ms" {
            return Err(format!(
                "shuangpin.toml: [schemes.{name}].shengmu 当前仅支持 \"ms\"（对应顶层 [shengmu] 表），得到 {:?}",
                s.shengmu
            ));
        }
        for (y, k) in &s.yunmu_to_key {
            if k.chars().count() != 1 {
                return Err(format!(
                    "shuangpin.toml: [schemes.{name}.yunmu_to_key].{y} 必须为单字符，得到 {k:?}"
                ));
            }
        }
        for k in s.key_to_yunmu.keys() {
            if k.chars().count() != 1 {
                return Err(format!(
                    "shuangpin.toml: [schemes.{name}.key_to_yunmu] 键 {k:?} 必须为单字符"
                ));
            }
        }
        for (y, k) in &s.yunmu_to_key {
            match s.key_to_yunmu.get(k) {
                Some(list) if list.iter().any(|v| v == y) => {}
                _ => {
                    return Err(format!(
                        "shuangpin.toml: [schemes.{name}] yunmu_to_key 有 {y}→{k}，但 key_to_yunmu[{k:?}] 不含 {y}"
                    ));
                }
            }
        }
        for (k, list) in &s.key_to_yunmu {
            for y in list {
                let covered = s.yunmu_to_key.get(y).is_some_and(|k2| {
                    k2 == k
                        || s.key_to_yunmu
                            .get(k2)
                            .is_some_and(|l| l.iter().any(|v| v == y))
                });
                if !covered {
                    return Err(format!(
                        "shuangpin.toml: [schemes.{name}.key_to_yunmu].{k:?} 含 {y}，但 yunmu_to_key 无对应映射"
                    ));
                }
            }
        }
        yunmu_sets.push(s.yunmu_to_key.keys().map(String::as_str).collect());
    }
    if yunmu_sets[0] != yunmu_sets[1] || yunmu_sets[1] != yunmu_sets[2] {
        return Err("shuangpin.toml: 三套方案 yunmu 集合不相同".into());
    }
    validate_stages(st, record_rs)?;

    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str("// 单一真源：crates/schema/channels/shuangpin.toml, crates/schema/channels/stages.toml\n\n");
    out.push_str("use crate::pipeline::record::StageId;\n\n");

    out.push_str("/// 声母表（zh/ch/sh 映射，微软系通用）\n");
    // 单行输出，与 rustfmt 一致（3 条目不超宽，rustfmt 会折叠为单行）
    let sm_entries: Vec<String> = ["zh", "ch", "sh"]
        .iter()
        .map(|name| {
            let v = f.shengmu[*name].chars().next().unwrap();
            format!("({name:?}, {v:?})")
        })
        .collect();
    out.push_str(&format!(
        "pub(crate) static SM_MS: &[(&str, char)] = &[{}];\n\n",
        sm_entries.join(", ")
    ));

    for (name, prefix) in [("mspy", "MSPY"), ("flypy", "FY"), ("zrm", "ZR")] {
        let s = &f.schemes[name];
        out.push_str(&format!(
            "pub(crate) static {prefix}_Y2K: &[(&str, char)] = &[\n"
        ));
        for (y, k) in &s.yunmu_to_key {
            let kc = k.chars().next().unwrap();
            out.push_str(&format!("    ({y:?}, {kc:?}),\n"));
        }
        out.push_str("];\n\n");

        out.push_str(&format!(
            "pub(crate) static {prefix}_K2Y: &[(char, &[&str])] = &[\n"
        ));
        // 顺序与原手写表一致：非 ';' 键按 ASCII 序，';' 置末
        for (k, list) in &s.key_to_yunmu {
            if k == ";" {
                continue;
            }
            let kc = k.chars().next().unwrap();
            let ys: Vec<String> = list.iter().map(|y| format!("{y:?}")).collect();
            out.push_str(&format!("    ({kc:?}, &[{}]),\n", ys.join(", ")));
        }
        if let Some(list) = s.key_to_yunmu.get(";") {
            let ys: Vec<String> = list.iter().map(|y| format!("{y:?}")).collect();
            out.push_str(&format!("    (';', &[{}]),\n", ys.join(", ")));
        }
        out.push_str("];\n\n");
    }
    // S3-1 B7c-2：追加信道阶段位图（单一真源：stages.toml）。
    out.push_str("/// 全拼信道启用的召回阶段。\n");
    out.push_str("pub(crate) const FULL_PINYIN_STAGES: &[StageId] = &[\n");
    for name in &st.full_pinyin.stages {
        out.push_str(&format!("    StageId::{name},\n"));
    }
    out.push_str("];\n\n");
    out.push_str("/// 双拼信道启用的召回阶段（不含 QWERTY 全拼纠错、简拼 Combo 与符号直出槽）。\n");
    out.push_str("pub(crate) const SHUANGPIN_STAGES: &[StageId] = &[\n");
    for name in &st.shuangpin.stages {
        out.push_str(&format!("    StageId::{name},\n"));
    }
    out.push_str("];\n");
    Ok(out)
}

fn generate_runtime_classify_tables(
    win_km: &KeymapFile,
    mac_km: &KeymapFile,
    punct: &PunctFstFile,
) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT.\n");
    out.push_str(
        "// 单一真源：crates/schema/keymaps/{win,mac}.toml & crates/schema/punct_fst.toml\n\n",
    );
    out.push_str("#[derive(Clone, Copy, Debug)]\n");
    out.push_str("pub struct KeymapBindDef {\n");
    out.push_str("    pub code: u32,\n");
    out.push_str("    pub keypad: bool,\n");
    out.push_str("    pub mods: &'static [&'static str],\n");
    out.push_str("    pub intent: &'static str,\n");
    out.push_str("    pub when_setting: Option<&'static str>,\n");
    out.push_str("}\n\n");

    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct PunctPairDef {\n");
    out.push_str("    pub open: char,\n");
    out.push_str("    pub close: char,\n");
    out.push_str("    pub caret_delta: i8,\n");
    out.push_str("}\n\n");

    out.push_str("#[derive(Clone, Copy, Debug)]\n");
    out.push_str("pub struct PunctTransitionDef {\n");
    out.push_str("    pub on: &'static str,\n");
    out.push_str("    pub shift: bool,\n");
    out.push_str("    pub guard: Option<&'static str>,\n");
    out.push_str("    pub out: &'static str,\n");
    out.push_str("    pub caret_delta: i8,\n");
    out.push_str("    pub toggle_double_quote: bool,\n");
    out.push_str("    pub toggle_single_quote: bool,\n");
    out.push_str("    pub set_after_digit: Option<bool>,\n");
    out.push_str("}\n\n");

    let emit_keymap = |dst: &mut String, const_name: &str, km: &KeymapFile| {
        dst.push_str(&format!("pub const {const_name}: &[KeymapBindDef] = &[\n"));
        for b in &km.bind {
            let mods_lit: Vec<String> = b.mods.iter().map(|m| format!("{m:?}")).collect();
            let when_lit = match &b.when_setting {
                Some(s) => format!("Some({s:?})"),
                None => "None".to_string(),
            };
            dst.push_str("    KeymapBindDef {\n");
            dst.push_str(&format!("        code: 0x{:02X},\n", b.code));
            dst.push_str(&format!("        keypad: {},\n", b.keypad));
            dst.push_str(&format!("        mods: &[{}],\n", mods_lit.join(", ")));
            dst.push_str(&format!("        intent: {:?},\n", b.intent));
            dst.push_str(&format!("        when_setting: {when_lit},\n"));
            dst.push_str("    },\n");
        }
        dst.push_str("];\n\n");
    };
    emit_keymap(&mut out, "WIN_KEYMAP_BINDS", win_km);
    emit_keymap(&mut out, "MAC_KEYMAP_BINDS", mac_km);

    out.push_str("pub const PUNCT_PAIRS: &[PunctPairDef] = &[\n");
    for p in &punct.pair {
        let open_ch = p.open.chars().next().expect("pair open char");
        let close_ch = p.close.chars().next().expect("pair close char");
        out.push_str("    PunctPairDef {\n");
        out.push_str(&format!("        open: {open_ch:?},\n"));
        out.push_str(&format!("        close: {close_ch:?},\n"));
        out.push_str(&format!("        caret_delta: {},\n", p.caret_delta));
        out.push_str("    },\n");
    }
    out.push_str("];\n\n");

    out.push_str("pub const PUNCT_TRANSITIONS: &[PunctTransitionDef] = &[\n");
    for t in &punct.transition {
        let guard_lit = match &t.guard {
            Some(s) => format!("Some({s:?})"),
            None => "None".to_string(),
        };
        let sad_lit = match t.set_after_digit {
            Some(v) => format!("Some({v})"),
            None => "None".to_string(),
        };
        out.push_str("    PunctTransitionDef {\n");
        out.push_str(&format!("        on: {:?},\n", t.on));
        out.push_str(&format!("        shift: {},\n", t.shift));
        out.push_str(&format!("        guard: {guard_lit},\n"));
        out.push_str(&format!("        out: {:?},\n", t.out));
        out.push_str(&format!("        caret_delta: {},\n", t.caret_delta));
        out.push_str(&format!(
            "        toggle_double_quote: {},\n",
            t.toggle_double_quote
        ));
        out.push_str(&format!(
            "        toggle_single_quote: {},\n",
            t.toggle_single_quote
        ));
        out.push_str(&format!("        set_after_digit: {sad_lit},\n"));
        out.push_str("    },\n");
    }
    out.push_str("];\n");
    out
}

fn extract_setting_refs(expr: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let mut rest = expr;
    while let Some(pos) = rest.find("setting.") {
        let after = &rest[pos + "setting.".len()..];
        let key: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !key.is_empty() {
            refs.push(key);
        }
        rest = after;
    }
    refs
}

#[derive(Clone, Copy, Default)]
struct ParsedPunctGuard {
    pair_punct: Option<bool>,
    double_quote_open: Option<bool>,
    single_quote_open: Option<bool>,
    after_digit: Option<bool>,
}

fn parse_punct_guard(guard: Option<&str>) -> Result<ParsedPunctGuard, String> {
    let mut g = ParsedPunctGuard::default();
    let Some(raw) = guard else {
        return Ok(g);
    };
    for part in raw.split("&&") {
        let clause = part.trim();
        if clause.is_empty() {
            continue;
        }
        let Some((lhs, rhs)) = clause.split_once("==") else {
            return Err(format!("punct_fst.toml 非法 guard 子句: `{clause}`"));
        };
        let val = match rhs.trim() {
            "true" => true,
            "false" => false,
            other => return Err(format!("punct_fst.toml guard 非法布尔值: `{other}`")),
        };
        match lhs.trim() {
            "pair_punct" => g.pair_punct = Some(val),
            "double_quote_open" => g.double_quote_open = Some(val),
            "single_quote_open" => g.single_quote_open = Some(val),
            "after_digit" => g.after_digit = Some(val),
            other => return Err(format!("punct_fst.toml guard 未知变量: `{other}`")),
        }
    }
    Ok(g)
}

#[derive(Clone, Copy, Debug)]
struct PunctReachSummary {
    reachable: usize,
    unreachable: usize,
    dead: usize,
}

fn validate_all_schemas(
    root: &Path,
    proto: &ProtocolDef,
    settings: &[SettingDef],
    ranking: &RankingWeightsFile,
) -> Result<PunctReachSummary, Vec<String>> {
    let mut errs = Vec::new();

    // 1. protocol.toml 不变量
    if proto.version == 0 || proto.isa_version == 0 {
        errs.push("protocol.toml: version 与 isa_version 必须 >= 1".into());
    }
    if !(proto.min_ipc_version <= proto.current_ipc_version
        && proto.current_ipc_version <= proto.planned_ipc_version)
    {
        errs.push(
            "protocol.toml: 必须满足 min_ipc_version <= current_ipc_version <= planned_ipc_version"
                .into(),
        );
    }
    if proto.edit_state_max_bytes == 0 || proto.edit_state_max_bytes > 2048 {
        errs.push("protocol.toml: edit_state_max_bytes 必须在 1..=2048 范围内 (N4)".into());
    }

    // 2. settings.toml 唯一性与类型/范围校验
    let mut setting_map: BTreeMap<&str, bool> = BTreeMap::new();
    for s in settings {
        if setting_map
            .insert(s.key.as_str(), s.affects_classify)
            .is_some()
        {
            errs.push(format!("settings.toml: 重复键 `{}`", s.key));
        }
        if !matches!(s.kind.as_str(), "bool" | "int" | "string" | "list") {
            errs.push(format!(
                "settings.toml: 键 `{}` 非法类型 `{}`",
                s.key, s.kind
            ));
        }
        if let Some([lo, hi]) = s.range
            && lo > hi
        {
            errs.push(format!(
                "settings.toml: 键 `{}` 范围非法 [{lo}, {hi}]",
                s.key
            ));
        }
    }

    // 2b. ranking_weights.toml 硬校验（S3-1 B7a：N10 硬锁 + schema 版本 + bounds 合法性）
    if ranking.meta.schema_version != 1 {
        errs.push(format!(
            "ranking_weights.toml: [meta].schema_version 必须为 1（实际 {}）",
            ranking.meta.schema_version
        ));
    }
    if !ranking.invariants.respect_user_pin_demote {
        errs.push(
            "ranking_weights.toml: [invariants].respect_user_pin_demote 必须为 true（N10 硬锁，false 拒绝加载）"
                .into(),
        );
    }
    for (name, b) in &ranking.bounds {
        if b.min > b.max {
            errs.push(format!(
                "ranking_weights.toml: [bounds.{name}] min 不得大于 max"
            ));
        }
        if b.step <= 0 {
            errs.push(format!(
                "ranking_weights.toml: [bounds.{name}] step 必须为正整数"
            ));
        }
    }

    // 3. classify.toml 语法、规则唯一性、verdict 合法性及 setting 引用闭环
    let classify_raw = fs::read_to_string(root.join("crates/schema/classify.toml"))
        .expect("read crates/schema/classify.toml");
    let classify: ClassifyFile = toml::from_str(&classify_raw).expect("parse classify.toml");
    if classify.meta.isa_target != proto.isa_version {
        errs.push(format!(
            "classify.toml: isa_target={} != protocol.isa_version={}",
            classify.meta.isa_target, proto.isa_version
        ));
    }
    if classify.meta.alpha_fields.is_empty() {
        errs.push("classify.toml: alpha_fields 不能为空".into());
    }
    let mut rule_ids = BTreeSet::new();
    for r in &classify.rule {
        if r.id.is_empty() || !rule_ids.insert(r.id.as_str()) {
            errs.push(format!("classify.toml: 规则 id 缺失或重复 `{}`", r.id));
        }
        if !matches!(r.verdict.as_str(), "Pass" | "Eat" | "EatAndStep") {
            errs.push(format!(
                "classify.toml: 规则 `{}` 非法 verdict `{}`",
                r.id, r.verdict
            ));
        }
        for key in extract_setting_refs(&r.when) {
            match setting_map.get(key.as_str()) {
                None => errs.push(format!(
                    "classify.toml: 规则 `{}` 引用了不存在的设置键 `setting.{key}`",
                    r.id
                )),
                Some(false) => errs.push(format!(
                    "classify.toml: 规则 `{}` 引用 `setting.{key}`，但其 affects_classify=false",
                    r.id
                )),
                Some(true) => {}
            }
        }
    }

    // 4. punct_fst.toml 配对数量、唯一性与转移完整性
    let punct_raw = fs::read_to_string(root.join("crates/schema/punct_fst.toml"))
        .expect("read crates/schema/punct_fst.toml");
    let punct: PunctFstFile = toml::from_str(&punct_raw).expect("parse punct_fst.toml");
    if punct.meta.isa_target != proto.isa_version {
        errs.push(format!(
            "punct_fst.toml: isa_target={} != protocol.isa_version={}",
            punct.meta.isa_target, proto.isa_version
        ));
    }
    if punct.meta.pair_count != punct.pair.len() {
        errs.push(format!(
            "punct_fst.toml: meta.pair_count={} != 实际 [[pair]] 数量 {}",
            punct.meta.pair_count,
            punct.pair.len()
        ));
    }
    let mut opens = BTreeSet::new();
    for pair in &punct.pair {
        if pair.open.is_empty() || pair.close.is_empty() || !opens.insert(pair.open.as_str()) {
            errs.push(format!(
                "punct_fst.toml: 配对符号非法或重复 ({:?}, {:?})",
                pair.open, pair.close
            ));
        }
    }
    let mut trans_ids = BTreeSet::new();
    let mut parsed_punct: Vec<(&PunctTransition, ParsedPunctGuard)> =
        Vec::with_capacity(punct.transition.len());
    for t in &punct.transition {
        if t.id.is_empty() || !trans_ids.insert(t.id.as_str()) {
            errs.push(format!("punct_fst.toml: 转移 id 缺失或重复 `{}`", t.id));
        }
        if t.on.is_empty() || t.out.is_empty() {
            errs.push(format!("punct_fst.toml: 转移 `{}` 缺少 on 或 out", t.id));
        }
        match parse_punct_guard(t.guard.as_deref()) {
            Ok(g) => parsed_punct.push((t, g)),
            Err(e) => errs.push(e),
        }
    }
    // 4b. 16 态静态转移冲突 + Mealy 状态可达性与死状态校验（S2-2 R2）
    type PunctStateTuple = (bool, bool, bool, bool);
    let matches_guard = |g: &ParsedPunctGuard, s: PunctStateTuple| -> bool {
        g.pair_punct.is_none_or(|v| v == s.0)
            && g.double_quote_open.is_none_or(|v| v == s.1)
            && g.single_quote_open.is_none_or(|v| v == s.2)
            && g.after_digit.is_none_or(|v| v == s.3)
    };
    let mut adj: BTreeMap<PunctStateTuple, Vec<PunctStateTuple>> = BTreeMap::new();
    for pair_punct in [false, true] {
        for dq in [false, true] {
            for sq in [false, true] {
                for ad in [false, true] {
                    let s = (pair_punct, dq, sq, ad);
                    let mut hit_by_key: BTreeMap<(&str, bool), &str> = BTreeMap::new();
                    let mut nexts = Vec::new();
                    for (t, g) in &parsed_punct {
                        if !matches_guard(g, s) {
                            continue;
                        }
                        if let Some(prev) = hit_by_key.insert((t.on.as_str(), t.shift), &t.id) {
                            errs.push(format!(
                                "punct_fst.toml: 转移冲突 ({}, shift={}, pair={}, dq={}, sq={}, ad={}) 同时命中 `{prev}` 与 `{}`",
                                t.on, t.shift, pair_punct, dq, sq, ad, t.id
                            ));
                        }
                        let ns = (
                            pair_punct,
                            dq ^ t.toggle_double_quote,
                            sq ^ t.toggle_single_quote,
                            t.set_after_digit.unwrap_or(ad),
                        );
                        nexts.push(ns);
                    }
                    adj.insert(s, nexts);
                }
            }
        }
    }
    let mut reachable: BTreeSet<PunctStateTuple> = BTreeSet::new();
    let mut q: VecDeque<PunctStateTuple> = VecDeque::new();
    for init in [(false, false, false, false), (true, false, false, false)] {
        if reachable.insert(init) {
            q.push_back(init);
        }
    }
    while let Some(cur) = q.pop_front() {
        if let Some(nexts) = adj.get(&cur) {
            for &ns in nexts {
                if reachable.insert(ns) {
                    q.push_back(ns);
                }
            }
        }
        // 外部数字输入边：将 after_digit 置 true
        let dig_next = (cur.0, cur.1, cur.2, true);
        if reachable.insert(dig_next) {
            q.push_back(dig_next);
        }
    }
    let mut dead_states = Vec::new();
    for &s in &reachable {
        if adj.get(&s).is_none_or(Vec::is_empty) {
            dead_states.push(s);
        }
    }
    if !dead_states.is_empty() {
        errs.push(format!(
            "punct_fst.toml: 存在可达但无任何出边的死状态: {dead_states:?}"
        ));
    }
    let punct_reach = PunctReachSummary {
        reachable: reachable.len(),
        unreachable: 16usize.saturating_sub(reachable.len()),
        dead: dead_states.len(),
    };

    // 5. keymaps/*.toml 解析与 when_setting 闭环校验
    for rel in [
        "crates/schema/keymaps/win.toml",
        "crates/schema/keymaps/mac.toml",
    ] {
        let raw = fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let km: KeymapFile = toml::from_str(&raw).unwrap_or_else(|e| panic!("parse {rel}: {e}"));
        if km.layout.is_empty() || km.platform.is_empty() || km.bind.is_empty() {
            errs.push(format!("{rel}: layout/platform/bind 不能为空"));
        }
        for b in &km.bind {
            if b.intent.is_empty() {
                errs.push(format!("{rel}: code=0x{:X} 缺少 intent", b.code));
            }
            if let Some(ref key) = b.when_setting {
                match setting_map.get(key.as_str()) {
                    None => errs.push(format!(
                        "{rel}: when_setting `{key}` 不存在于 settings.toml"
                    )),
                    Some(false) => errs.push(format!(
                        "{rel}: when_setting `{key}` 在 settings.toml 中 affects_classify=false"
                    )),
                    Some(true) => {}
                }
            }
        }
    }

    // 6. objective.toml 完整校验（委托单一真源 crates/objective，含 exam_hard_constraint 与 [metrics]）
    if let Err(e) = objective::Objective::load(&root.join("crates/schema/objective.toml")) {
        errs.push(format!("objective.toml: {e}"));
    }

    // 7. layouts/android_qwerty.toml 规范坐标边界（A2）
    let lay_raw = fs::read_to_string(root.join("crates/schema/layouts/android_qwerty.toml"))
        .expect("read crates/schema/layouts/android_qwerty.toml");
    let lay: LayoutFile = toml::from_str(&lay_raw).expect("parse android_qwerty.toml");
    if lay.layout.is_empty() || lay.coord_max != 65535 || lay.key.is_empty() {
        errs.push("layouts/android_qwerty.toml: layout/coord_max(65535)/key 校验失败".into());
    }
    for k in &lay.key {
        if k.label.is_empty()
            || k.cx > lay.coord_max
            || k.cy > lay.coord_max
            || k.w > lay.coord_max
            || k.h > lay.coord_max
        {
            errs.push(format!(
                "layouts/android_qwerty.toml: 按键 `{}` 坐标超出 0..={}",
                k.label, lay.coord_max
            ));
        }
    }

    if errs.is_empty() {
        Ok(punct_reach)
    } else {
        Err(errs)
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must sit in repo root")
        .to_path_buf()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let check_only = args.iter().any(|a| a == "--check");
    if args.is_empty() || (args[0] != "codegen" && args[0] != "gen-schema") {
        eprintln!("Usage: cargo run -p xtask -- codegen [--check]");
        return ExitCode::FAILURE;
    }

    let root = repo_root();
    let settings_raw = fs::read_to_string(root.join("crates/schema/settings.toml"))
        .expect("read crates/schema/settings.toml");
    let parsed_settings: SettingsFile = toml::from_str(&settings_raw).expect("parse settings.toml");

    // ini_layout.toml（CANONICAL_LAYOUT 单一真源）+ config_reader.cpp 同源校验。
    let ini_layout_raw = fs::read_to_string(root.join("crates/schema/ini_layout.toml"))
        .expect("read crates/schema/ini_layout.toml");
    let parsed_ini_layout: IniLayoutFile =
        toml::from_str(&ini_layout_raw).expect("parse ini_layout.toml");
    let cpp_source = fs::read_to_string(root.join("platform/windows/src/config_reader.cpp"))
        .expect("read platform/windows/src/config_reader.cpp");
    if let Err(e) = validate_ini_layout(&parsed_ini_layout, &parsed_settings.setting, &cpp_source) {
        eprintln!("[INI-LAYOUT-ERR] {e}");
        return ExitCode::FAILURE;
    }
    let ini_layout_code = match generate_ini_layout_rust(&parsed_ini_layout) {
        Ok(code) => rustfmt_source(&code),
        Err(e) => {
            eprintln!("[INI-LAYOUT-ERR] {e}");
            return ExitCode::FAILURE;
        }
    };

    let proto_raw = fs::read_to_string(root.join("crates/schema/protocol.toml"))
        .expect("read crates/schema/protocol.toml");
    let parsed_proto: ProtocolFile = toml::from_str(&proto_raw).expect("parse protocol.toml");

    let rw_raw = fs::read_to_string(root.join("crates/schema/ranking_weights.toml"))
        .expect("read crates/schema/ranking_weights.toml");
    let parsed_rw: RankingWeightsFile =
        toml::from_str(&rw_raw).expect("parse ranking_weights.toml");

    let punct_reach = match validate_all_schemas(
        &root,
        &parsed_proto.protocol,
        &parsed_settings.setting,
        &parsed_rw,
    ) {
        Ok(summary) => summary,
        Err(errs) => {
            for e in &errs {
                eprintln!("[SCHEMA-ERR] {e}");
            }
            eprintln!("Schema validation failed ({} errors).", errs.len());
            return ExitCode::FAILURE;
        }
    };

    let win_km_raw = fs::read_to_string(root.join("crates/schema/keymaps/win.toml"))
        .expect("read crates/schema/keymaps/win.toml");
    let parsed_win_km: KeymapFile = toml::from_str(&win_km_raw).expect("parse keymaps/win.toml");

    let mac_km_raw = fs::read_to_string(root.join("crates/schema/keymaps/mac.toml"))
        .expect("read crates/schema/keymaps/mac.toml");
    let parsed_mac_km: KeymapFile = toml::from_str(&mac_km_raw).expect("parse keymaps/mac.toml");

    let punct_raw = fs::read_to_string(root.join("crates/schema/punct_fst.toml"))
        .expect("read crates/schema/punct_fst.toml");
    let parsed_punct: PunctFstFile = toml::from_str(&punct_raw).expect("parse punct_fst.toml");

    let wire_raw = fs::read_to_string(root.join("crates/runtime/src/wire.rs"))
        .expect("read crates/runtime/src/wire.rs");
    let req_variants = match parse_rust_enum_variants(&wire_raw, "RuntimeRequest") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[WIRE-ERR] crates/runtime/src/wire.rs: {e}");
            return ExitCode::FAILURE;
        }
    };
    let resp_variants = match parse_rust_enum_variants(&wire_raw, "RuntimeResponse") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[WIRE-ERR] crates/runtime/src/wire.rs: {e}");
            return ExitCode::FAILURE;
        }
    };

    let proto_lib_raw = fs::read_to_string(root.join("crates/protocol/src/lib.rs"))
        .expect("read crates/protocol/src/lib.rs");
    let key_intent_variants = match parse_rust_enum_variants(&proto_lib_raw, "KeyIntent") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[WIRE-ERR] crates/protocol/src/lib.rs: {e}");
            return ExitCode::FAILURE;
        }
    };
    let input_event_variants = match parse_rust_enum_variants(&proto_lib_raw, "InputEvent") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[WIRE-ERR] crates/protocol/src/lib.rs: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut targets: BTreeMap<PathBuf, String> = BTreeMap::new();
    targets.insert(
        root.join("crates/protocol/src/generated_protocol.rs"),
        generate_protocol_rust(&parsed_proto.protocol),
    );
    targets.insert(
        root.join("crates/protocol/src/generated_settings.rs"),
        generate_rust(&parsed_settings.setting),
    );
    targets.insert(
        root.join("platform/windows/settings/src/config/generated_layout.rs"),
        ini_layout_code,
    );
    targets.insert(
        root.join("crates/runtime/src/generated_classify_tables.rs"),
        generate_runtime_classify_tables(&parsed_win_km, &parsed_mac_km, &parsed_punct),
    );
    targets.insert(
        root.join("platform/windows/include/generated_settings_keys.h"),
        generate_cpp_header(&parsed_settings.setting),
    );
    targets.insert(
        root.join("platform/windows/include/generated_wire_tags.h"),
        generate_wire_tags_header(&parsed_proto.protocol, &req_variants, &resp_variants),
    );
    targets.insert(
        root.join("platform/windows/include/generated_key_intent_tags.h"),
        generate_key_intent_tags_header(&key_intent_variants),
    );
    targets.insert(
        root.join("platform/windows/include/generated_input_event_tags.h"),
        generate_input_event_tags_header(&input_event_variants),
    );
    targets.insert(
        root.join("docs/reference/settings-schema.md"),
        generate_markdown(&parsed_settings.setting),
    );
    targets.insert(
        root.join("crates/schema/generated/settings.schema.json"),
        generate_json_schema(&parsed_settings.setting),
    );

    let rw_code = match generate_ranking_weights_rust(&parsed_rw) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("[RW-ERR] {e}");
            return ExitCode::FAILURE;
        }
    };
    targets.insert(
        root.join("crates/protocol/src/generated_ranking_weights.rs"),
        rw_code,
    );

    let sp_raw = fs::read_to_string(root.join("crates/schema/channels/shuangpin.toml"))
        .expect("read crates/schema/channels/shuangpin.toml");
    let parsed_sp: ShuangpinFile = toml::from_str(&sp_raw).expect("parse shuangpin.toml");

    // S3-1 B7c-2：syllables.toml → generated_syllables.rs（dict 音节表单一真源）。
    let syl_raw = fs::read_to_string(root.join("crates/schema/channels/syllables.toml"))
        .expect("read crates/schema/channels/syllables.toml");
    let parsed_syl: SyllablesFile = toml::from_str(&syl_raw).expect("parse syllables.toml");
    let syl_code = match generate_syllables_rust(&parsed_syl) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("[SYL-ERR] {e}");
            return ExitCode::FAILURE;
        }
    };
    targets.insert(
        root.join("crates/dict/src/generated_syllables.rs"),
        syl_code,
    );

    // S3-1 B7c-2：stages.toml → 追加进 generated_channels.rs（阶段名对照 record.rs 校验）。
    let st_raw = fs::read_to_string(root.join("crates/schema/channels/stages.toml"))
        .expect("read crates/schema/channels/stages.toml");
    let parsed_st: StagesFile = toml::from_str(&st_raw).expect("parse stages.toml");
    let record_raw = fs::read_to_string(root.join("crates/core/src/pipeline/record.rs"))
        .expect("read crates/core/src/pipeline/record.rs");

    // 跨文件一致性门：settings 方案默认值 + 全音节闭合性（任一失败即退出码非 0）。
    if let Err(e) = validate_settings_scheme(&parsed_settings.setting, &parsed_sp) {
        eprintln!("[SETTINGS-ERR] {e}");
        return ExitCode::FAILURE;
    }
    if let Err(e) = validate_syllable_closure(&parsed_syl.syllables, &parsed_sp) {
        eprintln!("[CLOSE-ERR] {e}");
        return ExitCode::FAILURE;
    }

    let sp_code = match generate_channels_rust(&parsed_sp, &parsed_st, &record_raw) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("[SP-ERR] {e}");
            return ExitCode::FAILURE;
        }
    };
    targets.insert(root.join("crates/core/src/generated_channels.rs"), sp_code);

    let mut drift = false;
    for (path, content) in targets {
        if check_only {
            let existing = fs::read_to_string(&path)
                .unwrap_or_default()
                .replace("\r\n", "\n");
            if existing != content {
                eprintln!("[DRIFT] {}", path.display());
                drift = true;
            }
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent dir");
            }
            fs::write(&path, content).expect("write generated file");
            println!("[GEN] {}", path.display());
        }
    }

    if check_only && drift {
        eprintln!("Schema codegen drift detected. Run `cargo run -p xtask -- codegen`.");
        return ExitCode::FAILURE;
    }
    println!(
        "[OK] codegen {} ({} settings keys, protocol v{}, wire req={} resp={}, keyintent={}, inputevent={}, punct_fst reachability: {}/16 reachable, {} harmless unreachable, {} dead, all schemas validated)",
        if check_only { "verified" } else { "completed" },
        parsed_settings.setting.len(),
        parsed_proto.protocol.version,
        req_variants.len(),
        resp_variants.len(),
        key_intent_variants.len(),
        input_event_variants.len(),
        punct_reach.reachable,
        punct_reach.unreachable,
        punct_reach.dead,
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_enum_handles_nested_braces_multiline_attrs_and_literals() {
        let src = r##"
// pub enum Demo { Fake }
pub enum Other { Ignored }

/// 文档注释
#[derive(Debug)]
pub enum Demo {
    // 0: 含嵌套大括号与换行的结构体变体
    #[allow(dead_code)]
    First {
        arr: [u8; { 1 + 2 }],
        brace_char: char, // '{' '}'
        /* 块注释 { /* 嵌套块注释 } */ } */
        wrapped:
            SomeType,
    },
    // 1: 元组变体
    Second(u64, (i32, [u8; { 2 }])),
    // 2: 行内属性 + 单行结构体 + 字符串含花括号
    #[doc = "contains { and } and [ and ]"]
    Third { tag: &'static str },
    // 3: 无尾逗号的末变体
    Fourth
}
"##;
        let variants = parse_rust_enum_variants(src, "Demo").expect("should parse Demo enum");
        assert_eq!(variants, vec!["First", "Second", "Third", "Fourth"]);
    }

    #[test]
    fn parse_enum_rejects_mismatched_note_comment() {
        let src = r#"
pub enum BadNotes {
    // 0: ok
    Alpha,
    // 5: wrong index
    Beta { x: u32 },
}
"#;
        let err = parse_rust_enum_variants(src, "BadNotes").unwrap_err();
        assert!(
            err.contains("Beta") && err.contains("5") && err.contains("1"),
            "unexpected error message: {err}"
        );
    }

    #[test]
    fn parse_enum_rejects_missing_or_empty_enum() {
        let missing = parse_rust_enum_variants("pub enum Foo { A }", "Bar");
        assert!(missing.is_err());

        let empty = parse_rust_enum_variants("pub enum Empty { /* nothing */ }", "Empty");
        assert!(empty.is_err());

        let unclosed = parse_rust_enum_variants("pub enum Unclosed { A,", "Unclosed");
        assert!(unclosed.is_err());
    }

    #[test]
    fn generate_headers_format_and_generated_marker() {
        let proto = ProtocolDef {
            version: 2,
            isa_version: 1,
            min_ipc_version: 2,
            current_ipc_version: 4,
            planned_ipc_version: 4,
            edit_state_max_bytes: 2048,
            buffer_capacity: 128,
            rolling_cjk_capacity: 32,
            compose_stack_capacity: 16,
        };
        let reqs = vec!["InitDict".to_string(), "Shutdown".to_string()];
        let resps = vec!["Ok".to_string(), "Error".to_string()];
        let wire_h = generate_wire_tags_header(&proto, &reqs, &resps);
        assert!(wire_h.contains("@generated by `cargo run -p xtask -- codegen`. DO NOT EDIT."));
        assert!(wire_h.contains("namespace taishen::wire {"));
        assert!(wire_h.contains("constexpr uint32_t kProtocolVersion = 2;"));
        assert!(wire_h.contains("constexpr uint32_t kReqInitDict = 0;"));
        assert!(wire_h.contains("constexpr uint32_t kReqShutdown = 1;"));
        assert!(wire_h.contains("constexpr uint32_t kRespOk = 0;"));
        assert!(wire_h.contains("constexpr uint32_t kRespError = 1;"));

        let ki = vec!["Char".to_string(), "PunctPair".to_string()];
        let ki_h = generate_key_intent_tags_header(&ki);
        assert!(ki_h.contains("@generated by `cargo run -p xtask -- codegen`. DO NOT EDIT."));
        assert!(ki_h.contains("namespace taishen::keyintent {"));
        assert!(ki_h.contains("constexpr uint32_t kTagChar = 0;"));
        assert!(ki_h.contains("constexpr uint32_t kTagPunctPair = 1;"));
        assert!(ki_h.contains("constexpr uint32_t kKeyIntentCount = 2;"));
    }

    fn sample_shuangpin_toml() -> String {
        let mut s = String::from(
            "[meta]\nschema_version = 1\n\n[shengmu]\nzh = \"v\"\nch = \"i\"\nsh = \"u\"\n",
        );
        for name in ["mspy", "flypy", "zrm"] {
            s.push_str(&format!(
                "\n[schemes.{name}]\nid = \"{name}\"\nshengmu = \"ms\"\n\n[schemes.{name}.yunmu_to_key]\na = \"a\"\n\n[schemes.{name}.key_to_yunmu]\na = [\"a\"]\n"
            ));
        }
        s
    }

    /// S3-1 B7c-2 测试用最小 stages.toml（阶段名均见于 sample_record_rs）。
    fn sample_stages_toml() -> String {
        "[meta]\nschema_version = 1\n\n[full_pinyin]\nstages = [\"DATETIME_SHORTCODE\", \"FUZZY\"]\n\n[shuangpin]\nstages = [\"FUZZY\", \"SHUANGPIN_TAIL\"]\n"
            .to_string()
    }

    /// S3-1 B7c-2 测试用最小 record.rs 片段（StageId 常量）。
    fn sample_record_rs() -> String {
        "pub const UNKNOWN: Self = Self(0);\npub const DATETIME_SHORTCODE: Self = Self(1);\npub const FUZZY: Self = Self(8);\npub const SHUANGPIN_TAIL: Self = Self(26);\n"
            .to_string()
    }

    #[test]
    fn generate_channels_rust_accepts_valid_file() {
        let f: ShuangpinFile = toml::from_str(&sample_shuangpin_toml()).expect("parse");
        let st: StagesFile = toml::from_str(&sample_stages_toml()).expect("parse");
        let code = generate_channels_rust(&f, &st, &sample_record_rs())
            .expect("valid file should generate");
        assert!(code.contains("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT."));
        assert!(code.contains("pub(crate) static SM_MS"));
        assert!(code.contains("pub(crate) static MSPY_Y2K"));
        assert!(code.contains("pub(crate) static MSPY_K2Y"));
        assert!(code.contains("pub(crate) static FY_Y2K"));
        assert!(code.contains("pub(crate) static ZR_K2Y"));
        // S3-1 B7c-2：阶段位图与 StageId 导入。
        assert!(code.contains("use crate::pipeline::record::StageId;"));
        assert!(code.contains("pub(crate) const FULL_PINYIN_STAGES: &[StageId] = &["));
        assert!(code.contains("    StageId::DATETIME_SHORTCODE,"));
        assert!(code.contains("pub(crate) const SHUANGPIN_STAGES: &[StageId] = &["));
        assert!(code.contains("    StageId::SHUANGPIN_TAIL,"));
    }

    #[test]
    fn generate_channels_rust_rejects_k2y_without_y2k_anchor() {
        let raw = sample_shuangpin_toml().replace("a = [\"a\"]", "a = [\"a\", \"zz\"]");
        let f: ShuangpinFile = toml::from_str(&raw).expect("parse");
        let st: StagesFile = toml::from_str(&sample_stages_toml()).expect("parse");
        let err = generate_channels_rust(&f, &st, &sample_record_rs()).unwrap_err();
        assert!(err.contains("zz"), "unexpected error: {err}");
    }

    #[test]
    fn generate_channels_rust_allows_dual_key_reachable_expansion() {
        // 复刻 mspy 'v' 键挂 ve/ue 的已知扩展：主键的 k2y 列表覆盖即放行
        let raw = r#"
[meta]
schema_version = 1

[shengmu]
zh = "v"
ch = "i"
sh = "u"

[schemes.mspy]
id = "mspy"
shengmu = "ms"

[schemes.mspy.yunmu_to_key]
a = "a"
b = "t"

[schemes.mspy.key_to_yunmu]
a = ["a", "b"]
t = ["b"]

[schemes.flypy]
id = "flypy"
shengmu = "ms"

[schemes.flypy.yunmu_to_key]
a = "a"
b = "t"

[schemes.flypy.key_to_yunmu]
a = ["a", "b"]
t = ["b"]

[schemes.zrm]
id = "zrm"
shengmu = "ms"

[schemes.zrm.yunmu_to_key]
a = "a"
b = "t"

[schemes.zrm.key_to_yunmu]
a = ["a", "b"]
t = ["b"]
"#;
        let f: ShuangpinFile = toml::from_str(raw).expect("parse");
        let st: StagesFile = toml::from_str(&sample_stages_toml()).expect("parse");
        assert!(generate_channels_rust(&f, &st, &sample_record_rs()).is_ok());
    }

    // ---- S3-1 B7c-2 新增校验门测试 ----

    #[test]
    fn generate_syllables_rust_rejects_invalid_input() {
        // 注：syllables 是顶层键，须先于表头；meta 用内联表（与真实 syllables.toml 同构）。
        // 重复音节
        let f: SyllablesFile =
            toml::from_str("meta = { schema_version = 1 }\n\nsyllables = [\"a\", \"a\"]\n")
                .expect("parse");
        assert!(generate_syllables_rust(&f).unwrap_err().contains("重复"));
        // 非严格递增
        let f: SyllablesFile =
            toml::from_str("meta = { schema_version = 1 }\n\nsyllables = [\"b\", \"a\"]\n")
                .expect("parse");
        assert!(generate_syllables_rust(&f).unwrap_err().contains("递增"));
        // 非小写
        let f: SyllablesFile =
            toml::from_str("meta = { schema_version = 1 }\n\nsyllables = [\"A\"]\n")
                .expect("parse");
        assert!(generate_syllables_rust(&f).unwrap_err().contains("小写"));
        // 空表
        let f: SyllablesFile =
            toml::from_str("meta = { schema_version = 1 }\n\nsyllables = []\n").expect("parse");
        assert!(
            generate_syllables_rust(&f)
                .unwrap_err()
                .contains("不能为空")
        );
    }

    #[test]
    fn generate_syllables_rust_wraps_within_99_and_preserves_order() {
        let raw = "meta = { schema_version = 1 }\n\nsyllables = [\"a\", \"ai\", \"an\", \"ang\", \"ao\", \"ba\", \"bai\", \"ban\", \"bang\", \"bao\", \"bei\", \"ben\", \"beng\", \"bi\", \"bian\"]\n";
        let f: SyllablesFile = toml::from_str(raw).expect("parse");
        let code = generate_syllables_rust(&f).expect("generate");
        assert!(code.contains("// @generated by `cargo run -p xtask -- codegen`. DO NOT EDIT."));
        assert!(code.contains("// 单一真源：crates/schema/channels/syllables.toml"));
        assert!(code.contains("pub const VALID_SYLLABLES: &[&str] = &["));
        for line in code.lines() {
            assert!(line.chars().count() <= 99, "行宽超 99: {line:?}");
        }
        for s in [
            "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng",
            "bi", "bian",
        ] {
            assert!(code.contains(&format!("\"{s}\",")), "missing {s}");
        }
    }

    #[test]
    fn validate_stages_rejects_unknown_duplicate_and_unknown_token() {
        // 未知阶段名
        let st: StagesFile = toml::from_str(
            "[meta]\nschema_version = 1\n\n[full_pinyin]\nstages = [\"NOPE\"]\n\n[shuangpin]\nstages = [\"FUZZY\"]\n",
        )
        .expect("parse");
        assert!(
            validate_stages(&st, &sample_record_rs())
                .unwrap_err()
                .contains("NOPE")
        );
        // 重复
        let st: StagesFile = toml::from_str(
            "[meta]\nschema_version = 1\n\n[full_pinyin]\nstages = [\"FUZZY\", \"FUZZY\"]\n\n[shuangpin]\nstages = [\"FUZZY\"]\n",
        )
        .expect("parse");
        assert!(
            validate_stages(&st, &sample_record_rs())
                .unwrap_err()
                .contains("重复")
        );
        // UNKNOWN
        let st: StagesFile = toml::from_str(
            "[meta]\nschema_version = 1\n\n[full_pinyin]\nstages = [\"UNKNOWN\"]\n\n[shuangpin]\nstages = [\"FUZZY\"]\n",
        )
        .expect("parse");
        assert!(
            validate_stages(&st, &sample_record_rs())
                .unwrap_err()
                .contains("UNKNOWN")
        );
    }

    #[test]
    fn validate_syllable_closure_catches_unencodable_yunmu() {
        // sample_shuangpin_toml 仅有韵母 "a"，故 "ai"（韵母 ai）无法编码
        let sp: ShuangpinFile = toml::from_str(&sample_shuangpin_toml()).expect("parse");
        let err = validate_syllable_closure(&["a".to_string(), "ai".to_string()], &sp).unwrap_err();
        assert!(err.contains("ai"), "unexpected: {err}");
        // "a" 可编码（韵母 a），单独通过
        assert!(validate_syllable_closure(&["a".to_string()], &sp).is_ok());
    }

    #[test]
    fn validate_settings_scheme_checks_default_and_presence() {
        let sp: ShuangpinFile = toml::from_str(&sample_shuangpin_toml()).expect("parse");
        let head = "[[setting]]\nkey = \"shuangpin\"\ntype = \"bool\"\ndefault = false\npage = \"input\"\ncontrol = \"toggle\"\ni18n = \"x\"\naffects_classify = true\n\n";
        let scheme = |def: &str| {
            format!(
                "{head}[[setting]]\nkey = \"shuangpin_scheme\"\ntype = \"string\"\ndefault = \"{def}\"\npage = \"input\"\ncontrol = \"select\"\ni18n = \"x\"\naffects_classify = true\n"
            )
        };
        // 正常：default=mspy 合法 + shuangpin 存在（[[setting]] 是具名表，须解析成 SettingsFile）
        let ok = toml::from_str::<SettingsFile>(&scheme("mspy")).expect("parse");
        assert!(validate_settings_scheme(&ok.setting, &sp).is_ok());
        // default 非合法方案 id
        let bad = toml::from_str::<SettingsFile>(&scheme("nosuch")).expect("parse");
        assert!(
            validate_settings_scheme(&bad.setting, &sp)
                .unwrap_err()
                .contains("nosuch")
        );
        // 缺 shuangpin 键
        let missing = toml::from_str::<SettingsFile>(
            "[[setting]]\nkey = \"shuangpin_scheme\"\ntype = \"string\"\ndefault = \"mspy\"\npage = \"input\"\ncontrol = \"select\"\ni18n = \"x\"\naffects_classify = true\n",
        )
        .expect("parse");
        assert!(
            validate_settings_scheme(&missing.setting, &sp)
                .unwrap_err()
                .contains("shuangpin")
        );
    }
}
