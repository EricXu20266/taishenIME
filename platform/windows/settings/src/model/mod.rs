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
use pages::AppRow;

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
    /// 高级页行模型：进入高级页时从 7 个列表合并，之后由页面编辑驱动。
    /// `None` 表示还没进过高级页（不接管配置里的 7 个列表）。
    app_rows: Option<Vec<AppRow>>,
    /// 高级页是否发生过编辑（决定保存时是否把行模型拆回 7 个列表）。
    app_dirty: bool,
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
                app_rows: None,
                app_dirty: false,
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

/// 可编辑文本控件（`Control::Editable`）的提交入口。
///
/// 文本放不进 `PREFERENCE` 的 i32 载荷，所以单开这条通道；`generation` 与
/// [`dispatch`] 同签名（模型重建时同样递增）。仅三处接线响应：
/// 基础页 `font_face` / `label_format`，高级页 `app_rows[row].name`。
pub fn dispatch_text(_generation: u64, index: usize, text: &str) {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let key = match state.page {
            pages::BASIC_PAGE if index == pages::BASIC_FONT_FACE_ROW => {
                state.store.settings.set_str("font_face", text).ok()?;
                "font_face"
            }
            pages::BASIC_PAGE if index == pages::BASIC_LABEL_PRESET_ROW => {
                state.store.settings.set_str("label_format", text).ok()?;
                "label_format"
            }
            pages::ADVANCED_PAGE => {
                let (row, col) = pages::decode_app_row(index)?;
                if col != pages::APP_COL_NAME {
                    return None;
                }
                let rows = state.app_rows.as_mut()?;
                let target = rows.get_mut(row)?;
                target.name = text.to_string();
                state.app_dirty = true;
                "app_name"
            }
            pages::DICTIONARY_PAGE if index == pages::DICT_USER_PATH_ROW => {
                state.store.settings.set_str("user_dict_path", text).ok()?;
                "user_dict_path"
            }
            pages::DICTIONARY_PAGE if index == pages::DICT_PHRASE_PATH_ROW => {
                state.store.settings.set_str("phrase_path", text).ok()?;
                "phrase_path"
            }
            _ => return None,
        };
        state.saved = false;
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(format!(
            "已修改 {key} = {text}（点「保存」写入 config.ini）"
        ));
        Some((
            state.model.clone(),
            model,
            format!("[settings] text={key}={text}"),
        ))
    });
    if let Some((model_signal, model, log)) = update {
        model_signal.set(model);
        eprintln!("{log}");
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
        // 首次进入高级页：从 7 个列表合并行模型（之后由页面编辑驱动，不再回读）。
        if page == pages::ADVANCED_PAGE && state.app_rows.is_none() {
            state.app_rows = Some(pages::merge_app_rows(&state.store.settings));
        }
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            page,
            state.preset,
            state.app_rows.as_deref(),
        );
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
            let mut model = pages::build_model_with_rows(
                &state.store.settings,
                state.page,
                state.preset,
                state.app_rows.as_deref(),
            );
            model.generation += 1;
            let log = format!("[settings] preset_selected={}", state.preset);
            return Some((state.model.clone(), model, log));
        }

        let outcome = match state.page {
            pages::BASIC_PAGE => {
                apply_basic(&mut state.store.settings, index, raw).map(ApplyOutcome::Applied)
            }
            pages::FUZZY_PAGE => {
                apply_fuzzy(&mut state.store.settings, index, raw).map(ApplyOutcome::Applied)
            }
            pages::KEYS_PAGE => {
                apply_keys(&mut state.store.settings, index, raw).map(ApplyOutcome::Applied)
            }
            pages::APPEARANCE_PAGE => apply_appearance(&mut state.store.settings, index, raw),
            pages::VOICE_PAGE => {
                apply_voice(&mut state.store.settings, index, raw).map(ApplyOutcome::Applied)
            }
            pages::ADVANCED_PAGE => apply_advanced(state, index, raw),
            _ => None,
        }?;
        if matches!(outcome, ApplyOutcome::Applied(_)) {
            state.saved = false;
        }
        let (status, log) = match outcome {
            ApplyOutcome::Applied(key) if key.starts_with("theme_") => {
                let value = state
                    .store
                    .settings
                    .get_str(key)
                    .unwrap_or_default()
                    .to_string();
                (
                    format!("已修改 {key} = {value}（点「保存」写入 config.ini）"),
                    format!("[settings] color={key}={value}"),
                )
            }
            ApplyOutcome::Applied(key) => (
                format!("已修改 {key}（点「保存」写入 config.ini）"),
                format!("[settings] preference={key} value={raw}"),
            ),
            ApplyOutcome::Rejected(key) => (
                format!("{key}：颜色值无效，未修改"),
                format!("[settings] color={key} invalid"),
            ),
        };
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(status);
        Some((state.model.clone(), model, log))
    });
    if let Some((model_signal, model, log)) = update {
        model_signal.set(model);
        eprintln!("{log}");
    }
}

