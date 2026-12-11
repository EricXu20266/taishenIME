//! 泰深输入法设置窗骨架（WP-S6-2a P1-1 · 窗口与生命周期）。
//!
//! 范围：只做窗口 + 生命周期（标题、尺寸、单实例、关闭退出）。
//! 不碰设置页内容、配置读写、server 侧（P1-2 起）。
//!
//! # 窗口尺寸处置（任务单路径 a/b/c）
//!
//! - 路径 a 不成立：`WindowAttributes` 没有 `default_size` 字段（源码确认，
//!   nsh-core `desktop/window.rs` 的 attributes! 宏字段清单里只有 title/frame/
//!   min_size/max_size 等）。`default_size` 在 `WindowOptions`，即 `.default_size()`
//!   链式调用本身。
//! - 路径 b 已定位尺寸来源：core 保留 app 的 `default_size` → 平台层
//!   `app_window::place()` → `window_state::size_content` → `window::fit_content`
//!   （SetWindowPos）。链路看似正确，但 Phase 0 实测恒 993×519 无效，根因无法仅凭
//!   源码断定（疑点：place() 时窗口尚未 ShowWindow，frame_extents 返回 (0,0,0,0)；
//!   或后续 resized()/first_show 重置了尺寸）。
//! - 路径 c 兜底：本文件在窗口创建后实测客户区，不等于目标就用 SetWindowPos 纠正
//!   一次，见 [`spawn_size_guard`] 的 [WORKAROUND] 注释与根治方向。

use std::time::Duration;

use nsh_core::{element::desktop, prelude::*};
use nsh_platform_windows::windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, RECT},
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                FindWindowW, GetClientRect, GetWindowRect, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOZORDER, SetForegroundWindow, SetWindowPos, ShowWindow,
            },
        },
    },
    core::{BOOL, HSTRING, PCWSTR},
};
use nsh_platform_windows::{AppOptions, AppSource, Root, run_app};

/// 窗口标题（也是第二实例查找已有窗口的键）。
const TITLE: &str = "泰深输入法设置";
/// 目标客户区尺寸（DPI 96 基准；其他 DPI 按比例缩放）。
const TARGET_W: f32 = 640.0;
const TARGET_H: f32 = 520.0;
/// 单实例互斥体名：任务单指定 Global\；权限不足时回退 Local\（见 acquire_single_instance）。
const MUTEX_GLOBAL: &str = "Global\\TaishenSettings";
const MUTEX_LOCAL: &str = "Local\\TaishenSettings";

// 手工声明：windows crate 的 CreateMutexW 绑定需要 Win32_Security 特性
// （SECURITY_ATTRIBUTES），nsh-platform-windows 未启用该特性，故同样手工声明
// （参照其 linking.rs:65-68）。attributes 参数恒 null。
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attributes: *const std::ffi::c_void, owner: BOOL, name: PCWSTR) -> HANDLE;
}

#[component]
fn SettingsWindow() -> impl IntoElement {
    // ESC 关闭：normal kind 默认 close_on_escape=false，这里显式打开。
    // WindowAttributes 是 #[non_exhaustive]，crate 外不能用结构体字面量构造，
    // 但字段是 pub 的，可 default() 后逐项改。
    let mut attrs = nsh_core::desktop::WindowAttributes::default();
    attrs.close_on_escape = Some(true);

    // nsh 的 `#[component]` 生成 unit struct，只能作为 `Root::of` 的根，
    // 不能当子元素嵌套。这里直接用渲染函数 + `dynamic` 订阅模型 Signal。
    let model = taishen_settings::model::surface_model();

    desktop::window()
        .id("main")
        .title(TITLE)
        .default_size(size(px(TARGET_W), px(TARGET_H)))
        .attributes(attrs)
        .content(move || {
            let model = model.clone();
            view().w_full().h_full().child(dynamic(move || {
                taishen_settings::view::settings_view(&model.get())
            }))
        })
}

