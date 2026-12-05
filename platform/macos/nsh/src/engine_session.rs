use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_char},
    fs::{self, File},
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    time::Duration,
};

use dispatch2::{DispatchQueue, DispatchTime};
use nsh_platform_macos::objc2_foundation::{NSBundle, NSString};

use crate::{ffi::*, interface_language, preferences::taishen_preferences_apply_saved};

#[derive(Default)]
pub(crate) struct Session {
    initialized: bool,
    root: Option<PathBuf>,
    dictionary: Option<PathBuf>,
    phrases: Option<PathBuf>,
    error: Option<String>,
}

thread_local! {
    static HOST: RefCell<Session> = RefCell::default();
    static FLUSH: Cell<Option<u64>> = const { Cell::new(None) };
    static FLUSH_GENERATION: Cell<u64> = const { Cell::new(0) };
}

pub(crate) fn bundle_value(bundle: &NSBundle, key: &str) -> Option<String> {
    bundle
        .objectForInfoDictionaryKey(&NSString::from_str(key))
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|value| value.to_string())
}

pub(crate) fn home_directory() -> PathBuf {
    unsafe extern "C-unwind" {
        fn NSHomeDirectory() -> *mut NSString;
    }
    let home = unsafe { &*NSHomeDirectory() };
    PathBuf::from(home.to_string())
}

fn default_dictionary() -> Option<PathBuf> {
    bundle_value(&NSBundle::mainBundle(), "CFBundleName").map(|name| {
        home_directory()
            .join("Library/Application Support")
            .join(name)
            .join("user_dict.db")
    })
}

pub fn start_host() -> bool {
    let result = HOST.with_borrow_mut(|session| {
        let extras = crate::settings_model::saved_extras();
        let default = default_dictionary();
        let dictionary = extras
            .dictionary_file
            .as_deref()
            .map(Path::new)
            .or(default.as_deref());
        let bundle = NSBundle::mainBundle();
        let root = bundle
            .resourceURL()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()));
        let support = home_directory().join("Library/Application Support/TaishenIME");
        let root = root
            .into_iter()
            .chain([support])
            .find(|root| root.join("system_dict.db").exists());
        let result = session.start(
            root,
            dictionary,
            extras.phrase_file.as_deref().map(Path::new),
        );
        if !result && let Some(error) = &session.error {
            eprintln!("[TaishenIME] {error}");
        }
        result
    });
    update_flush_timer();
    result
}

pub fn stop_host() {
    crate::voice_session::taishen_voice_server_stop();
    FLUSH.set(None);
    HOST.with_borrow_mut(Session::stop);
}

pub(crate) fn with_host<T>(read: impl FnOnce(&Session) -> T) -> T {
    HOST.with_borrow(read)
}

pub(crate) fn save_host(draft: &crate::settings_model::Draft) -> Result<(), String> {
    let result = HOST.with_borrow_mut(|session| {
        crate::settings_model::save(draft, session, default_dictionary())
    });
    update_flush_timer();
    result
}

fn update_flush_timer() {
    if !with_host(|session| session.dictionary.is_some()) {
        FLUSH.set(None);
    } else if FLUSH.get().is_none() {
        let generation = FLUSH_GENERATION.get().wrapping_add(1);
        FLUSH_GENERATION.set(generation);
        FLUSH.set(Some(generation));
        schedule_flush(generation);
    }
}

fn schedule_flush(generation: u64) {
    let delay = DispatchTime::try_from(Duration::from_secs(2)).unwrap();
    let _ = DispatchQueue::main().after(delay, move || {
        if FLUSH.get() == Some(generation) {
            engine_flush_user_writes(0);
            schedule_flush(generation);
        }
    });
}