/// 控件回写结果：`Applied` 改了值，`Rejected` 输入非法、值未变（仍要记日志）。
#[derive(Clone, Copy)]
enum ApplyOutcome {
    Applied(&'static str),
    Rejected(&'static str),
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

/// 输入页控件 → `Settings`（模糊音 10 行 + 输入模式 11 行 + 智能候选 3 行）。
fn apply_fuzzy(settings: &mut Settings, index: usize, raw: i32) -> Option<&'static str> {
    match index {
        pages::INPUT_SCHEME_ROW => {
            let scheme = pages::scheme_value(raw)?;
            settings.set_str("shuangpin_scheme", scheme).ok()?;
            Some("shuangpin_scheme")
        }
        pages::INPUT_SORT_MODE_ROW => {
            settings
                .set_int("sort_mode", i64::from(raw.clamp(0, 2)))
                .ok()?;
            Some("sort_mode")
        }
        _ => {
            let key = pages::input_row_key(index)?;
            settings.set_bool(key, raw != 0).ok()?;
            Some(key)
        }
    }
}

/// 语音页控件 → `Settings`（6 个可写行 + 2 个只读行）。
///
/// 字符串型下拉存表里的存储值（`tiny` / `cuda` / `zh` …）；
/// VAD 三项直接存 schema 的整数刻度（千分位 / 分秒），不写浮点字符串。
fn apply_voice(settings: &mut Settings, index: usize, raw: i32) -> Option<&'static str> {
    match index {
        pages::VOICE_ENABLED_ROW => {
            settings.set_bool("voice_enabled", raw != 0).ok()?;
            Some("voice_enabled")
        }
        pages::VOICE_MODEL_ROW => {
            let value = pages::table_value(&pages::VOICE_MODELS, raw)?;
            settings.set_str("voice_model_size", value).ok()?;
            Some("voice_model_size")
        }
        pages::VOICE_FLAVOR_ROW => {
            let value = pages::table_value(&pages::VOICE_FLAVORS, raw)?;
            settings.set_str("voice_engine_flavor", value).ok()?;
            Some("voice_engine_flavor")
        }
        pages::VOICE_LANGUAGE_ROW => {
            let value = pages::table_value(&pages::VOICE_LANGUAGES, raw)?;
            settings.set_str("voice_language", value).ok()?;
            Some("voice_language")
        }
        pages::VOICE_THRESHOLD_ROW => {
            settings
                .set_int("voice_vad_threshold", i64::from(raw))
                .ok()?;
            Some("voice_vad_threshold")
        }
        pages::VOICE_SILENCE_ROW => {
            settings
                .set_int("voice_vad_silence_timeout_ds", i64::from(raw))
                .ok()?;
            Some("voice_vad_silence_timeout_ds")
        }
        pages::VOICE_MIN_SPEECH_ROW => {
            settings
                .set_int("voice_vad_min_speech_ds", i64::from(raw))
                .ok()?;
            Some("voice_vad_min_speech_ds")
        }
        _ => None,
    }
}

/// 高级页控件 → 行模型（行模型只在保存时拆回 7 个列表）。
///
/// 行号/列号由 [`pages::decode_app_row`] 从 `index` 反解；越界或不存在的行返回 `None`。
fn apply_advanced(state: &mut State, index: usize, raw: i32) -> Option<ApplyOutcome> {
    let (row, col) = pages::decode_app_row(index)?;
    let rows = state.app_rows.as_mut()?;
    let key = pages::apply_app_row_edit(rows, row, col, raw)?;
    state.app_dirty = true;
    Some(ApplyOutcome::Applied(key))
}

/// 外观页控件 → `Settings`。
///
/// 主题模式切到 1/2 时按 `OnThemeModeChanged` 同步 10 个色板；切到 0（跟随系统）不动色板。
/// 颜色行存的是候选色序号，越界则视为非法（值不变，只记日志）。
fn apply_appearance(settings: &mut Settings, index: usize, raw: i32) -> Option<ApplyOutcome> {
    let color_end = pages::APPEARANCE_COLOR_FIRST_ROW + pages::THEME_COLORS.len();
    match index {
        pages::APPEARANCE_THEME_MODE_ROW => {
            let mode = raw.clamp(0, 2);
            settings.set_int("theme_mode", i64::from(mode)).ok()?;
            if let Some(palette) = pages::theme_palette(mode) {
                pages::apply_theme_palette(settings, palette);
            }
            Some(ApplyOutcome::Applied("theme_mode"))
        }
        pages::APPEARANCE_CORNER_ROW => {
            settings.set_int("corner_radius", i64::from(raw)).ok()?;
            Some(ApplyOutcome::Applied("corner_radius"))
        }
        pages::APPEARANCE_HILITE_ROW => {
            settings
                .set_int("hilite_corner_radius", i64::from(raw))
                .ok()?;
            Some(ApplyOutcome::Applied("hilite_corner_radius"))
        }
        pages::APPEARANCE_PADDING_ROW => {
            settings.set_int("padding", i64::from(raw)).ok()?;
            Some(ApplyOutcome::Applied("padding"))
        }
        pages::APPEARANCE_SPACING_ROW => {
            settings.set_int("candidate_spacing", i64::from(raw)).ok()?;
            Some(ApplyOutcome::Applied("candidate_spacing"))
        }
        _ if (pages::APPEARANCE_COLOR_FIRST_ROW..color_end).contains(&index) => {
            let color = &pages::THEME_COLORS[index - pages::APPEARANCE_COLOR_FIRST_ROW];
            let Some(value) = pages::theme_color_value(raw) else {
                return Some(ApplyOutcome::Rejected(color.key));
            };
            settings.set_str(color.key, value).ok()?;
            Some(ApplyOutcome::Applied(color.key))
        }
        _ => None,
    }
}

/// 按键页控件 → `Settings`（9 个按键键）。
/// 三个 Select 存 int：全/半角与标点钳到 0/1，简繁存 ASCII 65..=90
/// （非法值回落 0 = 无，与 C++ `CollectFromUI` 同口径）。
fn apply_keys(settings: &mut Settings, index: usize, raw: i32) -> Option<&'static str> {
    let key = pages::key_row_key(index)?;
    match index {
        pages::KEYS_FULLWIDTH_ROW | pages::KEYS_PUNCT_ROW => {
            settings.set_int(key, i64::from(raw.clamp(0, 1))).ok()?;
        }
        pages::KEYS_TRADITIONAL_ROW => {
            let code = if (65..=90).contains(&raw) {
                i64::from(raw)
            } else {
                0
            };
            settings.set_int(key, code).ok()?;
        }
        _ => {
            settings.set_bool(key, raw != 0).ok()?;
        }
    }
    Some(key)
}

