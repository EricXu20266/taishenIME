//! 键表、默认值与 `config.ini` ⟷ [`Settings`] 的语义映射。
//!
//! 键集合、类型、默认值、范围以 `crates/schema/settings.toml` 为唯一真源
//! （77 项）；`config.ini` 承载其中 73 个键——6 个拆分键合回 2 个组合键、
//! 2 个 `*_ds` 合回 `*_sec`、2 个 `event_log_*` 无 ini 载体。
//!
//! 读取行为复刻 `config_reader.cpp` 的 `LoadConfig`：非法值保持默认、
//! 未知键忽略、fuzzy 主/分项兼容；写入行为复刻 `SaveConfig` 的取值格式
//! （布尔 1/0、主题色无 `#`、VAD 浮点去尾零）。

use std::collections::BTreeMap;
use std::fmt;

use super::ini::{CANONICAL_LAYOUT, LayoutLine};
use protocol::generated_settings::{SettingKey, SettingType};

/// 键的值类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Bool,
    Int,
    Str,
    List,
}

impl Ty {
    pub const fn name(self) -> &'static str {
        match self {
            Ty::Bool => "bool",
            Ty::Int => "int",
            Ty::Str => "string",
            Ty::List => "list",
        }
    }

    fn accepts(self, value: &Value) -> bool {
        matches!(
            (self, value),
            (Ty::Bool, Value::Bool(_))
                | (Ty::Int, Value::Int(_))
                | (Ty::Str, Value::Str(_))
                | (Ty::List, Value::List(_))
        )
    }
}

/// 单个键的定义。
#[derive(Debug, Clone, Copy)]
pub struct KeyDef {
    pub key: &'static str,
    pub ty: Ty,
    /// Bool 用 0/1 表示；Str/List 忽略。
    pub default_int: i64,
    pub default_str: &'static str,
    pub range: Option<(i64, i64)>,
}

impl KeyDef {
    pub const fn flag(key: &'static str, default: bool) -> Self {
        Self {
            key,
            ty: Ty::Bool,
            default_int: if default { 1 } else { 0 },
            default_str: "",
            range: None,
        }
    }

    pub const fn int(key: &'static str, default: i64) -> Self {
        Self {
            key,
            ty: Ty::Int,
            default_int: default,
            default_str: "",
            range: None,
        }
    }

    pub const fn int_range(key: &'static str, default: i64, lo: i64, hi: i64) -> Self {
        Self {
            key,
            ty: Ty::Int,
            default_int: default,
            default_str: "",
            range: Some((lo, hi)),
        }
    }

    pub const fn text(key: &'static str, default: &'static str) -> Self {
        Self {
            key,
            ty: Ty::Str,
            default_int: 0,
            default_str: default,
            range: None,
        }
    }

    pub const fn list(key: &'static str) -> Self {
        Self {
            key,
            ty: Ty::List,
            default_int: 0,
            default_str: "",
            range: None,
        }
    }

    pub fn default_value(&self) -> Value {
        match self.ty {
            Ty::Bool => Value::Bool(self.default_int != 0),
            Ty::Int => Value::Int(self.default_int),
            Ty::Str => Value::Str(self.default_str.to_string()),
            Ty::List => Value::List(Vec::new()),
        }
    }
}

/// 全键表：顺序与 `crates/schema/settings.toml` 一致。
///
/// 单一真源：`protocol::generated_settings`（xtask 从 settings.toml 生成）。
/// 键 / 类型 / 默认值 / 范围全部由生成物驱动，无手写副本；
/// settings.toml 增删键时 codegen 更新 `SettingKey::ALL`，本表自动同步，
/// 并由 [`ui_meta_of`] 的穷举 match 在编译期强制 UI 层显式处理新键。
pub const KEY_DEFS: &[KeyDef] = &build_key_defs();

const KEY_DEF_PLACEHOLDER: KeyDef = KeyDef {
    key: "",
    ty: Ty::Bool,
    default_int: 0,
    default_str: "",
    range: None,
};

/// 单个 `SettingKey` → [`KeyDef`]：类型 / 默认值 / 范围取自生成元数据。
const fn key_def_of(key: SettingKey) -> KeyDef {
    let meta = key.meta();
    KeyDef {
        key: key.as_str(),
        ty: match meta.ty {
            SettingType::Bool => Ty::Bool,
            SettingType::Int => Ty::Int,
            SettingType::Str => Ty::Str,
            SettingType::List => Ty::List,
        },
        default_int: meta.default_int,
        default_str: meta.default_str,
        range: key.int_range(),
    }
}

const fn build_key_defs() -> [KeyDef; SettingKey::COUNT] {
    let mut defs = [KEY_DEF_PLACEHOLDER; SettingKey::COUNT];
    let mut i = 0;
    while i < SettingKey::COUNT {
        defs[i] = key_def_of(SettingKey::ALL[i]);
        i += 1;
    }
    defs
}

/// UI 渲染元数据：页面归属 / 控件类型 / i18n 文案（UI 渲染层声明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiMeta {
    pub page: &'static str,
    pub control: &'static str,
    pub i18n: &'static str,
}

