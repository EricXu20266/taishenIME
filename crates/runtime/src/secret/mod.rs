//! S3-3 平台安全密钥抽象（`SecretKeyProvider`）。
//!
//! 职责与边界：
//! - 统一向上层（如 EventLog 静态加密）提供 256-bit（`[u8; 32]`）本地主密钥的创建与加载；
//! - 将全部 `unsafe` Win32 DPAPI FFI 严格隔离在 `win_dpapi.rs`（`#[cfg(windows)]`）；
//! - 非 Windows 目标（如 `engine-arm64` Linux CI）在编译期通过，并在运行期返回明确的
//!   `SecretError::Unsupported`（macOS Keychain / Android Keystore 留到 S5 落地）；
//! - 提供测试用固定密钥实现 `FixedKeyProvider`（仅 `#[cfg(any(test, feature = "test-secret"))]`），
//!   确保全平台 CI 均可完整执行加解密回环与 N11 密文测试。

use std::fmt;
use std::path::PathBuf;

#[cfg(not(windows))]
mod unsupported;
#[cfg(windows)]
mod win_dpapi;

#[cfg(windows)]
pub use win_dpapi::WindowsDpapiKeyProvider;

/// 密钥加载/创建错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretError {
    /// 当前操作系统尚未实现平台安全密钥存储（例如 Linux/macOS/Android 留到 S5）。
    Unsupported(&'static str),
    /// 本地文件系统 I/O 或非法密钥名错误。
    Io(String),
    /// 平台安全接口（如 Windows DPAPI `CryptProtectData` / `CryptUnprotectData`）调用失败。
    Platform(String),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(msg) => write!(f, "secret storage unsupported: {msg}"),
            Self::Io(msg) => write!(f, "secret storage I/O error: {msg}"),
            Self::Platform(msg) => write!(f, "platform secret error: {msg}"),
        }
    }
}

impl std::error::Error for SecretError {}

/// 平台密钥提供器契约（§3.11 / R28）。
pub trait SecretKeyProvider {
    /// 加载名为 `name` 的 32 字节对称密钥；若尚不存在则使用 CSPRNG 生成并由平台安全机制封装落盘。
    fn load_or_create(&self, name: &str) -> Result<[u8; 32], SecretError>;
}

/// 校验密钥逻辑名（仅允许 ASCII 字母/数字/`_`/`-`，最长 64 字节，防止路径穿越）。
pub(crate) fn validate_secret_name(name: &str) -> Result<(), SecretError> {
    if name.is_empty() || name.len() > 64 {
        return Err(SecretError::Io(format!(
            "invalid secret name length: {}",
            name.len()
        )));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(SecretError::Io(format!(
            "secret name contains forbidden characters: {name:?}"
        )));
    }
    Ok(())
}

/// 返回平台默认的密钥存储目录：
/// - Windows：`%LOCALAPPDATA%\TaishenIME\secrets`
/// - 非 Windows：`$XDG_DATA_HOME/taishen-ime/secrets` 或 `$HOME/.local/share/taishen-ime/secrets`
pub fn default_secrets_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|base| PathBuf::from(base).join("TaishenIME").join("secrets"))
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("taishen-ime").join("secrets"));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("taishen-ime")
                    .join("secrets")
            })
    }
}

/// 默认平台密钥提供器（Windows 委托 DPAPI；其他平台返回 `SecretError::Unsupported`）。
#[derive(Clone, Debug)]
pub struct PlatformSecretProvider {
    #[cfg(windows)]
    inner: win_dpapi::WindowsDpapiKeyProvider,
    #[cfg(not(windows))]
    inner: unsupported::UnsupportedSecretProvider,
}

impl PlatformSecretProvider {
    /// 使用平台默认目录构造密钥提供器（Windows 为 `%LOCALAPPDATA%\TaishenIME\secrets`）。
    pub fn default_location() -> Result<Self, SecretError> {
        #[cfg(windows)]
        {
            let dir = default_secrets_dir().ok_or_else(|| {
                SecretError::Io("LOCALAPPDATA environment variable is not set".to_string())
            })?;
            Ok(Self {
                inner: win_dpapi::WindowsDpapiKeyProvider::with_dir(dir),
            })
        }
        #[cfg(not(windows))]
        {
            Ok(Self {
                inner: unsupported::UnsupportedSecretProvider::new(),
            })
        }
    }

    /// 使用指定目录构造密钥提供器（Windows 下仍走真实 DPAPI 加密封装，便于隔离测试与自定义目录）。
    pub fn with_dir(dir: PathBuf) -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: win_dpapi::WindowsDpapiKeyProvider::with_dir(dir),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = dir;
            Self {
                inner: unsupported::UnsupportedSecretProvider::new(),
            }
        }
    }
}

impl SecretKeyProvider for PlatformSecretProvider {
    fn load_or_create(&self, name: &str) -> Result<[u8; 32], SecretError> {
        self.inner.load_or_create(name)
    }
}

/// 测试用固定密钥提供器（仅 `#[cfg(test)]` 或 `feature = "test-secret"` 启用）。
///
/// 不落盘、不依赖平台密钥库，供 Linux/Windows CI 统一执行 EventLog 加解密与 N11 属性测试。
#[cfg(any(test, feature = "test-secret"))]
#[derive(Clone, Debug)]
pub struct FixedKeyProvider {
    key: [u8; 32],
}

#[cfg(any(test, feature = "test-secret"))]
impl FixedKeyProvider {
    pub const fn new(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// 供单测与回放测试使用的确定性 256-bit 测试密钥。
    pub const fn deterministic_for_test() -> Self {
        Self {
            key: [
                0x54, 0x53, 0x45, 0x56, 0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xA9,
                0xBA, 0xCB, 0xDC, 0xED, 0xFE, 0x0F, 0x1E, 0x2D, 0x3C, 0x4B, 0x5A, 0x69, 0x78, 0x87,
                0x96, 0xA5, 0xB4, 0xC3,
            ],
        }
    }

    pub const fn key(&self) -> &[u8; 32] {
        &self.key
    }
}

#[cfg(any(test, feature = "test-secret"))]
impl SecretKeyProvider for FixedKeyProvider {
    fn load_or_create(&self, name: &str) -> Result<[u8; 32], SecretError> {
        validate_secret_name(name)?;
        Ok(self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_name_validation_blocks_path_traversal() {
        assert!(validate_secret_name("event_log").is_ok());
        assert!(validate_secret_name("event-log-v1").is_ok());
        assert!(validate_secret_name("").is_err());
        assert!(validate_secret_name("../escape").is_err());
        assert!(validate_secret_name("a/b").is_err());
        assert!(validate_secret_name("a\\b").is_err());
        assert!(validate_secret_name("a:b").is_err());
        assert!(validate_secret_name(&"a".repeat(65)).is_err());
    }

    #[test]
    fn fixed_key_provider_roundtrip_all_platforms() {
        let provider = FixedKeyProvider::deterministic_for_test();
        let k1 = provider.load_or_create("event_log").expect("load key");
        let k2 = provider.load_or_create("event_log").expect("reload key");
        assert_eq!(k1, k2);
        assert_eq!(&k1, provider.key());
        assert!(provider.load_or_create("../bad").is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_platform_provider_returns_unsupported() {
        let p = PlatformSecretProvider::default_location().expect("construct provider");
        let err = p.load_or_create("event_log").unwrap_err();
        assert!(matches!(err, SecretError::Unsupported(_)));
    }
}