fn handle_command(command: i32) {
    match command {
        pages::SAVE_COMMAND => save(),
        pages::APPLY_PRESET_COMMAND => apply_preset(),
        pages::RESET_KEYS_COMMAND => reset_keys(),
        pages::RESET_THEME_COMMAND => reset_theme(),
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
        pages::PICK_PROCESS_COMMAND => note_action(
            "pick_process (deferred to P3)",
            "进程拾取将在 P3 接入 EnumWindows；当前请用「+ 添加规则」从候选列表选择进程名",
        ),
        pages::ADD_APP_ROW_COMMAND => add_app_row(),
        // ── 词库页（P3 接 SQLite / ShellExecute / 文件对话框 / runtime FFI）──
        pages::OPEN_USER_DIR_COMMAND => note_action(
            "open_user_dir (deferred to P3)",
            "打开用户数据目录将在 P3 接入 ShellExecute；当前仅占位",
        ),
        pages::OPEN_DICT_DIR_COMMAND => note_action(
            "open_dict_dir (deferred to P3)",
            "打开词库目录将在 P3 接入 ShellExecute；当前仅占位",
        ),
        pages::REFRESH_DICT_COMMAND => note_action(
            "refresh_dict_stats (deferred to P3)",
            "词库统计将在 P3 接入 SQLite 读取；当前显示「未检测」",
        ),
        pages::EXPORT_DICT_COMMAND => note_action(
            "export_user_dict (deferred to P3)",
            "导出用户词库将在 P3 接入文件对话框与 runtime FFI；当前仅占位",
        ),
        pages::IMPORT_DICT_COMMAND => note_action(
            "import_user_dict (deferred to P3)",
            "导入用户词库将在 P3 接入文件对话框与 runtime FFI；当前仅占位",
        ),
        pages::CLEAR_DICT_COMMAND => note_action(
            "clear_user_dict (deferred to P3)",
            "清空学习记录将在 P3 接入 runtime FFI；当前仅占位",
        ),
        pages::OPEN_PHRASE_COMMAND => note_action(
            "open_phrase_file (deferred to P3)",
            "打开短语文件将在 P3 接入 ShellExecute；当前仅占位",
        ),
        // ── 证书页（P3 接证书查询 / 提权脚本）──
        pages::IMPORT_CERT_COMMAND => note_action(
            "import_cert (deferred to P3)",
            "证书导入将在 P3 接入 ShellExecute(\"runas\") 与 UAC；当前仅占位",
        ),
        pages::OPEN_TOOLS_COMMAND => note_action(
            "open_tools_folder (deferred to P3)",
            "打开 tools 文件夹将在 P3 接入 ShellExecute；当前仅占位",
        ),
        pages::REFRESH_CERT_COMMAND => note_action(
            "refresh_cert_status (deferred to P3)",
            "证书状态查询将在 P3 接入注册表 LocalMachine\\Root；当前显示「未检测」",
        ),
        command if command >= pages::REMOVE_APP_ROW_BASE => {
            remove_app_row((command - pages::REMOVE_APP_ROW_BASE) as usize);
        }
        _ => {}
    }
}

