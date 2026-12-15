use objc2_foundation::{NSString, NSUserDefaults};
use runtime::{
    FUZZY_ALL_FLAGS, RuntimeHost,
    protocol::{
        ModeBits,
        generated_settings::{SettingKey, SettingType},
    },
};

pub(crate) struct Preference {
    id: Id,
    pub key: &'static str,
    pub minimum: i32,
    pub maximum: i32,
    pub default_value: i32,
    pub control: &'static str,
    pub labels: &'static [&'static str],
}

/// Str 类型设置项的 macOS 选项值表（索引即 NSUserDefaults 存储值）。
const fn str_values(schema: SettingKey) -> &'static [&'static str] {
    match schema {
        SettingKey::LabelFormat => &["%d.", "①", "%d"],
        SettingKey::ShuangpinScheme => &["mspy", "flypy", "sogou", "zrm", "ziguang", "jiajia"],
        SettingKey::VoiceLanguage => &["zh", "auto"],
        SettingKey::VoiceEngineFlavor => &["cpu", "accelerated"],
        _ => &[],
    }
}

const fn const_str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Str 设置项默认值 = `meta().default_str` 在选项值表中的索引。
const fn str_option_default(schema: SettingKey) -> i32 {
    let default = schema.meta().default_str;
    let values = str_values(schema);
    let mut index = 0;
    while index < values.len() {
        if const_str_eq(values[index], default) {
            return index as i32;
        }
        index += 1;
    }
    0
}

const fn str_option_count(schema: SettingKey) -> i32 {
    str_values(schema).len() as i32
}

/// 取值下界：Int 取 `int_range()` 下界；Bool/Str 恒 0。
const fn schema_min(schema: Option<SettingKey>) -> i32 {
    match schema {
        Some(key) => match key.int_range() {
            Some((min, _)) => min as i32,
            None => 0,
        },
        None => 0,
    }
}

/// 取值上界：Str 取选项数-1；Int 取 `int_range()` 上界；Bool 恒 1（0..=1）。
const fn schema_max(schema: Option<SettingKey>) -> i32 {
    match schema {
        Some(key) => match key.meta().ty {
            SettingType::Str => str_option_count(key) - 1,
            _ => match key.int_range() {
                Some((_, max)) => max as i32,
                None => 1,
            },
        },
        None => 1,
    }
}

/// 默认值：Str 按 `default_str` 匹配索引；Int/Bool 取 `default_int`。
const fn schema_default(schema: Option<SettingKey>) -> i32 {
    match schema {
        Some(key) => match key.meta().ty {
            SettingType::Str => str_option_default(key),
            _ => key.meta().default_int as i32,
        },
        None => 0,
    }
}

// Why: schema `key_toggle_traditional` default_int 70 为 Windows ASCII 'F' 编码；
// macOS 存储编码为 0..=26（A..Z 切换键），70 - 64 = 6（'F'）。
const fn key_traditional_default() -> i32 {
    SettingKey::KeyToggleTraditional.meta().default_int as i32 - 64
}

macro_rules! preferences {
    ($($id:ident => (
        $key:literal,
        $schema:expr,
        $control:literal
        $(, $label:literal)*
        $(, mac_default $mac:literal)?
        $(, mac_range $minr:literal ..= $maxr:literal, mac_default $dmac:expr)?
    )),+ $(,)?) => {
        #[derive(Clone, Copy)]
        #[repr(usize)]
        pub(crate) enum Id { $($id),+ }
        pub(crate) const PREFERENCES: &[Preference] = &[
            $(preferences!(@entry $id, $key, $schema, $control, [$($label),*]
                $(, mac_default $mac)?
                $(, mac_range $minr ..= $maxr, mac_default $dmac)?)),+
        ];
    };
    (@entry $id:ident, $key:literal, $schema:expr, $control:literal, [$($label:literal),*],
        mac_range $minr:literal ..= $maxr:literal, mac_default $dmac:expr) => {
        Preference {
            id: Id::$id, key: $key, minimum: $minr, maximum: $maxr, default_value: $dmac,
            control: $control, labels: &[$($label),*],
        }
    };
    (@entry $id:ident, $key:literal, $schema:expr, $control:literal, [$($label:literal),*],
        mac_default $mac:literal) => {
        Preference {
            id: Id::$id, key: $key, minimum: schema_min($schema), maximum: schema_max($schema),
            default_value: $mac, control: $control, labels: &[$($label),*],
        }
    };
    (@entry $id:ident, $key:literal, $schema:expr, $control:literal, [$($label:literal),*]) => {
        Preference {
            id: Id::$id, key: $key, minimum: schema_min($schema), maximum: schema_max($schema),
            default_value: schema_default($schema), control: $control, labels: &[$($label),*],
        }
    };
}

