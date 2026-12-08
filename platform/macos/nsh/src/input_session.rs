use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_char, c_void},
    ptr::{self, NonNull},
};

use nsh_platform_macos::{
    objc2::{
        MainThreadMarker,
        rc::Retained,
        runtime::{AnyObject, Sel},
        sel,
    },
    objc2_app_kit::{NSEvent, NSEventModifierFlags as Modifiers, NSEventType, NSMenu, NSMenuItem},
    objc2_foundation::{NSRect, NSString},
};

use runtime::protocol::{CapsMode, EditState, KeyIntent, KeyVerdict, ModeBits, Mods, PunctState};

use crate::{
    Surface, SurfaceKind,
    candidate_layout::{self, Cursor, taishen_candidate_move, taishen_candidate_page},
    candidate_view::CandidateMenu,
    engine_bridge::{self, host},
    input_key_state::{ShiftTap, taishen_shift_tap_changed},
    input_routing::{self, CompositionAction, Shortcut, enabled},
    interface_language,
    popup::{taishen_popup_hide, taishen_popup_indicator, taishen_popup_toolbar},
    preferences::{Id, taishen_preference_apply, taishen_preference_write},
    settings_model::{Application, saved_extras},
    voice_session,
};

unsafe extern "C" {
    fn taishen_host_client(owner: NonNull<AnyObject>) -> *mut AnyObject;
    fn taishen_host_bundle(client: &AnyObject) -> *mut NSString;
    fn taishen_host_caret(client: &AnyObject) -> NSRect;
    fn taishen_host_previous_digit(client: &AnyObject) -> bool;
    fn taishen_host_mark(client: &AnyObject, text: *const c_char);
    fn taishen_host_insert(client: &AnyObject, text: *const c_char);
    fn taishen_host_insert_pair(
        client: &AnyObject,
        text: *const c_char,
        offset: usize,
        marked: bool,
    ) -> bool;
    fn taishen_system_show_voice_error(message: *const c_char);
}

thread_local! {
    static ACTIVE: Cell<*const RefCell<InputSession>> = const { Cell::new(ptr::null()) };
}

struct InputSession {
    owner: NonNull<AnyObject>,
    candidate: Option<Box<Surface>>,
    toolbar: Option<Box<Surface>>,
    indicator: Option<Box<Surface>>,
    candidate_generation: u64,
    toolbar_generation: u64,
    app: CString,
    candidates: Vec<String>,
    cursor: Cursor,
    menu: Option<CandidateMenu>,
    shift: ShiftTap,
    fullwidth: bool,
    punct: PunctState,
    marked: bool,
    voice_candidate: bool,
}

#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
enum HostCommand {
    Settings,
    Language,
    Traditional,
    Shuangpin,
    Punctuation,
    Toolbar,
    Voice,
}

#[derive(Clone, Copy)]
enum VoiceCommand {
    Start,
    Finish,
}

fn composing() -> bool {
    engine_bridge::composing()
}

fn ascii() -> bool {
    engine_bridge::ascii_mode()
}

fn contains(items: &[String], index: i32) -> bool {
    (0..items.len() as i32).contains(&index)
}

fn surface(context: *const RefCell<InputSession>, root: SurfaceKind) -> Box<Surface> {
    let main = MainThreadMarker::new().expect("input surfaces require the AppKit thread");
    crate::create_surface(main, context.cast_mut().cast(), surface_action, root)
}

extern "C" fn surface_action(context: *mut c_void, generation: u64, kind: i32, value: i32) {
    let state = context.cast::<RefCell<InputSession>>();
    let Ok(mut session) = (unsafe { &*state }).try_borrow_mut() else {
        return;
    };
    if kind == 9 {
        if generation == session.toolbar_generation {
            use HostCommand::{Language, Settings, Shuangpin, Toolbar, Traditional, Voice};
            let index = value as usize;
            let commands = if enabled(Id::Voice) {
                &[Language, Traditional, Shuangpin, Voice, Settings, Toolbar][..]
            } else {
                &[Language, Traditional, Shuangpin, Settings, Toolbar][..]
            };
            if let Some(command) = commands.get(index) {
                drop(session);
                taishen_session_command(unsafe { &*state }, *command);
            }
        }
        return;
    }
    if generation != session.candidate_generation {
        return;
    }
    if let Some(client) = session.client() {
        session.candidate_action(state, &client, kind, value);
    }
}