/// 打开配置存储（读路径与写路径分离；保存走 `ConfigStore::save`）。
///
/// 用 exe 所在目录复刻 C++ 的 `dllDir` 语义；`%ProgramFiles%` 安装时
/// `ConfigStore` 会自动解析到 `%APPDATA%\taishen-ime\config.ini`。
fn open_store() -> taishen_settings::config::ConfigStore {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.to_string_lossy().into_owned()))
        .map(|dir| taishen_settings::config::paths::normalize_dir(&dir))
        .unwrap_or_default();
    match taishen_settings::config::ConfigStore::open(&exe_dir) {
        Ok(store) => {
            eprintln!(
                "[settings] config={} write={}",
                store.read_path.display(),
                store
                    .write_path
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "<read-only>".to_string())
            );
            store
        }
        Err(err) => {
            eprintln!("[settings] config load failed ({err}); using defaults");
            taishen_settings::config::ConfigStore::in_memory(
                taishen_settings::config::Settings::defaults(),
            )
        }
    }
}

/// 无头导出九页的行数日志（与 `model::set_page` 的 `[settings] page=<id> rows=<n>` 同格式）。
///
/// 隔离桌面下 AI 看不到窗口，靠这段确认每页装配成功、行数正确。
fn dump_pages() {
    use taishen_settings::model::pages;
    let settings = taishen_settings::config::Settings::defaults();
    for page in 0..pages::PAGES.len() {
        let model = pages::build_model(&settings, page);
        eprintln!(
            "[settings] page={} rows={}",
            pages::PAGE_IDS[page],
            pages::row_count(&model)
        );
    }
}

/// 无头可验证的启动自检（隔离桌面下 AI 看不到窗口，靠这两行确认模型装配成功）。
///
/// 第一行沿用 P1-3 口径（页数 / 当前页标识 / 模糊音分项数 / 主题）；
/// 第二行是 P2-1 起的页内明细（当前页控件行数 + 是否已保存）。
fn log_startup(settings: &taishen_settings::config::Settings) {
    use taishen_settings::model::pages;
    let current = pages::BASIC_PAGE;
    let model = pages::build_model(settings, current);
    eprintln!(
        "[settings] pages={} current={} switches={} theme={}",
        model.pages.len(),
        pages::current_section_id(current),
        pages::fuzzy_group_count(),
        taishen_settings::theme::current(),
    );
    eprintln!(
        "[settings] page={} rows={} saved=0",
        pages::PAGE_IDS[current],
        pages::row_count(&model),
    );
}

fn main() -> std::process::ExitCode {
    // P1-2 门禁：导出全键默认值，供 tools/verify_config_defaults.py 对拍。
    if std::env::args().skip(1).any(|arg| arg == "--dump-defaults") {
        print!("{}", taishen_settings::config::dump_defaults());
        return std::process::ExitCode::SUCCESS;
    }
    // 无头切页日志（隔离桌面下验证每页行数）：与 `set_page` 同一格式。
    if std::env::args().skip(1).any(|arg| arg == "--dump-pages") {
        dump_pages();
        return std::process::ExitCode::SUCCESS;
    }
    // 启动自检必须在窗口/单实例之前：窗口起不来时日志仍可被抓取。
    let store = open_store();
    log_startup(&store.settings);
    taishen_settings::model::init(store);
    taishen_settings::theme::spawn_watcher();

    if !acquire_single_instance() {
        focus_existing_window();
        return std::process::ExitCode::SUCCESS;
    }
    spawn_size_guard();
    run_app(
        AppSource::Rust(Root::of::<SettingsWindow>()),
        AppOptions {
            title: TITLE.into(),
            ..Default::default()
        },
    )
}

/// 单实例：本进程是第一实例时返回 true（互斥体句柄保留到进程退出）。
/// 已有实例时返回 false，调用方负责把已有窗口置前。
fn acquire_single_instance() -> bool {
    // 先试 Global\（任务单指定）；创建失败（如缺 SeCreateGlobalPrivilege）回退 Local\。
    // nsh 自己的单实例用 Local\（linking.rs:136），桌面单用户场景两者语义等价。
    for name in [MUTEX_GLOBAL, MUTEX_LOCAL] {
        let hstring = HSTRING::from(name);
        // SAFETY: 默认安全属性、不属主、名字有效。句柄保留到进程退出
        // （系统回收），互斥体因此标记运行中的实例。
        let handle = unsafe { CreateMutexW(std::ptr::null(), BOOL(0), PCWSTR(hstring.as_ptr())) };
        if handle.is_invalid() {
            // 创建失败（权限等）：试下一个命名空间。
            continue;
        }
        // SAFETY: 上一行 CreateMutexW 的错误码。
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return false;
        }
        // 第一实例：句柄不关闭（HANDLE 无 Drop，进程退出时系统回收）。
        return true;
    }
    // 两个命名空间都创建失败：放弃单实例锁，照常运行（宁可多开也不拒绝启动）。
    true
}

