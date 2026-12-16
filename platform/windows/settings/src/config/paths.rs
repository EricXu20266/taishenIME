//! 配置路径解析：纯函数复刻 `config_reader.cpp` 的
//! `ResolveConfigPathEx` / `ResolveConfigWritePathEx`。
//!
//! 环境探测（环境变量 / AppContainer）抽成 [`ProcessEnv`]，测试只喂纯入参。

use std::path::Path;

/// 受保护安装目录判定：`%ProgramW6432%` / `%ProgramFiles%` / `%ProgramFiles(x86)%`。
pub fn is_protected_dir(dir: &str, program_files: &str, program_files_x86: &str) -> bool {
    starts_with_dir_insensitive(dir, program_files)
        || starts_with_dir_insensitive(dir, program_files_x86)
}

/// 复刻 `NormalizeDir`：`/` → `\`，去尾分隔符，补一个尾 `\`。
pub fn normalize_dir(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out: String = raw.replace('/', "\\");
    while out.len() > 1 && out.ends_with('\\') {
        out.pop();
    }
    if !out.ends_with('\\') {
        out.push('\\');
    }
    out
}

/// 复刻 `StartsWithDirInsensitive`：两侧归一后忽略大小写比较前缀。
pub fn starts_with_dir_insensitive(dir: &str, base_dir: &str) -> bool {
    let norm_dir = normalize_dir(dir);
    let norm_base = normalize_dir(base_dir);
    if norm_dir.is_empty() || norm_base.is_empty() || norm_dir.len() < norm_base.len() {
        return false;
    }
    let dir_head = norm_dir[..norm_base.len()].to_lowercase();
    dir_head == norm_base.to_lowercase()
}

/// 复刻 `ResolveConfigPathEx`：读路径。
///
/// - `dll_dir` 为空 → `config.ini`（相对当前目录）
/// - 非受保护目录 → `dll_dir\config.ini`
/// - 受保护 + AppContainer → `dll_dir\config.ini`（容器内只读）
/// - 受保护 + 普通进程 → `%APPDATA%\taishen-ime\config.ini`；
///   不存在则回落 `%LOCALAPPDATA%\TaishenIME\config.ini`；
///   再回落安装目录；最后落到 APPDATA 路径（首次安装场景）
pub fn resolve_config_path(
    dll_dir: &str,
    program_files: &str,
    program_files_x86: &str,
    appdata: &str,
    local_appdata: &str,
    is_app_container: bool,
    file_exists: impl Fn(&str) -> bool,
) -> String {
    let norm_dll = normalize_dir(dll_dir);
    if norm_dll.is_empty() {
        return "config.ini".to_string();
    }
    let installed = format!("{norm_dll}config.ini");
    if !is_protected_dir(&norm_dll, program_files, program_files_x86) {
        return installed;
    }
    if is_app_container {
        return installed;
    }

    let norm_app = normalize_dir(appdata);
    let user_cfg = if norm_app.is_empty() {
        String::new()
    } else {
        format!("{norm_app}taishen-ime\\config.ini")
    };
    if !user_cfg.is_empty() && file_exists(&user_cfg) {
        return user_cfg;
    }

    let norm_local = normalize_dir(local_appdata);
    let legacy_cfg = if norm_local.is_empty() {
        String::new()
    } else {
        format!("{norm_local}TaishenIME\\config.ini")
    };
    if !legacy_cfg.is_empty() && file_exists(&legacy_cfg) {
        return legacy_cfg;
    }

    if file_exists(&installed) {
        return installed;
    }
    if !user_cfg.is_empty() {
        user_cfg
    } else {
        installed
    }
}

/// 复刻 `ResolveConfigWritePathEx`：写路径。
///
/// 受保护目录 + AppContainer 返回 `None`（只读环境，拒绝写）；
/// 其余与读路径的「同目录 / APPDATA」规则一致。
pub fn resolve_config_write_path(
    dll_dir: &str,
    program_files: &str,
    program_files_x86: &str,
    appdata: &str,
    is_app_container: bool,
) -> Option<String> {
    let norm_dll = normalize_dir(dll_dir);
    if norm_dll.is_empty() {
        return None;
    }
    if !is_protected_dir(&norm_dll, program_files, program_files_x86) {
        return Some(format!("{norm_dll}config.ini"));
    }
    if is_app_container {
        return None;
    }
    let norm_app = normalize_dir(appdata);
    if norm_app.is_empty() {
        None
    } else {
        Some(format!("{norm_app}taishen-ime\\config.ini"))
    }
}

