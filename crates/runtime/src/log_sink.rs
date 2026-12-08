//! 运行时轻量日志回调钩子（避免 `crates/runtime` 反向依赖 `engine::log`）。

use std::sync::RwLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

type LogSinkFn = fn(LogLevel, &str);

static LOG_SINK: RwLock<Option<LogSinkFn>> = RwLock::new(None);

/// 注册宿主日志接收器（例如由 `engine` 启动时挂接至 `ime_debug.log`）。
pub fn set_log_sink(sink: LogSinkFn) {
    if let Ok(mut guard) = LOG_SINK.write() {
        *guard = Some(sink);
    }
}

pub(crate) fn log_info(msg: &str) {
    emit(LogLevel::Info, msg);
}

pub(crate) fn log_warn(msg: &str) {
    emit(LogLevel::Warn, msg);
}

pub(crate) fn log_error(msg: &str) {
    emit(LogLevel::Error, msg);
}

pub fn info(msg: &str) {
    emit(LogLevel::Info, msg);
}

pub fn warn(msg: &str) {
    emit(LogLevel::Warn, msg);
}

pub fn error(msg: &str) {
    emit(LogLevel::Error, msg);
}

fn emit(level: LogLevel, msg: &str) {
    let sink = LOG_SINK.read().ok().and_then(|g| *g);
    if let Some(f) = sink {
        f(level, msg);
    }
}