/// 高级页「+ 添加规则」：追加一个空进程名行（保存时跳过）。
fn add_app_row() {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        // 未进过高级页就点按钮：先按配置合并出当前行模型，再追加。
        if state.app_rows.is_none() {
            state.app_rows = Some(pages::merge_app_rows(&state.store.settings));
        }
        let rows = state.app_rows.as_mut().expect("上一行刚完成初始化");
        rows.push(AppRow::default());
        state.app_dirty = true;
        let count = rows.len();
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(format!(
            "已添加第 {count} 条规则，请从「进程名」下拉选择进程（点「保存」写入 config.ini）"
        ));
        Some((state.model.clone(), model, count))
    });
    if let Some((model_signal, model, count)) = update {
        model_signal.set(model);
        eprintln!("[settings] action=add_app_row rows={count}");
    }
}

/// 高级页「删除该规则」：按行号移除（命令值携带行号）。
fn remove_app_row(row: usize) {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let rows = state.app_rows.as_mut()?;
        if row >= rows.len() {
            return None;
        }
        rows.remove(row);
        state.app_dirty = true;
        let count = rows.len();
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(format!(
            "已删除第 {} 条规则（剩余 {count} 条，点「保存」写入 config.ini）",
            row + 1
        ));
        Some((state.model.clone(), model, count))
    });
    if let Some((model_signal, model, count)) = update {
        model_signal.set(model);
        eprintln!("[settings] action=remove_app_row rows={count}");
    }
}

/// 应用当前下拉选中的迁移预设（只改内存）。
fn apply_preset() {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let changed = pages::apply_migration_preset(&mut state.store.settings, state.preset);
        state.saved = false;
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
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

/// 恢复 9 个按键键为 schema 默认值（只改内存，落盘由「保存」负责）。
fn reset_keys() {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let changed = pages::reset_key_defaults(&mut state.store.settings);
        state.saved = false;
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(format!(
            "已恢复按键默认设置（改动 {changed} 项），点「保存」写入 config.ini"
        ));
        Some((state.model.clone(), model, changed))
    });
    if let Some((model_signal, model, changed)) = update {
        model_signal.set(model);
        eprintln!("[settings] action=reset_keys changed={changed}");
    }
}

/// 外观页「恢复默认配色」：按当前 `theme_mode` 填预设色板（只改内存）。
///
/// 跟随系统（0）不覆盖色板——与 C++ `OnThemeModeChanged` 的 else 分支一致。
fn reset_theme() {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let mode = state.store.settings.get_int("theme_mode").unwrap_or(0) as i32;
        let changed = match pages::theme_palette(mode) {
            Some(palette) => pages::apply_theme_palette(&mut state.store.settings, palette),
            None => 0,
        };
        if changed > 0 {
            state.saved = false;
        }
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(match pages::theme_palette(mode) {
            Some(_) => {
                let name = if mode == 1 { "深色" } else { "浅色" };
                format!("已恢复{name}预设配色（改动 {changed} 项），点「保存」写入 config.ini")
            }
            None => "跟随系统模式下不覆盖色板：切到深色或浅色后再恢复".to_string(),
        });
        Some((state.model.clone(), model, mode, changed))
    });
    if let Some((model_signal, model, mode, changed)) = update {
        model_signal.set(model);
        eprintln!("[settings] action=reset_theme mode={mode} changed={changed}");
    }
}