/// 进程环境快照（环境变量 + AppContainer 判定）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessEnv {
    pub program_files: String,
    pub program_files_x86: String,
    pub appdata: String,
    pub local_appdata: String,
    pub is_app_container: bool,
}

impl ProcessEnv {
    /// 从当前进程读取。`ProgramW6432` 缺失时回落 `ProgramFiles`（复刻 C++）。
    pub fn from_process() -> Self {
        let program_files = env_var("ProgramW6432")
            .or_else(|| env_var("ProgramFiles"))
            .unwrap_or_default();
        Self {
            program_files,
            program_files_x86: env_var("ProgramFiles(x86)").unwrap_or_default(),
            appdata: env_var("APPDATA").unwrap_or_default(),
            local_appdata: env_var("LOCALAPPDATA").unwrap_or_default(),
            is_app_container: is_app_container_process(),
        }
    }

    /// 有效读路径（`file_exists` 走真实文件系统）。
    pub fn resolve_read_path(&self, dll_dir: &str) -> String {
        resolve_config_path(
            dll_dir,
            &self.program_files,
            &self.program_files_x86,
            &self.appdata,
            &self.local_appdata,
            self.is_app_container,
            |path| Path::new(path).is_file(),
        )
    }

    /// 有效写路径（`None` = 当前环境拒绝写）。
    pub fn resolve_write_path(&self, dll_dir: &str) -> Option<String> {
        resolve_config_write_path(
            dll_dir,
            &self.program_files,
            &self.program_files_x86,
            &self.appdata,
            self.is_app_container,
        )
    }
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[cfg(windows)]
fn is_app_container_process() -> bool {
    win32::is_app_container()
}

#[cfg(not(windows))]
fn is_app_container_process() -> bool {
    false
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_IS_APP_CONTAINER: i32 = 29;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process: *mut c_void,
            desired_access: u32,
            token: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: i32,
            info: *mut c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }

