//! 系统深浅色观测。
//!
//! # 绘制切换由 nsh 完成
//!
//! `nsh-platform-windows` 在窗口 WndProc 里已处理
//! `WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED`
//! （`window.rs:1737` → `system::settings_changed`）：重读环境、更新
//! `surface.environment.color_scheme` 并 `surface.invalidate()`。
//! `AdaptiveColor` 因此在同一窗口内立即换用另一套值，不重建窗口。
//!
//! 应用层拿不到 WndProc（nsh 封装了消息循环），所以这里只做**观测**：
//! 轮询注册表 `AppsUseLightTheme` 以打印 `[settings] theme=<dark|light>`，
//! 不参与绘制决策，避免与 nsh 状态不一致。
//!
//! 注册表读取口径与 nsh `system.rs` 一致：`AppsUseLightTheme == 0` 为深色，
//! 缺失或读取失败按浅色处理。

/// 当前主题名：`"dark"` 或 `"light"`。
pub fn current() -> &'static str {
    if is_dark() { "dark" } else { "light" }
}

/// 起后台线程轮询主题，变化时往 stderr 打一行 `[settings] theme=<name>`。
///
/// 轮询周期 500ms：主题切换是低频人工操作，这个延迟在验收与日常使用都可接受，
/// 且不引入额外的 Win32 消息钩子。
pub fn spawn_watcher() {
    std::thread::spawn(|| {
        let mut last = current();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let now = current();
            if now != last {
                last = now;
                eprintln!("[settings] theme={now}");
            }
        }
    });
}

#[cfg(windows)]
fn is_dark() -> bool {
    !win32::apps_use_light_theme()
}

#[cfg(not(windows))]
fn is_dark() -> bool {
    false
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;

    /// `HKEY_CURRENT_USER`（0x80000001，按位解释为指针）。
    const HKEY_CURRENT_USER: usize = 0x8000_0001;
    /// 只接受 `REG_DWORD`。
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: *mut c_void,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            data_size: *mut u32,
        ) -> i32;
    }

    /// `AppsUseLightTheme`：1 = 浅色，0 = 深色；读取失败回落浅色。
    pub fn apps_use_light_theme() -> bool {
        let sub_key: Vec<u16> =
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
                .encode_utf16()
                .collect();
        let value_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();

        let mut value: u32 = 1;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        // SAFETY: 两个字符串缓冲以 NUL 结尾且在本调用期间存活；data 指向
        // 4 字节 u32，size 与 RRF_RT_REG_DWORD 期望的长度一致。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER as *mut c_void,
                sub_key.as_ptr(),
                value_name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        if status == 0 { value != 0 } else { true }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_name_is_one_of_two_values() {
        let name = current();
        assert!(name == "dark" || name == "light", "非法主题名 {name}");
    }
}