/// UI 元数据映射表：对每个 `SettingKey` 穷举声明 UI 层归属。
///
/// 编译期门禁（替代原运行时数量断言 `assert_eq!(KEY_DEFS.len(), 77)`）：
/// `settings.toml` 增删任一键时，codegen 更新 `SettingKey`，本 match 因非穷举
/// → `taishen_settings` 编译期直接报错，强制 UI 层显式处理新键。
pub const fn ui_meta_of(key: SettingKey) -> UiMeta {
    match key {
        SettingKey::CandidateCount => UiMeta {
            page: "basic",
            control: "number",
            i18n: "settings.candidate_count",
        },
        SettingKey::SortMode => UiMeta {
            page: "basic",
            control: "select",
            i18n: "settings.sort_mode",
        },
        SettingKey::ContextAssoc => UiMeta {
            page: "basic",
            control: "toggle",
            i18n: "settings.context_assoc",
        },
        SettingKey::Completion => UiMeta {
            page: "basic",
            control: "toggle",
            i18n: "settings.completion",
        },
        SettingKey::Correction => UiMeta {
            page: "basic",
            control: "toggle",
            i18n: "settings.correction",
        },
        SettingKey::MixMode => UiMeta {
            page: "basic",
            control: "toggle",
            i18n: "settings.mix_mode",
        },
        SettingKey::Traditional => UiMeta {
            page: "basic",
            control: "select",
            i18n: "settings.traditional",
        },
        SettingKey::Phrase => UiMeta {
            page: "basic",
            control: "toggle",
            i18n: "settings.phrase",
        },
        SettingKey::PhrasePath => UiMeta {
            page: "dict",
            control: "path",
            i18n: "settings.phrase_path",
        },
        SettingKey::Emoji => UiMeta {
            page: "basic",
            control: "toggle",
            i18n: "settings.emoji",
        },
        SettingKey::DictPath => UiMeta {
            page: "dict",
            control: "path",
            i18n: "settings.dict_path",
        },
        SettingKey::UserDictPath => UiMeta {
            page: "dict",
            control: "path",
            i18n: "settings.user_dict_path",
        },
        SettingKey::DomainDicts => UiMeta {
            page: "dict",
            control: "path",
            i18n: "settings.domain_dicts",
        },
        SettingKey::Fuzzy => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy",
        },
        SettingKey::FuzzyZZh => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_z_zh",
        },
        SettingKey::FuzzyCCh => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_c_ch",
        },
        SettingKey::FuzzySSh => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_s_sh",
        },
        SettingKey::FuzzyAnAng => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_an_ang",
        },
        SettingKey::FuzzyEnEng => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_en_eng",
        },
        SettingKey::FuzzyInIng => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_in_ing",
        },
        SettingKey::FuzzyNL => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_n_l",
        },
        SettingKey::FuzzyFH => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_f_h",
        },
        SettingKey::FuzzyRL => UiMeta {
            page: "fuzzy",
            control: "toggle",
            i18n: "settings.fuzzy_r_l",
        },
        SettingKey::Shuangpin => UiMeta {
            page: "input",
            control: "toggle",
            i18n: "settings.shuangpin",
        },
        SettingKey::ShuangpinScheme => UiMeta {
            page: "input",
            control: "select",
            i18n: "settings.shuangpin_scheme",
        },
        SettingKey::ShuangpinFullPreedit => UiMeta {
            page: "input",
            control: "toggle",
            i18n: "settings.shuangpin_full_preedit",
        },
        SettingKey::AsciiPunct => UiMeta {
            page: "input",
            control: "toggle",
            i18n: "settings.ascii_punct",
        },
        SettingKey::PairPunct => UiMeta {
            page: "input",
            control: "toggle",
            i18n: "settings.pair_punct",
        },
        SettingKey::KeyToggleAsciiCtrlSpace => UiMeta {
            page: "keys",
            control: "toggle",
            i18n: "settings.key_toggle_ascii_ctrl_space",
        },
        SettingKey::KeyToggleAsciiShift => UiMeta {
            page: "keys",
            control: "toggle",
            i18n: "settings.key_toggle_ascii_shift",
        },
        SettingKey::KeyToggleFullwidth => UiMeta {
            page: "keys",
            control: "select",
            i18n: "settings.key_toggle_fullwidth",
        },
        SettingKey::KeyTogglePunct => UiMeta {
            page: "keys",
            control: "select",
            i18n: "settings.key_toggle_punct",
        },
        SettingKey::KeyToggleTraditional => UiMeta {
            page: "keys",
            control: "select",
            i18n: "settings.key_toggle_traditional",
        },
        SettingKey::PageCommaPeriod => UiMeta {
            page: "keys",
            control: "toggle",
            i18n: "settings.page_comma_period",
        },
        SettingKey::PageMinusEqual => UiMeta {
            page: "keys",
            control: "toggle",
            i18n: "settings.page_minus_equal",
        },
        SettingKey::PageBrackets => UiMeta {
            page: "keys",
            control: "toggle",
            i18n: "settings.page_brackets",
        },
        SettingKey::PageNumpad => UiMeta {
            page: "keys",
            control: "toggle",
            i18n: "settings.page_numpad",
        },
        SettingKey::InlinePreedit => UiMeta {
            page: "appearance",
            control: "toggle",
            i18n: "settings.inline_preedit",
        },
        SettingKey::VerticalCandidates => UiMeta {
            page: "appearance",
            control: "select",
            i18n: "settings.vertical_candidates",
        },
        SettingKey::Toolbar => UiMeta {
            page: "appearance",
            control: "toggle",
            i18n: "settings.toolbar",
        },
        SettingKey::ThemeMode => UiMeta {
            page: "appearance",
            control: "select",
            i18n: "settings.theme_mode",
        },
        SettingKey::FontFace => UiMeta {
            page: "appearance",
            control: "font",
            i18n: "settings.font_face",
        },
        SettingKey::FontSize => UiMeta {
            page: "appearance",
            control: "number",
            i18n: "settings.font_size",
        },
        SettingKey::LabelFormat => UiMeta {
            page: "appearance",
            control: "select",
            i18n: "settings.label_format",
        },
        SettingKey::CornerRadius => UiMeta {
            page: "appearance",
            control: "number",
            i18n: "settings.corner_radius",
        },
        SettingKey::HiliteCornerRadius => UiMeta {
            page: "appearance",
            control: "number",
            i18n: "settings.hilite_corner_radius",
        },
        SettingKey::Padding => UiMeta {
            page: "appearance",
            control: "number",
            i18n: "settings.padding",
        },
        SettingKey::CandidateSpacing => UiMeta {
            page: "appearance",
            control: "number",
            i18n: "settings.candidate_spacing",
        },
        SettingKey::ThemeBg => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_bg",
        },
        SettingKey::ThemeText => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_text",
        },
        SettingKey::ThemeLabel => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_label",
        },
        SettingKey::ThemeComment => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_comment",
        },
        SettingKey::ThemeBorder => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_border",
        },
        SettingKey::ThemeHighlight => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_highlight",
        },
        SettingKey::ThemeHighlightText => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_highlight_text",
        },
        SettingKey::ThemeHighlightLabel => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_highlight_label",
        },
        SettingKey::ThemeDim => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_dim",
        },
        SettingKey::ThemeMark => UiMeta {
            page: "theme",
            control: "color",
            i18n: "settings.theme_mark",
        },
        SettingKey::AppAscii => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_ascii",
        },
        SettingKey::AppCn => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_cn",
        },
        SettingKey::AppInline => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_inline",
        },
        SettingKey::AppNoInline => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_no_inline",
        },
        SettingKey::AppVim => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_vim",
        },
        SettingKey::AppSelfDraw => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_self_draw",
        },
        SettingKey::AppNoSelfDraw => UiMeta {
            page: "apps",
            control: "list",
            i18n: "settings.app_no_self_draw",
        },
        SettingKey::VoiceEnabled => UiMeta {
            page: "voice",
            control: "toggle",
            i18n: "settings.voice_enabled",
        },
        SettingKey::VoiceEngine => UiMeta {
            page: "voice",
            control: "select",
            i18n: "settings.voice_engine",
        },
        SettingKey::VoiceModelSize => UiMeta {
            page: "voice",
            control: "select",
            i18n: "settings.voice_model_size",
        },
        SettingKey::VoiceServerPort => UiMeta {
            page: "voice",
            control: "number",
            i18n: "settings.voice_server_port",
        },
        SettingKey::VoiceLanguage => UiMeta {
            page: "voice",
            control: "select",
            i18n: "settings.voice_language",
        },
        SettingKey::VoiceEngineFlavor => UiMeta {
            page: "voice",
            control: "select",
            i18n: "settings.voice_engine_flavor",
        },
        SettingKey::VoiceVadThreshold => UiMeta {
            page: "voice",
            control: "number",
            i18n: "settings.voice_vad_threshold",
        },
        SettingKey::VoiceVadSilenceTimeoutDs => UiMeta {
            page: "voice",
            control: "number",
            i18n: "settings.voice_vad_silence_timeout_ds",
        },
        SettingKey::VoiceVadMinSpeechDs => UiMeta {
            page: "voice",
            control: "number",
            i18n: "settings.voice_vad_min_speech_ds",
        },
        SettingKey::DebugLog => UiMeta {
            page: "advanced",
            control: "toggle",
            i18n: "settings.debug_log",
        },
        SettingKey::EventLogEnabled => UiMeta {
            page: "advanced",
            control: "toggle",
            i18n: "settings.event_log_enabled",
        },
        SettingKey::EventLogRetentionDays => UiMeta {
            page: "advanced",
            control: "number",
            i18n: "settings.event_log_retention_days",
        },
    }
}

