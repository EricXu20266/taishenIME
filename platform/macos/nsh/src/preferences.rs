use objc2_foundation::{NSString, NSUserDefaults};
use taishen_engine::ffi::*;

pub(crate) struct Preference {
    id: Id,
    pub key: &'static str,
    pub minimum: i32,
    pub maximum: i32,
    pub default_value: i32,
    pub control: &'static str,
    pub labels: &'static [&'static str],
}

macro_rules! preferences {
    ($($id:ident => ($key:literal, $minimum:literal, $maximum:literal, $default:literal, $control:literal $(, $label:literal)*)),+ $(,)?) => {
        #[derive(Clone, Copy)]
        #[repr(usize)]
        pub(crate) enum Id { $($id),+ }
        pub(crate) const PREFERENCES: &[Preference] = &[
            $(Preference {
                id: Id::$id, key: $key, minimum: $minimum, maximum: $maximum,
                default_value: $default, control: $control, labels: &[$($label),*],
            }),+
        ];
    };
}

preferences! {
    CandidateCount => ("CandidateCount", 1, 20, 7, "number"),
    Vertical => ("VerticalCandidateLayout", 0, 1, 0, "select", "option.horizontal", "option.vertical"),
    InlinePreedit => ("InlinePreedit", 0, 1, 1, "toggle"),
    Correction => ("Correction", 0, 1, 1, "toggle"),
    Mix => ("MixMode", 0, 1, 1, "toggle"),
    Traditional => ("Traditional", 0, 1, 0, "select", "option.simplified", "option.traditional"),
    Fuzzy => ("FuzzyPinyin", 0, 1, 0, "toggle"),
    AsciiPunctuation => ("ASCIIPunctuation", 0, 1, 0, "toggle"),
    Emoji => ("Emoji", 0, 1, 1, "toggle"),
    Context => ("ContextAssociation", 0, 1, 1, "toggle"),
    Completion => ("CandidateCompletion", 0, 1, 1, "toggle"),
    Sort => ("CandidateSort", 0, 2, 0, "select", "option.default", "option.singleFirst", "option.longFirst"),
    FontSize => ("fontSize", 12, 32, 16, "number"),
    LabelFormat => ("labelFormat", 0, 2, 0, "select", "option.periodLabel", "option.circledLabel", "option.plainLabel"),
    DebugLog => ("debugLog", 0, 1, 0, "toggle"),
    Toolbar => ("toolbar", 0, 1, 0, "toggle"),
    FuzzyZZh => ("fuzzyZZh", 0, 1, 0, "toggle"),
    FuzzyCCh => ("fuzzyCCh", 0, 1, 0, "toggle"),
    FuzzySSh => ("fuzzySSh", 0, 1, 0, "toggle"),
    FuzzyAnAng => ("fuzzyAnAng", 0, 1, 0, "toggle"),
    FuzzyEnEng => ("fuzzyEnEng", 0, 1, 0, "toggle"),
    FuzzyInIng => ("fuzzyInIng", 0, 1, 0, "toggle"),
    FuzzyNL => ("fuzzyNL", 0, 1, 0, "toggle"),
    FuzzyFH => ("fuzzyFH", 0, 1, 0, "toggle"),
    FuzzyRL => ("fuzzyRL", 0, 1, 0, "toggle"),
    Shuangpin => ("shuangpin", 0, 1, 0, "toggle"),
    ShuangpinScheme => ("shuangpinScheme", 0, 5, 0, "select",
        "scheme.mspy", "scheme.flypy", "scheme.sogou", "scheme.zrm", "scheme.ziguang", "scheme.jiajia"),
    ShuangpinFullPreedit => ("shuangpinFullPreedit", 0, 1, 0, "toggle"),
    Phrase => ("phrase", 0, 1, 1, "toggle"),
    PairPunctuation => ("pairPunctuation", 0, 1, 1, "toggle"),
    Theme => ("theme", 0, 2, 0, "select", "option.systemLanguage", "option.dark", "option.light"),
    Corner => ("corner", 1, 16, 9, "number"),
    HighlightCorner => ("highlightCorner", 1, 16, 5, "number"),
    Padding => ("padding", 0, 20, 5, "number"),
    Spacing => ("spacing", 0, 40, 0, "number"),
    KeyShift => ("keyShift", 0, 1, 1, "toggle"),
    KeyControlSpace => ("keyControlSpace", 0, 1, 1, "toggle"),
    KeyWidth => ("keyWidth", 0, 1, 1, "toggle"),
    KeyPunctuation => ("keyPunctuation", 0, 1, 1, "toggle"),
    KeyTraditional => ("keyTraditional", 0, 26, 6, "select"),
    PageMain => ("pageMain", 0, 1, 1, "toggle"),
    PageKeypad => ("pageKeypad", 0, 1, 0, "toggle"),
    PagePunctuation => ("pagePunctuation", 0, 1, 0, "toggle"),
    BracketSelect => ("bracketSelect", 0, 1, 0, "toggle"),
    Voice => ("voice", 0, 1, 0, "toggle"),
    VoiceSource => ("voiceSource", 0, 1, 0, "select", "option.voiceExisting", "option.voiceManaged"),
    VoiceBackend => ("voiceBackend", 0, 1, 0, "select", "option.cpu", "option.accelerated"),
    VoiceLanguage => ("voiceLanguage", 0, 1, 0, "select", "option.voiceChinese", "option.auto"),
    VoiceThreshold => ("voiceThreshold", 5, 200, 20, "number"),
    VoiceSilence => ("voiceSilence", 5, 50, 18, "number"),
    VoiceMinimum => ("voiceMinimum", 3, 20, 8, "number"),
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
    match preference.id {
        Id::CandidateCount => engine_set_candidate_count(value) == 0,
        Id::Correction => engine_set_correction(value) == 0,
        Id::Mix => engine_set_mix_mode(value) == 0,
        Id::Traditional => engine_set_traditional(value) == 0,
        Id::AsciiPunctuation => engine_set_ascii_punct(value) == 0,
        Id::Emoji => engine_set_emoji(value) == 0,
        Id::Context => engine_set_context_assoc(value) == 0,
        Id::Completion => engine_set_completion(value) == 0,
        Id::Sort => engine_set_sort_mode(value) == 0,
        Id::Shuangpin => engine_set_shuangpin(value) == 0,
        Id::ShuangpinScheme => {
            let scheme =
                [c"mspy", c"flypy", c"sogou", c"zrm", c"ziguang", c"jiajia"][value as usize];
            engine_set_shuangpin_scheme(scheme.as_ptr()) == 1
        }
        Id::ShuangpinFullPreedit => engine_set_shuangpin_full_preedit(value) == 0,
        Id::Phrase => engine_set_phrase_enabled(value) == 0,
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
        0x1ff
    } else {
        FUZZY_GROUPS.enumerate().fold(0, |mask, (shift, index)| {
            mask | ((PREFERENCES[index].read(&defaults) as u32) << shift)
        })
    };
    engine_set_fuzzy_flags(mask);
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
    values[Id::CandidateCount as usize] = 7;
    values[Id::LabelFormat as usize] = 0;
    values[Id::PairPunctuation as usize] = 1;
    values[Id::Phrase as usize] = 1;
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
