//! `config.ini` 读写层。
//!
//! 分层：
//! - [`paths`] 纯函数路径解析（复刻 `ResolveConfigPath` / `ResolveConfigWritePath`）
//! - [`bounds`] 逐键范围夹取（对齐 `settings_config_io.cpp` 的 `std::clamp`）
//! - [`keys`] 键表、默认值、`config.ini` ⟷ [`Settings`] 语义映射与迁移兼容
//! - [`ini`] 行级文档模型与 canonical 布局输出（复刻 `SaveConfig`）
//!
//! 写盘纪律：`config.ini` 单写者。本层只写
//! `%APPDATA%\taishen-ime\config.ini`（`%ProgramFiles%` 安装时）或 DLL 同目录。

pub mod bounds;
pub mod ini;
pub mod keys;
pub mod paths;

mod generated_layout;

use std::path::{Path, PathBuf};

pub use ini::{Document, render_canonical, render_updated};
pub use keys::{KEY_DEFS, KeyDef, Settings, Ty, Value};

/// 读路径不存在时的结果：`Ok(None)` 表示文件缺失、按默认值启动。
pub type LoadResult = std::io::Result<Option<Settings>>;

/// 从 `config.ini` 文本解析配置（含全部兼容迁移）。
pub fn load_from_str(text: &str) -> Settings {
    let doc = Document::parse(text);
    keys::settings_from_document(&doc)
}

/// 读取指定 `config.ini`。文件不存在返回 `Ok(None)`。
pub fn load_from_path(path: &Path) -> LoadResult {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(load_from_str(&text))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// 把配置写回指定路径。
///
/// 目标文件已存在时按原行序就地更新（未知键、注释、空行原样保留）；
/// 不存在时按 `SaveConfig` 的 canonical 布局全量生成。
///
/// 读路径与写路径不同（`%ProgramFiles%` 安装首次升级：读安装目录旧文件、
/// 写 APPDATA 新文件）时，用 [`save_to_path_merging`] 传入读到的原文。
pub fn save_to_path(path: &Path, settings: &Settings) -> std::io::Result<()> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    save_to_path_merging(path, existing.as_deref(), settings)
}

/// 以 `source_text`（本次加载的原文）作为合并基础写盘。
///
/// `source_text` 为 `None` 时按 canonical 布局生成新文件。
pub fn save_to_path_merging(
    path: &Path,
    source_text: Option<&str>,
    settings: &Settings,
) -> std::io::Result<()> {
    let entries = keys::ini_entries(settings);
    let text = match source_text {
        Some(source) => {
            let doc = Document::parse(source);
            render_updated(&doc, &entries)
        }
        None => render_canonical(&entries),
    };
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(path, text)
}

/// 一次加载-保存会话：记住读到的原文，保存时作为合并基础。
///
/// 读路径与写路径可能不同（`%ProgramFiles%` 安装时读旧文件、写 `%APPDATA%`），
/// `config.ini` 单写者纪律下由本结构统一约束。
#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub read_path: PathBuf,
    pub write_path: Option<PathBuf>,
    source: Option<String>,
    pub settings: Settings,
}

impl ConfigStore {
    /// 按当前进程环境解析路径并加载。
    pub fn open(dll_dir: &str) -> std::io::Result<Self> {
        let env = paths::ProcessEnv::from_process();
        Self::open_paths(
            env.resolve_read_path(dll_dir),
            env.resolve_write_path(dll_dir).map(PathBuf::from),
        )
    }

    /// 显式指定读写路径（测试与部署脚本用）。
    pub fn open_paths(
        read_path: impl Into<PathBuf>,
        write_path: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let read_path = read_path.into();
        let (source, settings) = match std::fs::read_to_string(&read_path) {
            Ok(text) => {
                let settings = load_from_str(&text);
                (Some(text), settings)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (None, Settings::defaults()),
            Err(err) => return Err(err),
        };
        Ok(Self {
            read_path,
            write_path,
            source,
            settings,
        })
    }

    /// 无持久化后端的内存配置（加载失败兜底）。保存必然返回权限错误，
    /// 由调用方把错误显示到 UI，不静默丢弃。
    pub fn in_memory(settings: Settings) -> Self {
        Self {
            read_path: PathBuf::from("config.ini"),
            write_path: None,
            source: None,
            settings,
        }
    }

    /// 写回。`write_path` 为 `None`（AppContainer 只读环境）返回权限错误。
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = self.write_path.as_deref() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "AppContainer / 只读环境拒绝写 config.ini",
            ));
        };
        save_to_path_merging(path, self.source.as_deref(), &self.settings)
    }
}

/// `--dump-defaults` 的输出：`[ini]` 组与 C++ `ImeConfig` 默认值逐键对拍，
/// `[schema]` 组与 `crates/schema/settings.toml` 逐键对拍。
pub fn dump_defaults() -> String {
    let defaults = Settings::default();
    let mut out = String::new();

    out.push_str("[ini]\n");
    for (key, value) in keys::ini_entries(&defaults) {
        out.push_str(key);
        out.push('=');
        out.push_str(&value);
        out.push('\n');
    }

    out.push_str("[schema]\n");
    for def in KEY_DEFS {
        let value = defaults
            .get(def.key)
            .map(Value::to_plain_string)
            .unwrap_or_default();
        out.push_str(def.key);
        out.push('=');
        out.push_str(&value);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_defaults_has_both_groups_and_all_keys() {
        let dump = dump_defaults();
        assert!(dump.starts_with("[ini]\n"));
        let schema_start = dump.find("[schema]\n").expect("schema group");
        let ini_part = &dump[..schema_start];
        let schema_part = &dump[schema_start..];

        let ini_count = ini_part.lines().skip(1).filter(|l| l.contains('=')).count();
        let schema_count = schema_part
            .lines()
            .skip(1)
            .filter(|l| l.contains('='))
            .count();
        // 73 = SaveConfig 实际写出的键数（77 项 schema 中，
        // 6 个拆分键合回 2 个组合键，2 个 *_ds 合回 *_sec，2 个 event_log_* 无 ini 载体）
        assert_eq!(ini_count, 73, "ini 组键数");
        assert_eq!(schema_count, KEY_DEFS.len(), "schema 组键数");
    }
}