/// 把已存在的设置窗置前（第二实例的退出路径）。
/// 第一实例的窗口可能仍在打开中：轮询数秒（参照 nsh linking.rs 的 WAIT_STEPS）。
fn focus_existing_window() {
    let title = HSTRING::from(TITLE);
    for _ in 0..50 {
        // SAFETY: 普通窗口查找。类名传 null（任意类），标题按 HSTRING 匹配。
        let hwnd = unsafe { FindWindowW(PCWSTR::null(), &title) }.unwrap_or_default();
        if !hwnd.0.is_null() {
            // SAFETY: 普通窗口激活。
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// [WORKAROUND] 窗口尺寸兜底（任务单路径 c）。
///
/// Phase 0 实测 `.default_size()` 恒 993×519 无效。尺寸来源是 nsh-platform-windows
/// 的 `place()` → `size_content` → `fit_content`（SetWindowPos），链路看似正确，
/// 但根因未定位（见文件头注释）。这里在窗口创建后实测客户区，不等于目标就用
/// SetWindowPos 纠正一次。
///
/// 根治方向：查窗口模型 v2 的 open 流程里 app 设置的 default_size 为何不生效——
/// 疑点 1：place() 运行时窗口尚未 ShowWindow，frame_extents 返回 (0,0,0,0)，
/// fit_content 只按客户区设尺寸、漏了标题栏；疑点 2：后续 resized()/first_show
/// 用系统默认尺寸重置了窗口。需在 nsh-platform-windows 的 place/first_show 加日志
/// 实测，或向 nsh 上游报 issue。
fn spawn_size_guard() {
    std::thread::spawn(|| {
        // 轮询窗口句柄（窗口在引擎首帧后才创建）。
        let title = HSTRING::from(TITLE);
        let mut hwnd = None;
        for _ in 0..100 {
            // SAFETY: 普通窗口查找。
            let h = unsafe { FindWindowW(PCWSTR::null(), &title) }.unwrap_or_default();
            if !h.0.is_null() {
                hwnd = Some(h);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(hwnd) = hwnd else {
            eprintln!("[settings] size guard: window not found");
            return;
        };
        // 等窗口完全创建、初始尺寸落定。
        std::thread::sleep(Duration::from_millis(800));
        // 实测客户区与边框宽。
        let (client_w, client_h, frame_w, frame_h) = unsafe {
            let mut outer = RECT::default();
            let mut client = RECT::default();
            let _ = GetWindowRect(hwnd, &mut outer);
            let _ = GetClientRect(hwnd, &mut client);
            (
                client.right - client.left,
                client.bottom - client.top,
                (outer.right - outer.left) - (client.right - client.left),
                (outer.bottom - outer.top) - (client.bottom - client.top),
            )
        };
        eprintln!("[settings] initial client size: {client_w}x{client_h}");
        // 目标客户区按窗口 DPI 缩放（任务单基准 DPI 96）。
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale = dpi as f32 / 96.0;
        let target_cw = (TARGET_W * scale).round() as i32;
        let target_ch = (TARGET_H * scale).round() as i32;
        if client_w == target_cw && client_h == target_ch {
            eprintln!("[settings] size already correct; guard idle");
            return;
        }
        // [WORKAROUND] SetWindowPos 兜底：外框 = 目标客户区 + 边框。
        // SAFETY: 普通窗口尺寸调整，hwnd 是本进程自己的窗口。
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                target_cw + frame_w,
                target_ch + frame_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        eprintln!("[settings] guard resized to {target_cw}x{target_ch} client");
    });
}
