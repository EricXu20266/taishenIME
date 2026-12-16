use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr,
};

use nsh_platform_macos::{
    objc2::{MainThreadMarker, rc::Retained},
    objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask, NSWorkspace,
    },
    objc2_foundation::{NSArray, NSBundle, NSPoint, NSRect, NSSize, NSString, NSURL},
};
use serde_json::{Value, json};

use crate::{
    Surface, SurfaceKind, candidate_layout,
    engine_bridge::{self, host},
    engine_session::{
        self, bundle_value, taishen_engine_session_clear, taishen_engine_session_ready,
        taishen_engine_session_stats, taishen_engine_session_transfer, with_host,
    },
    interface_language,
    preferences::Id,
    settings_model::{self, Application, Command, Draft, WindowFacts},
};

unsafe extern "C" {
    fn taishen_system_dialog(window: &NSWindow, ticket: u64, request: *const c_char);
    fn taishen_system_team() -> *mut NSString;
    fn taishen_system_ax_trusted() -> bool;
}

thread_local! {
    static CENTER: RefCell<Option<Center>> = const { RefCell::new(None) };
}

struct Center {
    window: Retained<NSWindow>,
    surface: Box<Surface>,
    draft: Draft,
    status: Option<String>,
    generation: u64,
    ticket: u64,
    pending: Option<Dialog>,
}

