//! 进程内模型运行时。
//!
//! macOS 用 `host_post("action")` + `on_host_event("surface")` 与宿主进程通信；
//! Windows 侧没有这层 host，改成**进程内 thread-local 状态 + Signal**：
//! 窗口组件从 [`surface_model`] 取 Signal，交互回调走 [`dispatch`] 更新状态并推送。
//!
//! 边界：本模块不写 `config.ini`（保存是 P1-4），`PREFERENCE` 事件只更新控件
//! 自身的视觉状态（switch 内部 signal），不落盘。

pub mod pages;

use std::cell::RefCell;

use nsh_core::prelude::{Signal, signal};

use crate::config::Settings;
use crate::view::Model;

thread_local! {
    /// 启动时由 `main` 注入的配置快照（P1-2 读出，只读）。
    static SETTINGS: RefCell<Option<Settings>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct State {
    settings: Settings,
    page: usize,
    model: Signal<Model>,
}

/// 注入配置快照。在 UI 线程调用（`run_app` 之前）。
pub fn init(settings: Settings) {
    SETTINGS.with(|cell| *cell.borrow_mut() = Some(settings));
}

/// 取（必要时创建）模型 Signal。
///
/// 首次调用会按已注入的配置装配「输入页（模糊音）」模型；之后每次返回同一
/// Signal，切页由 [`dispatch`] 推送新值。
pub fn surface_model() -> Signal<Model> {
    STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let settings = SETTINGS
                .with(|cell| cell.borrow().clone())
                .unwrap_or_default();
            let model = pages::build_model(&settings, pages::FUZZY_PAGE);
            *slot = Some(State {
                settings,
                page: pages::FUZZY_PAGE,
                model: signal(model),
            });
        }
        slot.as_ref().expect("state 刚被初始化").model.clone()
    })
}

/// 视图交互入口（替代 macOS 的 `dispatch`）。
///
/// - `PAGE`：切页，重建模型并推送 Signal，同时打印 `[settings] page=<id>`。
/// - `PREFERENCE` / `COMMAND`：P1-3 不处理（保存与动作分发留给 P1-4）。
pub fn dispatch(_generation: u64, kind: i32, value: i32) {
    if kind == crate::view::PAGE {
        set_page(value as usize);
    }
}

fn set_page(page: usize) {
    if page >= pages::PAGES.len() {
        return;
    }
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        state.page = page;
        let mut model = pages::build_model(&state.settings, page);
        model.generation += 1;
        Some((state.model.clone(), model))
    });
    // 先释放 RefCell 借用再 `set`，避免订阅回调重入 borrowing 时 panic。
    if let Some((model_signal, model)) = update {
        model_signal.set(model);
        eprintln!("[settings] page={}", pages::PAGE_IDS[page]);
    }
}

/// 当前页索引（未初始化时为模糊音所在页）。
pub fn current_page() -> usize {
    STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|state| state.page)
            .unwrap_or(pages::FUZZY_PAGE)
    })
}

/// 当前页语义标识。
pub fn current_section_id() -> &'static str {
    pages::current_section_id(current_page())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ids_are_unique_and_nine() {
        let mut ids = std::collections::BTreeSet::new();
        for id in pages::PAGE_IDS {
            assert!(ids.insert(id), "重复页标识 {id}");
        }
        assert_eq!(ids.len(), 9);
    }

    #[test]
    fn dispatch_ignores_out_of_range_page() {
        // 不依赖 thread-local 状态：越界页码必须在进入状态前被丢弃。
        dispatch(1, crate::view::PAGE, 999);
    }
}
