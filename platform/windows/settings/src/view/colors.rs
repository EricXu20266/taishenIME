//! 设置窗语义色（深浅两套）。
//!
//! 复制自 `platform/macos/nsh/src/surface_colors.rs`（7 行），内容逐字未改。
//! `AdaptiveColor` 由 nsh 平台层按当前外观解析：Windows 侧
//! `nsh-platform-windows` 在 `WM_SETTINGCHANGE` / `WM_THEMECHANGED` 时更新
//! environment（`window.rs` → `system::settings_changed`），绘制自动换用另一套值。

use nsh_core::element::AdaptiveColor;

pub const BACKGROUND: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0x202020);
pub const FOREGROUND: AdaptiveColor = AdaptiveColor::rgb(0x1a1a1a, 0xf4f4f4);
pub const MUTED: AdaptiveColor = AdaptiveColor::rgb(0x686868, 0xb6b6b6);
pub const BORDER: AdaptiveColor = AdaptiveColor::rgb(0xe5e5e5, 0x414141);
pub const HOVER: AdaptiveColor = AdaptiveColor::rgb(0xe8f0fe, 0x303d4c);
pub const ACCENT: AdaptiveColor = AdaptiveColor::rgb(0x0078d4, 0x006fbe);