enum Dialog {
    Export,
    Import,
    Clear,
    Dictionary,
    Phrases,
    Font,
    Label,
    Colors(Vec<(&'static str, u32)>),
    PickApp,
    App(String),
    Configuration,
    VoiceServer,
    VoiceModel,
    VoiceCheck,
}

fn command(index: i32) -> Option<Command> {
    use Command::*;
    const COMMANDS: &[Command] = &[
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
    ];
    COMMANDS.get(index as usize).copied()
}

extern "C" fn action(_: *mut c_void, generation: u64, kind: i32, value: i32) {
    CENTER.with_borrow_mut(|slot| {
        let Some(center) = slot
            .as_mut()
            .filter(|center| center.generation == generation && center.window.isVisible())
        else {
            return;
        };
        match kind {
            6 => {
                let language = center.draft.language;
                if !center.draft.preference(value) {
                    return;
                }
                if language != center.draft.language {
                    center.status = None;
                }
            }
            7 if settings_model::taishen_settings_page(&mut center.draft, value as usize) => {
                center.status = None
            }
            8 if value >= 1000 => {
                if let Some(id) = center
                    .draft
                    .extras
                    .applications
                    .keys()
                    .nth((value - 1000) as usize)
                    .cloned()
                {
                    center.edit_application(id);
                }
                return;
            }
            8 => {
                if let Some(command) = command(value) {
                    center.perform(command);
                }
            }
            _ => return,
        }
        if center.window.isVisible() {
            center.refresh();
        }
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn taishen_settings_dialog_result(ticket: u64, response: *const c_char) {
    CENTER.with_borrow_mut(|slot| {
        let Some(center) = slot
            .as_mut()
            .filter(|center| center.ticket == ticket && center.window.isVisible())
        else {
            return;
        };
        let Some(dialog) = center.pending.take() else {
            return;
        };
        if !response.is_null()
            && let Ok(result) =
                serde_json::from_slice(unsafe { CStr::from_ptr(response) }.to_bytes())
        {
            center.receive(dialog, result);
            center.refresh();
        }
    });
}

pub(crate) fn show() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    crate::start_host();
    CENTER.with_borrow_mut(|slot| {
        let center = slot.get_or_insert_with(|| Center::new(main));
        if !center.window.isVisible() {
            settings_model::taishen_settings_open(&mut center.draft);
            center.status = None;
            center.pending = None;
        }
        center.refresh();
        #[allow(deprecated)]
        NSApplication::sharedApplication(main).activateIgnoringOtherApps(true);
        center.window.makeKeyAndOrderFront(None);
    });
}

pub(crate) fn voice_result(ticket: u64, ready: bool) {
    CENTER.with_borrow_mut(|slot| {
        if let Some(center) = slot
            .as_mut()
            .filter(|center| center.ticket == ticket && center.window.isVisible())
            && matches!(center.pending, Some(Dialog::VoiceCheck))
        {
            center.pending = None;
            if center.draft.page == 5 {
                center.status(if ready {
                    "voice.available"
                } else {
                    "voice.unavailable"
                });
                center.refresh();
            }
        }
    });
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

fn display_path(path: &Path) -> String {
    match path.strip_prefix(engine_session::home_directory()) {
        Ok(relative) => format!("~/{}", relative.display()),
        Err(_) => path.display().to_string(),
    }
}

impl Center {
    fn new(main: MainThreadMarker) -> Self {
        let surface = crate::create_surface(main, ptr::null_mut(), action, SurfaceKind::Settings);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                main.alloc(),
                NSRect::new(NSPoint::ZERO, NSSize::new(840.0, 710.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentMinSize(NSSize::new(680.0, 440.0));
        window.setContentView(Some(&surface.view.view()));
        window.center();
        Self {
            window,
            surface,
            draft: Draft::new(),
            status: None,
            generation: 0,
            ticket: 0,
            pending: None,
        }
    }

    fn text(&self, key: &str) -> String {
        interface_language::text(&interface_language::bundle(self.draft.language), key)
    }

    fn status(&mut self, key: &str) {
        self.status = Some(self.text(key));
    }

    fn refresh(&mut self) {
        self.window
            .setTitle(&NSString::from_str(&self.text("settings.title")));
        let appearance = match self.draft.values[Id::Theme as usize] {
            1 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
            2 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
            _ => None,
        };
        if self.window.appearance().as_deref() != appearance.as_deref() {
            self.window.setAppearance(appearance.as_deref());
        }
        self.generation = self.generation.wrapping_add(1);
        if !settings_model::render(&self.draft, &self.surface, self.generation, self.facts()) {
            eprintln!("[TaishenIME] NSH rejected a settings update.");
        }
    }

    fn facts(&self) -> WindowFacts {
        let mut facts = WindowFacts {
            status: self.status.clone(),
            ..WindowFacts::default()
        };
        match self.draft.page {
            7 => {
                let bundle = NSBundle::mainBundle();
                facts.bundle_path = bundle.bundlePath().to_string();
                facts.build = bundle_value(&bundle, "CFBundleVersion");
                facts.team = unsafe { Retained::from_raw(taishen_system_team()) }
                    .map(|value| value.to_string());
                facts.accessibility = unsafe { taishen_system_ax_trusted() };
            }
            8 => with_host(|session| {
                facts.user_path = session.dictionary().map(display_path);
                facts.resource_path = session.resource().map(display_path);
                facts.dictionary_entries = taishen_engine_session_ready(session)
                    .then(|| host().store().dict_entry_count().min(i32::MAX as usize) as i32);
                let (mut words, mut contexts) = (0, 0);
                if taishen_engine_session_stats(session, &mut words, &mut contexts) {
                    facts.learning = Some([words, contexts]);
                }
                if let Some(root) = session.resource() {
                    facts.extensions = [
                        ("common.db", "dictionary.common"),
                        ("bigram.db", "dictionary.collocations"),
                        ("domains/domains.db", "dictionary.domains"),
                    ]
                    .into_iter()
                    .filter(|(path, _)| root.join(path).exists())
                    .map(|(_, key)| key.to_owned())
                    .collect();
                }
            }),
            _ => {}
        }
        facts
    }

    fn perform(&mut self, command: Command) {
        use Command::*;
        match command {
            Restore => {
                settings_model::taishen_settings_reset(&mut self.draft, false);
                self.status = None;
            }
            Cancel => self.window.close(),
            Save => {
                if !with_host(|session| taishen_engine_session_ready(session))
                    || engine_bridge::composing()
                {
                    self.status("status.finishComposition");
                } else if let Err(error) = engine_session::save_host(&self.draft) {
                    self.status = Some(error);
                } else {
                    self.window.close();
                    crate::input_session::taishen_session_refresh_toolbar();
                }
            }
            Refresh => self.status = None,
            RevealUser => with_host(|session| {
                if let Some(path) = session.dictionary() {
                    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[file_url(path)]));
                }
            }),
            RevealSystem => {
                let opened = with_host(|session| session.resource().map(|path| NSWorkspace::sharedWorkspace().openURL(&file_url(path))));
                if opened == Some(false) { self.status("status.openSystemFailed"); }
            }
            Export => self.file(Dialog::Export, "dictionary.exportPanel", "table", Some("taishen-user-dictionary.tsv")),
            Import => self.file(Dialog::Import, "dictionary.importPanel", "table", None),
            Clear => self.request(Dialog::Clear, json!({
                "kind": "confirm", "title": self.text("dictionary.clearQuestion"), "message": self.text("dictionary.clearExplanation"),
                "buttons": [self.text("action.cancel"), self.text("action.clear")]
            })),
            ChooseDictionary => {
                let path = self.draft.extras.dictionary_file.clone().or_else(|| with_host(|session| {
                    session.dictionary().map(|path| path.to_string_lossy().into_owned())
                }));
                self.sheet(Dialog::Dictionary, self.text("dictionary.userLocation"), None,
                           vec![json!({"kind":"text", "value":path.unwrap_or_default(), "width":450})]);
            }
            DefaultDictionary => self.draft.extras.dictionary_file = None,
            ChoosePhrases => self.file(Dialog::Phrases, "dictionary.phraseFile", "text", None),
            DefaultPhrases => self.draft.extras.phrase_file = None,
            ChooseFont => self.sheet(Dialog::Font, self.text("appearance.font"), None, vec![json!({
                "kind":"font", "system":self.text("option.systemLanguage"), "value":self.draft.extras.font
            })]),
            EditLabel => self.sheet(Dialog::Label, self.text("appearance.label"), None, vec![json!({
                "kind":"text", "value":self.draft.extras.label.as_deref().unwrap_or_default(), "width":290, "placeholder":"%d. / ①"
            })]),
            EditColors => self.edit_colors(),
            AddApplication => self.file(Dialog::PickApp, "advanced.add", "application", None),
            ResetKeys => settings_model::taishen_settings_reset(&mut self.draft, true),
            OpenLogs => {
                NSWorkspace::sharedWorkspace().openURL(&file_url(Path::new("/System/Applications/Utilities/Console.app")));
            }
            OpenConfiguration => match settings_model::export_configuration(&self.draft) {
                Ok(value) => self.sheet(Dialog::Configuration, self.text("action.configuration"), None,
                                        vec![json!({"kind":"editor", "value":value})]),
                Err(error) => self.status = Some(error.to_string()),
            },
            PresetMicrosoft | PresetSogou | PresetRime | PresetTaishen => {
                settings_model::taishen_settings_preset(&mut self.draft, command as i32 - PresetMicrosoft as i32);
            }
            ChooseVoiceServer => self.file(Dialog::VoiceServer, "voice.server", "", None),
            ChooseVoiceModel => self.file(Dialog::VoiceModel, "voice.model", "", None),
            CheckVoice => {
                self.ticket = self.ticket.wrapping_add(1);
                self.pending = Some(Dialog::VoiceCheck);
                crate::voice_session::check_settings(self.ticket);
            }
        }
    }

    fn request(&mut self, dialog: Dialog, request: Value) {
        if self.window.attachedSheet().is_some() {
            return;
        }
        self.ticket = self.ticket.wrapping_add(1);
        self.pending = Some(dialog);
        let data = CString::new(request.to_string()).expect("JSON is NUL free");
        unsafe { taishen_system_dialog(&self.window, self.ticket, data.as_ptr()) };
    }

    fn file(&mut self, dialog: Dialog, title: &str, file_type: &str, name: Option<&str>) {
        self.request(dialog, json!({
            "kind": if name.is_some() {"save"} else {"open"}, "title":self.text(title), "type":file_type, "name":name
        }));
    }

    fn sheet(&mut self, dialog: Dialog, title: String, third: Option<&str>, fields: Vec<Value>) {
        let mut buttons = vec![self.text("action.apply"), self.text("action.cancel")];
        if let Some(third) = third {
            buttons.push(self.text(third));
        }
        self.request(
            dialog,
            json!({"kind":"form", "title":title, "buttons":buttons, "fields":fields}),
        );
    }

    fn edit_colors(&mut self) {
        let dark = unsafe { NSAppearanceNameDarkAqua };
        let light = unsafe { NSAppearanceNameAqua };
        let dark = self
            .window
            .effectiveAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[dark, light]))
            .as_deref()
            == Some(dark);
        let defaults: Vec<_> = candidate_layout::palette(dark).collect();
        let fields = defaults.iter().map(|&(key, base)| json!({
            "kind":"color", "label":self.text(&format!("color.{key}")), "value":self.draft.extras.colors.get(key).copied().unwrap_or(base)
        })).collect();
        self.sheet(
            Dialog::Colors(defaults),
            self.text("appearance.colors"),
            Some("action.restore"),
            fields,
        );
    }

    fn edit_application(&mut self, id: String) {
        let rule = &self.draft.extras.applications[&id];
        let translated = |keys: [&str; 3]| keys.map(|key| self.text(key));
        let fields = vec![
            json!({"kind":"select", "label":self.text("advanced.mode"), "options":translated(["option.global","option.englishMode","option.chineseMode"]), "value":rule.mode}),
            json!({"kind":"select", "label":self.text("preference.InlinePreedit"), "options":translated(["option.global","option.on","option.off"]), "value":rule.inline}),
            json!({"kind":"check", "title":self.text("advanced.vim"), "value":rule.vim}),
        ];
        self.sheet(
            Dialog::App(id),
            rule.name.clone(),
            Some("action.remove"),
            fields,
        );
    }

    fn receive(&mut self, dialog: Dialog, result: Value) {
        let text = || result["text"].as_str();
        let fields = &result["fields"];
        let alternate = result["alternate"].as_bool() == Some(true);
        match dialog {
            Dialog::Export | Dialog::Import => {
                if let Some(path) = text().and_then(|path| CString::new(path).ok()) {
                    let export = matches!(dialog, Dialog::Export);
                    let count = with_host(|session| {
                        taishen_engine_session_transfer(session, path.as_ptr(), export)
                    });
                    let key = match (export, count) {
                        (true, ..=-1) => "status.exportFailed",
                        (true, _) => "status.exported",
                        (false, ..=-1) => "status.importFailed",
                        (false, 0) => "status.importEmpty",
                        (false, _) => "status.imported",
                    };
                    self.status = Some(self.text(key).replace("%d", &count.to_string()));
                }
            }
            Dialog::Clear => self.status(
                if with_host(|session| taishen_engine_session_clear(session)) {
                    "status.cleared"
                } else {
                    "status.clearFailed"
                },
            ),
            Dialog::Dictionary => {
                if let Some(value) = fields[0].as_str() {
                    let value = value.trim();
                    let path = if let Some(relative) = value.strip_prefix("~/") {
                        engine_session::home_directory().join(relative)
                    } else {
                        value.into()
                    };
                    if path.is_absolute() {
                        self.draft.extras.dictionary_file =
                            Some(path.to_string_lossy().into_owned());
                    } else {
                        self.status("status.dictionaryPathFailed");
                    }
                }
            }
            Dialog::Phrases => self.draft.extras.phrase_file = text().map(str::to_owned),
            Dialog::VoiceServer => self.draft.extras.voice_server = text().map(str::to_owned),
            Dialog::VoiceModel => self.draft.extras.voice_model = text().map(str::to_owned),
            Dialog::Font => self.draft.extras.font = fields[0].as_str().map(str::to_owned),
            Dialog::Label => {
                if let Some(value) = fields[0].as_str().map(str::trim) {
                    if value.chars().count() <= 16
                        && (value.is_empty() || value.contains("%d") || value.contains('①'))
                    {
                        self.draft.extras.label = (!value.is_empty()).then(|| value.to_owned());
                    } else {
                        self.status("status.invalidLabel");
                    }
                }
            }
            Dialog::Colors(defaults) => {
                if alternate {
                    self.draft.extras.colors.clear();
                } else {
                    for (index, (key, base)) in defaults.into_iter().enumerate() {
                        if let Some(color) =
                            fields[index].as_u64().filter(|value| *value <= 0xffffff)
                            && (color != u64::from(base)
                                || self.draft.extras.colors.contains_key(key))
                        {
                            self.draft
                                .extras
                                .colors
                                .insert(key.to_owned(), color as u32);
                        }
                    }
                }
            }
            Dialog::PickApp => match (result["bundle"].as_str(), result["name"].as_str()) {
                (Some(id), Some(name)) => {
                    self.draft
                        .extras
                        .applications
                        .entry(id.to_owned())
                        .or_insert_with(|| Application {
                            name: name.to_owned(),
                            mode: 0,
                            inline: 0,
                            vim: false,
                        });
                    self.edit_application(id.to_owned());
                }
                _ => self.status("status.invalidApplication"),
            },
            Dialog::App(id) => {
                if alternate {
                    self.draft.extras.applications.remove(&id);
                } else if let (Some(rule), Some(mode), Some(inline), Some(vim)) = (
                    self.draft.extras.applications.get_mut(&id),
                    fields[0].as_i64(),
                    fields[1].as_i64(),
                    fields[2].as_bool(),
                ) {
                    rule.mode = mode as i32;
                    rule.inline = inline as i32;
                    rule.vim = vim;
                }
            }
            Dialog::Configuration => {
                if let Some(value) = fields[0].as_str()
                    && !settings_model::import_configuration(&mut self.draft, value.as_bytes())
                {
                    self.status("status.invalidConfiguration");
                }
            }
            Dialog::VoiceCheck => {}
        }
    }
}