impl InputSession {
    fn client(&self) -> Option<Retained<AnyObject>> {
        unsafe { Retained::from_raw(taishen_host_client(self.owner)) }
    }

    fn application<T>(&self, get: impl FnOnce(Option<&Application>) -> T) -> T {
        get(saved_extras()
            .applications
            .get(self.app.to_str().unwrap_or_default()))
    }

    fn inline(&self) -> bool {
        self.application(|application| match application.map(|rule| rule.inline) {
            Some(1) => true,
            Some(2) => false,
            _ => enabled(Id::InlinePreedit),
        })
    }

    fn set_marked(&mut self, client: &AnyObject, text: String) {
        if self.marked || !text.is_empty() {
            self.marked = !text.is_empty();
            if let Ok(text) = CString::new(text) {
                unsafe { taishen_host_mark(client, text.as_ptr()) };
            }
        }
    }

    fn insert(&mut self, client: &AnyObject, text: &CStr) {
        self.marked = false;
        self.punct.after_digit = text.to_bytes().last().is_some_and(u8::is_ascii_digit);
        unsafe { taishen_host_insert(client, text.as_ptr()) };
    }

    fn commit_raw(&mut self, client: Option<&AnyObject>) {
        let text = if composing() {
            engine_bridge::preedit()
        } else {
            String::new()
        };
        self.reset();
        match (client, CString::new(text).ok()) {
            (Some(client), Some(text)) if !text.is_empty() => self.insert(client, &text),
            (Some(client), _) => self.set_marked(client, String::new()),
            _ => self.marked = false,
        }
    }

    fn hide_candidate(&mut self) {
        self.candidate_generation = self.candidate_generation.wrapping_add(1);
        if let Some(surface) = &mut self.candidate {
            taishen_popup_hide(surface);
        }
    }

    fn hide_toolbar(&mut self) {
        self.toolbar_generation = self.toolbar_generation.wrapping_add(1);
        if let Some(surface) = &mut self.toolbar {
            taishen_popup_hide(surface);
        }
    }

    fn hide_indicator(&mut self) {
        if let Some(surface) = &mut self.indicator {
            taishen_popup_hide(surface);
        }
    }

    fn reset(&mut self) {
        self.cursor = Cursor::default();
        self.menu = None;
        self.candidates.clear();
        self.voice_candidate = false;
        self.hide_candidate();
        host().reset(0);
    }

    fn refresh_toolbar(&mut self, state: *const RefCell<Self>) {
        let Some(client) = self.client().filter(|_| enabled(Id::Toolbar)) else {
            self.hide_toolbar();
            return;
        };
        let caret = unsafe { taishen_host_caret(&client) };
        self.toolbar_generation = self.toolbar_generation.wrapping_add(1);
        let toolbar = self
            .toolbar
            .get_or_insert_with(|| surface(state, SurfaceKind::Toolbar));
        let voice = voice_session::active(state as usize);
        if !taishen_popup_toolbar(toolbar, self.toolbar_generation, voice, caret) {
            self.hide_toolbar();
        }
    }

    fn change_preference(&mut self, state: *const RefCell<Self>, id: Id, value: i32) {
        if taishen_preference_apply(id as i32, value) {
            taishen_preference_write(id as i32, value);
            self.refresh_toolbar(state);
        }
    }

    fn toggle_mode(&mut self, state: *const RefCell<Self>, client: Option<&AnyObject>) {
        engine_bridge::set_ascii_mode(!ascii());
        self.refresh_toolbar(state);
        if let Some(client) = client {
            let caret = unsafe { taishen_host_caret(client) };
            if caret.size.height > 0.0 {
                let indicator = self
                    .indicator
                    .get_or_insert_with(|| surface(state, SurfaceKind::ModeIndicator));
                taishen_popup_indicator(indicator, ascii(), caret);
            }
        }
    }

