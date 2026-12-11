//! 进程内模型运行时。
//!
//! macOS 用 `host_post("action")` + `on_host_event("surface")` 与宿主进程通信；
//! Windows 侧没有这层 host，改成**进程内 thread-local 状态 + Signal**：
//! 窗口组件从 [`surface_model`] 取 Signal，交互回调走 [`dispatch`] 更新状态并推送。
//!
//! 数据源是 P1-2 的 [`ConfigStore`]：`PREFERENCE` 只改内存 `settings`，
//! `COMMAND(SAVE)` 才写盘（`ConfigStore::save` 以读到原文为合并基础，保留未知键）。

pub mod pages;

use std::cell::RefCell;

use nsh_core::prelude::{Signal, signal};

use crate::config::{ConfigStore, Settings};
use crate::view::Model;

thread_local! {
    /// 启动时由 `main` 注入的配置存储（尚未创建 Signal）。
    static STORE: RefCell<Option<ConfigStore>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct State {
    store: ConfigStore,
    page: usize,
    model: Signal<Model>,
}

/// 注入配置存储。在 UI 线程调用（`run_app` 之前）。
///
/// 同时清空已创建的 Signal，便于同一线程内的多次初始化（测试与重启场景）。
pub fn init(store: ConfigStore) {
    STORE.with(|cell| *cell.borrow_mut() = Some(store));
    STATE.with(|cell| *cell.borrow_mut() = None);
}

/// 取（必要时创建）模型 Signal。
///
/// 首次调用会消费注入的 [`ConfigStore`] 并装配「输入页（模糊音）」模型；
/// 之后每次返回同一 Signal，切页/改开关/保存都由 [`dispatch`] 推送新值。
pub fn surface_model() -> Signal<Model> {
    STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let store = STORE
                .with(|cell| cell.borrow_mut().take())
                .unwrap_or_else(|| ConfigStore::in_memory(Settings::defaults()));
            let model = pages::build_model(&store.settings, pages::FUZZY_PAGE);
            *slot = Some(State {
                store,
                page: pages::FUZZY_PAGE,
                model: signal(model),
            });
        }
        slot.as_ref().expect("state 刚被初始化").model.clone()
    })
}

/// 视图交互入口（替代 macOS 的 `dispatch`）。
///
/// - `PAGE`：切页，重建模型并推送，打印 `[settings] page=<id>`。
/// - `PREFERENCE`：模糊音开关，改内存 `settings`，标记「尚未保存」。
/// - `COMMAND(SAVE)`：写 `config.ini`；失败把错误写进 `status`（UI 可见）。
pub fn dispatch(_generation: u64, kind: i32, value: i32) {
    match kind {
        crate::view::PAGE => set_page(value as usize),
        crate::view::PREFERENCE => set_preference(value),
        crate::view::COMMAND => {
            if value == pages::SAVE_COMMAND {
                save();
            }
        }
        _ => {}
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
        let mut model = pages::build_model(&state.store.settings, page);
        model.generation += 1;
        Some((state.model.clone(), model))
    });
    // 先释放 RefCell 借用再 `set`，避免订阅回调重入 borrowing 时 panic。
    if let Some((model_signal, model)) = update {
        model_signal.set(model);
        eprintln!("[settings] page={}", pages::PAGE_IDS[page]);
    }
}

fn set_preference(action: i32) {
    let Some((index, on)) = pages::decode_preference(action) else {
        return;
    };
    let Some(key) = pages::fuzzy_row_key(index) else {
        return;
    };
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let _ = state.store.settings.set_bool(key, on);
        let mut model = pages::build_model(&state.store.settings, state.page);
        model.generation += 1;
        model.status = Some(format!("已修改 {key}（点「保存」写入 config.ini）"));
        Some((state.model.clone(), model))
    });
    if let Some((model_signal, model)) = update {
        model_signal.set(model);
        eprintln!("[settings] preference={key} on={on}");
    }
}

/// 保存结果 → footer 状态文案（纯函数，便于测试）。
///
/// 失败必须文本可见，不静默。
pub fn save_status_text(
    outcome: &std::io::Result<()>,
    write_path: Option<&std::path::Path>,
) -> String {
    match outcome {
        Ok(()) => format!(
            "已保存：{}",
            write_path
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "config.ini".to_string())
        ),
        Err(err) => format!("保存失败：{err}"),
    }
}

fn save() {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let outcome = state.store.save();
        let status = save_status_text(&outcome, state.store.write_path.as_deref());
        let mut model = pages::build_model(&state.store.settings, state.page);
        model.generation += 1;
        model.status = Some(status);
        Some((state.model.clone(), model, outcome))
    });
    if let Some((model_signal, model, outcome)) = update {
        model_signal.set(model);
        match outcome {
            Ok(()) => eprintln!("[settings] save=ok"),
            Err(err) => eprintln!("[settings] save=failed {err}"),
        }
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

    #[test]
    fn preference_decode_then_save_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "taishen-settings-model-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, "fuzzy=0\nfuzzy_z_zh=0\n").unwrap();

        let mut store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();

        // 模糊音第 1 组 fuzzy_z_zh：index = 1 → value = STRIDE + 1。
        let (index, on) = pages::decode_preference(pages::STRIDE + 1).unwrap();
        let key = pages::fuzzy_row_key(index).unwrap();
        store.settings.set_bool(key, on).unwrap();
        store.save().unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("fuzzy_z_zh=1"), "写盘内容：\n{text}");

        // 重新加载后模型应显示已开。
        let reloaded = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        let model = pages::build_model(&reloaded.settings, pages::FUZZY_PAGE);
        assert!(pages::toggle_on(&model.sections[0].rows[1]));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_failure_is_visible_in_status() {
        // in_memory 没有写路径（等价 AppContainer / 只读目录）：失败必须可见。
        let store = ConfigStore::in_memory(Settings::defaults());
        let outcome = store.save();
        let text = save_status_text(&outcome, store.write_path.as_deref());
        assert!(text.contains("保存失败"), "status={text}");

        let ok = Ok(());
        let success = save_status_text(&ok, Some(std::path::Path::new("C:\\x\\config.ini")));
        assert!(success.contains("已保存"), "status={success}");
    }
}
