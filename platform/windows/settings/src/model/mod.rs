//! 进程内模型运行时。
//!
//! macOS 用 `host_post("action")` + `on_host_event("surface")` 与宿主进程通信；
//! Windows 侧没有这层 host，改成**进程内 thread-local 状态 + Signal**：
//! 窗口组件从 [`surface_model`] 取 Signal，交互回调走 [`dispatch`] 更新状态并推送。
//!
//! 数据源是 P1-2 的 [`ConfigStore`]：`PREFERENCE` 只改内存 `settings`，
//! `COMMAND(SAVE)` 才写盘（`ConfigStore::save` 以读到原文为合并基础，保留未知键）。
//! 迁移预设同样只改内存（`COMMAND(APPLY_PRESET)`），保存才落盘。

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
    /// 基础页「迁移预设」下拉的当前选择（UI 状态，不写配置）。
    preset: usize,
    /// 自上次成功保存后是否有改动（启动时为 false）。
    saved: bool,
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
/// 首次调用会消费注入的 [`ConfigStore`] 并装配「基础页」模型；
/// 之后每次返回同一 Signal，切页/改控件/应用预设/保存都由 [`dispatch`] 推送新值。
pub fn surface_model() -> Signal<Model> {
    STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let store = STORE
                .with(|cell| cell.borrow_mut().take())
                .unwrap_or_else(|| ConfigStore::in_memory(Settings::defaults()));
            let model = pages::build_model_with_preset(&store.settings, pages::BASIC_PAGE, 0);
            *slot = Some(State {
                store,
                page: pages::BASIC_PAGE,
                preset: 0,
                saved: false,
                model: signal(model),
            });
        }
        slot.as_ref().expect("state 刚被初始化").model.clone()
    })
}

/// 视图交互入口（替代 macOS 的 `dispatch`）。
///
/// - `PAGE`：切页，重建模型并推送，打印 `[settings] page=<id> rows=<n>`。
/// - `PREFERENCE`：改控件对应配置项（内存）；预设下拉只改 UI 选择。
/// - `COMMAND`：保存 / 应用预设 / 编辑字体 / 编辑标签 / 打开日志。
pub fn dispatch(_generation: u64, kind: i32, value: i32) {
    match kind {
        crate::view::PAGE => set_page(value as usize),
        crate::view::PREFERENCE => set_preference(value),
        crate::view::COMMAND => handle_command(value),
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
        let mut model = pages::build_model_with_preset(&state.store.settings, page, state.preset);
        model.generation += 1;
        let rows = pages::row_count(&model);
        Some((state.model.clone(), model, rows))
    });
    // 先释放 RefCell 借用再 `set`，避免订阅回调重入 borrowing 时 panic。
    if let Some((model_signal, model, rows)) = update {
        model_signal.set(model);
        eprintln!("[settings] page={} rows={rows}", pages::PAGE_IDS[page]);
    }
}

fn set_preference(action: i32) {
    let Some((index, raw)) = pages::decode_preference(action) else {
        return;
    };
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;

        // 预设下拉：只更新 UI 选择，不改配置、不标记未保存。
        if state.page == pages::BASIC_PAGE && index == pages::BASIC_PRESET_ROW {
            state.preset = raw.clamp(0, pages::PRESET_LABELS.len() as i32 - 1) as usize;
            let mut model =
                pages::build_model_with_preset(&state.store.settings, state.page, state.preset);
            model.generation += 1;
            return Some((state.model.clone(), model, None, state.preset as i32));
        }

        let key = match state.page {
            pages::BASIC_PAGE => apply_basic(&mut state.store.settings, index, raw),
            pages::FUZZY_PAGE => apply_fuzzy(&mut state.store.settings, index, raw),
            _ => None,
        }?;
        state.saved = false;
        let mut model =
            pages::build_model_with_preset(&state.store.settings, state.page, state.preset);
        model.generation += 1;
        model.status = Some(format!("已修改 {key}（点「保存」写入 config.ini）"));
        Some((state.model.clone(), model, Some(key), raw))
    });
    if let Some((model_signal, model, key, value)) = update {
        model_signal.set(model);
        match key {
            Some(key) => eprintln!("[settings] preference={key} value={value}"),
            None => eprintln!("[settings] preset_selected={value}"),
        }
    }
}