fn string(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

fn writable(path: &CStr) -> bool {
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

fn localized(key: &str) -> String {
    interface_language::text(
        &interface_language::bundle(interface_language::taishen_locale_saved()),
        key,
    )
}

impl Session {
    fn stop(&mut self) {
        if self.initialized {
            engine_destroy();
        }
        *self = Self::default();
    }

    fn attach_dictionary(&mut self, target: &Path) -> Result<(), String> {
        let error = || localized("status.dictionaryPathFailed");
        let c_path = string(target).map_err(|err| err.to_string())?;
        let parent = target.parent().ok_or_else(error)?;
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        match File::open(target) {
            Ok(mut file) => {
                let mut magic = [0; 16];
                if file.read_exact(&mut magic).is_err()
                    || &magic != b"SQLite format 3\0"
                    || !writable(&c_path)
                {
                    return Err(error());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
        if engine_set_user_dict_path(c_path.as_ptr()) != 0 || !writable(&c_path) {
            let previous = self.dictionary_c_string();
            engine_set_user_dict_path(previous.as_deref().map_or(ptr::null(), CStr::as_ptr));
            return Err(error());
        }
        self.dictionary = Some(target.to_owned());
        Ok(())
    }

    fn load_phrases(&mut self, phrases: Option<&Path>) -> Result<(), String> {
        if let Some(path) = phrases {
            fs::read_to_string(path).map_err(|err| err.to_string())?;
            let c_path = string(path).map_err(|err| err.to_string())?;
            if engine_set_phrase_path(c_path.as_ptr()) != 0 {
                return Err(localized("status.phrasePathFailed"));
            }
        }
        self.phrases = phrases.map(Path::to_owned);
        Ok(())
    }

    fn start(
        &mut self,
        root: Option<PathBuf>,
        dictionary: Option<&Path>,
        phrases: Option<&Path>,
    ) -> bool {
        if self.initialized {
            return true;
        }
        let system = root
            .as_ref()
            .and_then(|root| string(&root.join("system_dict.db")).ok());
        let status = engine_init(system.as_deref().map_or(ptr::null(), CStr::as_ptr));
        if status != 0 {
            self.error = Some(format!("engine_init failed with status {status}"));
            return false;
        }
        if let Some(root) = &root {
            for (name, attach) in [
                (
                    "bigram.db",
                    engine_set_bigram_path as extern "C" fn(*const c_char) -> i32,
                ),
                ("common.db", engine_set_domain_dict_path),
            ] {
                let file = root.join(name);
                if file.exists()
                    && let Ok(path) = string(&file)
                {
                    attach(path.as_ptr());
                }
            }
        }
        self.root = root;
        self.initialized = true;
        let setup = dictionary
            .ok_or_else(|| localized("status.dictionaryPathFailed"))
            .and_then(|target| self.attach_dictionary(target))
            .and_then(|()| self.load_phrases(phrases));
        self.error = setup.err();
        if let Some(error) = &self.error {
            eprintln!("[TaishenIME] {error}");
        }
        taishen_preferences_apply_saved();
        true
    }

    pub(crate) fn reconfigure(
        &mut self,
        dictionary: Option<&Path>,
        phrases: Option<&Path>,
    ) -> Result<(), String> {
        if phrases == self.phrases.as_deref() {
            if dictionary == self.dictionary.as_deref() {
                return Ok(());
            }
            let target = dictionary.ok_or_else(|| localized("status.dictionaryPathFailed"))?;
            return self.attach_dictionary(target);
        }
        let root = self.root.clone();
        let previous_dictionary = self.dictionary.clone();
        let previous_phrases = self.phrases.clone();
        let ascii = engine_get_ascii_mode();
        self.stop();
        if !self.start(root.clone(), dictionary, phrases) || self.error.is_some() {
            let error = self
                .error
                .take()
                .unwrap_or_else(|| localized("status.phrasePathFailed"));
            self.stop();
            self.start(
                root,
                previous_dictionary.as_deref(),
                previous_phrases.as_deref(),
            );
            engine_set_ascii_mode(ascii);
            return Err(error);
        }
        engine_set_ascii_mode(ascii);
        Ok(())
    }

    fn dictionary_c_string(&self) -> Option<CString> {
        string(self.dictionary()?).ok()
    }

    pub(crate) fn resource(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub(crate) fn dictionary(&self) -> Option<&Path> {
        self.dictionary.as_deref()
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_engine_session_ready(session: &Session) -> bool {
    session.initialized && engine_dict_ready() != 0
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_engine_session_stats(
    session: &Session,
    words: *mut i32,
    contexts: *mut i32,
) -> bool {
    let Some(database) = session.dictionary_c_string() else {
        return false;
    };
    engine_flush_user_writes(1) == 0
        && engine_user_dict_stats(database.as_ptr(), words, contexts) == 0
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_engine_session_clear(session: &Session) -> bool {
    session
        .dictionary_c_string()
        .is_some_and(|database| engine_clear_user_dict(database.as_ptr()) == 0)
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_engine_session_transfer(
    session: &Session,
    file: *const c_char,
    export: bool,
) -> i32 {
    let Some(database) = session.dictionary_c_string() else {
        return -1;
    };
    if export {
        if engine_flush_user_writes(1) != 0 {
            return -1;
        }
        engine_export_user_dict(database.as_ptr(), file)
    } else {
        engine_import_user_dict(database.as_ptr(), file)
    }
}
