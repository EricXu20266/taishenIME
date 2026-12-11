//! 泰深输入法设置窗 — 配置层（WP-S6-2b · P1-2）。
//!
//! 只做 `config.ini` 的读写与 schema 映射：路径解析、范围夹取、键映射、
//! 兼容迁移、canonical 布局输出。不含 UI、server 与 Win32 窗口逻辑
//! （窗口与生命周期在 `main.rs`，P1-1）。
//!
//! 兼容真源：
//! - `platform/windows/src/config_reader.cpp` 的 `LoadConfig` / `SaveConfig`
//! - `platform/windows/src/settings_config_io.cpp` 的 `std::clamp`
//! - `crates/schema/settings.toml` 的键集合、类型、默认值与范围

pub mod config;

pub use config::{KEY_DEFS, Settings, Value};
