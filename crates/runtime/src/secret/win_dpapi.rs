//! Windows DPAPI 密钥存储实现（`#[cfg(windows)]`）。
//!
//! 本文件是 `runtime` 中唯一接触 Windows DPAPI `unsafe` FFI 的隔离边界：
//! - 使用 `CryptProtectData` / `CryptUnprotectData`（`CRYPTPROTECT_UI_FORBIDDEN`）将 32 字节
//!   随机主密钥封装到当前 Windows 用户凭据下，落盘于 `%LOCALAPPDATA%\TaishenIME\secrets\<name>.bin`；
//! - 全部由 DPAPI 分配的 `LocalAlloc` 缓冲区均经由 RAII `LocalBlobGuard` 确定性释放，解封明文在
//!   `LocalFree` 前自动 `zeroize()`；
//! - 使用临时文件 + `hard_link` 原子发布，防止多进程竞态覆盖已有密钥。

use core::ffi::c_void;
use core::ptr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zeroize::Zeroize;

use super::{SecretError, SecretKeyProvider, validate_secret_name};

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

/// 禁止 DPAPI 弹出任何交互提示框（IME 后台服务无交互 UI 上下文）。
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x0000_0001;

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CryptProtectData(
        p_data_in: *const DataBlob,
        sz_data_descr: *const u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut c_void,
        p_prompt_struct: *const c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;

    fn CryptUnprotectData(
        p_data_in: *const DataBlob,
        ppsz_data_descr: *mut *mut u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut c_void,
        p_prompt_struct: *const c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
}

/// 确定性释放由 `CryptProtectData` / `CryptUnprotectData` 通过 `LocalAlloc` 分配的缓冲区。
struct LocalBlobGuard {
    ptr: *mut u8,
    len: usize,
    zeroize_on_drop: bool,
}

impl Drop for LocalBlobGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            if self.zeroize_on_drop && self.len > 0 {
                // SAFETY: `self.ptr` 指向 DPAPI 成功返回的 `self.len` 字节有效可写缓冲区。
                let buf = unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) };
                buf.zeroize();
            }
            // SAFETY: `self.ptr` 由 CryptProtectData / CryptUnprotectData 通过 LocalAlloc 分配。
            unsafe {
                let _ = LocalFree(self.ptr.cast::<c_void>());
            }
        }
    }
}

fn secret_entropy(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + name.len());
    out.extend_from_slice(b"taishen.dpapi.secret.v1:");
    out.extend_from_slice(name.as_bytes());
    out
}

fn dpapi_protect(plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, SecretError> {
    let in_len = u32::try_from(plaintext.len())
        .map_err(|_| SecretError::Platform("plaintext exceeds u32::MAX".to_string()))?;
    let ent_len = u32::try_from(entropy.len())
        .map_err(|_| SecretError::Platform("entropy exceeds u32::MAX".to_string()))?;

    let in_blob = DataBlob {
        cb_data: in_len,
        pb_data: plaintext.as_ptr().cast_mut(),
    };
    let ent_blob = DataBlob {
        cb_data: ent_len,
        pb_data: entropy.as_ptr().cast_mut(),
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };

    // SAFETY: `in_blob` 与 `ent_blob` 在整个调用期间有效且不越界；`out_blob` 由 DPAPI 写入并在下方由 RAII guard 释放。
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            &ent_blob,
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        return Err(SecretError::Platform(format!(
            "CryptProtectData failed: {err}"
        )));
    }
    if out_blob.pb_data.is_null() || out_blob.cb_data == 0 {
        return Err(SecretError::Platform(
            "CryptProtectData returned empty output blob".to_string(),
        ));
    }

    let len = out_blob.cb_data as usize;
    let _guard = LocalBlobGuard {
        ptr: out_blob.pb_data,
        len,
        zeroize_on_drop: false,
    };
    // SAFETY: DPAPI 返回成功，保证 `pb_data` 指向至少 `len` 字节有效密文。
    let slice = unsafe { core::slice::from_raw_parts(out_blob.pb_data, len) };
    Ok(slice.to_vec())
}