/// 主题色键（`config.ini` 写无 `#` 的 6 位 HEX，模型内统一带 `#`）。
pub const THEME_KEYS: &[&str] = &[
    "theme_bg",
    "theme_text",
    "theme_label",
    "theme_comment",
    "theme_border",
    "theme_highlight",
    "theme_highlight_text",
    "theme_highlight_label",
    "theme_dim",
    "theme_mark",
];

/// 空值应被忽略的字符串键（复刻 `LoadConfig`：空/非法保持默认）。
const NON_EMPTY_STR_KEYS: &[&str] = &[
    "shuangpin_scheme",
    "font_face",
    "label_format",
    "voice_engine",
    "voice_model_size",
    "voice_language",
    "voice_engine_flavor",
];

/// `config.ini` 中已迁移、写盘时应移除的键。
const RETIRED_INI_KEYS: &[&str] = &[
    "candidate_layout",
    "voice_vad_silence_timeout_sec",
    "voice_vad_min_speech_sec",
];

/// schema 中无 `config.ini` 载体的键（`event_log_*` 由事件日志模块自行落盘）。
const INI_LESS_KEYS: &[&str] = &["event_log_enabled", "event_log_retention_days"];

/// 配置值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<String>),
}

impl Value {
    /// 供 `--dump-defaults` 输出：Bool → 1/0，List → 逗号拼接。
    pub fn to_plain_string(&self) -> String {
        match self {
            Value::Bool(b) => {
                if *b {
                    "1".to_string()
                } else {
                    "0".to_string()
                }
            }
            Value::Int(n) => n.to_string(),
            Value::Str(s) => s.clone(),
            Value::List(items) => items.join(","),
        }
    }
}

/// 类型与取值错误。
#[derive(Debug)]
pub enum Error {
    UnknownKey(String),
    TypeMismatch {
        key: &'static str,
        expected: Ty,
        actual: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::UnknownKey(key) => write!(f, "未知配置键: {key}"),
            Error::TypeMismatch {
                key,
                expected,
                actual,
            } => write!(
                f,
                "配置键 {key} 类型不符：期望 {}，实际 {actual}",
                expected.name()
            ),
        }
    }
}

impl std::error::Error for Error {}

/// 全键配置值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    values: BTreeMap<&'static str, Value>,
    /// 废弃键 `use_server_render`：不进 schema，`config.ini` 透明传递。
    pub legacy_use_server_render: bool,
    /// 废弃键 `use_server_engine`：读到 false 时打印告警，值原样回写。
    pub legacy_use_server_engine: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self::defaults()
    }
}

impl Settings {
    /// 全部键取 schema 默认值。
    pub fn defaults() -> Self {
        let mut values = BTreeMap::new();
        for def in KEY_DEFS {
            values.insert(def.key, def.default_value());
        }
        Self {
            values,
            legacy_use_server_render: true,
            legacy_use_server_engine: true,
        }
    }