    /// `TokenIsAppContainer` 查询；失败一律按非容器处理。
    pub fn is_app_container() -> bool {
        let mut token: *mut c_void = std::ptr::null_mut();
        // SAFETY: 标准令牌查询；成功时 token 有效并在此函数内关闭。
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if opened == 0 || token.is_null() {
            return false;
        }
        let mut is_container: u32 = 0;
        let mut ret_len: u32 = 0;
        // SAFETY: info 指向 4 字节 u32，长度与 TokenIsAppContainer 的期望一致。
        let queried = unsafe {
            GetTokenInformation(
                token,
                TOKEN_IS_APP_CONTAINER,
                (&mut is_container as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
                &mut ret_len,
            )
        };
        // SAFETY: token 由 OpenProcessToken 打开，只关闭一次。
        unsafe { CloseHandle(token) };
        queried != 0 && is_container != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PF: &str = "C:\\Program Files";

    fn no_files(_: &str) -> bool {
        false
    }

    #[test]
    fn normalizes_separators_and_trailing_slash() {
        assert_eq!(normalize_dir("C:/Dir/Sub"), "C:\\Dir\\Sub\\");
        assert_eq!(normalize_dir("C:\\Dir\\Sub\\\\"), "C:\\Dir\\Sub\\");
        assert_eq!(normalize_dir("C:\\"), "C:\\");
        assert_eq!(normalize_dir(""), "");
    }

    #[test]
    fn protected_dir_matches_case_insensitively_with_boundary() {
        assert!(is_protected_dir("C:\\Program Files\\TaishenIME", PF, ""));
        assert!(is_protected_dir("c:\\program files\\taishenime", PF, ""));
        assert!(!is_protected_dir("C:\\Program FilesExtra", PF, ""));
        assert!(!is_protected_dir("D:\\Apps", PF, ""));
    }

    #[test]
    fn empty_dll_dir_returns_relative_read_and_no_write() {
        assert_eq!(
            resolve_config_path(
                "",
                PF,
                "",
                "C:\\Users\\u\\AppData\\Roaming",
                "",
                false,
                no_files
            ),
            "config.ini"
        );
        assert_eq!(
            resolve_config_write_path("", PF, "", "C:\\Users\\u\\AppData\\Roaming", false),
            None
        );
    }

    #[test]
    fn portable_install_reads_and_writes_beside_dll() {
        let dll = "D:\\Tools\\Taishen\\";
        assert_eq!(
            resolve_config_path(dll, PF, "", "", "", false, no_files),
            "D:\\Tools\\Taishen\\config.ini"
        );
        assert_eq!(
            resolve_config_write_path(dll, PF, "", "", false),
            Some("D:\\Tools\\Taishen\\config.ini".to_string())
        );
    }

    #[test]
    fn program_files_install_prefers_appdata() {
        let dll = "C:\\Program Files\\TaishenIME\\";
        let appdata = "C:\\Users\\Eric\\AppData\\Roaming";
        assert_eq!(
            resolve_config_path(dll, PF, "", appdata, "", false, no_files),
            "C:\\Users\\Eric\\AppData\\Roaming\\taishen-ime\\config.ini"
        );
        assert_eq!(
            resolve_config_write_path(dll, PF, "", appdata, false),
            Some("C:\\Users\\Eric\\AppData\\Roaming\\taishen-ime\\config.ini".to_string())
        );
    }

    #[test]
    fn program_files_install_reads_existing_user_config() {
        let dll = "C:\\Program Files\\TaishenIME\\";
        let appdata = "C:\\Users\\Eric\\AppData\\Roaming";
        let user_cfg = "C:\\Users\\Eric\\AppData\\Roaming\\taishen-ime\\config.ini";
        let path = resolve_config_path(dll, PF, "", appdata, "", false, |p| p == user_cfg);
        assert_eq!(path, user_cfg);
    }

    #[test]
    fn program_files_install_falls_back_to_legacy_localappdata() {
        let dll = "C:\\Program Files\\TaishenIME\\";
        let appdata = "C:\\Users\\Eric\\AppData\\Roaming";
        let local = "C:\\Users\\Eric\\AppData\\Local";
        let legacy = "C:\\Users\\Eric\\AppData\\Local\\TaishenIME\\config.ini";
        let path = resolve_config_path(dll, PF, "", appdata, local, false, |p| p == legacy);
        assert_eq!(path, legacy);
    }

    #[test]
    fn program_files_install_falls_back_to_installed_file() {
        let dll = "C:\\Program Files\\TaishenIME\\";
        let installed = "C:\\Program Files\\TaishenIME\\config.ini";
        let path = resolve_config_path(
            dll,
            PF,
            "",
            "C:\\Users\\Eric\\AppData\\Roaming",
            "",
            false,
            |p| p == installed,
        );
        assert_eq!(path, installed);
    }

    #[test]
    fn app_container_reads_installed_but_refuses_write() {
        let dll = "C:\\Program Files\\TaishenIME\\";
        let appdata = "C:\\Users\\Eric\\AppData\\Roaming";
        assert_eq!(
            resolve_config_path(dll, PF, "", appdata, "", true, |_| true),
            "C:\\Program Files\\TaishenIME\\config.ini"
        );
        assert_eq!(resolve_config_write_path(dll, PF, "", appdata, true), None);
    }

    #[test]
    fn x86_program_files_is_protected() {
        let dll = "C:\\Program Files (x86)\\TaishenIME\\";
        let appdata = "C:\\Users\\Eric\\AppData\\Roaming";
        assert_eq!(
            resolve_config_write_path(dll, PF, "C:\\Program Files (x86)", appdata, false),
            Some("C:\\Users\\Eric\\AppData\\Roaming\\taishen-ime\\config.ini".to_string())
        );
    }
}
