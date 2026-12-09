//! 非 Windows 平台密钥存储占位实现（`#[cfg(not(windows))]`）。
//!
//! 保证 `engine-arm64`（Linux）及 macOS/Android 在本阶段稳定编译通过，并在运行期返回
//! 明确的 `SecretError::Unsupported`；macOS Keychain 与 Android Keystore 在 S5 接入。

use super::{SecretError, SecretKeyProvider, validate_secret_name};

#[derive(Clone, Debug, Default)]
pub(crate) struct UnsupportedSecretProvider;

impl UnsupportedSecretProvider {
    pub(crate) const fn new() -> Self {
        Self
    }
}

impl SecretKeyProvider for UnsupportedSecretProvider {
    fn load_or_create(&self, name: &str) -> Result<[u8; 32], SecretError> {
        validate_secret_name(name)?;
        Err(SecretError::Unsupported(
            "DPAPI is Windows-only; Keychain / Android Keystore pending S5",
        ))
    }
}