fn dpapi_unprotect(ciphertext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, SecretError> {
    if ciphertext.is_empty() {
        return Err(SecretError::Platform(
            "DPAPI ciphertext blob is empty".to_string(),
        ));
    }
    let in_len = u32::try_from(ciphertext.len())
        .map_err(|_| SecretError::Platform("ciphertext exceeds u32::MAX".to_string()))?;
    let ent_len = u32::try_from(entropy.len())
        .map_err(|_| SecretError::Platform("entropy exceeds u32::MAX".to_string()))?;

    let in_blob = DataBlob {
        cb_data: in_len,
        pb_data: ciphertext.as_ptr().cast_mut(),
    };
    let ent_blob = DataBlob {
        cb_data: ent_len,
        pb_data: entropy.as_ptr().cast_mut(),
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };

    // SAFETY: `in_blob` 与 `ent_blob` 在整个调用期间有效；`ppsz_data_descr` 传 null 不申请额外描述串；
    // `out_blob` 由下方 RAII guard 归零并 LocalFree。
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            &ent_blob,
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        return Err(SecretError::Platform(format!(
            "CryptUnprotectData failed: {err}"
        )));
    }
    if out_blob.pb_data.is_null() {
        return Err(SecretError::Platform(
            "CryptUnprotectData returned null output buffer".to_string(),
        ));
    }

    let len = out_blob.cb_data as usize;
    let _guard = LocalBlobGuard {
        ptr: out_blob.pb_data,
        len,
        zeroize_on_drop: true,
    };
    // SAFETY: DPAPI 返回成功，保证 `pb_data` 指向 `len` 字节有效明文。
    let slice = unsafe { core::slice::from_raw_parts(out_blob.pb_data, len) };
    Ok(slice.to_vec())
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn load_existing_key(path: &Path, entropy: &[u8]) -> Result<[u8; 32], SecretError> {
    let blob = fs::read(path).map_err(|e| SecretError::Io(format!("{}: {e}", path.display())))?;
    let mut plain = dpapi_unprotect(&blob, entropy)?;
    if plain.len() != 32 {
        let actual = plain.len();
        plain.zeroize();
        return Err(SecretError::Platform(format!(
            "unwrapped key length mismatch: expected 32 bytes, got {actual}"
        )));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&plain);
    plain.zeroize();
    Ok(key)
}

/// Windows DPAPI 密钥提供器：将 DPAPI 封装后的 32 字节密钥保存为 `<dir>/<name>.bin`。
#[derive(Clone, Debug)]
pub struct WindowsDpapiKeyProvider {
    dir: PathBuf,
}

impl WindowsDpapiKeyProvider {
    pub fn with_dir(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl SecretKeyProvider for WindowsDpapiKeyProvider {
    fn load_or_create(&self, name: &str) -> Result<[u8; 32], SecretError> {
        validate_secret_name(name)?;
        let path = self.dir.join(format!("{name}.bin"));
        let entropy = secret_entropy(name);

        if path.exists() {
            return load_existing_key(&path, &entropy);
        }

        fs::create_dir_all(&self.dir)
            .map_err(|e| SecretError::Io(format!("{}: {e}", self.dir.display())))?;

        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key)
            .map_err(|e| SecretError::Platform(format!("CSPRNG failed: {e}")))?;

        let protected = match dpapi_protect(&key, &entropy) {
            Ok(b) => b,
            Err(e) => {
                key.zeroize();
                return Err(e);
            }
        };

        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self
            .dir
            .join(format!(".{name}.bin.tmp.{}.{seq}", std::process::id()));
        {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(|e| {
                    key.zeroize();
                    SecretError::Io(format!("{}: {e}", tmp_path.display()))
                })?;
            if let Err(e) = f.write_all(&protected).and_then(|()| f.sync_all()) {
                drop(f);
                let _ = fs::remove_file(&tmp_path);
                key.zeroize();
                return Err(SecretError::Io(format!("{}: {e}", tmp_path.display())));
            }
        }

        match fs::hard_link(&tmp_path, &path) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp_path);
                Ok(key)
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp_path);
                key.zeroize();
                load_existing_key(&path, &entropy)
            }
            Err(_) => {
                // 回退：文件系统不支持硬链接时使用 create_new 避免覆写已有密钥
                let _ = fs::remove_file(&tmp_path);
                match OpenOptions::new().write(true).create_new(true).open(&path) {
                    Ok(mut f) => {
                        if let Err(e) = f.write_all(&protected).and_then(|()| f.sync_all()) {
                            key.zeroize();
                            return Err(SecretError::Io(format!("{}: {e}", path.display())));
                        }
                        Ok(key)
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        key.zeroize();
                        load_existing_key(&path, &entropy)
                    }
                    Err(e) => {
                        key.zeroize();
                        Err(SecretError::Io(format!("{}: {e}", path.display())))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_secret_dir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "taishen_dpapi_test_{tag}_{}_{seq}",
            std::process::id()
        ))
    }

    #[test]
    fn dpapi_load_or_create_persists_encrypted_key_and_rejects_tamper() {
        let dir = temp_secret_dir("roundtrip");
        let _ = fs::remove_dir_all(&dir);

        let provider = WindowsDpapiKeyProvider::with_dir(dir.clone());
        let k1 = provider.load_or_create("event_log").expect("create key");
        assert_ne!(k1, [0u8; 32], "CSPRNG key must not be all zeros");

        let key_file = dir.join("event_log.bin");
        assert!(key_file.is_file(), "wrapped key file should exist");
        let raw_disk = fs::read(&key_file).expect("read wrapped key file");
        assert!(raw_disk.len() > 32, "DPAPI blob must include envelope");
        assert!(
            !raw_disk.windows(32).any(|w| w == k1),
            "raw 32-byte key must never appear in plaintext on disk"
        );

        let k2 = provider.load_or_create("event_log").expect("reload key");
        assert_eq!(k1, k2, "reloaded key must match original key byte-for-byte");

        // 不同名称产生独立密钥（且熵绑定防跨文件替换）
        let k_other = provider.load_or_create("other_secret").expect("other key");
        assert_ne!(k1, k_other);

        // 篡改密文必须返回 Platform 错误，不能静默回退
        let mut tampered = raw_disk;
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        fs::write(&key_file, &tampered).expect("write tampered blob");
        let err = provider.load_or_create("event_log").unwrap_err();
        assert!(
            matches!(err, SecretError::Platform(_)),
            "tampered DPAPI blob must return SecretError::Platform, got {err:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