    fn command(
        &mut self,
        state: *const RefCell<Self>,
        command: HostCommand,
    ) -> Option<VoiceCommand> {
        let client = self.client();
        match command {
            HostCommand::Language | HostCommand::Shuangpin => {
                if composing()
                    && let Some(client) = &client
                {
                    self.commit_raw(Some(client));
                }
                if command == HostCommand::Language {
                    self.toggle_mode(state, client.as_deref());
                } else {
                    self.change_preference(
                        state,
                        Id::Shuangpin,
                        i32::from(!enabled(Id::Shuangpin)),
                    );
                }
            }
            HostCommand::Traditional => {
                self.change_preference(
                    state,
                    Id::Traditional,
                    i32::from(!engine_bridge::traditional()),
                );
                if composing()
                    && let Some(client) = &client
                {
                    self.reload(state, client);
                }
            }
            HostCommand::Punctuation => self.change_preference(
                state,
                Id::AsciiPunctuation,
                i32::from(!engine_bridge::ascii_punct()),
            ),
            HostCommand::Toolbar => {
                self.change_preference(state, Id::Toolbar, i32::from(!enabled(Id::Toolbar)))
            }
            HostCommand::Voice if voice_session::active(state as usize) => {
                return Some(VoiceCommand::Finish);
            }
            HostCommand::Voice if let Some(client) = &client => {
                if composing() {
                    self.commit_raw(Some(client));
                }
                return Some(VoiceCommand::Start);
            }
            _ => {}
        }
        None
    }