    pub fn def_of(key: &str) -> Option<&'static KeyDef> {
        KEY_DEFS.iter().find(|d| d.key == key)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.values.get(key) {
            Some(Value::Bool(b)) => Some(*b),
            _ => None,
        }
    }

    pub fn get_int(&self, key: &str) -> Option<i64> {
        match self.values.get(key) {
            Some(Value::Int(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.values.get(key) {
            Some(Value::Str(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn get_list(&self, key: &str) -> Option<&[String]> {
        match self.values.get(key) {
            Some(Value::List(items)) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn set_bool(&mut self, key: &'static str, value: bool) -> Result<(), Error> {
        self.set_value(key, Value::Bool(value))
    }

    /// 整数写入并夹到 schema 范围（模型内不保留非法值）。
    pub fn set_int(&mut self, key: &'static str, value: i64) -> Result<(), Error> {
        let clamped = match Self::def_of(key).and_then(|d| d.range) {
            Some((lo, hi)) => value.clamp(lo, hi),
            None => value,
        };
        self.set_value(key, Value::Int(clamped))
    }

    pub fn set_str(&mut self, key: &'static str, value: impl Into<String>) -> Result<(), Error> {
        self.set_value(key, Value::Str(value.into()))
    }

    pub fn set_list(&mut self, key: &'static str, value: Vec<String>) -> Result<(), Error> {
        self.set_value(key, Value::List(value))
    }

    pub fn set_value(&mut self, key: &'static str, value: Value) -> Result<(), Error> {
        let def = Self::def_of(key).ok_or_else(|| Error::UnknownKey(key.to_string()))?;
        if !def.ty.accepts(&value) {
            return Err(Error::TypeMismatch {
                key: def.key,
                expected: def.ty,
                actual: value_kind(&value),
            });
        }
        self.values.insert(def.key, value);
        Ok(())
    }

    /// 应用级规则列表统一小写（复刻 `LoadConfig` 的 `towlower`）。
    fn normalize_app_lists(&mut self) {
        for def in KEY_DEFS {
            if def.ty != Ty::List {
                continue;
            }
            if let Some(Value::List(items)) = self.values.get_mut(def.key) {
                for item in items.iter_mut() {
                    *item = item.to_lowercase();
                }
            }
        }
    }
}

fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Str(_) => "string",
        Value::List(_) => "list",
    }
}

// ===========================================================================
// config.ini → Settings
// ===========================================================================

/// 解析 `config.ini` 文档为全键配置（含兼容迁移）。
pub fn settings_from_document(doc: &super::Document) -> Settings {
    let mut s = Settings::defaults();

    // 废弃键：透明传递；`use_server_engine=0` 保留 ForceLog 告警语义。
    if let Some(v) = doc.get("use_server_render") {
        s.legacy_use_server_render = parse_bool(v, true);
    }
    if let Some(v) = doc.get("use_server_engine") {
        s.legacy_use_server_engine = parse_bool(v, true);
        if !s.legacy_use_server_engine {
            // 与 C++ ForceLog 文案保持一致（Rust 侧走 stderr）。
            eprintln!(
                "WARN: config.ini use_server_engine=0 已废弃（THIN_DLL 下无进程内引擎回退，应急回退请降级安装旧版本）"
            );
        }
    }

    // 直映键：除本文件特殊处理的键外，按 schema 类型逐个读取。
    for def in KEY_DEFS {
        if !is_plain_key(def.key) {
            continue;
        }
        let Some(raw) = doc.get(def.key) else {
            continue;
        };
        apply_raw(&mut s, def, raw);
    }

    // 主题色：接受 `RRGGBB` 与 `#RRGGBB`，内部归一为 `#RRGGBB`。
    for key in THEME_KEYS {
        if let Some(raw) = doc.get(key) {
            if let Some(normalized) = normalize_hex_color(raw) {
                let _ = s.set_str(key, normalized);
            }
        }
    }

    // 组合键拆分：新键优先，缺失时回退旧逗号列表。
    let mut ascii_ctrl_space = None;
    let mut ascii_shift = None;
    if let Some(raw) = doc.get("key_toggle_ascii_ctrl_space") {
        ascii_ctrl_space = Some(parse_bool(raw, true));
    }
    if let Some(raw) = doc.get("key_toggle_ascii_shift") {
        ascii_shift = Some(parse_bool(raw, true));
    }
    if ascii_ctrl_space.is_none() && ascii_shift.is_none() {
        if let Some(raw) = doc.get("key_toggle_ascii") {
            let (ctrl_space, shift) = parse_ascii_toggle(raw);
            // 复刻 C++：两项全空（未命中任何已知值）时不覆盖默认。
            if ctrl_space || shift {
                ascii_ctrl_space = Some(ctrl_space);
                ascii_shift = Some(shift);
            }
        }
    }
    if let Some(v) = ascii_ctrl_space {
        let _ = s.set_bool("key_toggle_ascii_ctrl_space", v);
    }
    if let Some(v) = ascii_shift {
        let _ = s.set_bool("key_toggle_ascii_shift", v);
    }

    // 翻页附加键：新键优先，缺失时回退旧逗号列表。
    let mut page_values = [None; 4];
    let page_keys = [
        "page_comma_period",
        "page_minus_equal",
        "page_brackets",
        "page_numpad",
    ];
    for (idx, key) in page_keys.iter().enumerate() {
        if let Some(raw) = doc.get(key) {
            page_values[idx] = Some(parse_bool(raw, false));
        }
    }
    if page_values.iter().all(Option::is_none) {
        if let Some(raw) = doc.get("key_page_extra") {
            for (idx, value) in parse_page_extra(raw).iter().enumerate() {
                page_values[idx] = Some(*value);
            }
        }
    }
    for (idx, key) in page_keys.iter().enumerate() {
        if let Some(v) = page_values[idx] {
            let _ = s.set_bool(key, v);
        }
    }

    // 竖排候选：`vertical_candidates` 优先，缺失时回退别名 `candidate_layout`。
    if let Some(raw) = doc.get("vertical_candidates") {
        let _ = s.set_bool("vertical_candidates", parse_bool(raw, false));
    } else if let Some(raw) = doc.get("candidate_layout") {
        let _ = s.set_bool("vertical_candidates", parse_candidate_layout(raw));
    }

    // VAD 能量阈值：旧格式浮点（0.005-0.20）→ 千分位整数；新格式整数原样。
    if let Some(raw) = doc.get("voice_vad_threshold") {
        if let Some(milli) = parse_vad_threshold(raw) {
            let _ = s.set_int("voice_vad_threshold", milli);
        }
    }

    // VAD 单位变更：`*_ds`（新，分秒整数）优先，回退 `*_sec`（旧，浮点秒）。
    read_vad_seconds(
        doc,
        &mut s,
        "voice_vad_silence_timeout_ds",
        "voice_vad_silence_timeout_sec",
        5,
        50,
    );
    read_vad_seconds(
        doc,
        &mut s,
        "voice_vad_min_speech_ds",
        "voice_vad_min_speech_sec",
        3,
        20,
    );

    // fuzzy 主开关与 9 组兼容（复刻 `LoadConfig` 尾部逻辑）。
    let has_explicit_master = doc.has("fuzzy");
    let has_any_group = KEY_DEFS
        .iter()
        .any(|d| d.key.starts_with("fuzzy_") && doc.has(d.key));
    if s.get_bool("fuzzy").unwrap_or(false) && !has_any_group {
        for key in [
            "fuzzy_z_zh",
            "fuzzy_c_ch",
            "fuzzy_s_sh",
            "fuzzy_an_ang",
            "fuzzy_en_eng",
            "fuzzy_in_ing",
            "fuzzy_n_l",
            "fuzzy_f_h",
            "fuzzy_r_l",
        ] {
            let _ = s.set_bool(key, true);
        }
    }
    if !has_explicit_master && fuzzy_mask(&s) != 0 {
        let _ = s.set_bool("fuzzy", true);
    }

    s.normalize_app_lists();
    s
}

/// 直映键：`config.ini` 中同名、按 schema 类型解析即可。
fn is_plain_key(key: &str) -> bool {
    if INI_LESS_KEYS.contains(&key) {
        return false;
    }
    if THEME_KEYS.contains(&key) {
        return false;
    }
    // 以下键有专用兼容逻辑，不走通用解析。
    !matches!(
        key,
        "key_toggle_ascii_ctrl_space"
            | "key_toggle_ascii_shift"
            | "page_comma_period"
            | "page_minus_equal"
            | "page_brackets"
            | "page_numpad"
            | "vertical_candidates"
            | "voice_vad_threshold"
            | "voice_vad_silence_timeout_ds"
            | "voice_vad_min_speech_ds"
    )
}

fn apply_raw(s: &mut Settings, def: &KeyDef, raw: &str) {
    match def.ty {
        Ty::Bool => {
            let default = def.default_int != 0;
            let _ = s.set_bool(def.key, parse_bool(raw, default));
        }
        Ty::Int => {
            if def.key == "key_toggle_fullwidth" {
                let _ = s.set_int(def.key, parse_toggle_fullwidth(raw));
            } else if def.key == "key_toggle_punct" {
                let _ = s.set_int(def.key, parse_toggle_punct(raw));
            } else if def.key == "key_toggle_traditional" {
                let _ = s.set_int(def.key, parse_toggle_traditional(raw));
            } else if let Some(n) = parse_int_prefix(raw) {
                let _ = s.set_int(def.key, n);
            }
            // 非法值保持默认（复刻 C++ 的 catch 分支）。
        }
        Ty::Str => {
            if NON_EMPTY_STR_KEYS.contains(&def.key) && raw.is_empty() {
                return;
            }
            let _ = s.set_str(def.key, raw);
        }
        Ty::List => {
            let _ = s.set_list(def.key, split_list(raw));
        }
    }
}

/// 复刻 C++ `ParseBool`：大小写变体按白名单匹配，非法回退默认。
fn parse_bool(value: &str, default: bool) -> bool {
    match value {
        "1" | "true" | "on" | "yes" | "True" | "ON" => true,
        "0" | "false" | "off" | "no" | "False" | "OFF" => false,
        _ => default,
    }
}

/// 复刻 C++ `std::stoi` 的前缀解析：跳过前导空白，读到非数字为止。
/// （`LoadConfig` 用 `std::stoi`，`"16.5"` 得到 16，不是回退默认。）
fn parse_int_prefix(value: &str) -> Option<i64> {
    let text = value.trim_start();
    let bytes = text.as_bytes();
    let mut end = 0;
    if !bytes.is_empty() && (bytes[0] == b'+' || bytes[0] == b'-') {
        end = 1;
    }
    let digits_start = end;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == digits_start {
        return None;
    }
    text[..end].parse::<i64>().ok()
}

/// `key_toggle_ascii`：逗号列表 → (ctrl_space, shift)。
fn parse_ascii_toggle(value: &str) -> (bool, bool) {
    let mut ctrl_space = false;
    let mut shift = false;
    for item in value.split(',') {
        match item.trim() {
            "ctrl_space" => ctrl_space = true,
            "shift" => shift = true,
            _ => {}
        }
    }
    (ctrl_space, shift)
}

/// `key_page_extra`：逗号列表 → 4 个布尔（顺序与 schema 一致）。
fn parse_page_extra(value: &str) -> [bool; 4] {
    let mut out = [false; 4];
    for item in value.split(',') {
        match item.trim() {
            "comma_period" => out[0] = true,
            "minus_equal" => out[1] = true,
            "brackets" => out[2] = true,
            "numpad" => out[3] = true,
            _ => {}
        }
    }
    out
}

/// `key_toggle_fullwidth`：`none` → 0，`shift_space` → 1；也接受纯数字。
fn parse_toggle_fullwidth(value: &str) -> i64 {
    match value {
        "shift_space" => 1,
        "none" => 0,
        _ => value.parse::<i64>().unwrap_or(0).clamp(0, 1),
    }
}

/// `key_toggle_punct`：`none` → 0，`ctrl_period` → 1；也接受纯数字。
fn parse_toggle_punct(value: &str) -> i64 {
    match value {
        "ctrl_period" => 1,
        "none" => 0,
        _ => value.parse::<i64>().unwrap_or(0).clamp(0, 1),
    }
}

/// `key_toggle_traditional`：`none` → 0，`ctrl_shift_<X>` → ASCII 大写字；
/// 非法字母回落 `'F'`（复刻 C++）。
fn parse_toggle_traditional(value: &str) -> i64 {
    if value.is_empty() || value == "none" {
        return 0;
    }
    if let Ok(n) = value.parse::<i64>() {
        return n.clamp(0, 90);
    }
    let last = value.chars().last().unwrap_or('F');
    let upper = last.to_ascii_uppercase();
    if upper.is_ascii_uppercase() {
        i64::from(upper as u8)
    } else {
        i64::from('F' as u8)
    }
}

/// 别名 `candidate_layout`：vertical/v → true，horizontal/h → false，其余按布尔。
fn parse_candidate_layout(value: &str) -> bool {
    match value {
        "vertical" | "v" => true,
        "horizontal" | "h" => false,
        _ => parse_bool(value, false),
    }
}

/// 主题色：6 位 HEX（可带 `#`）→ `#RRGGBB` 大写；非法返回 `None`。
///
/// 设置窗的颜色输入校验与 `config.ini` 加载归一共用本函数。
pub fn normalize_hex_color(value: &str) -> Option<String> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", digits.to_ascii_uppercase()))
}

/// VAD 能量阈值：旧浮点（含 `.` 或 `<= 1.0`）按 `* 1000` 换算，新整数原样。
fn parse_vad_threshold(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    let parsed: f64 = trimmed.parse().ok()?;
    let milli = if trimmed.contains('.') || parsed <= 1.0 {
        (parsed * 1000.0).round() as i64
    } else {
        parsed as i64
    };
    Some(milli.clamp(5, 200))
}

/// VAD 分秒键：`*_ds` 优先；缺失时读旧 `*_sec` 浮点并按 `* 10` 换算。
fn read_vad_seconds(
    doc: &super::Document,
    s: &mut Settings,
    ds_key: &'static str,
    sec_key: &str,
    lo: i64,
    hi: i64,
) {
    if let Some(raw) = doc.get(ds_key) {
        if let Some(n) = parse_int_prefix(raw) {
            let _ = s.set_int(ds_key, n.clamp(lo, hi));
            return;
        }
    }
    if let Some(raw) = doc.get(sec_key) {
        if let Ok(v) = raw.parse::<f64>() {
            let _ = s.set_int(ds_key, (v * 10.0).round() as i64);
        }
    }
}

fn fuzzy_mask(s: &Settings) -> u32 {
    let mut mask = 0;
    for (bit, key) in [
        "fuzzy_z_zh",
        "fuzzy_c_ch",
        "fuzzy_s_sh",
        "fuzzy_an_ang",
        "fuzzy_en_eng",
        "fuzzy_in_ing",
        "fuzzy_n_l",
        "fuzzy_f_h",
        "fuzzy_r_l",
    ]
    .iter()
    .enumerate()
    {
        if s.get_bool(key).unwrap_or(false) {
            mask |= 1 << bit;
        }
    }
    mask
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

// ===========================================================================
// Settings → config.ini
// ===========================================================================

/// 按 `SaveConfig` 的键顺序生成 `config.ini` 键值对（73 项）。
pub fn ini_entries(s: &Settings) -> Vec<(&'static str, String)> {
    CANONICAL_LAYOUT
        .iter()
        .filter_map(|line| match line {
            LayoutLine::Key(key) => Some((*key, render_ini_value(s, key))),
            _ => None,
        })
        .collect()
}

/// 单个键的 `config.ini` 取值（严格复刻 `SaveConfig` 的格式）。
pub fn render_ini_value(s: &Settings, key: &'static str) -> String {
    match key {
        // 废弃键：原值透明回写。
        "use_server_render" => bool_str(s.legacy_use_server_render),
        "use_server_engine" => bool_str(s.legacy_use_server_engine),
        // 组合键：两个都关时强制保留 ctrl_space（复刻设置窗的兜底规则）。
        "key_toggle_ascii" => {
            let ctrl_space = s.get_bool("key_toggle_ascii_ctrl_space").unwrap_or(true);
            let shift = s.get_bool("key_toggle_ascii_shift").unwrap_or(true);
            let mut parts = Vec::new();
            if ctrl_space {
                parts.push("ctrl_space");
            }
            if shift {
                parts.push("shift");
            }
            if parts.is_empty() {
                "ctrl_space".to_string()
            } else {
                parts.join(",")
            }
        }
        "key_toggle_fullwidth" => {
            if s.get_int("key_toggle_fullwidth").unwrap_or(1) == 1 {
                "shift_space".to_string()
            } else {
                "none".to_string()
            }
        }
        "key_toggle_punct" => {
            if s.get_int("key_toggle_punct").unwrap_or(1) == 1 {
                "ctrl_period".to_string()
            } else {
                "none".to_string()
            }
        }
        "key_toggle_traditional" => match s.get_int("key_toggle_traditional").unwrap_or(70) {
            n if (65..=90).contains(&n) => format!("ctrl_shift_{}", (n as u8) as char),
            _ => "none".to_string(),
        },
        "key_page_extra" => {
            let mut parts = Vec::new();
            for (key, name) in [
                ("page_comma_period", "comma_period"),
                ("page_minus_equal", "minus_equal"),
                ("page_brackets", "brackets"),
                ("page_numpad", "numpad"),
            ] {
                if s.get_bool(key).unwrap_or(false) {
                    parts.push(name);
                }
            }
            parts.join(",")
        }
        // 主题色：写无 `#` 的 6 位 HEX。
        "theme_bg"
        | "theme_text"
        | "theme_label"
        | "theme_comment"
        | "theme_border"
        | "theme_highlight"
        | "theme_highlight_text"
        | "theme_highlight_label"
        | "theme_dim"
        | "theme_mark" => {
            let color = s.get_str(key).unwrap_or_default();
            color.strip_prefix('#').unwrap_or(color).to_string()
        }
        // VAD：内部千分位整数 → 旧浮点格式（去尾零）。
        "voice_vad_threshold" => {
            let milli = s.get_int("voice_vad_threshold").unwrap_or(20);
            float_to_str(milli as f64 / 1000.0)
        }
        "voice_vad_silence_timeout_sec" => {
            let ds = s.get_int("voice_vad_silence_timeout_ds").unwrap_or(18);
            float_to_str(ds as f64 / 10.0)
        }
        "voice_vad_min_speech_sec" => {
            let ds = s.get_int("voice_vad_min_speech_ds").unwrap_or(8);
            float_to_str(ds as f64 / 10.0)
        }
        _ => match s.get(key) {
            Some(Value::Bool(b)) => bool_str(*b),
            Some(Value::Int(n)) => n.to_string(),
            Some(Value::Str(text)) => text.clone(),
            Some(Value::List(items)) => items.join(","),
            None => String::new(),
        },
    }
}

fn bool_str(value: bool) -> String {
    if value { "1" } else { "0" }.to_string()
}

/// 复刻 C++ `FloatToStr`：固定 3 位小数后去尾零（`0.020` → `0.02`）。
fn float_to_str(value: f64) -> String {
    let mut text = format!("{value:.3}");
    while text.len() > 1 && text.ends_with('0') {
        text.pop();
    }
    if text.len() > 1 && text.ends_with('.') {
        text.pop();
    }
    text
}

/// `config.ini` 中已迁移、写盘时应删除的键。
pub fn is_retired_ini_key(key: &str) -> bool {
    RETIRED_INI_KEYS.contains(&key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Document;

    fn load(text: &str) -> Settings {
        settings_from_document(&Document::parse(text))
    }

    #[test]
    fn key_table_covers_all_setting_keys() {
        // 不再是硬编码数量断言：KEY_DEFS 由 SettingKey::ALL 构建，项数天然等于
        // 生成的 COUNT；穷举性由 ui_meta_of 的 match 在编译期保证。
        assert_eq!(KEY_DEFS.len(), SettingKey::COUNT);
        let mut seen = std::collections::BTreeSet::new();
        for def in KEY_DEFS {
            assert!(seen.insert(def.key), "重复键: {}", def.key);
        }
        // 每键定义与生成元数据一致（默认值 / 范围）。
        for key in SettingKey::ALL {
            let def = Settings::def_of(key.as_str()).expect("键存在");
            let meta = key.meta();
            assert_eq!(def.default_int, meta.default_int, "{} 默认值", key.as_str());
            assert_eq!(
                def.default_str,
                meta.default_str,
                "{} 默认字符串",
                key.as_str()
            );
            assert_eq!(def.range, key.int_range(), "{} 范围", key.as_str());
        }
    }

    #[test]
    fn ui_meta_matches_generated_metadata() {
        // 防漂移：ui_meta_of（UI 层声明）与 settings.toml 生成元数据一致。
        for key in SettingKey::ALL {
            let ui = ui_meta_of(*key);
            let meta = key.meta();
            assert_eq!(ui.page, meta.page, "{} 页面", key.as_str());
            assert_eq!(ui.control, meta.control, "{} 控件", key.as_str());
            assert_eq!(ui.i18n, meta.i18n, "{} i18n", key.as_str());
        }
    }

    #[test]
    fn default_values_match_expected() {
        let s = Settings::defaults();
        assert_eq!(s.get_int("candidate_count"), Some(7));
        assert_eq!(s.get_bool("context_assoc"), Some(true));
        assert_eq!(s.get_bool("fuzzy"), Some(false));
        assert_eq!(s.get_int("key_toggle_traditional"), Some(70));
        assert_eq!(s.get_str("theme_bg"), Some("#1E1E1E"));
        assert_eq!(s.get_int("voice_vad_threshold"), Some(20));
        assert_eq!(s.get_int("voice_vad_silence_timeout_ds"), Some(18));
        assert_eq!(s.get_int("voice_vad_min_speech_ds"), Some(8));
        assert_eq!(s.get_int("event_log_retention_days"), Some(30));
    }

    #[test]
    fn int_overflow_is_clamped_to_schema_range() {
        let mut s = Settings::defaults();
        s.set_int("candidate_count", 999).unwrap();
        assert_eq!(s.get_int("candidate_count"), Some(20));
        s.set_int("candidate_count", -999).unwrap();
        assert_eq!(s.get_int("candidate_count"), Some(1));
    }

    #[test]
    fn type_mismatch_is_rejected() {
        let mut s = Settings::defaults();
        let err = s
            .set_value("candidate_count", Value::Bool(true))
            .unwrap_err();
        assert!(matches!(err, Error::TypeMismatch { .. }));
        assert!(s.set_value("no_such_key", Value::Int(1)).is_err());
    }

    #[test]
    fn legacy_vad_floats_migrate_to_integer_units() {
        let s = load(
            "voice_vad_threshold=0.02\nvoice_vad_silence_timeout_sec=1.8\nvoice_vad_min_speech_sec=0.8\n",
        );
        assert_eq!(s.get_int("voice_vad_threshold"), Some(20));
        assert_eq!(s.get_int("voice_vad_silence_timeout_ds"), Some(18));
        assert_eq!(s.get_int("voice_vad_min_speech_ds"), Some(8));
    }

    #[test]
    fn new_vad_keys_win_over_legacy() {
        let s = load("voice_vad_silence_timeout_ds=25\nvoice_vad_silence_timeout_sec=1.8\n");
        assert_eq!(s.get_int("voice_vad_silence_timeout_ds"), Some(25));
    }

    #[test]
    fn integer_vad_threshold_is_kept_as_thousandths() {
        let s = load("voice_vad_threshold=35\n");
        assert_eq!(s.get_int("voice_vad_threshold"), Some(35));
    }

    #[test]
    fn ascii_toggle_list_splits_into_two_booleans() {
        let s = load("key_toggle_ascii=shift\n");
        assert_eq!(s.get_bool("key_toggle_ascii_ctrl_space"), Some(false));
        assert_eq!(s.get_bool("key_toggle_ascii_shift"), Some(true));

        let s = load("key_toggle_ascii=ctrl_space\n");
        assert_eq!(s.get_bool("key_toggle_ascii_ctrl_space"), Some(true));
        assert_eq!(s.get_bool("key_toggle_ascii_shift"), Some(false));
    }

    #[test]
    fn empty_ascii_toggle_keeps_defaults() {
        let s = load("key_toggle_ascii=\n");
        assert_eq!(s.get_bool("key_toggle_ascii_ctrl_space"), Some(true));
        assert_eq!(s.get_bool("key_toggle_ascii_shift"), Some(true));
    }

    #[test]
    fn new_ascii_keys_win_over_legacy_list() {
        let s = load("key_toggle_ascii=ctrl_space,shift\nkey_toggle_ascii_shift=0\n");
        assert_eq!(s.get_bool("key_toggle_ascii_ctrl_space"), Some(true));
        assert_eq!(s.get_bool("key_toggle_ascii_shift"), Some(false));
    }

    #[test]
    fn page_extra_list_splits_into_four_booleans() {
        let s = load("key_page_extra=comma_period,brackets\n");
        assert_eq!(s.get_bool("page_comma_period"), Some(true));
        assert_eq!(s.get_bool("page_minus_equal"), Some(false));
        assert_eq!(s.get_bool("page_brackets"), Some(true));
        assert_eq!(s.get_bool("page_numpad"), Some(false));
    }

    #[test]
    fn bare_page_extra_overrides_defaults() {
        let s = load("key_page_extra=\n");
        assert_eq!(s.get_bool("page_minus_equal"), Some(false));
    }

    #[test]
    fn candidate_layout_alias_reads_only_without_primary_key() {
        let s = load("candidate_layout=vertical\n");
        assert_eq!(s.get_bool("vertical_candidates"), Some(true));

        let s = load("candidate_layout=vertical\nvertical_candidates=0\n");
        assert_eq!(s.get_bool("vertical_candidates"), Some(false));
    }

    #[test]
    fn theme_color_accepts_both_formats_and_normalizes() {
        let s = load("theme_bg=1E1E1E\ntheme_text=#e8e8e8\n");
        assert_eq!(s.get_str("theme_bg"), Some("#1E1E1E"));
        assert_eq!(s.get_str("theme_text"), Some("#E8E8E8"));

        let s = load("theme_bg=zzzzzz\n");
        assert_eq!(s.get_str("theme_bg"), Some("#1E1E1E"));
    }

    #[test]
    fn legacy_key_strings_convert_to_integers() {
        let s = load(
            "key_toggle_fullwidth=shift_space\nkey_toggle_punct=ctrl_period\nkey_toggle_traditional=ctrl_shift_G\n",
        );
        assert_eq!(s.get_int("key_toggle_fullwidth"), Some(1));
        assert_eq!(s.get_int("key_toggle_punct"), Some(1));
        assert_eq!(s.get_int("key_toggle_traditional"), Some(i64::from(b'G')));

        let s =
            load("key_toggle_fullwidth=none\nkey_toggle_punct=none\nkey_toggle_traditional=none\n");
        assert_eq!(s.get_int("key_toggle_fullwidth"), Some(0));
        assert_eq!(s.get_int("key_toggle_punct"), Some(0));
        assert_eq!(s.get_int("key_toggle_traditional"), Some(0));
    }

    #[test]
    fn fuzzy_master_expands_when_groups_absent() {
        let s = load("fuzzy=1\n");
        assert_eq!(s.get_bool("fuzzy_z_zh"), Some(true));
        assert_eq!(s.get_bool("fuzzy_r_l"), Some(true));
    }

    #[test]
    fn explicit_fuzzy_off_does_not_expand() {
        let s = load("fuzzy=0\nfuzzy_z_zh=1\n");
        assert_eq!(s.get_bool("fuzzy"), Some(false));
        assert_eq!(s.get_bool("fuzzy_z_zh"), Some(true));
    }

    #[test]
    fn fuzzy_groups_turn_master_on_when_master_absent() {
        let s = load("fuzzy_z_zh=1\n");
        assert_eq!(s.get_bool("fuzzy"), Some(true));
    }

    #[test]
    fn app_lists_are_lowercased() {
        let s = load("app_ascii=CMD.EXE, Cod.exe\n");
        assert_eq!(
            s.get_list("app_ascii"),
            Some(["cmd.exe".to_string(), "cod.exe".to_string()].as_slice())
        );
    }

    #[test]
    fn deprecated_engine_zero_warns_but_preserves_value() {
        let s = load("use_server_engine=0\n");
        assert!(!s.legacy_use_server_engine);
        assert!(s.legacy_use_server_render);
    }

    #[test]
    fn empty_string_keys_keep_default() {
        let s = load("font_face=\nshuangpin_scheme=\nvoice_engine=\n");
        assert_eq!(s.get_str("font_face"), Some("Microsoft YaHei"));
        assert_eq!(s.get_str("shuangpin_scheme"), Some("mspy"));
        assert_eq!(s.get_str("voice_engine"), Some("whisper"));

        let s = load("dict_path=\n");
        assert_eq!(s.get_str("dict_path"), Some(""));
    }

    #[test]
    fn ini_render_matches_save_config_formats() {
        let s = Settings::defaults();
        let entries: BTreeMap<_, _> = ini_entries(&s).into_iter().collect();
        assert_eq!(entries.get("use_server_render").unwrap(), "1");
        assert_eq!(entries.get("key_toggle_ascii").unwrap(), "ctrl_space,shift");
        assert_eq!(entries.get("key_toggle_fullwidth").unwrap(), "shift_space");
        assert_eq!(entries.get("key_toggle_punct").unwrap(), "ctrl_period");
        assert_eq!(
            entries.get("key_toggle_traditional").unwrap(),
            "ctrl_shift_F"
        );
        assert_eq!(entries.get("key_page_extra").unwrap(), "minus_equal");
        assert_eq!(entries.get("theme_bg").unwrap(), "1E1E1E");
        assert_eq!(entries.get("voice_vad_threshold").unwrap(), "0.02");
        assert_eq!(entries.get("voice_vad_silence_timeout_sec").unwrap(), "1.8");
        assert_eq!(entries.get("voice_vad_min_speech_sec").unwrap(), "0.8");
    }

    #[test]
    fn ascii_toggle_never_renders_empty() {
        let mut s = Settings::defaults();
        s.set_bool("key_toggle_ascii_ctrl_space", false).unwrap();
        s.set_bool("key_toggle_ascii_shift", false).unwrap();
        assert_eq!(render_ini_value(&s, "key_toggle_ascii"), "ctrl_space");
    }

    #[test]
    fn int_values_follow_stoi_prefix_semantics() {
        // C++ std::stoi("16.5") == 16；Rust 严格解析会失败并回退默认。
        let s = load("font_size=16.5\ncandidate_count=9abc\n");
        assert_eq!(s.get_int("font_size"), Some(16));
        assert_eq!(s.get_int("candidate_count"), Some(9));

        let s = load("font_size=abc\n");
        assert_eq!(s.get_int("font_size"), Some(16), "非法值回落默认");
    }

    #[test]
    fn float_format_drops_trailing_zeros() {
        assert_eq!(float_to_str(0.02), "0.02");
        assert_eq!(float_to_str(0.005), "0.005");
        assert_eq!(float_to_str(1.8), "1.8");
        assert_eq!(float_to_str(5.0), "5");
        assert_eq!(float_to_str(0.2), "0.2");
    }
}