preferences! {
    CandidateCount => ("CandidateCount", Some(SettingKey::CandidateCount), "number"),
    Vertical => ("VerticalCandidateLayout", Some(SettingKey::VerticalCandidates), "select", "option.horizontal", "option.vertical"),
    InlinePreedit => ("InlinePreedit", Some(SettingKey::InlinePreedit), "toggle"),
    Correction => ("Correction", Some(SettingKey::Correction), "toggle"),
    Mix => ("MixMode", Some(SettingKey::MixMode), "toggle"),
    Traditional => ("Traditional", Some(SettingKey::Traditional), "select", "option.simplified", "option.traditional"),
    Fuzzy => ("FuzzyPinyin", Some(SettingKey::Fuzzy), "toggle"),
    AsciiPunctuation => ("ASCIIPunctuation", Some(SettingKey::AsciiPunct), "toggle"),
    Emoji => ("Emoji", Some(SettingKey::Emoji), "toggle"),
    Context => ("ContextAssociation", Some(SettingKey::ContextAssoc), "toggle"),
    Completion => ("CandidateCompletion", Some(SettingKey::Completion), "toggle"),
    Sort => ("CandidateSort", Some(SettingKey::SortMode), "select", "option.default", "option.singleFirst", "option.longFirst"),
    FontSize => ("fontSize", Some(SettingKey::FontSize), "number"),
    LabelFormat => ("labelFormat", Some(SettingKey::LabelFormat), "select", "option.periodLabel", "option.circledLabel", "option.plainLabel"),
    DebugLog => ("debugLog", Some(SettingKey::DebugLog), "toggle"),
    Toolbar => ("toolbar", Some(SettingKey::Toolbar), "toggle", mac_default 0),
    FuzzyZZh => ("fuzzyZZh", Some(SettingKey::FuzzyZZh), "toggle"),
    FuzzyCCh => ("fuzzyCCh", Some(SettingKey::FuzzyCCh), "toggle"),
    FuzzySSh => ("fuzzySSh", Some(SettingKey::FuzzySSh), "toggle"),
    FuzzyAnAng => ("fuzzyAnAng", Some(SettingKey::FuzzyAnAng), "toggle"),
    FuzzyEnEng => ("fuzzyEnEng", Some(SettingKey::FuzzyEnEng), "toggle"),
    FuzzyInIng => ("fuzzyInIng", Some(SettingKey::FuzzyInIng), "toggle"),
    FuzzyNL => ("fuzzyNL", Some(SettingKey::FuzzyNL), "toggle"),
    FuzzyFH => ("fuzzyFH", Some(SettingKey::FuzzyFH), "toggle"),
    FuzzyRL => ("fuzzyRL", Some(SettingKey::FuzzyRL), "toggle"),
    Shuangpin => ("shuangpin", Some(SettingKey::Shuangpin), "toggle"),
    ShuangpinScheme => ("shuangpinScheme", Some(SettingKey::ShuangpinScheme), "select",
        "scheme.mspy", "scheme.flypy", "scheme.sogou", "scheme.zrm", "scheme.ziguang", "scheme.jiajia"),
    ShuangpinFullPreedit => ("shuangpinFullPreedit", Some(SettingKey::ShuangpinFullPreedit), "toggle"),
    Phrase => ("phrase", Some(SettingKey::Phrase), "toggle"),
    PairPunctuation => ("pairPunctuation", Some(SettingKey::PairPunct), "toggle"),
    Theme => ("theme", Some(SettingKey::ThemeMode), "select", "option.systemLanguage", "option.dark", "option.light"),
    Corner => ("corner", Some(SettingKey::CornerRadius), "number", mac_default 9),
    HighlightCorner => ("highlightCorner", Some(SettingKey::HiliteCornerRadius), "number", mac_default 5),
    Padding => ("padding", Some(SettingKey::Padding), "number", mac_default 5),
    Spacing => ("spacing", Some(SettingKey::CandidateSpacing), "number", mac_default 0),
    KeyShift => ("keyShift", Some(SettingKey::KeyToggleAsciiShift), "toggle"),
    KeyControlSpace => ("keyControlSpace", Some(SettingKey::KeyToggleAsciiCtrlSpace), "toggle"),
    KeyWidth => ("keyWidth", Some(SettingKey::KeyToggleFullwidth), "toggle"),
    KeyPunctuation => ("keyPunctuation", Some(SettingKey::KeyTogglePunct), "toggle"),
    KeyTraditional => ("keyTraditional", Some(SettingKey::KeyToggleTraditional), "select", mac_range 0..=26, mac_default key_traditional_default()),
    PageMain => ("pageMain", Some(SettingKey::PageMinusEqual), "toggle"),
    PageKeypad => ("pageKeypad", Some(SettingKey::PageNumpad), "toggle"),
    PagePunctuation => ("pagePunctuation", Some(SettingKey::PageCommaPeriod), "toggle"),
    BracketSelect => ("bracketSelect", Some(SettingKey::PageBrackets), "toggle"),
    Voice => ("voice", Some(SettingKey::VoiceEnabled), "toggle"),
    VoiceSource => ("voiceSource", None, "select", "option.voiceExisting", "option.voiceManaged"),
    VoiceBackend => ("voiceBackend", Some(SettingKey::VoiceEngineFlavor), "select", "option.cpu", "option.accelerated"),
    VoiceLanguage => ("voiceLanguage", Some(SettingKey::VoiceLanguage), "select", "option.voiceChinese", "option.auto"),
    VoiceThreshold => ("voiceThreshold", Some(SettingKey::VoiceVadThreshold), "number"),
    VoiceSilence => ("voiceSilence", Some(SettingKey::VoiceVadSilenceTimeoutDs), "number"),
    VoiceMinimum => ("voiceMinimum", Some(SettingKey::VoiceVadMinSpeechDs), "number"),
}

