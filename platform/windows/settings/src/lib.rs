//! 泰深输入法设置窗（NSH · Windows）。
//!
//! - [`config`]：`config.ini` 读写与 schema 映射（P1-2）
//! - [`view`]：渲染器与跨平台数据结构契约（P1-3，复制自 macOS）
//! - [`model`]：九页导航与模糊音页装配、进程内 Signal 运行时（P1-3）
//! - [`theme`]：系统深浅色观测（P1-3）

pub mod config;
pub mod model;
pub mod theme;
pub mod view;

pub use config::{KEY_DEFS, Settings, Value};
pub use view::{Action, Control, Model, OptionValue, Row, Section};