/// 基础页控件 → `Settings`。返回被修改的键名（用于日志）。
fn apply_basic(settings: &mut Settings, index: usize, raw: i32) -> Option<&'static str> {
    match index {
        pages::BASIC_CANDIDATE_COUNT_ROW => {
            settings.set_int("candidate_count", i64::from(raw)).ok()?;
            Some("candidate_count")
        }
        pages::BASIC_VERTICAL_ROW => {
            settings.set_bool("vertical_candidates", raw != 0).ok()?;
            Some("vertical_candidates")
        }
        pages::BASIC_FONT_SIZE_ROW => {
            settings.set_int("font_size", i64::from(raw)).ok()?;
            Some("font_size")
        }
        pages::BASIC_LABEL_PRESET_ROW => {
            settings
                .set_str("label_format", pages::label_preset_value(raw as usize))
                .ok()?;
            Some("label_format")
        }
        pages::BASIC_INLINE_ROW => {
            settings.set_bool("inline_preedit", raw != 0).ok()?;
            Some("inline_preedit")
        }
        pages::BASIC_TOOLBAR_ROW => {
            settings.set_bool("toolbar", raw != 0).ok()?;
            Some("toolbar")
        }
        pages::BASIC_DEBUG_ROW => {
            settings.set_bool("debug_log", raw != 0).ok()?;
            Some("debug_log")
        }
        // 预设选择行、提示行、action 行（字体/标签/打开日志）走 COMMAND 或独立分支。
        _ => None,
    }
}

/// 模糊音页控件 → `Settings`。
fn apply_fuzzy(settings: &mut Settings, index: usize, raw: i32) -> Option<&'static str> {
    let key = pages::fuzzy_row_key(index)?;
    settings.set_bool(key, raw != 0).ok()?;
    Some(key)
}

fn handle_command(command: i32) {
    match command {
        pages::SAVE_COMMAND => save(),
        pages::APPLY_PRESET_COMMAND => apply_preset(),
        pages::EDIT_FONT_COMMAND => note_action(
            "edit_font",
            "字体选择弹窗将在 P2-2 提供；当前字体见「候选窗字体」行",
        ),
        pages::EDIT_LABEL_COMMAND => note_action(
            "edit_label",
            "标签编辑弹窗将在 P2-2 提供；可用上方预设快速切换",
        ),
        pages::OPEN_LOGS_COMMAND => note_action(
            "open_logs",
            "日志文件：%LOCALAPPDATA%\\TaishenIME\\ime_debug.log（P2-8 接入真实打开）",
        ),
        _ => {}
    }
}

/// 应用当前下拉选中的迁移预设（只改内存）。
fn apply_preset() {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let changed = pages::apply_migration_preset(&mut state.store.settings, state.preset);
        state.saved = false;
        let mut model =
            pages::build_model_with_preset(&state.store.settings, state.page, state.preset);
        model.generation += 1;
        let label = pages::PRESET_LABELS[state.preset];
        model.status = Some(format!(
            "已应用「{label}」预设，改动 {changed} 项（点「保存」写入 config.ini）"
        ));
        Some((state.model.clone(), model, state.preset, changed))
    });
    if let Some((model_signal, model, preset, changed)) = update {
        model_signal.set(model);
        eprintln!("[settings] preset={preset} changed={changed}");
    }
}

/// action 行的统一处置：更新 footer 状态并打一行日志（不改配置）。
fn note_action(name: &'static str, message: &str) {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let mut model =
            pages::build_model_with_preset(&state.store.settings, state.page, state.preset);
        model.generation += 1;
        model.status = Some(message.to_string());
        Some((state.model.clone(), model))
    });
    if let Some((model_signal, model)) = update {
        model_signal.set(model);
        eprintln!("[settings] action={name}");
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
        state.saved = outcome.is_ok();
        let status = save_status_text(&outcome, state.store.write_path.as_deref());
        let mut model =
            pages::build_model_with_preset(&state.store.settings, state.page, state.preset);
        model.generation += 1;
        model.status = Some(status);
        let page_id = pages::PAGE_IDS.get(state.page).copied().unwrap_or("basic");
        Some((state.model.clone(), model, outcome, page_id))
    });
    if let Some((model_signal, model, outcome, page_id)) = update {
        model_signal.set(model);
        match outcome {
            Ok(()) => eprintln!("[settings] page={page_id} saved=1"),
            Err(err) => eprintln!("[settings] save=failed {err}"),
        }
    }
}

/// 当前页索引（未初始化时为基础页）。
pub fn current_page() -> usize {
    STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|state| state.page)
            .unwrap_or(pages::BASIC_PAGE)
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
        let (index, value) = pages::decode_preference(pages::STRIDE + 1).unwrap();
        let key = pages::fuzzy_row_key(index).unwrap();
        store.settings.set_bool(key, value != 0).unwrap();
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
