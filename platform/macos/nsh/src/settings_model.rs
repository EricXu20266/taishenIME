use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, RwLock},
};

use objc2_foundation::{NSBundle, NSData, NSString, NSUserDefaults};
use serde::{Deserialize, Serialize};

use crate::{
    Surface,
    engine_session::Session,
    interface_language,
    preferences::{self, FUZZY_GROUPS, Id, KEY_SETTINGS, PREFERENCES},
    settings_view::{Action, Control, Model, OptionValue, Row, Section},
};

const STRIDE: i32 = 256;
const LANGUAGE_ACTION: i32 = PREFERENCES.len() as i32 * STRIDE;
const EXTRAS_KEY: &str = "MacSettingsExtras";
const PAGES: [&str; 9] = [
    "basic",
    "input",
    "appearance",
    "advanced",
    "symbols",
    "voice",
    "keys",
    "security",
    "dictionary",
];

#[repr(i32)]
#[derive(Clone, Copy)]
pub(crate) enum Command {
    Restore,
    Cancel,
    Save,
    Refresh,
    RevealUser,
    RevealSystem,
    Export,
    Import,
    Clear,
    ChooseDictionary,
    DefaultDictionary,
    ChoosePhrases,
    DefaultPhrases,
    ChooseFont,
    EditColors,
    AddApplication,
    ResetKeys,
    OpenLogs,
    EditLabel,
    OpenConfiguration,
    PresetMicrosoft,
    PresetSogou,
    PresetRime,
    PresetTaishen,
    ChooseVoiceServer,
    ChooseVoiceModel,
    CheckVoice,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Extras {
    pub(crate) dictionary_file: Option<String>,
    pub(crate) phrase_file: Option<String>,
    pub(crate) font: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) colors: BTreeMap<String, u32>,
    pub(crate) applications: BTreeMap<String, Application>,
    pub(crate) voice_server: Option<String>,
    pub(crate) voice_model: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Application {
    pub(crate) name: String,
    pub(crate) mode: i32,
    pub(crate) inline: i32,
    pub(crate) vim: bool,
}

fn extras_cache() -> &'static RwLock<Arc<Extras>> {
    static EXTRAS: OnceLock<RwLock<Arc<Extras>>> = OnceLock::new();
    EXTRAS.get_or_init(|| {
        let defaults = NSUserDefaults::standardUserDefaults();
        let extras = defaults
            .dataForKey(&NSString::from_str(EXTRAS_KEY))
            .map(|data| {
                serde_json::from_slice(&data.to_vec()).unwrap_or_else(|error| {
                    eprintln!("[TaishenIME] Invalid settings: {error}");
                    Extras::default()
                })
            })
            .unwrap_or_default();
        RwLock::new(Arc::new(extras))
    })
}

pub(crate) fn saved_extras() -> Arc<Extras> {
    extras_cache().read().unwrap().clone()
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    preferences: BTreeMap<String, i32>,
    language: i32,
    paths_and_appearance: Extras,
}

#[derive(Default)]
pub(crate) struct WindowFacts {
    pub(crate) status: Option<String>,
    pub(crate) bundle_path: String,
    pub(crate) build: Option<String>,
    pub(crate) team: Option<String>,
    pub(crate) accessibility: bool,
    pub(crate) user_path: Option<String>,
    pub(crate) resource_path: Option<String>,
    pub(crate) dictionary_entries: Option<i32>,
    pub(crate) learning: Option<[i32; 2]>,
    pub(crate) extensions: Vec<String>,
}

pub(crate) struct Draft {
    pub(crate) values: Vec<i32>,
    pub(crate) language: i32,
    pub(crate) page: usize,
    pub(crate) extras: Extras,
}

impl Draft {
    pub(crate) fn new() -> Self {
        Self {
            values: PREFERENCES.iter().map(|pref| pref.default_value).collect(),
            language: 0,
            page: 0,
            extras: Extras::default(),
        }
    }