/// action 行的统一处置：更新 footer 状态并打一行日志（不改配置）。
fn note_action(name: &'static str, message: &str) {
    let update = STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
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
        // 高级页有编辑时才把行模型拆回 7 个列表；未编辑不重写，避免把配置里的
        // 冲突组合（同名同列多处出现）规范化掉。
        let advanced_rows = if state.app_dirty {
            let rows = state.app_rows.clone().unwrap_or_default();
            Some(pages::write_app_rows(&mut state.store.settings, &rows))
        } else {
            None
        };
        let outcome = state.store.save();
        state.saved = outcome.is_ok();
        if outcome.is_ok() {
            state.app_dirty = false;
        }
        let status = save_status_text(&outcome, state.store.write_path.as_deref());
        let mut model = pages::build_model_with_rows(
            &state.store.settings,
            state.page,
            state.preset,
            state.app_rows.as_deref(),
        );
        model.generation += 1;
        model.status = Some(status);
        let page_id = pages::PAGE_IDS.get(state.page).copied().unwrap_or("basic");
        Some((state.model.clone(), model, outcome, page_id, advanced_rows))
    });
    if let Some((model_signal, model, outcome, page_id, advanced_rows)) = update {
        model_signal.set(model);
        match outcome {
            Ok(()) => {
                eprintln!("[settings] page={page_id} saved=1");
                if let Some(rows) = advanced_rows {
                    eprintln!("[settings] advanced saved rows={rows}");
                }
            }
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

/// 当前内存配置快照（测试与诊断用；`None` 表示模型尚未初始化）。
pub fn current_settings() -> Option<Settings> {
    STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|state| state.store.settings.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::Runtime;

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

    // ── 按键页 / 符号页（S6-3c）──

    /// 建一个可读可写的临时配置，内容为 `text`。
    fn temp_ini(tag: &str, text: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "taishen-settings-{tag}-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn keys_page_brackets_saves_key_page_extra() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("keys-brackets", "candidate_count=7\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::KEYS_PAGE as i32);
        assert_eq!(current_page(), pages::KEYS_PAGE);

        // 第 9 行 page_brackets 勾选「开」：value = 行号 * STRIDE + 1
        let action = pages::KEYS_PAGE_BRACKETS_ROW as i32 * pages::STRIDE + 1;
        dispatch(1, crate::view::PREFERENCE, action);

        let settings = current_settings().unwrap();
        assert_eq!(settings.get_bool("page_brackets"), Some(true));
        assert_eq!(
            settings.get_bool("page_minus_equal"),
            Some(true),
            "默认值不受影响"
        );

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("key_page_extra=minus_equal,brackets"),
            "写盘内容：\n{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn keys_page_traditional_select_writes_ascii_code() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("keys-trad", "candidate_count=7\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::KEYS_PAGE as i32);
        // 第 4 行简/繁切换选 Z（ASCII 90）
        let action = pages::KEYS_TRADITIONAL_ROW as i32 * pages::STRIDE + 90;
        dispatch(1, crate::view::PREFERENCE, action);
        assert_eq!(
            current_settings()
                .unwrap()
                .get_int("key_toggle_traditional"),
            Some(90)
        );

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("key_toggle_traditional=ctrl_shift_Z"),
            "{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_keys_command_only_touches_nine_keys_and_skips_disk() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let source =
            "candidate_count=15\nfont_face=SimSun\nkey_toggle_traditional=none\npage_brackets=1\n";
        let path = temp_ini("keys-reset", source);
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::KEYS_PAGE as i32);
        dispatch(1, crate::view::COMMAND, pages::RESET_KEYS_COMMAND);

        let settings = current_settings().unwrap();
        assert_eq!(
            settings.get_int("key_toggle_traditional"),
            Some(70),
            "简繁回到默认 F"
        );
        assert_eq!(settings.get_bool("page_brackets"), Some(false));
        assert_eq!(
            settings.get_int("candidate_count"),
            Some(15),
            "非按键键保留"
        );
        assert_eq!(settings.get_str("font_face"), Some("SimSun"));

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            source,
            "恢复默认不得写盘"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn page_switch_reports_expected_row_counts() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let store = ConfigStore::in_memory(Settings::defaults());
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::SYMBOLS_PAGE as i32);
        assert_eq!(current_page(), pages::SYMBOLS_PAGE);
        dispatch(1, crate::view::PAGE, pages::KEYS_PAGE as i32);
        assert_eq!(current_page(), pages::KEYS_PAGE);

        let keys = pages::build_model(&Settings::defaults(), pages::KEYS_PAGE);
        assert_eq!(pages::row_count(&keys), 12);
        let symbols = pages::build_model(&Settings::defaults(), pages::SYMBOLS_PAGE);
        assert_eq!(pages::row_count(&symbols), 37);
    }

    // ── 外观页（S6-3d）──

    #[test]
    fn appearance_theme_mode_switch_fills_palette() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let store = ConfigStore::in_memory(Settings::defaults());
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::APPEARANCE_PAGE as i32);

        let mode_action = pages::APPEARANCE_THEME_MODE_ROW as i32 * pages::STRIDE;
        let color_action = pages::APPEARANCE_COLOR_FIRST_ROW as i32 * pages::STRIDE;

        // 浅色：10 个颜色全部换成 LIGHT_THEME
        dispatch(1, crate::view::PREFERENCE, mode_action + 2);
        let settings = current_settings().unwrap();
        assert_eq!(settings.get_int("theme_mode"), Some(2));
        for (color, value) in pages::THEME_COLORS.iter().zip(pages::LIGHT_THEME.iter()) {
            assert_eq!(settings.get_str(color.key), Some(*value), "{}", color.key);
        }

        // 深色：10 个颜色全部换成 DARK_THEME
        dispatch(1, crate::view::PREFERENCE, mode_action + 1);
        let settings = current_settings().unwrap();
        assert_eq!(settings.get_int("theme_mode"), Some(1));
        for (color, value) in pages::THEME_COLORS.iter().zip(pages::DARK_THEME.iter()) {
            assert_eq!(settings.get_str(color.key), Some(*value), "{}", color.key);
        }

        // 回浅色后手改背景，再切跟随系统：色板一动不动
        dispatch(1, crate::view::PREFERENCE, mode_action + 2);
        dispatch(1, crate::view::PREFERENCE, color_action);
        assert_eq!(
            current_settings().unwrap().get_str("theme_bg"),
            Some("#1E1E1E")
        );
        dispatch(1, crate::view::PREFERENCE, mode_action);
        let settings = current_settings().unwrap();
        assert_eq!(settings.get_int("theme_mode"), Some(0));
        assert_eq!(
            settings.get_str("theme_bg"),
            Some("#1E1E1E"),
            "跟随系统不改动色板"
        );
        assert_eq!(
            settings.get_str("theme_mark"),
            Some("#E8F0FE"),
            "浅色板其余色保持"
        );
    }

    #[test]
    fn appearance_color_select_writes_hex_value() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let store = ConfigStore::in_memory(Settings::defaults());
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::APPEARANCE_PAGE as i32);

        // 第 10 个颜色行（选中标记）选候选表第 13 项 #E8F0FE
        let row = pages::APPEARANCE_COLOR_FIRST_ROW + pages::THEME_COLORS.len() - 1;
        let action = row as i32 * pages::STRIDE + 13;
        dispatch(1, crate::view::PREFERENCE, action);
        assert_eq!(
            current_settings().unwrap().get_str("theme_mark"),
            Some("#E8F0FE")
        );

        // 越界序号：拒绝、值不变
        let invalid = row as i32 * pages::STRIDE + pages::THEME_COLOR_CUSTOM;
        dispatch(1, crate::view::PREFERENCE, invalid);
        assert_eq!(
            current_settings().unwrap().get_str("theme_mark"),
            Some("#E8F0FE"),
            "非法序号不得改值"
        );
    }

    #[test]
    fn appearance_corner_radius_saves_single_entry() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("appearance-corner", "corner_radius=8\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::APPEARANCE_PAGE as i32);

        let action = pages::APPEARANCE_CORNER_ROW as i32 * pages::STRIDE + 12;
        dispatch(1, crate::view::PREFERENCE, action);
        assert_eq!(
            current_settings().unwrap().get_int("corner_radius"),
            Some(12)
        );

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("corner_radius=12"), "写盘内容：\n{text}");
        let entries = text
            .lines()
            .filter(|line| line.starts_with("corner_radius="))
            .count();
        assert_eq!(entries, 1, "不得重复写出：\n{text}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_theme_fills_palette_of_current_mode() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let source = "theme_mode=1\ntheme_bg=#000000\n";
        let path = temp_ini("appearance-reset", source);
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::APPEARANCE_PAGE as i32);

        dispatch(1, crate::view::COMMAND, pages::RESET_THEME_COMMAND);
        let settings = current_settings().unwrap();
        assert_eq!(settings.get_str("theme_bg"), Some("#1E1E1E"), "深色板 bg");
        assert_eq!(settings.get_str("theme_mark"), Some("#3A3A3A"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            source,
            "恢复默认配色不得写盘"
        );
        let _ = std::fs::remove_file(&path);
    }

    // ── 输入页（S6-3e）──

    #[test]
    fn input_page_shuangpin_flypy_saves_single_entries() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("input-shuangpin", "shuangpin=0\nshuangpin_scheme=mspy\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::FUZZY_PAGE as i32);

        let toggle = pages::INPUT_SHUANGPIN_ROW as i32 * pages::STRIDE + 1;
        dispatch(1, crate::view::PREFERENCE, toggle);
        let scheme = pages::INPUT_SCHEME_ROW as i32 * pages::STRIDE + 1;
        dispatch(1, crate::view::PREFERENCE, scheme);

        let settings = current_settings().unwrap();
        assert_eq!(settings.get_bool("shuangpin"), Some(true));
        assert_eq!(settings.get_str("shuangpin_scheme"), Some("flypy"));

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("shuangpin=1"), "写盘内容：\n{text}");
        assert!(
            text.contains("shuangpin_scheme=flypy"),
            "写盘内容：\n{text}"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("shuangpin="))
                .count(),
            1,
            "shuangpin 不得重复写出：\n{text}"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("shuangpin_scheme="))
                .count(),
            1,
            "shuangpin_scheme 不得重复写出：\n{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    // ── 语音页（S6-3f）──

    #[test]
    fn voice_page_selects_save_single_entries() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini(
            "voice-selects",
            "voice_model_size=large-v3-turbo\nvoice_engine_flavor=cpu\n",
        );
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::VOICE_PAGE as i32);

        // 模型选 small（idx 2），风格选 cuda（idx 1）
        dispatch(
            1,
            crate::view::PREFERENCE,
            pages::VOICE_MODEL_ROW as i32 * pages::STRIDE + 2,
        );
        dispatch(
            1,
            crate::view::PREFERENCE,
            pages::VOICE_FLAVOR_ROW as i32 * pages::STRIDE + 1,
        );

        let settings = current_settings().unwrap();
        assert_eq!(settings.get_str("voice_model_size"), Some("small"));
        assert_eq!(settings.get_str("voice_engine_flavor"), Some("cuda"));

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("voice_model_size=small"),
            "写盘内容：\n{text}"
        );
        assert!(
            text.contains("voice_engine_flavor=cuda"),
            "写盘内容：\n{text}"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("voice_model_size="))
                .count(),
            1,
            "voice_model_size 不得重复写出"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("voice_engine_flavor="))
                .count(),
            1,
            "voice_engine_flavor 不得重复写出"
        );
        let _ = std::fs::remove_file(&path);
    }

    // ── 高级页（S6-3g）──

    #[test]
    fn advanced_page_add_edit_and_save_single_entry() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("advanced-save", "candidate_count=7\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::ADVANCED_PAGE as i32);
        assert_eq!(current_page(), pages::ADVANCED_PAGE);
        dispatch(1, crate::view::COMMAND, pages::ADD_APP_ROW_COMMAND);

        // 规则 0 选进程名 cmd.exe（候选 1）+ 中英模式「默认英文」（1）
        let name_index = pages::app_row_index(0, pages::APP_COL_NAME) as i32;
        dispatch(1, crate::view::PREFERENCE, name_index * pages::STRIDE + 1);
        let mode_index = pages::app_row_index(0, pages::APP_COL_MODE) as i32;
        dispatch(1, crate::view::PREFERENCE, mode_index * pages::STRIDE + 1);

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let text = std::fs::read_to_string(&path).unwrap();
        let ascii = text
            .lines()
            .find(|line| line.starts_with("app_ascii="))
            .unwrap_or_default();
        assert_eq!(ascii, "app_ascii=cmd.exe", "写盘内容：\n{text}");
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("app_ascii="))
                .count(),
            1,
            "app_ascii 不得重复写出"
        );
        assert!(
            !text.contains("app_cn=cmd.exe"),
            "mode=1 不得写 app_cn：\n{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn advanced_empty_rows_are_skipped_on_save() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("advanced-empty", "candidate_count=7\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::ADVANCED_PAGE as i32);
        // 加两行但都不选进程名；删掉第一行，只留第二行（仍为空名）
        dispatch(1, crate::view::COMMAND, pages::ADD_APP_ROW_COMMAND);
        dispatch(1, crate::view::COMMAND, pages::ADD_APP_ROW_COMMAND);
        dispatch(1, crate::view::COMMAND, pages::REMOVE_APP_ROW_BASE);
        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);

        let settings = current_settings().unwrap();
        assert!(
            settings.get_list("app_ascii").unwrap_or(&[]).is_empty(),
            "空名行不得写入列表"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("cmd.exe") && !text.contains(".exe,"),
            "空名不得落盘：\n{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn advanced_pick_process_is_placeholder_only() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("advanced-pick", "app_ascii=code.exe\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::ADVANCED_PAGE as i32);
        dispatch(1, crate::view::COMMAND, pages::PICK_PROCESS_COMMAND);

        let settings = current_settings().unwrap();
        assert_eq!(
            settings.get_list("app_ascii"),
            Some(["code.exe".to_string()].as_slice()),
            "拾取进程为占位，不改配置"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "app_ascii=code.exe\n",
            "占位动作不得写盘"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn advanced_remove_row_drops_rule() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let store = ConfigStore::in_memory(Settings::defaults());
        init(store);
        let _ = surface_model();

        dispatch(1, crate::view::PAGE, pages::ADVANCED_PAGE as i32);
        dispatch(1, crate::view::COMMAND, pages::ADD_APP_ROW_COMMAND);
        let name_index = pages::app_row_index(0, pages::APP_COL_NAME) as i32;
        dispatch(1, crate::view::PREFERENCE, name_index * pages::STRIDE + 1);

        // 删除带 cmd.exe 的行，再保存：列表里不得残留
        dispatch(1, crate::view::COMMAND, pages::REMOVE_APP_ROW_BASE);
        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let settings = current_settings().unwrap();
        assert!(
            settings.get_list("app_ascii").unwrap_or(&[]).is_empty(),
            "删除后的规则不得残留"
        );
    }

    // ── 可编辑控件（S6-3h）──

    #[test]
    fn editable_font_and_label_roundtrip() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini(
            "editable-font-label",
            "font_face=SimSun\nlabel_format=%d.\n",
        );
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::BASIC_PAGE as i32);

        dispatch_text(1, pages::BASIC_FONT_FACE_ROW, "Consolas");
        dispatch_text(1, pages::BASIC_LABEL_PRESET_ROW, "[%d]");
        let settings = current_settings().unwrap();
        assert_eq!(settings.get_str("font_face"), Some("Consolas"));
        assert_eq!(settings.get_str("label_format"), Some("[%d]"));

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let reloaded = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        assert_eq!(
            reloaded.settings.get_str("font_face"),
            Some("Consolas"),
            "字体写入并读回"
        );
        assert_eq!(
            reloaded.settings.get_str("label_format"),
            Some("[%d]"),
            "标签格式写入并读回"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn editable_process_name_saves_lowercase() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("editable-app-name", "candidate_count=7\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::ADVANCED_PAGE as i32);
        dispatch(1, crate::view::COMMAND, pages::ADD_APP_ROW_COMMAND);

        // 任意进程名（不在 20 项候选内）
        dispatch_text(
            1,
            pages::app_row_index(0, pages::APP_COL_NAME),
            "MyTool.exe",
        );
        // 中英模式设「默认英文」，才会写进 app_ascii
        let mode_index = pages::app_row_index(0, pages::APP_COL_MODE) as i32;
        dispatch(1, crate::view::PREFERENCE, mode_index * pages::STRIDE + 1);
        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);

        let text = std::fs::read_to_string(&path).unwrap();
        let ascii = text
            .lines()
            .find(|line| line.starts_with("app_ascii="))
            .unwrap_or_default();
        assert_eq!(
            ascii, "app_ascii=mytool.exe",
            "自由输入的进程名转小写落盘：\n{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    // ── 词库页与证书页（S6-3i）──

    #[test]
    fn dict_paths_save_and_reload() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let path = temp_ini("dict-paths", "candidate_count=7\n");
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();
        dispatch(1, crate::view::PAGE, pages::DICTIONARY_PAGE as i32);

        dispatch_text(1, pages::DICT_USER_PATH_ROW, "D:\\ime\\user.db");
        dispatch_text(1, pages::DICT_PHRASE_PATH_ROW, "D:\\ime\\phrases.txt");
        let settings = current_settings().unwrap();
        assert_eq!(settings.get_str("user_dict_path"), Some("D:\\ime\\user.db"));
        assert_eq!(
            settings.get_str("phrase_path"),
            Some("D:\\ime\\phrases.txt")
        );

        dispatch(1, crate::view::COMMAND, pages::SAVE_COMMAND);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("user_dict_path=D:\\ime\\user.db"),
            "写盘内容：\n{text}"
        );
        assert!(
            text.contains("phrase_path=D:\\ime\\phrases.txt"),
            "写盘内容：\n{text}"
        );

        let reloaded = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        assert_eq!(
            reloaded.settings.get_str("user_dict_path"),
            Some("D:\\ime\\user.db"),
            "重新加载后路径保持"
        );
        assert_eq!(
            reloaded.settings.get_str("phrase_path"),
            Some("D:\\ime\\phrases.txt")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn placeholder_actions_have_zero_side_effects() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let source = "candidate_count=7\nuser_dict_path=D:\\ime\\user.db\n";
        let path = temp_ini("placeholder-actions", source);
        let store = ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
        init(store);
        let _ = surface_model();

        // 词库页 7 个占位
        dispatch(1, crate::view::PAGE, pages::DICTIONARY_PAGE as i32);
        let before = current_settings().unwrap();
        for command in [
            pages::OPEN_USER_DIR_COMMAND,
            pages::OPEN_DICT_DIR_COMMAND,
            pages::REFRESH_DICT_COMMAND,
            pages::EXPORT_DICT_COMMAND,
            pages::IMPORT_DICT_COMMAND,
            pages::CLEAR_DICT_COMMAND,
            pages::OPEN_PHRASE_COMMAND,
        ] {
            dispatch(1, crate::view::COMMAND, command);
        }
        assert_eq!(
            current_settings().unwrap(),
            before,
            "词库页占位按钮不得改配置"
        );

        // 证书页 3 个占位
        dispatch(1, crate::view::PAGE, pages::SECURITY_PAGE as i32);
        let before = current_settings().unwrap();
        for command in [
            pages::IMPORT_CERT_COMMAND,
            pages::OPEN_TOOLS_COMMAND,
            pages::REFRESH_CERT_COMMAND,
        ] {
            dispatch(1, crate::view::COMMAND, command);
        }
        assert_eq!(
            current_settings().unwrap(),
            before,
            "证书页占位按钮不得改配置"
        );

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            source,
            "占位按钮不得写盘"
        );
        let _ = std::fs::remove_file(&path);
    }
}