impl Preference {
    pub(crate) fn accepts(&self, value: i32) -> bool {
        (self.minimum..=self.maximum).contains(&value)
    }

    fn read(&self, defaults: &NSUserDefaults) -> i32 {
        let key = NSString::from_str(self.key);
        if defaults.objectForKey(&key).is_some()
            && let Ok(value) = i32::try_from(defaults.integerForKey(&key))
            && self.accepts(value)
        {
            return value;
        }
        self.default_value
    }
}

pub(crate) const FUZZY_GROUPS: std::ops::RangeInclusive<usize> =
    Id::FuzzyZZh as usize..=Id::FuzzyRL as usize;
pub(crate) const KEY_SETTINGS: std::ops::RangeInclusive<usize> =
    Id::KeyShift as usize..=Id::BracketSelect as usize;

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_preference_read(id: i32) -> i32 {
    PREFERENCES[id as usize].read(&NSUserDefaults::standardUserDefaults())
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_preference_write(id: i32, value: i32) {
    if let Some(preference) = PREFERENCES.get(id as usize)
        && preference.accepts(value)
    {
        NSUserDefaults::standardUserDefaults()
            .setInteger_forKey(value as isize, &NSString::from_str(preference.key));
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_preference_apply(id: i32, value: i32) -> bool {
    let Some(preference) = PREFERENCES.get(id as usize) else {
        return false;
    };
    if !preference.accepts(value) {
        return false;
    }
    let enabled = value != 0;
    let host = RuntimeHost::global();
    match preference.id {
        Id::CandidateCount => {
            let ps = (value as u8).clamp(1, 9);
            host.apply_session_config(0, |_, opts, def| {
                opts.page_size = ps;
                def.page_size = ps;
            });
            true
        }
        Id::Correction => {
            host.apply_session_config(0, |_, opts, def| {
                opts.correction_enabled = enabled;
                def.correction_enabled = enabled;
            });
            true
        }
        Id::Mix => {
            host.apply_session_config(0, |_, opts, def| {
                opts.mix_mode_enabled = enabled;
                def.mix_mode_enabled = enabled;
            });
            true
        }
        Id::Traditional => {
            host.apply_session_config(0, |state, _, _| {
                state.mode.set(ModeBits::TRADITIONAL, enabled);
            });
            true
        }
        Id::AsciiPunctuation => {
            host.apply_session_config(0, |state, _, _| {
                state.mode.set(ModeBits::ASCII_PUNCT, enabled);
            });
            true
        }
        Id::Emoji => {
            host.apply_session_config(0, |_, opts, def| {
                opts.emoji_enabled = enabled;
                def.emoji_enabled = enabled;
            });
            true
        }
        Id::Context => {
            host.apply_session_config(0, |_, opts, def| {
                opts.context_enabled = enabled;
                def.context_assoc_enabled = enabled;
            });
            true
        }
        Id::Completion => {
            host.apply_session_config(0, |_, opts, def| {
                opts.completion_enabled = enabled;
                def.completion_enabled = enabled;
            });
            true
        }
        Id::Sort => {
            let mode = (value as u8).min(2);
            host.apply_session_config(0, |_, opts, def| {
                opts.sort_mode = mode;
                def.sort_mode = mode;
            });
            true
        }
        Id::Shuangpin => {
            host.apply_session_config(0, |_, opts, def| {
                opts.shuangpin_mode = enabled;
                def.shuangpin_mode = enabled;
            });
            true
        }
        Id::ShuangpinScheme => {
            let scheme = value as u8;
            host.apply_session_config(0, |_, opts, def| {
                opts.shuangpin_scheme = scheme;
                def.shuangpin_scheme = scheme;
            });
            true
        }
        Id::ShuangpinFullPreedit => {
            host.apply_session_config(0, |_, opts, def| {
                opts.shuangpin_full_preedit = enabled;
                def.shuangpin_full_preedit = enabled;
            });
            true
        }
        Id::Phrase => {
            host.apply_session_config(0, |_, opts, def| {
                opts.phrase_enabled = enabled;
                def.phrase_enabled = enabled;
            });
            true
        }
        _ => true,
    }
}

fn legacy_fuzzy(defaults: &NSUserDefaults) -> bool {
    defaults
        .objectForKey(&NSString::from_str(PREFERENCES[Id::FuzzyZZh as usize].key))
        .is_none()
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_preferences_apply_saved() {
    let defaults = NSUserDefaults::standardUserDefaults();
    for (index, preference) in PREFERENCES.iter().enumerate() {
        if !taishen_preference_apply(index as i32, preference.read(&defaults)) {
            eprintln!("[TaishenIME] Could not load preference {}.", preference.key);
        }
    }
    let mask = if PREFERENCES[Id::Fuzzy as usize].read(&defaults) == 0 {
        0
    } else if legacy_fuzzy(&defaults) {
        FUZZY_ALL_FLAGS
    } else {
        FUZZY_GROUPS.enumerate().fold(0, |mask, (shift, index)| {
            mask | ((PREFERENCES[index].read(&defaults) as u32) << shift)
        })
    } & FUZZY_ALL_FLAGS;
    RuntimeHost::global().apply_session_config(0, |_, opts, def| {
        opts.fuzzy_flags = mask;
        def.fuzzy_enabled = mask != 0;
        def.fuzzy_flags = mask;
    });
}

pub(crate) fn open(values: &mut [i32]) {
    let defaults = NSUserDefaults::standardUserDefaults();
    for (value, preference) in values.iter_mut().zip(PREFERENCES) {
        *value = preference.read(&defaults);
    }
    if values[Id::Fuzzy as usize] == 1 && legacy_fuzzy(&defaults) {
        values[FUZZY_GROUPS].fill(1);
    }
}

pub(crate) fn preset(values: &mut [i32], preset: i32) {
    for key in KEY_SETTINGS {
        values[key] = PREFERENCES[key].default_value;
    }
    let sogou = preset == 1;
    let rime = preset == 2;
    values[Id::CandidateCount as usize] = PREFERENCES[Id::CandidateCount as usize].default_value;
    values[Id::LabelFormat as usize] = PREFERENCES[Id::LabelFormat as usize].default_value;
    values[Id::PairPunctuation as usize] = PREFERENCES[Id::PairPunctuation as usize].default_value;
    values[Id::Phrase as usize] = PREFERENCES[Id::Phrase as usize].default_value;
    values[Id::Vertical as usize] = i32::from(rime);
    values[Id::InlinePreedit as usize] = i32::from(!sogou);
    values[Id::PagePunctuation as usize] = i32::from(sogou);
    values[Id::BracketSelect as usize] = i32::from(rime);
    values[Id::ShuangpinScheme as usize] = if sogou { 2 } else { i32::from(rime) };
    values[Id::Emoji as usize] = i32::from(sogou || rime);
    if preset == 3 {
        values[Id::Sort as usize] = 0;
        for key in [Id::Context, Id::Completion, Id::Correction, Id::Mix] {
            values[key as usize] = 1;
        }
    }
}