    fn handle(
        &mut self,
        state: *const RefCell<Self>,
        event: &NSEvent,
        client: Option<&AnyObject>,
    ) -> bool {
        let flags = event.modifierFlags();
        let shifted = flags.contains(Modifiers::Shift);
        let extra = Modifiers::Command | Modifiers::Control | Modifiers::Option;
        let key = event.keyCode();
        if event.r#type() == NSEventType::FlagsChanged {
            if taishen_shift_tap_changed(
                &mut self.shift,
                matches!(key, 0x38 | 0x3c),
                shifted,
                flags.intersects(extra | Modifiers::Function),
                event.timestamp(),
            ) && enabled(Id::KeyShift)
                && !composing()
            {
                self.toggle_mode(state, client);
            }
            return false;
        }
        if event.r#type() != NSEventType::KeyDown {
            return false;
        }
        self.shift.pending = false;
        self.hide_indicator();
        let Some(client) = client else { return false };
        let raw = event
            .charactersIgnoringModifiers()
            .map(|text| text.to_string())
            .unwrap_or_default();
        let chars = event
            .characters()
            .map(|text| text.to_string())
            .unwrap_or_default();
        let scalar = raw.chars().next().map_or(0, |value| value as u32);
        let typed = chars.chars().next().map_or(0, |value| value as u32);
        let modifiers = u8::from(shifted)
            | (u8::from(flags.contains(Modifiers::Control)) << 1)
            | (u8::from(flags.contains(Modifiers::Option)) << 2)
            | (u8::from(flags.contains(Modifiers::Command)) << 3);
        let vim = self.application(|application| application.is_some_and(|rule| rule.vim));
        let shortcut = input_routing::taishen_input_shortcut(key, modifiers, scalar, vim);
        match shortcut {
            Shortcut::VimEscape => {
                self.reset();
                self.set_marked(client, String::new());
                engine_bridge::set_ascii_mode(true);
                return false;
            }
            Shortcut::InputMode => {
                if composing() {
                    self.commit_raw(Some(client));
                }
                self.toggle_mode(state, Some(client));
                return true;
            }
            Shortcut::Width => {
                self.fullwidth = !self.fullwidth;
                return true;
            }
            Shortcut::Punctuation | Shortcut::Traditional => {
                let command = if matches!(shortcut, Shortcut::Punctuation) {
                    HostCommand::Punctuation
                } else {
                    HostCommand::Traditional
                };
                self.command(state, command);
                return true;
            }
            Shortcut::None => {}
        }
        if flags.intersects(extra) {
            return false;
        }
        if voice_session::active(state as usize) {
            voice_session::cancel(state as usize);
            self.refresh_toolbar(state);
        }
        if self.voice_candidate {
            if matches!(key, input_routing::RETURN | input_routing::KEYPAD_ENTER) {
                self.select(state, client, self.cursor.highlighted);
                return true;
            }
            if self.composition_key(state, client, key, &raw, shifted) {
                return true;
            }
            self.reset();
        }
        if self.fullwidth
            && !composing()
            && let Some(glyph) =
                char::from_u32(input_routing::taishen_input_fullwidth(typed, ascii()))
                    .filter(|value| *value != '\0')
        {
            if let Ok(text) = CString::new(glyph.to_string()) {
                self.insert(client, &text);
            }
            return true;
        }
        if ascii() && !composing() {
            return false;
        }
        let letter = input_routing::taishen_input_letter(
            scalar,
            shifted,
            flags.contains(Modifiers::CapsLock),
        );
        if letter >= 0 {
            if letter == 1 {
                self.reload(state, client);
            }
            return letter == 1;
        }
        if composing() {
            if input_routing::taishen_input_composition_character(typed) {
                self.reload(state, client);
                return true;
            }
            if self.composition_key(state, client, key, &raw, shifted) {
                return true;
            }
        }
        if !ascii() && !engine_bridge::ascii_punct() {
            let mods = input_routing::build_mods(modifiers, input_routing::is_keypad_keycode(key));
            let caps = if flags.contains(Modifiers::CapsLock) {
                CapsMode::CapsLock
            } else if shifted {
                CapsMode::ShiftUpper
            } else {
                CapsMode::Lower
            };
            let mut probe = EditState {
                punct: self.punct,
                ..EditState::default()
            };
            probe.mode.set(ModeBits::FULL_WIDTH, self.fullwidth);
            probe
                .mode
                .set(ModeBits::TRADITIONAL, engine_bridge::traditional());
            let (verdict, intent) = input_routing::classify_key(&probe, key, mods, caps);
            if verdict == KeyVerdict::EatAndStep
                && let Some(intent @ (KeyIntent::Char(_) | KeyIntent::PunctPair { .. })) = intent
            {
                self.punctuation(state, client, key, mods, caps, intent);
                return true;
            }
        }
        if composing() {
            self.commit_raw(Some(client));
        }
        self.punct.after_digit =
            chars.len() == 1 && chars.as_bytes()[0].is_ascii_digit() && !shifted;
        false
    }

    fn composition_key(
        &mut self,
        state: *const RefCell<Self>,
        client: &AnyObject,
        key: u16,
        chars: &str,
        shifted: bool,
    ) -> bool {
        let count = self.candidates.len() as i32;
        let page_size = engine_bridge::page_size();
        let highlight = self.cursor.highlighted;
        let action = input_routing::taishen_composition_key(
            key,
            chars.parse().unwrap_or(-1),
            shifted,
            count != 0,
            contains(&self.candidates, highlight),
        );
        match action.kind {
            CompositionAction::None => return false,
            CompositionAction::Delete => {
                host().backspace(0);
                self.reload(state, client);
            }
            CompositionAction::Discard => {
                self.reset();
                self.set_marked(client, String::new());
            }
            CompositionAction::CommitPreedit => self.commit_raw(Some(client)),
            CompositionAction::CommitCandidate => self.select(state, client, highlight),
            CompositionAction::Move => {
                if let Some(surface) = &self.candidate
                    && taishen_candidate_move(
                        surface,
                        &mut self.cursor,
                        count,
                        page_size,
                        enabled(Id::Vertical),
                        action.value,
                    )
                {
                    self.menu = None;
                    self.refresh(state, client);
                }
            }
            CompositionAction::Page => self.page(state, client, action.value),
            CompositionAction::SelectEdge => {
                let mut chars = self.candidates[highlight as usize].chars();
                if let Some(glyph) = if action.value < 0 {
                    chars.next()
                } else {
                    chars.next_back()
                } {
                    let mut text = engine_bridge::compose_prefix();
                    text.push(glyph);
                    self.reset();
                    if let Ok(text) = CString::new(text) {
                        self.insert(client, &text);
                    }
                }
            }
            CompositionAction::SelectNumber => {
                let index = self
                    .candidate
                    .as_ref()
                    .map_or(-2, |surface| surface.candidates.numbered(action.value));
                if index == -2 {
                    return false;
                }
                if index >= 0 {
                    self.select(state, client, index);
                }
            }
        }
        true
    }

    fn update_punct_from_char(&mut self, ch: char) {
        match ch {
            '“' => self.punct.double_quote_open = true,
            '”' => self.punct.double_quote_open = false,
            '‘' => self.punct.single_quote_open = true,
            '’' => self.punct.single_quote_open = false,
            _ => {}
        }
        self.punct.after_digit = ch.is_ascii_digit();
    }

    fn punctuation(
        &mut self,
        state: *const RefCell<Self>,
        client: &AnyObject,
        key: u16,
        mods: Mods,
        caps: CapsMode,
        initial_intent: KeyIntent,
    ) {
        let was_composing = composing();
        let prefix = if was_composing {
            self.cursor.expanded = false;
            if !engine_bridge::in_compose()
                && contains(&self.candidates, self.cursor.highlighted)
                && let Some(selected) = engine_bridge::select(self.cursor.highlighted)
                && !engine_bridge::in_compose()
            {
                selected.to_string_lossy().into_owned()
            } else {
                let prefix = engine_bridge::compose_prefix();
                host().reset(0);
                prefix
            }
        } else {
            String::new()
        };

        let eval_after_digit = if was_composing {
            prefix.as_bytes().last().is_some_and(u8::is_ascii_digit)
        } else {
            self.punct.after_digit || unsafe { taishen_host_previous_digit(client) }
        };
        let intent = if eval_after_digit != self.punct.after_digit {
            let mut eval_state = EditState {
                punct: PunctState {
                    after_digit: eval_after_digit,
                    ..self.punct
                },
                ..EditState::default()
            };
            eval_state.mode.set(ModeBits::FULL_WIDTH, self.fullwidth);
            eval_state
                .mode
                .set(ModeBits::TRADITIONAL, engine_bridge::traditional());
            match input_routing::classify_key(&eval_state, key, mods, caps) {
                (KeyVerdict::EatAndStep, Some(re_intent)) => re_intent,
                _ => initial_intent,
            }
        } else {
            initial_intent
        };

        match intent {
            KeyIntent::PunctPair {
                open,
                close,
                caret_delta,
            } => {
                if caret_delta < 0 {
                    let mut pair_text = prefix.clone();
                    pair_text.push(open);
                    let offset = pair_text.encode_utf16().count();
                    pair_text.push(close);
                    let paired = CString::new(pair_text).is_ok_and(|pair| unsafe {
                        taishen_host_insert_pair(client, pair.as_ptr(), offset, self.marked)
                    });
                    if paired {
                        self.marked = false;
                        self.punct.after_digit = false;
                    } else {
                        let mut open_only = prefix;
                        open_only.push(open);
                        if let Ok(text) = CString::new(open_only) {
                            self.insert(client, &text);
                        }
                        self.update_punct_from_char(open);
                    }
                } else {
                    let mut text = prefix;
                    text.push(open);
                    text.push(close);
                    if let Ok(cstr) = CString::new(text) {
                        self.insert(client, &cstr);
                    }
                    self.punct.after_digit = false;
                }
                host().notify_punctuation(0, open);
            }
            KeyIntent::Char(ch) => {
                let mut text = prefix;
                text.push(ch);
                if let Ok(cstr) = CString::new(text) {
                    self.insert(client, &cstr);
                }
                self.update_punct_from_char(ch);
                host().notify_punctuation(0, ch);
            }
            _ => {}
        }

        if was_composing {
            self.reload(state, client);
        }
    }

    fn select(&mut self, state: *const RefCell<Self>, client: &AnyObject, index: i32) {
        if contains(&self.candidates, index)
            && let Some(text) = engine_bridge::select(index)
        {
            self.voice_candidate = false;
            if !engine_bridge::in_compose() {
                self.insert(client, &text);
            }
            if enabled(Id::DebugLog) {
                unsafe {
                    libc::syslog(
                        libc::LOG_INFO,
                        c"TaishenIME candidate committed at index %d".as_ptr(),
                        index,
                    )
                };
            }
            self.reload(state, client);
        }
    }

    fn reload(&mut self, state: *const RefCell<Self>, client: &AnyObject) {
        self.menu = None;
        self.candidates = engine_bridge::candidates();
        self.cursor.highlighted = 0;
        if self.candidates.is_empty() {
            self.cursor.expanded = false;
        }
        let preedit = if self.inline() {
            engine_bridge::preedit()
        } else {
            String::new()
        };
        self.set_marked(client, preedit);
        self.refresh(state, client);
    }

    fn refresh(&mut self, state: *const RefCell<Self>, client: &AnyObject) {
        let page_size = engine_bridge::page_size();
        if page_size <= 0 || (self.candidates.is_empty() && !composing()) {
            self.hide_candidate();
            return;
        }
        self.candidate_generation = self.candidate_generation.wrapping_add(1);
        let preedit = if self.inline() {
            String::new()
        } else {
            engine_bridge::preedit()
        };
        let input = candidate_layout::Input::new(
            self.candidate_generation,
            preedit,
            self.candidates.clone(),
            page_size as usize,
            &self.cursor,
            self.menu.clone(),
        );
        let panel = self
            .candidate
            .get_or_insert_with(|| surface(state, SurfaceKind::Candidate));
        if !candidate_layout::show(panel, input, unsafe { taishen_host_caret(client) }) {
            self.hide_candidate();
        }
    }

    fn page(&mut self, state: *const RefCell<Self>, client: &AnyObject, delta: i32) {
        if taishen_candidate_page(
            &mut self.cursor,
            self.candidates.len() as i32,
            engine_bridge::page_size(),
            delta,
        ) {
            self.menu = None;
            self.refresh(state, client);
        }
    }

    fn candidate_action(
        &mut self,
        state: *const RefCell<Self>,
        client: &AnyObject,
        action: i32,
        value: i32,
    ) {
        match action {
            0 => self.select(state, client, value),
            1 => self.page(state, client, value),
            2 => {
                self.menu = None;
                self.cursor.expanded = !self.cursor.expanded;
                self.refresh(state, client);
            }
            3 => {
                self.menu = self
                    .candidates
                    .get(value as usize)
                    .map(|word| CandidateMenu {
                        index: value,
                        pinned: host().is_pinned_scoped(0, "", word),
                        demoted: host().is_demoted_scoped(0, "", word),
                    });
                self.refresh(state, client);
            }
            4 | 5
                if let Some(menu) = &self.menu
                    && menu.index == value =>
            {
                let word = self.candidates[value as usize].as_str();
                let updated = match (action, menu.pinned, menu.demoted) {
                    (4, true, _) => host().unpin_word_scoped(0, "", word).0,
                    (4, false, _) => host().pin_word_scoped(0, "", word).0,
                    (_, _, true) => host().undemote_word_scoped(0, "", word).0,
                    _ => host().demote_word_scoped(0, "", word).0,
                };
                if !updated {
                    eprintln!("[TaishenIME] Could not update candidate preference.");
                }
                self.reload(state, client);
            }
            _ => {}
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_create(owner: NonNull<AnyObject>) -> *mut RefCell<InputSession> {
    Box::into_raw(Box::new(RefCell::new(InputSession {
        owner,
        candidate: None,
        toolbar: None,
        indicator: None,
        candidate_generation: 0,
        toolbar_generation: 0,
        app: CString::default(),
        candidates: Vec::new(),
        cursor: Cursor::default(),
        menu: None,
        shift: ShiftTap::default(),
        fullwidth: false,
        punct: PunctState::default(),
        marked: false,
        voice_candidate: false,
    })))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn taishen_session_destroy(state: *mut RefCell<InputSession>) {
    voice_session::cancel(state as usize);
    ACTIVE.with(|active| {
        if active.get() == state {
            active.set(ptr::null());
        }
    });
    drop(unsafe { Box::from_raw(state) });
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_activate(state: &RefCell<InputSession>, client: Option<&AnyObject>) {
    let Ok(mut session) = state.try_borrow_mut() else {
        return;
    };
    session.shift = ShiftTap::default();
    if !crate::start_host() {
        return;
    }
    session.app = client
        .and_then(|client| unsafe { Retained::from_raw(taishen_host_bundle(client)) })
        .and_then(|app| CString::new(app.to_string()).ok())
        .unwrap_or_default();
    let mode = session.application(|rule| rule.map_or(0, |rule| rule.mode));
    unsafe { input_routing::taishen_input_activate(session.app.as_ptr(), mode) };
    ACTIVE.with(|active| active.set(state));
    session.refresh_toolbar(state);
    if enabled(Id::DebugLog) {
        unsafe {
            libc::syslog(
                libc::LOG_INFO,
                c"TaishenIME input session activated".as_ptr(),
            )
        };
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_deactivate(
    state: &RefCell<InputSession>,
    client: Option<&AnyObject>,
) {
    let Ok(mut session) = state.try_borrow_mut() else {
        return;
    };
    session.shift = ShiftTap::default();
    let mode = session.application(|rule| rule.map_or(0, |rule| rule.mode));
    unsafe { input_routing::taishen_input_deactivate(session.app.as_ptr(), mode) };
    voice_session::cancel(ptr::from_ref(state) as usize);
    session.hide_toolbar();
    ACTIVE.with(|active| {
        if ptr::eq(active.get(), state) {
            active.set(ptr::null());
        }
    });
    session.punct = PunctState::default();
    session.commit_raw(client);
    session.hide_indicator();
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_commit(state: &RefCell<InputSession>, client: Option<&AnyObject>) {
    if let Ok(mut session) = state.try_borrow_mut() {
        session.commit_raw(client);
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_handle(
    state: &RefCell<InputSession>,
    event: &NSEvent,
    client: Option<&AnyObject>,
) -> bool {
    state
        .try_borrow_mut()
        .is_ok_and(|mut session| session.handle(state, event, client))
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_command(state: &RefCell<InputSession>, command: HostCommand) {
    if command == HostCommand::Settings {
        crate::settings_window::show();
        return;
    }
    let Ok(mut session) = state.try_borrow_mut() else {
        return;
    };
    let voice = session.command(state, command);
    drop(session);
    let owner = ptr::from_ref(state) as usize;
    match voice {
        Some(VoiceCommand::Start) => voice_session::start(owner, voice_result),
        Some(VoiceCommand::Finish) => voice_session::finish(owner),
        None => return,
    }
    taishen_session_refresh_toolbar();
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_session_refresh_toolbar() {
    ACTIVE.with(|active| {
        if let Some(state) = unsafe { active.get().as_ref() }
            && let Ok(mut session) = state.try_borrow_mut()
        {
            session.refresh_toolbar(state);
        }
    });
}

fn voice_result(owner: usize, result: Result<CString, &'static str>) {
    let state = unsafe { &*(owner as *const RefCell<InputSession>) };
    if let Ok(mut session) = state.try_borrow_mut() {
        session.refresh_toolbar(state);
        if let Ok(text) = &result
            && let Ok(text_str) = text.to_str()
            && let Some(client) = session.client()
            && host().inject_voice_result(0, text_str).0
        {
            session.voice_candidate = true;
            session.reload(state, &client);
        }
    }
    if let Err(key) = result {
        let bundle = interface_language::bundle(interface_language::taishen_locale_saved());
        let message = interface_language::text(&bundle, &format!("voice.error.{key}"));
        if let Ok(text) = CString::new(message) {
            unsafe { taishen_system_show_voice_error(text.as_ptr()) };
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_session_menu(state: &RefCell<InputSession>) -> *mut NSMenu {
    let Some(main) = MainThreadMarker::new() else {
        return ptr::null_mut();
    };
    let menu = NSMenu::new(main);
    let locale = interface_language::bundle(interface_language::taishen_locale_saved());
    let add = |key: &str, action: Sel, checked: bool| {
        let title = NSString::from_str(&interface_language::text(&locale, key));
        let empty = NSString::from_str("");
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                main.alloc(),
                &title,
                Some(action),
                &empty,
            )
        };
        item.setState(if checked { 1 } else { 0 });
        menu.addItem(&item);
    };
    add("action.settings", sel!(showPreferences:), false);
    menu.addItem(&NSMenuItem::separatorItem(main));
    add(
        if ascii() {
            "action.switchChinese"
        } else {
            "action.switchEnglish"
        },
        sel!(toggleMenuLanguage:),
        false,
    );
    add(
        "preference.Traditional",
        sel!(toggleMenuTraditional:),
        engine_bridge::traditional(),
    );
    add(
        "preference.shuangpin",
        sel!(toggleMenuShuangpin:),
        enabled(Id::Shuangpin),
    );
    add(
        "action.englishPunctuation",
        sel!(toggleMenuPunctuation:),
        engine_bridge::ascii_punct(),
    );
    add(
        "preference.toolbar",
        sel!(toggleToolbar:),
        enabled(Id::Toolbar),
    );
    if enabled(Id::Voice) {
        let voice = voice_session::active(ptr::from_ref(state) as usize);
        add(
            if voice { "voice.stop" } else { "voice.start" },
            sel!(toggleVoice:),
            false,
        );
    }
    Retained::into_raw(menu)
}