    pub(crate) fn preference(&mut self, action: i32) -> bool {
        if let Some(language) = action.checked_sub(LANGUAGE_ACTION)
            && (0..interface_language::COUNT).contains(&language)
        {
            let changed = self.language != language;
            self.language = language;
            return changed;
        }
        let index = (action / STRIDE) as usize;
        let value = action % STRIDE;
        if !PREFERENCES
            .get(index)
            .is_some_and(|pref| pref.accepts(value))
        {
            return false;
        }
        self.values[index] = value;
        if value == 1 && FUZZY_GROUPS.contains(&index) && self.values[Id::Fuzzy as usize] != 1 {
            self.values[Id::Fuzzy as usize] = 1;
            return true;
        }
        index == Id::Theme as usize
    }
}

struct ModelBuilder<'a> {
    draft: &'a Draft,
    locale: &'a NSBundle,
    extras: &'a Extras,
    facts: WindowFacts,
}

impl ModelBuilder<'_> {
    fn text(&self, key: &str) -> String {
        interface_language::text(self.locale, key)
    }

    fn action(&self, key: &str, command: Command) -> Action {
        Action {
            title: self.text(key),
            command: command as i32,
            enabled: true,
            primary: false,
            destructive: false,
        }
    }

    fn enabled(&self, key: &str, command: Command, enabled: bool) -> Action {
        Action {
            enabled,
            ..self.action(key, command)
        }
    }

    fn detail(&self, key: &str, detail: Option<String>, action: Option<Action>) -> Row {
        Row {
            title: self.text(key),
            detail,
            action,
            ..Row::default()
        }
    }

    fn setting(&self, index: usize, detail: Option<&str>) -> Row {
        let pref = &PREFERENCES[index];
        let base = index as i32 * STRIDE;
        let control = match pref.control {
            "number" => Control::Number,
            "select" => Control::Select,
            "toggle" => Control::Toggle,
            _ => unreachable!("invalid preference control"),
        };
        let options = (pref.minimum..=pref.maximum)
            .map(|value| {
                let title = if index == Id::KeyTraditional as usize {
                    if value == 0 {
                        self.text("option.off")
                    } else {
                        format!("Ctrl + Shift + {}", char::from(b'A' + value as u8 - 1))
                    }
                } else if pref.labels.is_empty() {
                    value.to_string()
                } else {
                    self.text(pref.labels[(value - pref.minimum) as usize])
                };
                OptionValue {
                    title,
                    value: base + value,
                }
            })
            .collect();
        Row {
            title: self.text(&format!("preference.{}", pref.key)),
            detail: detail.map(|key| self.text(key)),
            minimum: (control == Control::Number).then_some(pref.minimum),
            control: Some(control),
            options,
            selected: Some(base + self.draft.values[index]),
            action: None,
        }
    }

    fn row(&self, id: Id) -> Row {
        self.setting(id as usize, None)
    }

    fn rows(&self, ids: &[Id]) -> Vec<Row> {
        ids.iter().map(|id| self.row(*id)).collect()
    }

    fn section(&self, key: &str, rows: Vec<Row>) -> Section {
        Section {
            title: self.text(key),
            rows,
            ..Section::default()
        }
    }

    fn buttons(&self, key: &str, buttons: Vec<Action>) -> Section {
        Section {
            title: self.text(key),
            buttons,
            ..Section::default()
        }
    }

    fn basic(&self) -> Vec<Section> {
        use Command::*;
        use Id::*;
        let language = Row {
            title: self.text("preference.InterfaceLanguage"),
            detail: Some(self.text("detail.interfaceLanguage")),
            control: Some(Control::Select),
            options: [
                self.text("option.systemLanguage"),
                "简体中文".into(),
                "繁體中文".into(),
                "English".into(),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, title)| OptionValue {
                title,
                value: LANGUAGE_ACTION + index as i32,
            })
            .collect(),
            selected: Some(LANGUAGE_ACTION + self.draft.language),
            ..Row::default()
        };
        vec![
            self.section("section.interface", vec![language]),
            self.buttons(
                "section.presets",
                vec![
                    self.action("preset.microsoft", PresetMicrosoft),
                    self.action("preset.sogou", PresetSogou),
                    self.action("preset.rime", PresetRime),
                    self.action("preset.taishen", PresetTaishen),
                ],
            ),
            self.section(
                "section.candidates",
                vec![
                    self.row(CandidateCount),
                    self.row(Vertical),
                    self.row(FontSize),
                    self.detail(
                        "appearance.font",
                        Some(
                            self.extras
                                .font
                                .clone()
                                .unwrap_or_else(|| self.text("option.systemLanguage")),
                        ),
                        Some(self.action("action.edit", ChooseFont)),
                    ),
                    self.row(LabelFormat),
                    self.detail(
                        "appearance.label",
                        self.extras.label.clone(),
                        Some(self.action("action.edit", EditLabel)),
                    ),
                ],
            ),
            self.section(
                "section.inputBehavior",
                vec![
                    self.setting(InlinePreedit as usize, Some("detail.inlinePreedit")),
                    self.row(Toolbar),
                    self.row(DebugLog),
                    self.detail(
                        "action.openLogs",
                        None,
                        Some(self.action("action.open", OpenLogs)),
                    ),
                ],
            ),
        ]
    }

    fn input(&self) -> Vec<Section> {
        use Id::*;
        let mut fuzzy = vec![self.row(Fuzzy)];
        fuzzy.extend(FUZZY_GROUPS.map(|index| self.setting(index, None)));
        vec![
            self.section(
                "section.inputMode",
                vec![
                    self.row(Correction),
                    self.row(Mix),
                    self.row(Traditional),
                    self.row(AsciiPunctuation),
                    self.setting(PairPunctuation as usize, Some("detail.pairPunctuation")),
                    self.row(Emoji),
                    self.row(Phrase),
                ],
            ),
            self.section("section.fuzzy", fuzzy),
            self.section(
                "section.shuangpin",
                self.rows(&[Shuangpin, ShuangpinScheme, ShuangpinFullPreedit]),
            ),
            self.section(
                "section.smartCandidates",
                self.rows(&[Sort, Context, Completion]),
            ),
        ]
    }

    fn appearance(&self) -> Vec<Section> {
        vec![
            self.section(
                "section.theme",
                vec![
                    self.row(Id::Theme),
                    self.detail(
                        "appearance.colors",
                        None,
                        Some(self.action("action.edit", Command::EditColors)),
                    ),
                ],
            ),
            self.section(
                "section.window",
                self.rows(&[Id::Corner, Id::HighlightCorner, Id::Padding, Id::Spacing]),
            ),
        ]
    }

    fn advanced(&self) -> Vec<Section> {
        vec![Section {
            title: self.text("section.applications"),
            note: Some(self.text("detail.applicationRules")),
            rows: self
                .extras
                .applications
                .iter()
                .enumerate()
                .map(|(index, (id, rule))| Row {
                    title: rule.name.clone(),
                    detail: Some(id.clone()),
                    action: Some(Action {
                        command: 1000 + index as i32,
                        ..self.action("action.edit", Command::AddApplication)
                    }),
                    ..Row::default()
                })
                .collect(),
            buttons: vec![self.action("advanced.add", Command::AddApplication)],
        }]
    }

    fn symbols(&self) -> Vec<Section> {
        let groups: [(&str, &[(&str, &str)]); 3] = [
            (
                "section.symbolDigits",
                &[
                    ("v1", "① ⑪ ㉑"),
                    ("v2", "± √ ∞ ∑"),
                    ("v3", "、 。 「 」"),
                    ("v4", "→ ← ↑ ↓"),
                    ("v5", "℃ ㎞ ㎡ ¥"),
                    ("v6", "α β γ Ω"),
                    ("v7", "© ® ™ ⚡"),
                    ("v8", "ā á ǎ ㄅ"),
                    ("v9", "一 丨 ㇀ ⿰"),
                ],
            ),
            (
                "section.symbolCodes",
                &[
                    ("vbd", "、 。 「 」"),
                    ("vjt", "→ ← ↑ ↓"),
                    ("vsx", "≈ ≠ ≤ ±"),
                    ("vdw", "℃ ㎞ ㎡ Å"),
                    ("vhb", "¥ € £ ￥"),
                    ("vxl / vxld", "α … Ω"),
                    ("vszq", "① ⑪ ⓪"),
                    ("vszh / vszd", "⑴ ⒈"),
                    ("vzmq", "ⓐ ⓑ ⓒ"),
                    ("vyf", "一月 ㋀ ㋁"),
                    ("vtg / vdz / vgz", "甲 子 甲子"),
                    ("vjq", "立春 … 冬至"),
                    ("vkx / vbh", "一 丨 ㇀"),
                    ("vjm / vpjm", "の ノ"),
                    ("vbg / vlssg", "☰ ䷀"),
                    ("vxz / vxzm", "♈ ♉"),
                ],
            ),
            (
                "section.symbolShortcuts",
                &[
                    ("vdui", "✓ ✔ ✅"),
                    ("vcuo", "✗ ✘ ❎ ❌"),
                    ("vpi", "π"),
                    ("vgenhao", "√"),
                    ("vno", "の"),
                    ("vshang / vxia", "↑ ↓"),
                    ("vzuo / vyou", "← →"),
                    ("vdu", "° °C °F"),
                    ("vyinwei / vsuoyi", "∵ ∴"),
                ],
            ),
        ];
        groups
            .into_iter()
            .enumerate()
            .map(|(index, (key, examples))| Section {
                note: (index == 0).then(|| self.text("detail.symbols")),
                ..self.section(
                    key,
                    examples
                        .iter()
                        .map(|(title, detail)| Row {
                            title: (*title).into(),
                            detail: Some((*detail).into()),
                            ..Row::default()
                        })
                        .collect(),
                )
            })
            .collect()
    }

    fn voice(&self) -> Vec<Section> {
        use Command::*;
        use Id::*;
        vec![
            Section {
                note: Some(self.text("detail.voice")),
                ..self.section(
                    "section.voice",
                    vec![
                        self.row(Voice),
                        self.row(VoiceSource),
                        self.detail(
                            "voice.status",
                            Some("127.0.0.1:9080".into()),
                            Some(self.action("action.check", CheckVoice)),
                        ),
                    ],
                )
            },
            Section {
                note: Some(self.text("detail.voiceModel")),
                ..self.section(
                    "section.voiceModel",
                    vec![
                        self.detail(
                            "voice.server",
                            self.extras.voice_server.clone(),
                            Some(self.action("action.choose", ChooseVoiceServer)),
                        ),
                        self.detail(
                            "voice.model",
                            self.extras.voice_model.clone(),
                            Some(self.action("action.choose", ChooseVoiceModel)),
                        ),
                        self.row(VoiceBackend),
                    ],
                )
            },
            self.section(
                "section.voiceRecognition",
                vec![
                    self.row(VoiceLanguage),
                    self.setting(VoiceThreshold as usize, Some("detail.voiceThreshold")),
                    self.setting(VoiceSilence as usize, Some("detail.voiceTenths")),
                    self.setting(VoiceMinimum as usize, Some("detail.voiceTenths")),
                ],
            ),
        ]
    }

    fn keys(&self) -> Vec<Section> {
        vec![
            self.section(
                "section.keyMode",
                KEY_SETTINGS
                    .take(5)
                    .map(|index| self.setting(index, None))
                    .collect(),
            ),
            Section {
                note: Some(self.text("detail.fixedPaging")),
                ..self.section(
                    "section.keyNavigation",
                    KEY_SETTINGS
                        .skip(5)
                        .map(|index| self.setting(index, None))
                        .collect(),
                )
            },
            self.buttons(
                "section.defaults",
                vec![self.action("action.restore", Command::ResetKeys)],
            ),
        ]
    }

    fn security(&self) -> Vec<Section> {
        vec![Section {
            note: Some(self.text("detail.macosSecurity")),
            ..self.section(
                "section.security",
                vec![
                    self.detail(
                        "security.bundle",
                        Some(self.facts.bundle_path.clone()),
                        None,
                    ),
                    self.detail("security.build", self.facts.build.clone(), None),
                    self.detail("security.team", self.facts.team.clone(), None),
                    self.detail(
                        "security.accessibility",
                        Some(self.text(if self.facts.accessibility {
                            "option.on"
                        } else {
                            "option.off"
                        })),
                        None,
                    ),
                ],
            )
        }]
    }

    fn dictionary(&self) -> Vec<Section> {
        use Command::*;
        let available = self.facts.user_path.is_some();
        let unavailable = || self.text("dictionary.unavailable");
        let entries = self.facts.dictionary_entries.map(|count| {
            self.text("dictionary.entries")
                .replace("%ld", &count.to_string())
        });
        let learning = self.facts.learning.map(|[words, contexts]| {
            self.text("dictionary.learningCounts")
                .replace("%1$d", &words.to_string())
                .replace("%2$d", &contexts.to_string())
        });
        let extensions = if self.facts.extensions.is_empty() {
            self.text("dictionary.none")
        } else {
            self.facts
                .extensions
                .iter()
                .map(|key| self.text(key))
                .collect::<Vec<_>>()
                .join(&self.text("dictionary.separator"))
        };
        vec![
            self.section(
                "section.dictionaryOverview",
                vec![
                    self.detail(
                        "dictionary.system",
                        Some(entries.unwrap_or_else(unavailable)),
                        None,
                    ),
                    self.detail("dictionary.extensions", Some(extensions), None),
                    self.detail(
                        "dictionary.learning",
                        Some(
                            learning
                                .unwrap_or_else(|| self.text("dictionary.statisticsUnavailable")),
                        ),
                        Some(self.action("action.refresh", Refresh)),
                    ),
                ],
            ),
            Section {
                note: Some(self.text("dictionary.tsv")),
                buttons: vec![
                    self.enabled("action.import", Import, available),
                    self.enabled("action.export", Export, available),
                ],
                ..self.section(
                    "section.dictionaryManagement",
                    vec![self.detail(
                        "dictionary.learning",
                        None,
                        Some(Action {
                            destructive: true,
                            ..self.enabled("action.clearLearning", Clear, available)
                        }),
                    )],
                )
            },
            Section {
                buttons: vec![
                    self.enabled(
                        "action.defaultDictionary",
                        DefaultDictionary,
                        self.extras.dictionary_file.is_some(),
                    ),
                    self.enabled(
                        "action.defaultPhrases",
                        DefaultPhrases,
                        self.extras.phrase_file.is_some(),
                    ),
                ],
                ..self.section(
                    "section.dictionaryPaths",
                    vec![
                        self.detail(
                            "dictionary.userFile",
                            Some(self.facts.user_path.clone().unwrap_or_else(unavailable)),
                            Some(self.enabled("action.revealUser", RevealUser, available)),
                        ),
                        self.detail(
                            "dictionary.userLocation",
                            self.extras.dictionary_file.clone(),
                            Some(self.action("action.edit", ChooseDictionary)),
                        ),
                        self.detail(
                            "dictionary.phraseFile",
                            self.extras.phrase_file.clone(),
                            Some(self.action("action.choose", ChoosePhrases)),
                        ),
                        self.detail(
                            "dictionary.systemFolder",
                            Some(self.facts.resource_path.clone().unwrap_or_else(unavailable)),
                            Some(self.enabled(
                                "action.openFolder",
                                RevealSystem,
                                self.facts.resource_path.is_some(),
                            )),
                        ),
                    ],
                )
            },
        ]
    }

    fn build(self, generation: u64) -> Model {
        use Command::*;
        let sections = match PAGES[self.draft.page] {
            "basic" => self.basic(),
            "input" => self.input(),
            "appearance" => self.appearance(),
            "advanced" => self.advanced(),
            "symbols" => self.symbols(),
            "voice" => self.voice(),
            "keys" => self.keys(),
            "security" => self.security(),
            "dictionary" => self.dictionary(),
            _ => unreachable!(),
        };
        Model {
            generation,
            pages: PAGES
                .iter()
                .map(|page| self.text(&format!("page.{page}")))
                .collect(),
            navigation_title: self.text("settings.navigation"),
            current: self.draft.page,
            sections,
            footer: vec![
                self.action("action.configuration", OpenConfiguration),
                self.action("action.restore", Restore),
                self.action("action.cancel", Cancel),
                Action {
                    primary: true,
                    ..self.action("action.save", Save)
                },
            ],
            status: self.facts.status,
        }
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_settings_open(draft: &mut Draft) {
    preferences::open(&mut draft.values);
    draft.language = interface_language::taishen_locale_saved();
    draft.extras = saved_extras().as_ref().clone();
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_settings_page(draft: &mut Draft, page: usize) -> bool {
    if page >= PAGES.len() {
        return false;
    }
    draft.page = page;
    true
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_settings_reset(draft: &mut Draft, keys_only: bool) {
    if keys_only {
        for index in KEY_SETTINGS {
            draft.values[index] = PREFERENCES[index].default_value;
        }
    } else {
        let page = draft.page;
        *draft = Draft::new();
        draft.page = page;
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_settings_preset(draft: &mut Draft, preset: i32) {
    draft.extras.label = None;
    preferences::preset(&mut draft.values, preset);
}

pub(crate) fn save(
    draft: &Draft,
    session: &mut Session,
    default_dictionary: Option<PathBuf>,
) -> Result<(), String> {
    let extras = &draft.extras;
    let bytes = serde_json::to_vec(extras).map_err(|error| error.to_string())?;
    let previous = saved_extras();
    let phrases = extras.phrase_file.as_deref().map(Path::new);
    let paths_changed = extras.dictionary_file != previous.dictionary_file
        || extras.phrase_file != previous.phrase_file;
    if let Some(path) = phrases {
        std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    }
    if paths_changed {
        let configured = extras
            .dictionary_file
            .as_deref()
            .map(PathBuf::from)
            .or(default_dictionary);
        let dictionary = if extras.dictionary_file == previous.dictionary_file {
            session.dictionary().map(Path::to_owned).or(configured)
        } else {
            configured
        };
        session.reconfigure(dictionary.as_deref(), phrases)?;
    }
    crate::input_routing::retain_application_modes(|app| {
        previous.applications.get(app).map(|rule| rule.mode)
            == extras.applications.get(app).map(|rule| rule.mode)
    });
    let defaults = NSUserDefaults::standardUserDefaults();
    unsafe {
        defaults.setObject_forKey(
            Some(&NSData::with_bytes(&bytes)),
            &NSString::from_str(EXTRAS_KEY),
        )
    };
    *extras_cache().write().unwrap() = Arc::new(extras.clone());
    if previous.voice_server != extras.voice_server
        || previous.voice_model != extras.voice_model
        || [Id::Voice, Id::VoiceSource, Id::VoiceBackend]
            .into_iter()
            .any(|id| draft.values[id as usize] != preferences::taishen_preference_read(id as i32))
    {
        crate::voice_session::taishen_voice_server_stop();
    }
    for (index, value) in draft.values.iter().enumerate() {
        preferences::taishen_preference_write(index as i32, *value);
    }
    preferences::taishen_preferences_apply_saved();
    defaults.setInteger_forKey(
        draft.language as isize,
        &NSString::from_str(interface_language::KEY),
    );
    Ok(())
}

fn configuration(draft: &Draft) -> Configuration {
    Configuration {
        preferences: PREFERENCES
            .iter()
            .zip(&draft.values)
            .map(|(pref, value)| (pref.key.into(), *value))
            .collect(),
        language: draft.language,
        paths_and_appearance: draft.extras.clone(),
    }
}

pub(crate) fn export_configuration(draft: &Draft) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&configuration(draft))
}

pub(crate) fn import_configuration(draft: &mut Draft, json: &[u8]) -> bool {
    let Ok(config) = serde_json::from_slice::<Configuration>(json) else {
        return false;
    };
    let Some(values) = PREFERENCES
        .iter()
        .map(|pref| {
            config
                .preferences
                .get(pref.key)
                .copied()
                .filter(|value| pref.accepts(*value))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let extras = config.paths_and_appearance;
    if !(0..interface_language::COUNT).contains(&config.language)
        || extras
            .applications
            .values()
            .any(|rule| !(0..=2).contains(&rule.mode) || !(0..=2).contains(&rule.inline))
        || extras.colors.values().any(|color| *color > 0xffffff)
    {
        return false;
    }
    draft.values = values;
    draft.language = config.language;
    draft.extras = extras;
    true
}

pub(crate) fn render(
    draft: &Draft,
    surface: &Surface,
    generation: u64,
    facts: WindowFacts,
) -> bool {
    let locale = interface_language::bundle(draft.language);
    let model = ModelBuilder {
        draft,
        locale: &locale,
        extras: &draft.extras,
        facts,
    }
    .build(generation);
    serde_json::to_value(model).is_ok_and(|json| surface.view.host().send("surface", json).is_ok())
}
