use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};

use crate::{
    ffi::*,
    preferences::{Id, taishen_preference_read},
};

const SAMPLE_RATE: u32 = 16_000;

#[derive(Default)]
struct VoiceBuffer {
    samples: Vec<f32>,
    listened: usize,
    listening: bool,
}

struct ManagedServer {
    child: Child,
    executable: String,
    model: String,
    cpu: bool,
}

static SERVER: Mutex<Option<ManagedServer>> = Mutex::new(None);

type VoiceResult = fn(usize, Result<CString, &'static str>);

struct Capture {
    owner: usize,
    completion: VoiceResult,
    deadline: Instant,
    recording: bool,
    buffer: VoiceBuffer,
}

#[derive(Default)]
struct Pipeline {
    ticket: u64,
    capture: Option<Capture>,
    transcribing: bool,
}

thread_local! {
    static PIPELINE: RefCell<Pipeline> = RefCell::default();
}

unsafe extern "C" {
    fn taishen_system_voice_health(ticket: u64, for_settings: bool);
    fn taishen_system_microphone_permission(ticket: u64);
    fn taishen_system_microphone_start(ticket: u64) -> bool;
    fn taishen_system_microphone_stop();
}

pub(crate) fn active(owner: usize) -> bool {
    PIPELINE.with_borrow(|pipeline| {
        pipeline
            .capture
            .as_ref()
            .is_some_and(|capture| capture.owner == owner)
    })
}

pub(crate) fn start(owner: usize, completion: VoiceResult) {
    if PIPELINE.with_borrow(|pipeline| pipeline.transcribing || pipeline.capture.is_some()) {
        completion(owner, Err("busy"));
        return;
    }
    let managed = crate::input_routing::enabled(Id::VoiceSource);
    if managed {
        let settings = crate::settings_model::saved_extras();
        let file = |value: Option<&str>| value.and_then(|path| CString::new(path).ok());
        let executable = file(settings.voice_server.as_deref());
        let model = file(settings.voice_model.as_deref());
        let pointer = |file: Option<&CString>| file.map_or(std::ptr::null(), |path| path.as_ptr());
        match unsafe {
            taishen_voice_server_start(pointer(executable.as_ref()), pointer(model.as_ref()))
        } {
            0 => {}
            result => {
                completion(
                    owner,
                    Err(match result {
                        1 => "files",
                        2 => "busy",
                        _ => "server",
                    }),
                );
                return;
            }
        }
    }
    let ticket = PIPELINE.with_borrow_mut(|pipeline| {
        pipeline.ticket = pipeline.ticket.wrapping_add(1);
        pipeline.capture = Some(Capture {
            owner,
            completion,
            deadline: Instant::now() + Duration::from_secs(if managed { 25 } else { 1 }),
            recording: false,
            buffer: VoiceBuffer::default(),
        });
        pipeline.ticket
    });
    unsafe { taishen_system_voice_health(ticket, false) };
}

fn with_capture<T>(ticket: u64, run: impl FnOnce(&mut Capture) -> T) -> Option<T> {
    PIPELINE.with_borrow_mut(|pipeline| {
        (pipeline.ticket == ticket).then_some(())?;
        pipeline.capture.as_mut().map(run)
    })
}

fn remove(ticket: u64) -> Option<Capture> {
    PIPELINE.with_borrow_mut(|pipeline| {
        if pipeline.ticket != ticket {
            return None;
        }
        let mut capture = pipeline.capture.take()?;
        if capture.recording {
            unsafe { taishen_system_microphone_stop() };
        }
        taishen_voice_cancel(&mut capture.buffer);
        Some(capture)
    })
}

fn complete(ticket: u64, result: Result<CString, &'static str>) {
    if let Some(capture) = remove(ticket) {
        (capture.completion)(capture.owner, result);
    }
}

fn ticket(owner: usize) -> Option<u64> {
    PIPELINE.with_borrow(|pipeline| {
        pipeline
            .capture
            .as_ref()
            .filter(|capture| capture.owner == owner)
            .map(|_| pipeline.ticket)
    })
}

pub(crate) fn cancel(owner: usize) {
    if let Some(ticket) = ticket(owner) {
        remove(ticket);
    }
}

pub(crate) fn finish(owner: usize) {
    let Some(ticket) = ticket(owner) else { return };
    finish_capture(ticket);
}

fn finish_capture(ticket: u64) {
    match with_capture(ticket, |capture| {
        capture
            .recording
            .then(|| taishen_voice_flush(&capture.buffer))
    }) {
        Some(Some(true)) => transcribe(ticket),
        Some(Some(false)) => complete(ticket, Err("noSpeech")),
        Some(None) if !PIPELINE.with_borrow(|pipeline| pipeline.transcribing) => {
            remove(ticket);
        }
        _ => {}
    }
}

pub(crate) fn check_settings(ticket: u64) {
    unsafe { taishen_system_voice_health(ticket, true) };
}

#[unsafe(no_mangle)]
extern "C" fn taishen_voice_health_result(ticket: u64, for_settings: bool, ready: bool) {
    if for_settings {
        crate::settings_window::voice_result(ticket, ready);
        return;
    }
    let Some(deadline) = with_capture(ticket, |capture| capture.deadline) else {
        return;
    };
    if ready {
        unsafe { taishen_system_microphone_permission(ticket) };
    } else if Instant::now() < deadline && taishen_voice_server_running() {
        let delay = DispatchTime::try_from(Duration::from_millis(500)).unwrap();
        let _ = DispatchQueue::main().after(delay, move || {
            if with_capture(ticket, |_| ()).is_some() {
                unsafe { taishen_system_voice_health(ticket, false) };
            }
        });
    } else {
        complete(ticket, Err("server"));
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_microphone_permission_result(ticket: u64, granted: bool) {
    if !granted {
        complete(ticket, Err("microphone"));
        return;
    }
    let Some(ready) = with_capture(ticket, |capture| taishen_voice_start(&mut capture.buffer))
    else {
        return;
    };
    if !ready {
        complete(ticket, Err("transcription"));
    } else if unsafe { taishen_system_microphone_start(ticket) } {
        with_capture(ticket, |capture| capture.recording = true);
    } else {
        complete(ticket, Err("microphone"));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn taishen_microphone_frame(ticket: u64, samples: *const f32, count: usize) {
    match with_capture(ticket, |capture| {
        capture
            .recording
            .then(|| unsafe { taishen_voice_consume(&mut capture.buffer, samples, count) })
    }) {
        Some(Some(0)) | Some(None) | None => {}
        Some(Some(1)) => finish_capture(ticket),
        Some(Some(2)) => transcribe(ticket),
        _ => complete(ticket, Err("transcription")),
    }
}

fn transcribe(ticket: u64) {
    let Some(samples) = with_capture(ticket, |capture| {
        unsafe { taishen_system_microphone_stop() };
        capture.recording = false;
        capture.buffer.listening = false;
        std::mem::take(&mut capture.buffer.samples)
    }) else {
        return;
    };
    PIPELINE.with_borrow_mut(|pipeline| pipeline.transcribing = true);
    DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
        DispatchQoS::UserInitiated,
    ))
    .exec_async(move || {
        let result = recognition(&samples).ok_or("transcription");
        DispatchQueue::main().exec_async(move || {
            PIPELINE.with_borrow_mut(|pipeline| pipeline.transcribing = false);
            complete(ticket, result);
        });
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn taishen_voice_server_start(
    executable: *const c_char,
    model: *const c_char,
) -> i32 {
    if executable.is_null() || model.is_null() {
        return 1;
    }
    let executable = unsafe { CStr::from_ptr(executable) };
    let model = unsafe { CStr::from_ptr(model) };
    if unsafe {
        libc::access(executable.as_ptr(), libc::X_OK) != 0
            || libc::access(model.as_ptr(), libc::R_OK) != 0
    } {
        return 1;
    }
    let (executable, model) = (executable.to_string_lossy(), model.to_string_lossy());
    let cpu = taishen_preference_read(Id::VoiceBackend as i32) == 0;
    let mut server = SERVER.lock().unwrap();
    if let Some(current) = server.as_mut() {
        match current.child.try_wait() {
            Ok(None) => {
                return if current.executable == executable
                    && current.model == model
                    && current.cpu == cpu
                {
                    0
                } else {
                    2
                };
            }
            Err(_) => return -1,
            Ok(Some(_)) => {}
        }
    }
    let mut command = Command::new(executable.as_ref());
    command.args([
        "--host",
        "127.0.0.1",
        "--port",
        "9080",
        "--model",
        model.as_ref(),
    ]);
    if cpu {
        command.arg("--no-gpu");
    }
    match command.stdout(Stdio::null()).spawn() {
        Ok(child) => {
            *server = Some(ManagedServer {
                child,
                executable: executable.into_owned(),
                model: model.into_owned(),
                cpu,
            });
            0
        }
        Err(error) => {
            eprintln!("[TaishenIME] Could not start voice server: {error}");
            -1
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_voice_server_running() -> bool {
    let mut server = SERVER.lock().unwrap();
    server
        .as_mut()
        .is_some_and(|server| matches!(server.child.try_wait(), Ok(None)))
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_voice_server_stop() {
    let mut server = SERVER.lock().unwrap();
    if let Some(server) = server.as_mut()
        && matches!(server.child.try_wait(), Ok(None))
    {
        unsafe { libc::kill(server.child.id() as i32, libc::SIGTERM) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_voice_start(buffer: &mut VoiceBuffer) -> bool {
    let saved = |id: Id| taishen_preference_read(id as i32);
    let language = if saved(Id::VoiceLanguage) == 0 {
        c"zh"
    } else {
        c"auto"
    };
    if engine_voice_start(c"http://127.0.0.1:9080".as_ptr(), language.as_ptr()) != 0 {
        return false;
    }
    buffer.listening = true;
    buffer.samples.clear();
    buffer.listened = 0;
    engine_voice_set_vad_config(
        saved(Id::VoiceThreshold) as f32 / 1000.0,
        saved(Id::VoiceSilence) as f32 / 10.0,
        saved(Id::VoiceMinimum) as f32 / 10.0,
    ) == 0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn taishen_voice_consume(
    buffer: &mut VoiceBuffer,
    samples: *const f32,
    count: usize,
) -> i32 {
    if samples.is_null() || count == 0 || count > SAMPLE_RATE as usize * 60 {
        return -1;
    }
    buffer.listened += count;
    let state = engine_vad_process(samples, count as i32);
    match state {
        0 => buffer.samples.clear(),
        1 | 2 => buffer
            .samples
            .extend_from_slice(unsafe { std::slice::from_raw_parts(samples, count) }),
        _ => return -1,
    }
    if state == 2 {
        2
    } else if buffer.listened >= SAMPLE_RATE as usize * 90 {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
extern "C" fn taishen_voice_flush(buffer: &VoiceBuffer) -> bool {
    engine_voice_flush() == 1 && !buffer.samples.is_empty()
}

#[unsafe(no_mangle)]
extern "C" fn taishen_voice_cancel(buffer: &mut VoiceBuffer) {
    if buffer.listening {
        engine_voice_stop();
        buffer.listening = false;
    }
    buffer.samples.clear();
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let length = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(length as usize + 44);
    bytes.extend(b"RIFF");
    bytes.extend((length + 36).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(SAMPLE_RATE.to_le_bytes());
    bytes.extend((SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(length.to_le_bytes());
    for sample in samples {
        bytes.extend(((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    bytes
}

fn recognition(samples: &[f32]) -> Option<CString> {
    let audio = wav(samples);
    let mut result = vec![0u8; 32_768];
    let status = engine_voice_transcribe(
        audio.as_ptr(),
        audio.len() as i32,
        result.as_mut_ptr().cast(),
        result.len() as i32,
    );
    engine_voice_stop();
    if status == 0
        && let Ok(text) = CStr::from_bytes_until_nul(&result)
        && !text.is_empty()
    {
        Some(text.to_owned())
    } else {
        None
    }
}
